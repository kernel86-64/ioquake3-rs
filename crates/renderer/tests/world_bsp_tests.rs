//! Unit and integration tests for `ioq3_renderer::world` (`tr_bsp.c`, `tr_world.c`).

use std::collections::HashSet;
use std::path::Path;

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::angles_to_axis;
use ioq3_qcommon::q_shared::Parser;
use ioq3_renderer::curve::DrawVert;
use ioq3_renderer::frustum::{Orientationr, ViewParms, rotate_for_viewer, setup_projection};
use ioq3_renderer::light::DLight;
use ioq3_renderer::shader::{LIGHTMAP_BY_VERTEX, LIGHTMAP_NONE, SURF_NODRAW, ShaderRegistry};
use ioq3_renderer::types::REFENTITYNUM_WORLD;
use ioq3_renderer::world::{
    BSP_IDENT, BSP_VERSION, LIGHTMAP_SIZE, RenderWorld, VisibleSurface, WorldError, WorldSurface,
};

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFSURFACES: usize = 5;
const LUMP_MODELS: usize = 7;
const LUMP_BRUSHES: usize = 8;
const LUMP_BRUSHSIDES: usize = 9;
const LUMP_DRAWVERTS: usize = 10;
const LUMP_DRAWINDEXES: usize = 11;
const LUMP_FOGS: usize = 12;
const LUMP_SURFACES: usize = 13;
const LUMP_LIGHTMAPS: usize = 14;
const LUMP_LIGHTGRID: usize = 15;
const LUMP_VISIBILITY: usize = 16;

const MST_PLANAR: i32 = 1;
const MST_PATCH: i32 = 2;
const MST_TRIANGLE_SOUP: i32 = 3;
const MST_FLARE: i32 = 4;

#[derive(Default)]
struct SyntheticBsp {
    lumps: [Vec<u8>; 17],
}

impl SyntheticBsp {
    fn set_entities(&mut self, text: &str) {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        self.lumps[LUMP_ENTITIES] = bytes;
    }

    fn push_shader(&mut self, name: &str, surface_flags: u32, content_flags: u32) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_SHADERS].len() / 72).unwrap_or(0);
        let mut raw = [0_u8; 64];
        let src = name.as_bytes();
        let copy_len = src.len().min(63);
        raw[..copy_len].copy_from_slice(&src[..copy_len]);
        self.lumps[LUMP_SHADERS].extend_from_slice(&raw);
        self.lumps[LUMP_SHADERS].extend_from_slice(&surface_flags.to_le_bytes());
        self.lumps[LUMP_SHADERS].extend_from_slice(&content_flags.to_le_bytes());
        idx
    }

    fn push_plane(&mut self, normal: [f32; 3], dist: f32) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_PLANES].len() / 16).unwrap_or(0);
        for c in normal {
            self.lumps[LUMP_PLANES].extend_from_slice(&c.to_le_bytes());
        }
        self.lumps[LUMP_PLANES].extend_from_slice(&dist.to_le_bytes());
        idx
    }

    fn push_node(&mut self, plane_num: i32, children: [i32; 2], mins: [i32; 3], maxs: [i32; 3]) {
        self.lumps[LUMP_NODES].extend_from_slice(&plane_num.to_le_bytes());
        self.lumps[LUMP_NODES].extend_from_slice(&children[0].to_le_bytes());
        self.lumps[LUMP_NODES].extend_from_slice(&children[1].to_le_bytes());
        for v in mins {
            self.lumps[LUMP_NODES].extend_from_slice(&v.to_le_bytes());
        }
        for v in maxs {
            self.lumps[LUMP_NODES].extend_from_slice(&v.to_le_bytes());
        }
    }

    fn push_leaf(
        &mut self,
        cluster: i32,
        area: i32,
        mins: [i32; 3],
        maxs: [i32; 3],
        first_leaf_surface: i32,
        num_leaf_surfaces: i32,
    ) {
        self.lumps[LUMP_LEAFS].extend_from_slice(&cluster.to_le_bytes());
        self.lumps[LUMP_LEAFS].extend_from_slice(&area.to_le_bytes());
        for v in mins {
            self.lumps[LUMP_LEAFS].extend_from_slice(&v.to_le_bytes());
        }
        for v in maxs {
            self.lumps[LUMP_LEAFS].extend_from_slice(&v.to_le_bytes());
        }
        self.lumps[LUMP_LEAFS].extend_from_slice(&first_leaf_surface.to_le_bytes());
        self.lumps[LUMP_LEAFS].extend_from_slice(&num_leaf_surfaces.to_le_bytes());
        self.lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
        self.lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
    }

    fn push_leaf_surface(&mut self, surf_idx: i32) {
        self.lumps[LUMP_LEAFSURFACES].extend_from_slice(&surf_idx.to_le_bytes());
    }

    fn push_model(&mut self, mins: [f32; 3], maxs: [f32; 3], first_surf: i32, num_surfs: i32) {
        for v in mins {
            self.lumps[LUMP_MODELS].extend_from_slice(&v.to_le_bytes());
        }
        for v in maxs {
            self.lumps[LUMP_MODELS].extend_from_slice(&v.to_le_bytes());
        }
        self.lumps[LUMP_MODELS].extend_from_slice(&first_surf.to_le_bytes());
        self.lumps[LUMP_MODELS].extend_from_slice(&num_surfs.to_le_bytes());
        self.lumps[LUMP_MODELS].extend_from_slice(&0_i32.to_le_bytes());
        self.lumps[LUMP_MODELS].extend_from_slice(&0_i32.to_le_bytes());
    }

    fn push_brush(&mut self, first_side: i32, num_sides: i32, shader_num: i32) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_BRUSHES].len() / 12).unwrap_or(0);
        self.lumps[LUMP_BRUSHES].extend_from_slice(&first_side.to_le_bytes());
        self.lumps[LUMP_BRUSHES].extend_from_slice(&num_sides.to_le_bytes());
        self.lumps[LUMP_BRUSHES].extend_from_slice(&shader_num.to_le_bytes());
        idx
    }

    fn push_brush_side(&mut self, plane_num: i32, shader_num: i32) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_BRUSHSIDES].len() / 8).unwrap_or(0);
        self.lumps[LUMP_BRUSHSIDES].extend_from_slice(&plane_num.to_le_bytes());
        self.lumps[LUMP_BRUSHSIDES].extend_from_slice(&shader_num.to_le_bytes());
        idx
    }

    fn push_fog(&mut self, shader_name: &str, brush_num: i32, visible_side: i32) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_FOGS].len() / 72).unwrap_or(0);
        let mut raw = [0_u8; 64];
        let src = shader_name.as_bytes();
        let copy_len = src.len().min(63);
        raw[..copy_len].copy_from_slice(&src[..copy_len]);
        self.lumps[LUMP_FOGS].extend_from_slice(&raw);
        self.lumps[LUMP_FOGS].extend_from_slice(&brush_num.to_le_bytes());
        self.lumps[LUMP_FOGS].extend_from_slice(&visible_side.to_le_bytes());
        idx
    }

    fn push_draw_verts(&mut self, verts: &[DrawVert]) -> i32 {
        let first = i32::try_from(self.lumps[LUMP_DRAWVERTS].len() / 44).unwrap_or(0);
        for v in verts {
            for c in v.xyz {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in v.st {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in v.lightmap {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in v.normal {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            self.lumps[LUMP_DRAWVERTS].extend_from_slice(&v.color);
        }
        first
    }

    fn push_draw_indexes(&mut self, indexes: &[i32]) -> i32 {
        let first = i32::try_from(self.lumps[LUMP_DRAWINDEXES].len() / 4).unwrap_or(0);
        for &idx in indexes {
            self.lumps[LUMP_DRAWINDEXES].extend_from_slice(&idx.to_le_bytes());
        }
        first
    }

    fn push_surface(&mut self, desc: &SurfaceDesc) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_SURFACES].len() / 104).unwrap_or(0);
        let out = &mut self.lumps[LUMP_SURFACES];
        out.extend_from_slice(&desc.shader_num.to_le_bytes());
        out.extend_from_slice(&desc.fog_num.to_le_bytes());
        out.extend_from_slice(&desc.surface_type.to_le_bytes());
        out.extend_from_slice(&desc.first_vert.to_le_bytes());
        out.extend_from_slice(&desc.num_verts.to_le_bytes());
        out.extend_from_slice(&desc.first_index.to_le_bytes());
        out.extend_from_slice(&desc.num_indexes.to_le_bytes());
        out.extend_from_slice(&desc.lightmap_num.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes()); // lightmapX
        out.extend_from_slice(&0_i32.to_le_bytes()); // lightmapY
        out.extend_from_slice(&0_i32.to_le_bytes()); // lightmapWidth
        out.extend_from_slice(&0_i32.to_le_bytes()); // lightmapHeight
        for c in desc.lightmap_origin {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for vec in desc.lightmap_vecs {
            for c in vec {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&desc.patch_width.to_le_bytes());
        out.extend_from_slice(&desc.patch_height.to_le_bytes());
        idx
    }

    fn push_solid_lightmap(&mut self, rgb: [u8; 3]) {
        for _ in 0..(LIGHTMAP_SIZE * LIGHTMAP_SIZE) {
            self.lumps[LUMP_LIGHTMAPS].extend_from_slice(&rgb);
        }
    }

    fn set_visibility(&mut self, num_clusters: i32, cluster_bytes: i32, payload: &[u8]) {
        let out = &mut self.lumps[LUMP_VISIBILITY];
        out.clear();
        out.extend_from_slice(&num_clusters.to_le_bytes());
        out.extend_from_slice(&cluster_bytes.to_le_bytes());
        out.extend_from_slice(payload);
    }

    fn build(&self) -> Vec<u8> {
        let header_size = 8 + 17 * 8;
        let mut bytes = Vec::with_capacity(header_size);
        bytes.extend_from_slice(&BSP_IDENT.to_le_bytes());
        bytes.extend_from_slice(&BSP_VERSION.to_le_bytes());

        let mut offset = header_size;
        for lump in &self.lumps {
            let ofs_i32 = i32::try_from(offset).unwrap_or(0);
            let len_i32 = i32::try_from(lump.len()).unwrap_or(0);
            bytes.extend_from_slice(&ofs_i32.to_le_bytes());
            bytes.extend_from_slice(&len_i32.to_le_bytes());
            offset += lump.len();
        }
        for lump in &self.lumps {
            bytes.extend_from_slice(lump);
        }
        bytes
    }
}

#[derive(Default)]
struct SurfaceDesc {
    shader_num: i32,
    fog_num: i32,
    surface_type: i32,
    first_vert: i32,
    num_verts: i32,
    first_index: i32,
    num_indexes: i32,
    lightmap_num: i32,
    lightmap_origin: [f32; 3],
    lightmap_vecs: [[f32; 3]; 3],
    patch_width: i32,
    patch_height: i32,
}

fn make_vert(xyz: [f32; 3], normal: [f32; 3], color: [u8; 4]) -> DrawVert {
    DrawVert {
        xyz,
        st: [0.0, 0.0],
        lightmap: [0.5, 0.5],
        normal,
        color,
    }
}

fn make_view(origin: [f32; 3], axis: [[f32; 3]; 3]) -> ViewParms {
    let mut view = ViewParms {
        or: Orientationr {
            origin,
            axis,
            view_origin: origin,
            model_matrix: [0.0; 16],
        },
        pvs_origin: origin,
        fov_x: 90.0,
        fov_y: 74.0,
        z_far: 4096.0,
        ..Default::default()
    };
    rotate_for_viewer(&mut view);
    setup_projection(&mut view, 4.0);
    view
}

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

#[test]
fn rejects_malformed_headers_and_lumps() {
    let mut shaders = ShaderRegistry::new();

    // Truncated header
    assert_eq!(
        RenderWorld::load(&[0_u8; 32], &mut shaders, 0).unwrap_err(),
        WorldError::TruncatedHeader {
            actual: 32,
            expected: 144,
        }
    );

    // Bad magic
    let mut bad_magic = SyntheticBsp::default().build();
    bad_magic[0..4].copy_from_slice(b"VBSP");
    assert_eq!(
        RenderWorld::load(&bad_magic, &mut shaders, 0).unwrap_err(),
        WorldError::BadMagic { actual: *b"VBSP" }
    );

    // Bad version
    let mut bad_version = SyntheticBsp::default().build();
    bad_version[4..8].copy_from_slice(&47_i32.to_le_bytes());
    assert_eq!(
        RenderWorld::load(&bad_version, &mut shaders, 0).unwrap_err(),
        WorldError::BadVersion {
            actual: 47,
            expected: 46,
        }
    );

    // Out-of-bounds lump
    let mut oob = SyntheticBsp::default().build();
    oob[8 + LUMP_PLANES * 8..8 + LUMP_PLANES * 8 + 4].copy_from_slice(&9999_i32.to_le_bytes());
    oob[8 + LUMP_PLANES * 8 + 4..8 + LUMP_PLANES * 8 + 8].copy_from_slice(&16_i32.to_le_bytes());
    assert!(
        matches!(
            RenderWorld::load(&oob, &mut shaders, 0),
            Err(WorldError::LumpOutOfBounds { lump: "planes", .. })
        ),
        "expected LumpOutOfBounds for planes"
    );

    // Misaligned lumps across multiple lump types
    let misaligned_cases: [(usize, &'static str, usize); 6] = [
        (LUMP_SHADERS, "shaders", 72),
        (LUMP_PLANES, "planes", 16),
        (LUMP_NODES, "nodes", 36),
        (LUMP_LEAFS, "leafs", 48),
        (LUMP_SURFACES, "surfaces", 104),
        (
            LUMP_LIGHTMAPS,
            "lightmaps",
            LIGHTMAP_SIZE * LIGHTMAP_SIZE * 3,
        ),
    ];
    for (lump_idx, lump_name, elem_size) in misaligned_cases {
        let mut bsp = SyntheticBsp::default();
        bsp.lumps[lump_idx] = vec![0_u8; 5];
        let err = RenderWorld::load(&bsp.build(), &mut shaders, 0).unwrap_err();
        assert_eq!(
            err,
            WorldError::MisalignedLump {
                lump: lump_name,
                length: 5,
                element_size: elem_size,
            },
            "misaligned check failed for {lump_name}"
        );
    }

    // Truncated visibility header
    let mut bad_vis = SyntheticBsp::default();
    bad_vis.lumps[LUMP_VISIBILITY] = vec![1, 2, 3];
    assert!(
        matches!(
            RenderWorld::load(&bad_vis.build(), &mut shaders, 0),
            Err(WorldError::InvalidVisibility { .. })
        ),
        "expected InvalidVisibility for short vis lump"
    );
}

#[test]
fn rejects_invalid_surface_types_indices_and_patches() {
    let mut shaders = ShaderRegistry::new();

    // Unknown surfaceType
    let mut bsp = SyntheticBsp::default();
    let sh = bsp.push_shader("textures/wall", 0, 0);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh,
        fog_num: -1,
        surface_type: 99,
        first_vert: 0,
        num_verts: 0,
        first_index: 0,
        num_indexes: 0,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3]; 3],
        patch_width: 0,
        patch_height: 0,
    });
    assert_eq!(
        RenderWorld::load(&bsp.build(), &mut shaders, 0).unwrap_err(),
        WorldError::InvalidSurfaceType {
            surface_index: 0,
            surface_type: 99,
        }
    );

    // Triangle soup with out-of-range vertex index
    let mut bad_idx_bsp = SyntheticBsp::default();
    let sh = bad_idx_bsp.push_shader("textures/tri", 0, 0);
    let fv = bad_idx_bsp.push_draw_verts(&[make_vert([0.0; 3], [0.0, 0.0, 1.0], [255; 4])]);
    let fi = bad_idx_bsp.push_draw_indexes(&[0, 1, 0]);
    bad_idx_bsp.push_surface(&SurfaceDesc {
        shader_num: sh,
        fog_num: -1,
        surface_type: MST_TRIANGLE_SOUP,
        first_vert: fv,
        num_verts: 1,
        first_index: fi,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_BY_VERTEX,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3]; 3],
        patch_width: 0,
        patch_height: 0,
    });
    assert!(
        matches!(
            RenderWorld::load(&bad_idx_bsp.build(), &mut shaders, 0),
            Err(WorldError::InvalidIndex {
                kind: "surface vertex index",
                index: 1,
                limit: 1,
            })
        ),
        "expected InvalidIndex for out-of-bounds triangle index"
    );

    // Invalid patch dimensions (0x3 and 33x3)
    for (w, h) in [(0, 3), (33, 3)] {
        let mut bad_patch = SyntheticBsp::default();
        let sh = bad_patch.push_shader("textures/patch", 0, 0);
        bad_patch.push_surface(&SurfaceDesc {
            shader_num: sh,
            fog_num: -1,
            surface_type: MST_PATCH,
            first_vert: 0,
            num_verts: 0,
            first_index: 0,
            num_indexes: 0,
            lightmap_num: LIGHTMAP_NONE,
            lightmap_origin: [0.0; 3],
            lightmap_vecs: [[0.0; 3]; 3],
            patch_width: w,
            patch_height: h,
        });
        assert_eq!(
            RenderWorld::load(&bad_patch.build(), &mut shaders, 0).unwrap_err(),
            WorldError::InvalidPatch {
                surface_index: 0,
                width: w,
                height: h,
            }
        );
    }
}

fn build_all_surface_types_bsp() -> Vec<u8> {
    let mut bsp = SyntheticBsp::default();
    let sh_wall = bsp.push_shader("textures/test/wall", 0, 0);
    let sh_nodraw = bsp.push_shader("textures/common/nodraw", SURF_NODRAW, 0);

    // 1. Planar face (quad at x = 64 facing -X)
    let face_verts = [
        make_vert([64.0, -32.0, -32.0], [-1.0, 0.0, 0.0], [100, 50, 25, 200]),
        make_vert([64.0, 32.0, -32.0], [-1.0, 0.0, 0.0], [100, 50, 25, 200]),
        make_vert([64.0, 32.0, 32.0], [-1.0, 0.0, 0.0], [100, 50, 25, 200]),
        make_vert([64.0, -32.0, 32.0], [-1.0, 0.0, 0.0], [100, 50, 25, 200]),
    ];
    let face_vert_start = bsp.push_draw_verts(&face_verts);
    let face_idx_start = bsp.push_draw_indexes(&[0, 1, 2, 0, 2, 3]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_wall,
        fog_num: -1,
        surface_type: MST_PLANAR,
        first_vert: face_vert_start,
        num_verts: 4,
        first_index: face_idx_start,
        num_indexes: 6,
        lightmap_vecs: [[0.0; 3], [0.0; 3], [-1.0, 0.0, 0.0]],
        ..SurfaceDesc::default()
    });

    // 2. Curved 3x3 Bezier patch
    let mut patch_pts = Vec::with_capacity(9);
    for row in 0_u8..3 {
        for col in 0_u8..3 {
            let x = 80.0 + if col == 1 { 20.0 } else { 0.0 };
            let y = -32.0 + f32::from(col) * 32.0;
            let z = -32.0 + f32::from(row) * 32.0;
            patch_pts.push(make_vert([x, y, z], [-1.0, 0.0, 0.0], [60, 40, 20, 255]));
        }
    }
    let patch_vert_start = bsp.push_draw_verts(&patch_pts);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_wall,
        fog_num: -1,
        surface_type: MST_PATCH,
        first_vert: patch_vert_start,
        num_verts: 9,
        lightmap_vecs: [[80.0, -32.0, -32.0], [100.0, 32.0, 32.0], [0.0; 3]],
        patch_width: 3,
        patch_height: 3,
        ..SurfaceDesc::default()
    });

    // 3. Triangle soup
    let tri_verts = [
        make_vert([96.0, -16.0, 0.0], [-1.0, 0.0, 0.0], [40, 80, 120, 128]),
        make_vert([96.0, 16.0, 0.0], [-1.0, 0.0, 0.0], [40, 80, 120, 128]),
        make_vert([96.0, 0.0, 24.0], [-1.0, 0.0, 0.0], [40, 80, 120, 128]),
    ];
    let tri_vert_start = bsp.push_draw_verts(&tri_verts);
    let tri_idx_start = bsp.push_draw_indexes(&[0, 1, 2]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_wall,
        fog_num: -1,
        surface_type: MST_TRIANGLE_SOUP,
        first_vert: tri_vert_start,
        num_verts: 3,
        first_index: tri_idx_start,
        num_indexes: 3,
        ..SurfaceDesc::default()
    });

    // 4. Flare
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_wall,
        fog_num: -1,
        surface_type: MST_FLARE,
        lightmap_num: LIGHTMAP_BY_VERTEX,
        lightmap_origin: [50.0, 10.0, 20.0],
        lightmap_vecs: [[1.0, 0.8, 0.2], [0.0; 3], [-1.0, 0.0, 0.0]],
        ..SurfaceDesc::default()
    });

    // 5. Nodraw patch (skipped during visibility collection)
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_nodraw,
        fog_num: -1,
        surface_type: MST_PATCH,
        first_vert: patch_vert_start,
        num_verts: 9,
        lightmap_num: LIGHTMAP_NONE,
        patch_width: 3,
        patch_height: 3,
        ..SurfaceDesc::default()
    });

    bsp.push_solid_lightmap([100, 50, 25]);
    bsp.push_model([-128.0; 3], [128.0; 3], 0, 5);
    for idx in 0..5 {
        bsp.push_leaf_surface(idx);
    }
    bsp.push_leaf(0, 0, [-128; 3], [128; 3], 0, 5);
    bsp.set_visibility(1, 1, &[1]);
    bsp.build()
}

#[test]
fn loads_all_surface_types_lightmaps_and_overbright_shift() {
    let bytes = build_all_surface_types_bsp();
    let mut shaders = ShaderRegistry::new();
    let world = RenderWorld::load(&bytes, &mut shaders, 2).expect("load synthetic world");

    // Lightmap: [100, 50, 25] << 2 = [400, 200, 100], normalized by 400 => [255, 127, 63, 255]
    assert_eq!(world.lightmaps().len(), 1);
    let lm = &world.lightmaps()[0];
    assert_eq!(lm.width, 128);
    assert_eq!(lm.height, 128);
    assert_eq!(lm.pixel(0, 0), Some([255, 127, 63, 255]));
    assert_eq!(lm.pixel(127, 127), Some([255, 127, 63, 255]));

    assert_eq!(world.surfaces().len(), 5);
    match &world.surfaces()[0] {
        WorldSurface::Face {
            fog_index,
            lightmap_index,
            plane_normal,
            plane_dist,
            bounds,
            verts,
            indices,
            ..
        } => {
            assert_eq!(*fog_index, 0);
            assert_eq!(*lightmap_index, 0);
            assert_eq!(*plane_normal, [-1.0, 0.0, 0.0]);
            assert!(approx_eq(*plane_dist, -64.0, 1e-5), "face plane_dist");
            assert_eq!(*bounds, [[64.0, -32.0, -32.0], [64.0, 32.0, 32.0]]);
            assert_eq!(verts.len(), 4);
            // Vertex color shifted by 2 with alpha preserved (200).
            assert_eq!(verts[0].color, [255, 127, 63, 200]);
            assert_eq!(indices, &[0, 1, 2, 0, 2, 3]);
        }
        other => panic!("expected Face, got {other:?}"),
    }

    match &world.surfaces()[1] {
        WorldSurface::Grid {
            lightmap_index,
            mesh,
            ..
        } => {
            assert_eq!(*lightmap_index, 0);
            assert!(mesh.width >= 3, "curved patch should subdivide width");
            assert!(mesh.height >= 2, "patch should keep height");
            assert_eq!(mesh.verts.len(), mesh.width * mesh.height);
            assert_eq!(mesh.lod_origin, [90.0, 0.0, 0.0]);
            assert!(mesh.lod_radius > 0.0, "lod_radius should be positive");
        }
        other => panic!("expected Grid, got {other:?}"),
    }

    match &world.surfaces()[2] {
        WorldSurface::Triangles {
            lightmap_index,
            bounds,
            verts,
            indices,
            ..
        } => {
            assert_eq!(*lightmap_index, LIGHTMAP_BY_VERTEX);
            assert_eq!(*bounds, [[96.0, -16.0, 0.0], [96.0, 16.0, 24.0]]);
            assert_eq!(verts[0].color[3], 128);
            assert_eq!(indices, &[0, 1, 2]);
        }
        other => panic!("expected Triangles, got {other:?}"),
    }

    match &world.surfaces()[3] {
        WorldSurface::Flare {
            origin,
            normal,
            color,
            ..
        } => {
            assert_eq!(*origin, [50.0, 10.0, 20.0]);
            assert_eq!(*normal, [-1.0, 0.0, 0.0]);
            assert_eq!(*color, [1.0, 0.8, 0.2]);
        }
        other => panic!("expected Flare, got {other:?}"),
    }

    // Visibility collection should emit surfaces 0..=3 and skip SURF_NODRAW patch 4.
    let view = make_view(
        [0.0, 0.0, 0.0],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );
    let visible = world.collect_visible_surfaces(&view, &[0; 32], &[]);
    let vis_ids: Vec<usize> = visible.iter().map(|v| v.surface_index).collect();
    assert_eq!(vis_ids, vec![0, 1, 2, 3]);
}

#[test]
fn loads_fogs_with_axial_bounds_and_surface_planes() {
    let mut bsp = SyntheticBsp::default();
    let sh_fog = bsp.push_shader("textures/fogs/lavafog", 0, 0);

    // Six axial planes for box [-100, -200, -50] .. [100, 200, 150]
    let p_min_x = bsp.push_plane([-1.0, 0.0, 0.0], 100.0);
    let p_max_x = bsp.push_plane([1.0, 0.0, 0.0], 100.0);
    let p_min_y = bsp.push_plane([0.0, -1.0, 0.0], 200.0);
    let p_max_y = bsp.push_plane([0.0, 1.0, 0.0], 200.0);
    let p_min_z = bsp.push_plane([0.0, 0.0, -1.0], 50.0);
    let p_max_z = bsp.push_plane([0.0, 0.0, 1.0], 150.0);

    let first_side = bsp.push_brush_side(p_min_x, sh_fog);
    bsp.push_brush_side(p_max_x, sh_fog);
    bsp.push_brush_side(p_min_y, sh_fog);
    bsp.push_brush_side(p_max_y, sh_fog);
    bsp.push_brush_side(p_min_z, sh_fog);
    bsp.push_brush_side(p_max_z, sh_fog);

    let brush_num = bsp.push_brush(first_side, 6, sh_fog);
    bsp.push_fog("textures/fogs/lavafog", brush_num, -1);
    bsp.push_fog("textures/fogs/lavafog", brush_num, 5);

    // Surface referencing fog 1 (index 2 in `world.fogs()`)
    let fv = bsp.push_draw_verts(&[
        make_vert([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([10.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([0.0, 10.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
    ]);
    let fi = bsp.push_draw_indexes(&[0, 1, 2]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_fog,
        fog_num: 1,
        surface_type: MST_PLANAR,
        first_vert: fv,
        num_verts: 3,
        first_index: fi,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3], [0.0; 3], [0.0, 0.0, 1.0]],
        patch_width: 0,
        patch_height: 0,
    });

    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/test_fog.shader",
        "textures/fogs/lavafog {\n\tsurfaceParm fog\n\tfogParms ( 0.8 0.2 0.1 ) 512\n}\n",
    );

    let world = RenderWorld::load(&bsp.build(), &mut shaders, 0).expect("load fog world");
    // Index 0 sentinel + 2 fog entries.
    assert_eq!(world.fogs().len(), 3);
    assert!(!world.fogs()[0].has_surface, "sentinel fog has no surface");

    let fog1 = &world.fogs()[1];
    assert_eq!(fog1.original_brush_number, 0);
    assert_eq!(
        fog1.bounds,
        [[-100.0, -200.0, -50.0], [100.0, 200.0, 150.0]]
    );
    assert!(approx_eq(fog1.color[0], 0.8, 1e-5), "fog color r");
    assert!(approx_eq(fog1.color[1], 0.2, 1e-5), "fog color g");
    assert!(approx_eq(fog1.color[2], 0.1, 1e-5), "fog color b");
    assert!(
        approx_eq(fog1.tc_scale, 1.0 / (512.0 * 8.0), 1e-7),
        "fog tc_scale"
    );
    assert!(!fog1.has_surface, "visible_side -1 => has_surface false");
    assert_eq!(fog1.surface_plane, None);

    let fog2 = &world.fogs()[2];
    assert!(fog2.has_surface, "visible_side 5 => has_surface true");
    assert_eq!(fog2.surface_plane, Some(([0.0, 0.0, -1.0], -150.0)));
    assert_eq!(world.surfaces()[0].fog_index(), 2);
}

#[test]
fn parses_entities_gridsize_remapshader_and_lightgrid() {
    let mut bsp = SyntheticBsp::default();
    let sh_orig = bsp.push_shader("textures/orig", 0, 0);
    let fv = bsp.push_draw_verts(&[make_vert([0.0; 3], [0.0, 0.0, 1.0], [255; 4])]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_orig,
        fog_num: -1,
        surface_type: MST_FLARE,
        first_vert: fv,
        num_verts: 0,
        first_index: 0,
        num_indexes: 0,
        lightmap_num: LIGHTMAP_BY_VERTEX,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3]; 3],
        patch_width: 0,
        patch_height: 0,
    });
    bsp.push_model([0.0, 0.0, 0.0], [64.0, 64.0, 128.0], 0, 1);
    bsp.set_entities(
        "{\n\"classname\" \"worldspawn\"\n\"gridsize\" \"32 32 64\"\n\"remapshader\" \"textures/orig;textures/replacement\"\n}\n",
    );

    // 3 x 3 x 3 = 27 cells, 8 bytes each.
    let mut lg = Vec::with_capacity(27 * 8);
    for _ in 0..27 {
        // ambient=[100, 80, 60], directed=[200, 150, 100], lat=0, lng=0 (straight up +Z)
        lg.extend_from_slice(&[100, 80, 60, 200, 150, 100, 0, 0]);
    }
    bsp.lumps[LUMP_LIGHTGRID] = lg;

    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/remap.shader",
        "textures/orig { { map *white } }\ntextures/replacement { { map *white } }\n",
    );

    let world = RenderWorld::load(&bsp.build(), &mut shaders, 0).expect("load lightgrid world");
    assert_eq!(world.light_grid_size(), [32.0, 32.0, 64.0]);
    assert!(
        world.entity_string().contains("worldspawn"),
        "entity string preserved"
    );

    // Verify shader remapping applied during entity load.
    let orig_handle = world.surfaces()[0].shader_handle();
    let orig_idx = usize::try_from(orig_handle.raw()).expect("valid handle");
    assert_eq!(shaders.resolve(orig_idx).name, "textures/replacement");

    // Verify lightgrid sampling.
    let grid = world.light_grid().expect("lightgrid loaded");
    assert_eq!(grid.bounds(), [3, 3, 3]);
    let sample = world
        .light_for_point([32.0, 32.0, 64.0])
        .expect("light_for_point sample");
    // Default ambient scale is 0.6, directed scale is 1.0.
    assert!(approx_eq(sample.ambient[0], 60.0, 1e-3), "ambient r");
    assert!(approx_eq(sample.directed[0], 200.0, 1e-3), "directed r");
    assert!(approx_eq(sample.light_dir[2], 1.0, 1e-3), "light_dir +Z");
}

fn build_two_room_bsp() -> Vec<u8> {
    let mut bsp = SyntheticBsp::default();
    let sh_front = bsp.push_shader("textures/front", 0, 0);
    let sh_twosided = bsp.push_shader("textures/twosided", 0, 0);

    // Split plane at x = 0 (+X -> child 0 = leaf 0, -X -> child 1 = leaf 1).
    let split_plane = bsp.push_plane([1.0, 0.0, 0.0], 0.0);
    bsp.push_node(split_plane, [-1, -2], [-256, -128, -128], [256, 128, 128]);

    // Surface 0 (in leaf 0): front-facing wall at x = 100 (normal -X)
    let v0 = bsp.push_draw_verts(&[
        make_vert([100.0, -32.0, -32.0], [-1.0, 0.0, 0.0], [255; 4]),
        make_vert([100.0, 32.0, -32.0], [-1.0, 0.0, 0.0], [255; 4]),
        make_vert([100.0, 32.0, 32.0], [-1.0, 0.0, 0.0], [255; 4]),
    ]);
    let i0 = bsp.push_draw_indexes(&[0, 1, 2]);
    for (shader_num, normal) in [
        (sh_front, [-1.0, 0.0, 0.0]),
        (sh_front, [1.0, 0.0, 0.0]),
        (sh_twosided, [1.0, 0.0, 0.0]),
    ] {
        bsp.push_surface(&SurfaceDesc {
            shader_num,
            fog_num: -1,
            surface_type: MST_PLANAR,
            first_vert: v0,
            num_verts: 3,
            first_index: i0,
            num_indexes: 3,
            lightmap_num: LIGHTMAP_NONE,
            lightmap_origin: [0.0; 3],
            lightmap_vecs: [[0.0; 3], [0.0; 3], normal],
            patch_width: 0,
            patch_height: 0,
        });
    }

    // Surface 3 (in leaf 1): wall at x = -100 facing +X
    let v3 = bsp.push_draw_verts(&[
        make_vert([-100.0, -32.0, -32.0], [1.0, 0.0, 0.0], [255; 4]),
        make_vert([-100.0, 32.0, -32.0], [1.0, 0.0, 0.0], [255; 4]),
        make_vert([-100.0, 32.0, 32.0], [1.0, 0.0, 0.0], [255; 4]),
    ]);
    let i3 = bsp.push_draw_indexes(&[0, 1, 2]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh_front,
        fog_num: -1,
        surface_type: MST_PLANAR,
        first_vert: v3,
        num_verts: 3,
        first_index: i3,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]],
        patch_width: 0,
        patch_height: 0,
    });

    // Marksurfaces: leaf 0 has [0, 1, 2]; leaf 1 has [3, 0] (surface 0 shared to test dedup)
    for idx in [0, 1, 2, 3, 0] {
        bsp.push_leaf_surface(idx);
    }
    bsp.push_leaf(0, 0, [0, -128, -128], [256, 128, 128], 0, 3);
    bsp.push_leaf(1, 1, [-256, -128, -128], [0, 128, 128], 3, 2);
    bsp.push_model([-256.0, -128.0, -128.0], [256.0, 128.0, 128.0], 0, 4);

    // PVS: cluster 0 sees only cluster 0 (0b01); cluster 1 sees both 0 and 1 (0b11).
    bsp.set_visibility(2, 1, &[0b01, 0b11]);
    bsp.build()
}

#[test]
fn pvs_areamask_frustum_backface_and_dlight_traversal() {
    let bytes = build_two_room_bsp();
    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/cull.shader",
        "textures/front { { map *white } }\ntextures/twosided { cull none { map *white } }\n",
    );

    let world = RenderWorld::load(&bytes, &mut shaders, 0).expect("load two-room world");

    assert_eq!(world.point_leaf([20.0, 0.0, 0.0]), 0);
    assert_eq!(world.point_leaf([-20.0, 0.0, 0.0]), 1);
    assert!(world.cluster_visible(0, 0), "cluster 0 sees itself");
    assert!(!world.cluster_visible(0, 1), "cluster 0 does not see 1");
    assert!(world.cluster_visible(1, 0), "cluster 1 sees 0");
    assert!(!world.cluster_visible(-1, 0), "negative cluster invisible");
    assert!(!world.in_pvs([20.0, 0.0, 0.0], [-20.0, 0.0, 0.0]));
    assert!(world.in_pvs([-20.0, 0.0, 0.0], [20.0, 0.0, 0.0]));

    // Camera at x=20 looking +X: sees surfaces 0 and 2 (1 is backface-culled, 3 is out of PVS/behind).
    let view_pos_x = make_view(
        [20.0, 0.0, 0.0],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );
    let dlights = [
        DLight {
            origin: [90.0, 0.0, 0.0],
            color: [1.0, 0.0, 0.0],
            radius: 30.0,
            transformed: [0.0; 3],
        },
        DLight {
            origin: [-90.0, 0.0, 0.0],
            color: [0.0, 0.0, 1.0],
            radius: 30.0,
            transformed: [0.0; 3],
        },
    ];
    let vis = world.collect_visible_surfaces(&view_pos_x, &[0; 32], &dlights);
    assert_eq!(
        vis,
        vec![
            VisibleSurface {
                surface_index: 0,
                entity_num: REFENTITYNUM_WORLD,
                dlight_bits: 0b01,
            },
            VisibleSurface {
                surface_index: 2,
                entity_num: REFENTITYNUM_WORLD,
                dlight_bits: 0b01,
            },
        ]
    );

    // Mask out area 0 -> nothing visible from leaf 0.
    let mut mask = [0_u8; 32];
    mask[0] = 0b01;
    assert!(
        world
            .collect_visible_surfaces(&view_pos_x, &mask, &dlights)
            .is_empty(),
        "masked area 0 should yield no surfaces"
    );

    // Camera at x=20 looking -X (away from x=100): leaf 0 starts at x=0 so still touches frustum
    // behind/at camera, so place camera at x=120 looking +X (past the x=100 wall).
    let view_past = make_view(
        [150.0, 0.0, 0.0],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );
    // Surface 0 faces -X (backface culled from x=150), surface 1 faces +X (visible from x=150),
    // surface 2 is two-sided.
    let vis_past = world.collect_visible_surfaces(&view_past, &[0; 32], &[]);
    let ids_past: Vec<usize> = vis_past.iter().map(|v| v.surface_index).collect();
    assert_eq!(ids_past, vec![1, 2]);
}

#[test]
fn collect_brush_model_surfaces_uses_local_dlights() {
    let mut bsp = SyntheticBsp::default();
    let sh = bsp.push_shader("textures/door", 0, 0);

    // Surface 0 (world)
    let v0 = bsp.push_draw_verts(&[
        make_vert([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([10.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([0.0, 10.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
    ]);
    let i0 = bsp.push_draw_indexes(&[0, 1, 2]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh,
        fog_num: -1,
        surface_type: MST_PLANAR,
        first_vert: v0,
        num_verts: 3,
        first_index: i0,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3], [0.0; 3], [0.0, 0.0, 1.0]],
        patch_width: 0,
        patch_height: 0,
    });

    // Submodel *1: surface 1 at x=0..16, surface 2 at x=200..216
    let v1 = bsp.push_draw_verts(&[
        make_vert([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([16.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([0.0, 16.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
    ]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh,
        fog_num: -1,
        surface_type: MST_PLANAR,
        first_vert: v1,
        num_verts: 3,
        first_index: i0,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3], [0.0; 3], [0.0, 0.0, 1.0]],
        patch_width: 0,
        patch_height: 0,
    });

    let v2 = bsp.push_draw_verts(&[
        make_vert([200.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([216.0, 0.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
        make_vert([200.0, 16.0, 0.0], [0.0, 0.0, 1.0], [255; 4]),
    ]);
    bsp.push_surface(&SurfaceDesc {
        shader_num: sh,
        fog_num: -1,
        surface_type: MST_PLANAR,
        first_vert: v2,
        num_verts: 3,
        first_index: i0,
        num_indexes: 3,
        lightmap_num: LIGHTMAP_NONE,
        lightmap_origin: [0.0; 3],
        lightmap_vecs: [[0.0; 3], [0.0; 3], [0.0, 0.0, 1.0]],
        patch_width: 0,
        patch_height: 0,
    });

    bsp.push_model([-512.0; 3], [512.0; 3], 0, 1);
    bsp.push_model([0.0, 0.0, 0.0], [216.0, 16.0, 16.0], 1, 2);

    let mut shaders = ShaderRegistry::new();
    let world = RenderWorld::load(&bsp.build(), &mut shaders, 0).expect("load submodel world");

    let dlights = [
        DLight {
            origin: [0.0; 3],
            color: [1.0, 1.0, 1.0],
            radius: 25.0,
            transformed: [8.0, 8.0, 5.0],
        },
        DLight {
            origin: [0.0; 3],
            color: [1.0, 1.0, 1.0],
            radius: 25.0,
            transformed: [208.0, 8.0, 5.0],
        },
    ];

    let surfs = world.collect_brush_model_surfaces(1, 17, &dlights);
    assert_eq!(
        surfs,
        vec![
            VisibleSurface {
                surface_index: 1,
                entity_num: 17,
                dlight_bits: 0b01,
            },
            VisibleSurface {
                surface_index: 2,
                entity_num: 17,
                dlight_bits: 0b10,
            },
        ]
    );
    assert!(
        world
            .collect_brush_model_surfaces(99, 17, &dlights)
            .is_empty(),
        "out-of-range model_index should return empty"
    );
}

#[test]
fn stitches_adjacent_patches_in_same_lod_group() {
    let mut bsp = SyntheticBsp::default();
    let sh = bsp.push_shader("textures/arch", 0, 0);

    // Patch A: gently curved along X on the y=0 shared edge (bulges in +Z by 6 units -> width 3,
    // one subdivision level above the flat 2-vertex edge of Patch B).
    let mut patch_a = Vec::with_capacity(9);
    for row in 0..3 {
        let y = f32::from(u8::try_from(row).expect("row")) * 64.0;
        for col in 0..3 {
            let x = f32::from(u8::try_from(col).expect("col")) * 64.0;
            let z = if col == 1 { 6.0 } else { 0.0 };
            patch_a.push(make_vert([x, y, z], [0.0, 0.0, 1.0], [255; 4]));
        }
    }

    // Patch B: flat along y <= 0, meeting Patch A at y = 0 with only endpoints (0,0,0) and (128,0,0).
    let mut patch_b = Vec::with_capacity(9);
    for row in 0..3 {
        let y = -128.0 + f32::from(u8::try_from(row).expect("row")) * 64.0;
        for col in 0..3 {
            let x = f32::from(u8::try_from(col).expect("col")) * 64.0;
            patch_b.push(make_vert([x, y, 0.0], [0.0, 0.0, 1.0], [255; 4]));
        }
    }

    let fv_a = bsp.push_draw_verts(&patch_a);
    let fv_b = bsp.push_draw_verts(&patch_b);

    let lod_bounds = [[0.0, -128.0, 0.0], [128.0, 128.0, 40.0], [0.0; 3]];
    for fv in [fv_a, fv_b] {
        bsp.push_surface(&SurfaceDesc {
            shader_num: sh,
            fog_num: -1,
            surface_type: MST_PATCH,
            first_vert: fv,
            num_verts: 9,
            first_index: 0,
            num_indexes: 0,
            lightmap_num: LIGHTMAP_NONE,
            lightmap_origin: [0.0; 3],
            lightmap_vecs: lod_bounds,
            patch_width: 3,
            patch_height: 3,
        });
    }

    let mut shaders = ShaderRegistry::new();
    let world = RenderWorld::load(&bsp.build(), &mut shaders, 0).expect("load stitched patches");

    let (WorldSurface::Grid { mesh: mesh_a, .. }, WorldSurface::Grid { mesh: mesh_b, .. }) =
        (&world.surfaces()[0], &world.surfaces()[1])
    else {
        panic!("expected two Grid surfaces");
    };

    assert!(
        mesh_a.width >= 3 && mesh_b.width >= 3,
        "curved patch A ({}x{}) should stitch vertices into flat patch B ({}x{})",
        mesh_a.width,
        mesh_a.height,
        mesh_b.width,
        mesh_b.height,
    );
}

fn find_spawns(entity_string: &str) -> Vec<([f32; 3], f32)> {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"entities");
    let mut cursor = Some(entity_string.as_bytes());
    let mut spawns = Vec::new();

    while !parser.parse(&mut cursor).is_empty() {
        let mut is_spawn = false;
        let mut origin: Option<[f32; 3]> = None;
        let mut yaw = 0.0_f32;

        loop {
            let key_bytes = parser.parse(&mut cursor);
            if key_bytes.is_empty() || key_bytes.as_slice() == b"}" {
                break;
            }
            let val_bytes = parser.parse(&mut cursor);
            if val_bytes.is_empty() || val_bytes.as_slice() == b"}" {
                break;
            }
            let key = String::from_utf8_lossy(&key_bytes);
            let val = String::from_utf8_lossy(&val_bytes);
            if key.eq_ignore_ascii_case("classname")
                && val.eq_ignore_ascii_case("info_player_deathmatch")
            {
                is_spawn = true;
            } else if key.eq_ignore_ascii_case("origin") {
                let coords: Vec<f32> = val
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if coords.len() == 3 {
                    origin = Some([coords[0], coords[1], coords[2]]);
                }
            } else if key.eq_ignore_ascii_case("angle")
                && let Ok(parsed) = val.parse::<f32>()
            {
                yaw = parsed;
            }
        }

        if is_spawn && let Some(pt) = origin {
            spawns.push((pt, yaw));
        }
    }
    spawns
}

#[test]
fn baseq3_real_maps_load_and_traverse() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 pk3s");
    let map_paths = [
        "maps/q3dm1.bsp",
        "maps/q3dm7.bsp",
        "maps/q3dm17.bsp",
        "maps/q3tourney1.bsp",
    ];

    let mut total_fogs_loaded = 0_usize;
    let mut total_submodels_loaded = 0_usize;

    for map_path in map_paths {
        let bsp_bytes = paks
            .read_file(map_path)
            .expect("read pk3")
            .unwrap_or_else(|| panic!("missing {map_path} in baseq3"));
        let mut shaders = ShaderRegistry::from_pak_set(&paks).expect("load scripts/*.shader");
        let world = RenderWorld::load(&bsp_bytes, &mut shaders, 2)
            .unwrap_or_else(|err| panic!("failed to load {map_path}: {err}"));

        let mut faces = 0_usize;
        let mut grids = 0_usize;
        let mut trisurfs = 0_usize;
        let mut flares = 0_usize;
        for surf in world.surfaces() {
            match surf {
                WorldSurface::Face { verts, indices, .. } => {
                    faces += 1;
                    assert!(
                        !verts.is_empty() && !indices.is_empty(),
                        "{map_path}: face should have verts and indices"
                    );
                }
                WorldSurface::Grid { mesh, .. } => {
                    grids += 1;
                    if !mesh.verts.is_empty() {
                        assert_eq!(
                            mesh.verts.len(),
                            mesh.width * mesh.height,
                            "{map_path}: grid vert count mismatch"
                        );
                    }
                }
                WorldSurface::Triangles { verts, indices, .. } => {
                    trisurfs += 1;
                    assert!(
                        !verts.is_empty() && !indices.is_empty(),
                        "{map_path}: trisurf should have verts and indices"
                    );
                }
                WorldSurface::Flare { .. } => flares += 1,
            }
        }

        assert!(faces > 0, "{map_path}: expected planar faces");
        assert!(grids > 0, "{map_path}: expected Bezier patch grids");
        assert!(
            !world.lightmaps().is_empty(),
            "{map_path}: expected lightmaps"
        );
        for (lm_idx, lm) in world.lightmaps().iter().enumerate() {
            assert_eq!(lm.width, 128, "{map_path} lightmap {lm_idx} width");
            assert_eq!(lm.height, 128, "{map_path} lightmap {lm_idx} height");
            assert_eq!(
                lm.rgba.len(),
                128 * 128 * 4,
                "{map_path} lightmap {lm_idx} byte len"
            );
            assert_eq!(lm.pixel(0, 0).expect("lm pixel")[3], 255);
        }

        // Verify world bounds are valid and non-empty.
        let bounds = world.world_bounds();
        for axis in 0..3 {
            assert!(
                bounds[0][axis] < bounds[1][axis],
                "{map_path}: world bounds axis {axis} inverted"
            );
        }

        // Verify lightgrid is loaded and yields finite lighting at a real spawn origin.
        assert!(
            world.light_grid().is_some(),
            "{map_path}: expected lightgrid"
        );
        let spawns = find_spawns(world.entity_string());
        assert!(
            !spawns.is_empty(),
            "{map_path}: expected player spawn points"
        );
        let (spawn, spawn_yaw) = spawns[0];
        let light = world
            .light_for_point(spawn)
            .unwrap_or_else(|| panic!("{map_path}: light_for_point returned None"));
        for c in light
            .ambient
            .into_iter()
            .chain(light.directed)
            .chain(light.light_dir)
        {
            assert!(c.is_finite(), "{map_path}: non-finite light sample");
        }

        // Verify fogs structure.
        let map_fogs = world.fogs().len().saturating_sub(1);
        total_fogs_loaded += map_fogs;
        for fog in world.fogs().iter().skip(1) {
            assert!(
                fog.tc_scale.is_finite() && fog.tc_scale > 0.0,
                "{map_path}: invalid fog tc_scale"
            );
            for axis in 0..3 {
                assert!(
                    fog.bounds[0][axis] <= fog.bounds[1][axis],
                    "{map_path}: inverted fog bounds on axis {axis}"
                );
            }
        }

        // Verify brush submodels (*1..*N).
        let submodels = world.models().len().saturating_sub(1);
        total_submodels_loaded += submodels;
        for model_idx in 1..world.models().len() {
            let bmodel = &world.models()[model_idx];
            let surfs = world.collect_brush_model_surfaces(model_idx, model_idx + 10, &[]);
            assert!(
                surfs.len() <= bmodel.num_surfaces,
                "{map_path}: submodel *{model_idx} emitted too many surfaces"
            );
            for s in &surfs {
                assert_eq!(s.entity_num, model_idx + 10);
                assert!(
                    s.surface_index >= bmodel.first_surface
                        && s.surface_index < bmodel.first_surface + bmodel.num_surfaces,
                    "{map_path}: submodel surface out of range"
                );
            }
        }

        // Verify PVS at spawn points.
        let spawn_leaf = world.point_leaf(spawn);
        let spawn_cluster = world.leafs()[spawn_leaf].cluster;
        assert!(
            spawn_cluster >= 0,
            "{map_path}: spawn point {spawn:?} landed in solid leaf"
        );
        assert!(
            world.in_pvs(spawn, spawn),
            "{map_path}: spawn must be in its own PVS"
        );
        assert!(
            world.cluster_visible(spawn_cluster, spawn_cluster),
            "{map_path}: cluster must see itself"
        );

        // Verify collect_visible_surfaces from spawn facing spawn_yaw with one nearby and one distant dlight.
        let view_axis = angles_to_axis(&[0.0, spawn_yaw, 0.0]);
        let view = make_view(spawn, view_axis);
        let dlights = [
            DLight {
                origin: spawn,
                color: [1.0, 0.5, 0.2],
                radius: 320.0,
                transformed: [0.0; 3],
            },
            DLight {
                origin: [100_000.0, 100_000.0, 100_000.0],
                color: [0.2, 0.5, 1.0],
                radius: 64.0,
                transformed: [0.0; 3],
            },
        ];
        let visible = world.collect_visible_surfaces(&view, &[0; 32], &dlights);
        assert!(
            !visible.is_empty(),
            "{map_path}: expected visible surfaces from spawn {spawn:?}"
        );
        assert!(
            visible.len() < world.surfaces().len(),
            "{map_path}: frustum/PVS should cull some surfaces ({}/{})",
            visible.len(),
            world.surfaces().len()
        );

        let mut unique = HashSet::with_capacity(visible.len());
        let mut lit_near = 0_usize;
        for entry in &visible {
            assert_eq!(entry.entity_num, REFENTITYNUM_WORLD);
            assert!(
                entry.surface_index < world.surfaces().len(),
                "{map_path}: visible surface index out of bounds"
            );
            assert!(
                unique.insert(entry.surface_index),
                "{map_path}: duplicate surface_index {}",
                entry.surface_index
            );
            if (entry.dlight_bits & 0b01) != 0 {
                lit_near += 1;
            }
            assert_eq!(
                entry.dlight_bits & 0b10,
                0,
                "{map_path}: distant dlight should not illuminate world surfaces"
            );
        }
        assert!(
            lit_near > 0,
            "{map_path}: nearby dlight at spawn should illuminate at least one surface"
        );

        // Masking all areas hides all world surfaces.
        let masked_visible = world.collect_visible_surfaces(&view, &[0xff; 32], &[]);
        assert!(
            masked_visible.is_empty(),
            "{map_path}: full areamask should hide all world surfaces"
        );

        eprintln!(
            "{map_path}: surfs={} (faces={faces}, grids={grids}, tris={trisurfs}, flares={flares}), \
             models={}, lightmaps={}, fogs={map_fogs}, clusters={}, vis_from_spawn={} (dlight_lit={lit_near})",
            world.surfaces().len(),
            world.models().len(),
            world.lightmaps().len(),
            world.num_clusters(),
            visible.len(),
        );
    }

    assert!(
        total_fogs_loaded > 0,
        "expected at least one fog volume across q3dm1/q3dm7/q3dm17/q3tourney1"
    );
    assert!(
        total_submodels_loaded > 0,
        "expected inline brush submodels across q3dm1/q3dm7/q3dm17/q3tourney1"
    );
}

#[test]
fn baseq3_pvs_and_leaf_lookup_match_clipmap() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 pk3s");
    let bsp_bytes = paks
        .read_file("maps/q3dm1.bsp")
        .expect("read pk3")
        .expect("maps/q3dm1.bsp");

    let clip = ClipMap::load(&bsp_bytes).expect("ClipMap::load q3dm1");
    let mut shaders = ShaderRegistry::from_pak_set(&paks).expect("load shaders");
    let world = RenderWorld::load(&bsp_bytes, &mut shaders, 2).expect("RenderWorld::load q3dm1");

    assert_eq!(world.planes().len(), clip.planes.len());
    assert_eq!(world.nodes().len(), clip.nodes.len());
    assert_eq!(world.leafs().len(), clip.leafs.len());
    assert_eq!(
        world.num_clusters(),
        usize::try_from(clip.num_clusters).expect("non-negative clusters")
    );
    assert_eq!(
        world.cluster_bytes(),
        usize::try_from(clip.cluster_bytes).expect("non-negative cluster_bytes")
    );

    // Verify full cluster PVS matrix matches ClipMap bit-for-bit (sampled across every 17th cluster).
    let num_clusters = world.num_clusters();
    let mut culled_pairs = 0_usize;
    for c1 in (0..num_clusters).step_by(17) {
        let c1_i32 = i32::try_from(c1).expect("c1 fits i32");
        let clip_row = clip.cluster_pvs(c1).expect("clip cluster_pvs");
        for c2 in (0..num_clusters).step_by(17) {
            let c2_i32 = i32::try_from(c2).expect("c2 fits i32");
            let clip_vis = clip_row
                .get(c2 >> 3)
                .is_some_and(|&byte| (byte & (1_u8 << (c2 & 7))) != 0);
            let world_vis = world.cluster_visible(c1_i32, c2_i32);
            assert_eq!(world_vis, clip_vis, "PVS bit mismatch for ({c1}, {c2})");
            if !world_vis {
                culled_pairs += 1;
            }
        }
    }

    // Verify `point_leaf` and `in_pvs` match ClipMap at interior points nudged off exact axial
    // splitting planes (since `R_PointInLeaf` uses `d > 0` while `CM_PointLeafnum_r` uses `d < 0`
    // for points with `d == 0.0`).
    let spawns: Vec<[f32; 3]> = find_spawns(world.entity_string())
        .into_iter()
        .map(|(p, _)| [p[0] + 0.125, p[1] + 0.125, p[2] + 0.125])
        .collect();
    assert!(spawns.len() >= 2, "q3dm1 should have multiple spawns");

    for &p1 in &spawns {
        let r_leaf = world.point_leaf(p1);
        let c_leaf = clip.point_leaf(p1, 0).expect("clip point_leaf");
        assert_eq!(r_leaf, c_leaf, "point_leaf mismatch at {p1:?}");

        let c1 = clip.leaf_cluster(c_leaf).expect("clip leaf_cluster");
        assert_eq!(world.leafs()[r_leaf].cluster, c1);

        for &p2 in &spawns {
            let c_leaf2 = clip.point_leaf(p2, 0).expect("clip point_leaf 2");
            let c2 = clip.leaf_cluster(c_leaf2).expect("clip leaf_cluster 2");
            let c_vis = if let (Ok(u1), Ok(u2)) = (usize::try_from(c1), usize::try_from(c2)) {
                clip.cluster_pvs(u1).is_some_and(|row| {
                    row.get(u2 >> 3)
                        .is_some_and(|&byte| (byte & (1_u8 << (u2 & 7))) != 0)
                })
            } else {
                false
            };
            assert_eq!(
                world.in_pvs(p1, p2),
                c_vis,
                "in_pvs mismatch between {p1:?} and {p2:?}"
            );
        }
    }

    assert!(
        culled_pairs > 0,
        "expected q3dm1 PVS to cull at least one cluster pair"
    );
}
