//! Unit and real-BSP integration tests for `ioq3_renderer::bsp_vis`
//! (`code/renderergl1/tr_world.c`, `code/renderergl1/tr_light.c`).

use std::collections::HashSet;
use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{
    angles_to_axis, dot_product, vector_add, vector_length, vector_normalize2, vector_scale,
    vector_subtract,
};
use ioq3_qcommon::q_shared::Parser;
use ioq3_renderer::bsp_vis::{
    Frustum, VisCullMode, VisQuery, VisibleWorldResult, collect_visible_world, cull_brush_model,
    light_for_point, setup_entity_lighting, transform_dlights,
};
use ioq3_renderer::curve::DrawVert;
use ioq3_renderer::frustum::{CullResult, Orientationr, ViewParms, setup_frustum};
use ioq3_renderer::light::{DEFAULT_AMBIENT_SCALE, DEFAULT_DIRECTED_SCALE, DLight};
use ioq3_renderer::shader::{LIGHTMAP_NONE, ShaderRegistry};
use ioq3_renderer::world::{BSP_IDENT, BSP_VERSION, RenderWorld};

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFSURFACES: usize = 5;
const LUMP_MODELS: usize = 7;
const LUMP_DRAWVERTS: usize = 10;
const LUMP_DRAWINDEXES: usize = 11;
const LUMP_SURFACES: usize = 13;
const LUMP_LIGHTGRID: usize = 15;
const LUMP_VISIBILITY: usize = 16;

const MST_PLANAR: i32 = 1;
const MST_PATCH: i32 = 2;
const MST_TRIANGLE_SOUP: i32 = 3;
const MST_FLARE: i32 = 4;

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn vector_ma_local(origin: [f32; 3], scale: f32, dir: [f32; 3]) -> [f32; 3] {
    [
        origin[0] + dir[0] * scale,
        origin[1] + dir[1] * scale,
        origin[2] + dir[2] * scale,
    ]
}

#[derive(Default)]
struct SyntheticBsp {
    lumps: [Vec<u8>; 17],
}

#[derive(Default)]
struct SurfaceSpec {
    shader_num: i32,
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

    fn push_draw_verts(&mut self, verts: &[DrawVert]) -> i32 {
        let first = i32::try_from(self.lumps[LUMP_DRAWVERTS].len() / 44).unwrap_or(0);
        for vert in verts {
            for c in vert.xyz {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in vert.st {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in vert.lightmap {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            for c in vert.normal {
                self.lumps[LUMP_DRAWVERTS].extend_from_slice(&c.to_le_bytes());
            }
            self.lumps[LUMP_DRAWVERTS].extend_from_slice(&vert.color);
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

    fn push_surface(&mut self, spec: &SurfaceSpec) -> i32 {
        let idx = i32::try_from(self.lumps[LUMP_SURFACES].len() / 104).unwrap_or(0);
        let out = &mut self.lumps[LUMP_SURFACES];
        out.extend_from_slice(&spec.shader_num.to_le_bytes());
        out.extend_from_slice(&(-1_i32).to_le_bytes());
        out.extend_from_slice(&spec.surface_type.to_le_bytes());
        out.extend_from_slice(&spec.first_vert.to_le_bytes());
        out.extend_from_slice(&spec.num_verts.to_le_bytes());
        out.extend_from_slice(&spec.first_index.to_le_bytes());
        out.extend_from_slice(&spec.num_indexes.to_le_bytes());
        out.extend_from_slice(&spec.lightmap_num.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes());
        for c in spec.lightmap_origin {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for vec in spec.lightmap_vecs {
            for c in vec {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&spec.patch_width.to_le_bytes());
        out.extend_from_slice(&spec.patch_height.to_le_bytes());
        idx
    }

    fn push_quad_face(&mut self, shader_num: i32, corners: [[f32; 3]; 4], normal: [f32; 3]) -> i32 {
        let verts: Vec<DrawVert> = corners
            .into_iter()
            .map(|xyz| DrawVert {
                xyz,
                st: [0.0, 0.0],
                lightmap: [0.0, 0.0],
                normal,
                color: [255; 4],
            })
            .collect();
        let first_vert = self.push_draw_verts(&verts);
        let first_index = self.push_draw_indexes(&[0, 1, 2, 0, 2, 3]);
        self.push_surface(&SurfaceSpec {
            shader_num,
            surface_type: MST_PLANAR,
            first_vert,
            num_verts: 4,
            first_index,
            num_indexes: 6,
            lightmap_num: LIGHTMAP_NONE,
            lightmap_vecs: [[0.0; 3], [0.0; 3], normal],
            ..SurfaceSpec::default()
        })
    }

    fn push_triangle_soup(&mut self, shader_num: i32, corners: [[f32; 3]; 3]) -> i32 {
        let verts: Vec<DrawVert> = corners
            .into_iter()
            .map(|xyz| DrawVert {
                xyz,
                st: [0.0, 0.0],
                lightmap: [0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                color: [255; 4],
            })
            .collect();
        let first_vert = self.push_draw_verts(&verts);
        let first_index = self.push_draw_indexes(&[0, 1, 2]);
        self.push_surface(&SurfaceSpec {
            shader_num,
            surface_type: MST_TRIANGLE_SOUP,
            first_vert,
            num_verts: 3,
            first_index,
            num_indexes: 3,
            lightmap_num: LIGHTMAP_NONE,
            ..SurfaceSpec::default()
        })
    }

    fn push_flat_patch(&mut self, shader_num: i32, origin: [f32; 3], size: f32) -> i32 {
        let mut verts = Vec::with_capacity(9);
        for row in 0..3_u8 {
            for col in 0..3_u8 {
                let fx = f32::from(col) * 0.5 * size;
                let fy = f32::from(row) * 0.5 * size;
                verts.push(DrawVert {
                    xyz: [origin[0] + fx, origin[1] + fy, origin[2]],
                    st: [0.0, 0.0],
                    lightmap: [0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    color: [255; 4],
                });
            }
        }
        let first_vert = self.push_draw_verts(&verts);
        self.push_surface(&SurfaceSpec {
            shader_num,
            surface_type: MST_PATCH,
            first_vert,
            num_verts: 9,
            first_index: 0,
            num_indexes: 0,
            lightmap_num: LIGHTMAP_NONE,
            patch_width: 3,
            patch_height: 3,
            ..SurfaceSpec::default()
        })
    }

    fn push_flare(&mut self, shader_num: i32, origin: [f32; 3]) -> i32 {
        self.push_surface(&SurfaceSpec {
            shader_num,
            surface_type: MST_FLARE,
            lightmap_num: LIGHTMAP_NONE,
            lightmap_origin: origin,
            lightmap_vecs: [[1.0, 1.0, 1.0], [0.0; 3], [0.0, 0.0, 1.0]],
            ..SurfaceSpec::default()
        })
    }

    fn set_lightgrid(&mut self, cells: &[[u8; 8]]) {
        self.lumps[LUMP_LIGHTGRID].clear();
        for cell in cells {
            self.lumps[LUMP_LIGHTGRID].extend_from_slice(cell);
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

fn load_synthetic(bsp: &SyntheticBsp) -> RenderWorld {
    let bytes = bsp.build();
    let mut shaders = ShaderRegistry::new();
    match RenderWorld::load(&bytes, &mut shaders, 0) {
        Ok(world) => world,
        Err(err) => panic!("failed to load synthetic BSP: {err}"),
    }
}

fn build_four_room_world() -> RenderWorld {
    // 5 leaves, 4 internal nodes:
    //   leaf 0 (Room 0, cluster 0, area 0): 0 < x <= 110, y > 0
    //   leaf 1 (Room 1, cluster 1, area 0): x > 110 (in frustum, NOT in cluster 0 PVS)
    //   leaf 2 (Room 2, cluster 2, area 1): 0 < x <= 110, y <= 0 (in PVS, area 1)
    //   leaf 3 (Room 3, cluster 3, area 0): -250 < x <= 0 (in PVS, behind camera)
    //   leaf 4 (solid outside, cluster -1): x <= -250
    let mut bsp = SyntheticBsp::default();
    bsp.set_entities("{ \"classname\" \"worldspawn\" }\n");
    let shader = bsp.push_shader("textures/test/wall", 0, 0);

    let p0 = bsp.push_plane([1.0, 0.0, 0.0], 0.0);
    let p1 = bsp.push_plane([1.0, 0.0, 0.0], 110.0);
    let p2 = bsp.push_plane([0.0, 1.0, 0.0], 0.0);
    let p3 = bsp.push_plane([1.0, 0.0, 0.0], -250.0);

    let s0_room0_face = bsp.push_quad_face(
        shader,
        [
            [60.0, 20.0, -20.0],
            [60.0, 60.0, -20.0],
            [60.0, 60.0, 20.0],
            [60.0, 20.0, 20.0],
        ],
        [-1.0, 0.0, 0.0],
    );
    let s1_room1_tris = bsp.push_triangle_soup(
        shader,
        [
            [150.0, -10.0, -10.0],
            [150.0, 10.0, -10.0],
            [150.0, 0.0, 20.0],
        ],
    );
    let s2_room2_grid = bsp.push_flat_patch(shader, [50.0, -60.0, 0.0], 30.0);
    let s3_room3_face = bsp.push_quad_face(
        shader,
        [
            [-150.0, -20.0, -20.0],
            [-150.0, 20.0, -20.0],
            [-150.0, 20.0, 20.0],
            [-150.0, -20.0, 20.0],
        ],
        [1.0, 0.0, 0.0],
    );
    let s4_shared_face = bsp.push_quad_face(
        shader,
        [
            [80.0, -40.0, -15.0],
            [80.0, 40.0, -15.0],
            [80.0, 40.0, 15.0],
            [80.0, -40.0, 15.0],
        ],
        [-1.0, 0.0, 0.0],
    );
    let s5_room0_flare = bsp.push_flare(shader, [50.0, 30.0, 0.0]);

    bsp.push_leaf_surface(s0_room0_face);
    bsp.push_leaf_surface(s4_shared_face);
    bsp.push_leaf_surface(s5_room0_flare);
    bsp.push_leaf_surface(s1_room1_tris);
    bsp.push_leaf_surface(s2_room2_grid);
    bsp.push_leaf_surface(s4_shared_face);
    bsp.push_leaf_surface(s3_room3_face);

    bsp.push_leaf(0, 0, [0, 0, -50], [110, 100, 50], 0, 3);
    bsp.push_leaf(1, 0, [110, -50, -50], [220, 50, 50], 3, 1);
    bsp.push_leaf(2, 1, [0, -100, -50], [110, 0, 50], 4, 2);
    bsp.push_leaf(3, 0, [-250, -50, -50], [0, 50, 50], 6, 1);
    bsp.push_leaf(-1, -1, [-400, -50, -50], [-250, 50, 50], 0, 0);

    bsp.push_node(p0, [1, 3], [-400, -100, -50], [220, 100, 50]);
    bsp.push_node(p1, [-2, 2], [0, -100, -50], [220, 100, 50]);
    bsp.push_node(p2, [-1, -3], [0, -100, -50], [110, 100, 50]);
    bsp.push_node(p3, [-4, -5], [-400, -50, -50], [0, 50, 50]);

    bsp.push_model([-400.0, -100.0, -50.0], [220.0, 100.0, 50.0], 0, 6);
    bsp.set_visibility(4, 1, &[0b1101, 0b0010, 0b0101, 0b1001]);

    load_synthetic(&bsp)
}

fn build_synthetic_lightgrid_world() -> RenderWorld {
    // 2x2x2 LightGrid with world bounds [0..64]^3 and gridsize "64 64 64".
    // Cell (0,0,0) is an empty wall cell `[0; 8]`; the other 7 cells share the same lit values
    // with `(lng=0, lat=0)` decoding to world `+Z`.
    let mut bsp = SyntheticBsp::default();
    bsp.set_entities("{ \"classname\" \"worldspawn\" \"gridsize\" \"64 64 64\" }\n");
    let shader = bsp.push_shader("textures/test/floor", 0, 0);
    let _s0 = bsp.push_quad_face(
        shader,
        [
            [0.0, 0.0, 0.0],
            [64.0, 0.0, 0.0],
            [64.0, 64.0, 0.0],
            [0.0, 64.0, 0.0],
        ],
        [0.0, 0.0, 1.0],
    );
    bsp.push_leaf_surface(0);
    bsp.push_leaf(0, 0, [0, 0, 0], [64, 64, 64], 0, 1);
    bsp.push_model([0.0, 0.0, 0.0], [64.0, 64.0, 64.0], 0, 1);

    let lit_cell = [100_u8, 80, 60, 120, 100, 80, 0, 0];
    let wall_cell = [0_u8; 8];
    bsp.set_lightgrid(&[
        wall_cell, lit_cell, lit_cell, lit_cell, lit_cell, lit_cell, lit_cell, lit_cell,
    ]);
    load_synthetic(&bsp)
}

fn dlight_bits_for(res: &VisibleWorldResult, surf: usize) -> u32 {
    let Some(pos) = res.visible_surfaces.iter().position(|&idx| idx == surf) else {
        panic!("expected surface {surf} to be present in visible_surfaces");
    };
    res.surface_dlight_bits[pos]
}

fn find_deathmatch_spawns(entity_string: &str) -> Vec<([f32; 3], f32)> {
    let mut parser = Parser::new();
    let mut cursor = Some(entity_string.as_bytes());
    let mut spawns = Vec::new();

    loop {
        let open = parser.parse(&mut cursor);
        if open.is_empty() {
            break;
        }
        if open.as_slice() != b"{" {
            continue;
        }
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
                    .filter_map(|part| part.parse::<f32>().ok())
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

        if is_spawn && let Some(point) = origin {
            spawns.push((point, yaw));
        }
    }

    spawns
}

fn open_baseq3_paks() -> Option<PakSet> {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.is_dir() {
        return None;
    }
    match PakSet::open(basedir) {
        Ok(paks) => Some(paks),
        Err(err) => panic!("failed to open baseq3 pk3s at {Q3A_BASEQ3_DIR}: {err}"),
    }
}

fn load_real_map(paks: &PakSet, map_path: &str) -> RenderWorld {
    let bsp_bytes = match paks.read_file(map_path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => panic!("missing {map_path} in baseq3 pk3s"),
        Err(err) => panic!("failed to read {map_path}: {err}"),
    };
    let mut shaders = match ShaderRegistry::from_pak_set(paks) {
        Ok(reg) => reg,
        Err(err) => panic!("failed to load shaders from pk3s: {err}"),
    };
    match RenderWorld::load(&bsp_bytes, &mut shaders, 2) {
        Ok(world) => world,
        Err(err) => panic!("failed to load {map_path}: {err}"),
    }
}

fn verify_real_map_world_vis(world: &RenderWorld, map_path: &str) {
    let spawns = find_deathmatch_spawns(world.entity_string());
    assert!(
        !spawns.is_empty(),
        "{map_path}: expected info_player_deathmatch spawns"
    );

    let mut strict_pvs_reduction = false;
    let mut strict_frustum_reduction = false;

    for &(spawn, yaw) in spawns.iter().take(6) {
        let axis = angles_to_axis(&[0.0, yaw, 0.0]);
        let frustum = Frustum::from_camera(spawn, axis, 90.0, 73.74);
        let dlights = [
            DLight {
                origin: vector_ma_local(spawn, 48.0, axis[0]),
                color: [1.0, 0.7, 0.3],
                radius: 260.0,
                transformed: [0.0; 3],
            },
            DLight {
                origin: [100_000.0, 100_000.0, 100_000.0],
                color: [0.2, 0.4, 1.0],
                radius: 64.0,
                transformed: [0.0; 3],
            },
        ];

        let pvs = collect_visible_world(
            world,
            spawn,
            &frustum,
            None,
            &dlights,
            VisCullMode::UsePvsAndFrustum,
        );
        let frustum_only = collect_visible_world(
            world,
            spawn,
            &frustum,
            None,
            &dlights,
            VisCullMode::FrustumOnly,
        );
        let nocull =
            collect_visible_world(world, spawn, &frustum, None, &dlights, VisCullMode::NoCull);

        assert!(
            pvs.view_leaf < world.leafs().len() && pvs.view_cluster >= 0,
            "{map_path}: spawn {spawn:?} must resolve to a non-solid leaf"
        );
        assert!(
            !pvs.visible_surfaces.is_empty(),
            "{map_path}: expected visible surfaces at spawn {spawn:?}"
        );
        assert_eq!(
            pvs.visible_surfaces.len(),
            pvs.surface_dlight_bits.len(),
            "{map_path}: surface_dlight_bits length must match visible_surfaces"
        );
        assert_eq!(
            nocull.nodes_culled, 0,
            "{map_path}: NoCull must cull 0 nodes"
        );
        assert!(
            pvs.visible_surfaces.len() <= frustum_only.visible_surfaces.len()
                && frustum_only.visible_surfaces.len() <= nocull.visible_surfaces.len(),
            "{map_path}: expected PVS <= FrustumOnly <= NoCull, got {} <= {} <= {}",
            pvs.visible_surfaces.len(),
            frustum_only.visible_surfaces.len(),
            nocull.visible_surfaces.len()
        );
        strict_pvs_reduction |= pvs.visible_surfaces.len() < frustum_only.visible_surfaces.len();
        strict_frustum_reduction |=
            frustum_only.visible_surfaces.len() < nocull.visible_surfaces.len();

        verify_real_map_dlight_bits(world, map_path, &pvs);
    }

    assert!(
        strict_pvs_reduction && strict_frustum_reduction,
        "{map_path}: expected strict PVS and frustum culling reduction across spawns"
    );

    let (first_spawn, first_yaw) = spawns[0];
    let first_frustum = Frustum::from_camera(
        first_spawn,
        angles_to_axis(&[0.0, first_yaw, 0.0]),
        90.0,
        73.74,
    );
    let masked = collect_visible_world(
        world,
        first_spawn,
        &first_frustum,
        Some(&[0xff; 32]),
        &[],
        VisCullMode::UsePvsAndFrustum,
    );
    assert!(
        masked.visible_surfaces.is_empty() && masked.visible_leaves.is_empty(),
        "{map_path}: full areamask must hide all leaves and surfaces"
    );
}

fn verify_real_map_dlight_bits(world: &RenderWorld, map_path: &str, result: &VisibleWorldResult) {
    let mut seen = HashSet::with_capacity(result.visible_surfaces.len());
    let mut near_lit = 0_usize;
    let mut unlit = 0_usize;
    for (&surf_idx, &bits) in result
        .visible_surfaces
        .iter()
        .zip(result.surface_dlight_bits.iter())
    {
        assert!(
            surf_idx < world.surfaces().len(),
            "{map_path}: visible surface index out of bounds"
        );
        assert!(
            seen.insert(surf_idx),
            "{map_path}: duplicate surface index {surf_idx}"
        );
        assert_eq!(
            bits & 0b10,
            0,
            "{map_path}: distant dlight 1 must not mark world surfaces"
        );
        if (bits & 0b01) != 0 {
            near_lit += 1;
        } else {
            unlit += 1;
        }
    }
    assert!(
        near_lit > 0 && unlit > 0,
        "{map_path}: room dlight must mark nearby surfaces ({near_lit}) while leaving far surfaces unlit ({unlit})"
    );
}

fn verify_real_map_brush_models(world: &RenderWorld, map_path: &str) {
    assert!(
        world.models().len() > 1,
        "{map_path}: expected inline brush submodels (*1..*N)"
    );
    let unit_frustum = Frustum::from_camera([0.0; 3], IDENTITY_AXIS, 90.0, 90.0);
    assert!(
        cull_brush_model(
            world,
            world.models().len(),
            [0.0; 3],
            IDENTITY_AXIS,
            &unit_frustum,
            &[],
        )
        .is_none(),
        "{map_path}: out-of-range model_index must return None"
    );

    for model_idx in 1..world.models().len() {
        let bmodel = world.models()[model_idx];
        let center = vector_scale(&vector_add(&bmodel.bounds[0], &bmodel.bounds[1]), 0.5);
        let half = vector_scale(&vector_subtract(&bmodel.bounds[1], &bmodel.bounds[0]), 0.5);
        let radius = vector_length(&half).max(16.0);
        let cam_pos = [center[0] - radius * 3.0 - 64.0, center[1], center[2]];

        let dlights = [
            DLight {
                origin: center,
                color: [1.0, 0.8, 0.4],
                radius: radius + 32.0,
                transformed: [0.0; 3],
            },
            DLight {
                origin: [center[0] + 100_000.0, center[1], center[2]],
                color: [0.1, 0.2, 1.0],
                radius: 32.0,
                transformed: [0.0; 3],
            },
        ];

        let frustum_front = Frustum::from_camera(cam_pos, IDENTITY_AXIS, 90.0, 90.0);
        let Some(vis) = cull_brush_model(
            world,
            model_idx,
            [0.0; 3],
            IDENTITY_AXIS,
            &frustum_front,
            &dlights,
        ) else {
            panic!("{map_path}: submodel *{model_idx} must return Some");
        };
        assert!(
            vis.visible && vis.model_index == model_idx,
            "{map_path}: submodel *{model_idx} must be visible when camera faces its center"
        );
        assert_eq!(
            vis.dlight_bits, 0b01,
            "{map_path}: submodel *{model_idx} must mark near dlight 0 only"
        );
        for &surf_idx in &vis.surface_indices {
            assert!(
                surf_idx >= bmodel.first_surface
                    && surf_idx < bmodel.first_surface + bmodel.num_surfaces,
                "{map_path}: submodel *{model_idx} surface {surf_idx} out of range"
            );
        }

        let away_axis = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
        let frustum_away = Frustum::from_camera(cam_pos, away_axis, 90.0, 90.0);
        let Some(culled) = cull_brush_model(
            world,
            model_idx,
            [0.0; 3],
            IDENTITY_AXIS,
            &frustum_away,
            &dlights,
        ) else {
            panic!("{map_path}: culled submodel *{model_idx} must return Some");
        };
        assert!(
            !culled.visible && culled.surface_indices.is_empty() && culled.dlight_bits == 0,
            "{map_path}: submodel *{model_idx} behind camera must be culled cleanly"
        );
    }
}

fn verify_spawn_lighting(world: &RenderWorld, spawn: [f32; 3], rotated_axis: [[f32; 3]; 3]) {
    let Some(point_light) = light_for_point(world, spawn, &[]) else {
        panic!("light_for_point returned None at spawn {spawn:?}");
    };
    let ent_light = setup_entity_lighting(
        world,
        spawn,
        IDENTITY_AXIS,
        &[],
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );
    let rot_light = setup_entity_lighting(
        world,
        spawn,
        rotated_axis,
        &[],
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );

    assert_eq!(
        point_light.lighting_origin, spawn,
        "light_for_point must record sample origin"
    );
    assert_eq!(
        ent_light.lighting_origin, spawn,
        "setup_entity_lighting must record entity origin"
    );
    assert!(
        vector_length(&point_light.ambient_light) > 0.0
            && vector_length(&point_light.directed_light) > 0.0,
        "spawn {spawn:?} must yield non-zero ambient and directed LightGrid values"
    );
    assert!(
        approx_eq(vector_length(&point_light.light_dir), 1.0, 1e-4)
            && approx_eq(vector_length(&ent_light.light_dir), 1.0, 1e-4)
            && approx_eq(vector_length(&rot_light.light_dir), 1.0, 1e-4),
        "light_dir must be unit length at spawn {spawn:?}"
    );
    for axis_idx in 0..3 {
        let expected = dot_product(&ent_light.light_dir, &rotated_axis[axis_idx]);
        assert!(
            approx_eq(rot_light.light_dir[axis_idx], expected, 1e-4),
            "rotated light_dir[{axis_idx}] mismatch at spawn {spawn:?}"
        );
    }
    for ch in 0..3 {
        let expected_amb = (point_light.ambient_light[ch] + 32.0).min(255.0);
        assert!(
            approx_eq(ent_light.ambient_light[ch], expected_amb, 1e-4),
            "ambient channel {ch} must match LightGrid + 32 minlight add"
        );
        assert!(
            approx_eq(
                ent_light.directed_light[ch],
                point_light.directed_light[ch],
                1e-4
            ),
            "directed channel {ch} without dlights must match light_for_point"
        );
    }

    let dlight_offset = [64.0, 32.0, 16.0];
    let (_, to_dlight) = vector_normalize2(&dlight_offset);
    let bright_dlight = [DLight {
        origin: vector_add(&spawn, &dlight_offset),
        color: [1.0, 0.9, 0.7],
        radius: 320.0,
        transformed: [0.0; 3],
    }];

    let ent_lit = setup_entity_lighting(
        world,
        spawn,
        IDENTITY_AXIS,
        &bright_dlight,
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );
    let Some(point_lit) = light_for_point(world, spawn, &bright_dlight) else {
        panic!("light_for_point with dlight returned None at spawn {spawn:?}");
    };
    assert!(
        vector_length(&ent_lit.directed_light) > vector_length(&ent_light.directed_light)
            && vector_length(&point_lit.directed_light)
                > vector_length(&point_light.directed_light),
        "bright nearby dlight must strictly brighten directed_light at spawn {spawn:?}"
    );
    assert!(
        approx_eq(vector_length(&ent_lit.light_dir), 1.0, 1e-4)
            && approx_eq(vector_length(&point_lit.light_dir), 1.0, 1e-4),
        "light_dir with dlight must remain unit length"
    );
    assert!(
        dot_product(&ent_lit.light_dir, &to_dlight)
            >= dot_product(&ent_light.light_dir, &to_dlight) - 1e-5,
        "nearby dlight must bias light_dir toward the dlight"
    );
}

#[test]
fn transform_dlights_translation_and_rotation() {
    assert!(
        transform_dlights(&[], [10.0, 20.0, 30.0], IDENTITY_AXIS).is_empty(),
        "empty dlight slice must produce an empty output vector"
    );

    let dlights = [
        DLight {
            origin: [110.0, 20.0, 30.0],
            color: [1.0, 0.5, 0.25],
            radius: 200.0,
            transformed: [0.0; 3],
        },
        DLight {
            origin: [10.0, 70.0, -20.0],
            color: [0.2, 0.4, 1.0],
            radius: 150.0,
            transformed: [0.0; 3],
        },
    ];

    let translated = transform_dlights(&dlights, [10.0, 20.0, 30.0], IDENTITY_AXIS);
    assert_eq!(translated.len(), 2, "must transform every dlight");
    assert_eq!(
        translated[0],
        [100.0, 0.0, 0.0],
        "first dlight translation mismatch"
    );
    assert_eq!(
        translated[1],
        [0.0, 50.0, -50.0],
        "second dlight translation mismatch"
    );

    let yaw_90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let rotated = transform_dlights(&dlights, [10.0, 20.0, 30.0], yaw_90);
    assert!(
        approx_eq(rotated[0][0], 0.0, 1e-5)
            && approx_eq(rotated[0][1], -100.0, 1e-5)
            && approx_eq(rotated[0][2], 0.0, 1e-5),
        "world +X delta must map to local -Y under +90 yaw: got {:?}",
        rotated[0]
    );
    assert!(
        approx_eq(rotated[1][0], 50.0, 1e-5)
            && approx_eq(rotated[1][1], 0.0, 1e-5)
            && approx_eq(rotated[1][2], -50.0, 1e-5),
        "world +Y/-Z delta must map to local +X/-Z under +90 yaw: got {:?}",
        rotated[1]
    );

    let tilted_axis = angles_to_axis(&[25.0, 137.0, -15.0]);
    let origin = [-42.0, 18.0, 7.0];
    let tilted = transform_dlights(&dlights, origin, tilted_axis);
    for (dl, local) in dlights.iter().zip(tilted.iter()) {
        let world_dist = vector_length(&vector_subtract(&dl.origin, &origin));
        let local_dist = vector_length(local);
        assert!(
            approx_eq(world_dist, local_dist, 1e-3),
            "orthonormal rotation must preserve distance: world={world_dist}, local={local_dist}"
        );
    }
}

#[test]
fn frustum_culling_aabb_mask_sphere_and_oriented_box() {
    let origin = [0.0, 0.0, 0.0];
    let frustum = Frustum::from_camera(origin, IDENTITY_AXIS, 90.0, 90.0);

    let mut view = ViewParms {
        or: Orientationr {
            origin,
            axis: IDENTITY_AXIS,
            view_origin: origin,
            model_matrix: [0.0; 16],
        },
        fov_x: 90.0,
        fov_y: 90.0,
        ..ViewParms::default()
    };
    setup_frustum(&mut view);
    assert_eq!(
        frustum,
        Frustum::from(&view),
        "Frustum::from_camera must match ViewParms::frustum"
    );
    assert_eq!(
        frustum,
        Frustum::from(view.frustum),
        "Frustum::from(planes) must preserve planes"
    );

    let (res_in, mask_in) = frustum.cull_aabb_with_mask([80.0, -5.0, -5.0], [100.0, 5.0, 5.0], 15);
    assert_eq!(res_in, CullResult::In, "centered front box must be In");
    assert_eq!(mask_in, 0, "all 4 plane bits must clear when box is In");

    // Plane 0 (`x + y >= 0`) is the right frustum plane (`-Y` boundary); plane 1 (`x - y >= 0`)
    // is the left frustum plane (`+Y` boundary).
    let (res_right, mask_right) =
        frustum.cull_aabb_with_mask([50.0, -70.0, -5.0], [60.0, -30.0, 5.0], 15);
    assert_eq!(
        res_right,
        CullResult::Clip,
        "box straddling right plane must be Clip"
    );
    assert_eq!(
        mask_right, 0b0001,
        "only plane 0 (right boundary) should remain set"
    );

    let (res_left, mask_left) =
        frustum.cull_aabb_with_mask([50.0, 30.0, -5.0], [60.0, 70.0, 5.0], 15);
    assert_eq!(
        res_left,
        CullResult::Clip,
        "box straddling left plane must be Clip"
    );
    assert_eq!(
        mask_left, 0b0010,
        "only plane 1 (left boundary) should remain set"
    );

    assert_eq!(
        frustum.cull_aabb([-60.0, -5.0, -5.0], [-40.0, 5.0, 5.0]),
        CullResult::Out,
        "box behind camera must be rejected"
    );
    assert_eq!(
        frustum.cull_aabb([20.0, -5.0, 50.0], [30.0, 5.0, 60.0]),
        CullResult::Out,
        "box above top frustum plane must be rejected"
    );
    assert_eq!(
        frustum.cull_sphere([100.0, 0.0, 0.0], 20.0),
        CullResult::In,
        "small centered sphere must be In"
    );
    assert_eq!(
        frustum.cull_sphere([100.0, 0.0, 0.0], 80.0),
        CullResult::Clip,
        "large centered sphere straddling side planes must be Clip"
    );
    assert_eq!(
        frustum.cull_sphere([-50.0, 0.0, 0.0], 10.0),
        CullResult::Out,
        "sphere behind camera must be Out"
    );

    let bar_bounds = [[0.0, -2.0, -2.0], [100.0, 2.0, 2.0]];
    let yaw_90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let yaw_neg_90 = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    assert_eq!(
        frustum.cull_oriented_box(bar_bounds, [20.0, 80.0, 0.0], yaw_90),
        CullResult::Out,
        "bar rotated along +Y at [20, 80, 0] must stay outside left frustum plane"
    );
    assert_ne!(
        frustum.cull_oriented_box(bar_bounds, [20.0, 80.0, 0.0], yaw_neg_90),
        CullResult::Out,
        "bar rotated along -Y from [20, 80, 0] sweeps through frustum and must not be Out"
    );
}

#[test]
fn synthetic_pvs_and_frustum_cull_modes() {
    let world = build_four_room_world();
    let view_origin = [10.0, 20.0, 0.0];
    let frustum = Frustum::from_camera(view_origin, IDENTITY_AXIS, 120.0, 90.0);

    let res_pvs = collect_visible_world(
        &world,
        view_origin,
        &frustum,
        None,
        &[],
        VisCullMode::UsePvsAndFrustum,
    );
    let res_frustum = collect_visible_world(
        &world,
        view_origin,
        &frustum,
        None,
        &[],
        VisCullMode::FrustumOnly,
    );
    let res_nocull = collect_visible_world(
        &world,
        view_origin,
        &frustum,
        None,
        &[],
        VisCullMode::NoCull,
    );

    assert_eq!(res_pvs.view_leaf, 0, "camera must resolve to leaf 0");
    assert_eq!(res_pvs.view_cluster, 0, "camera must resolve to cluster 0");
    assert_eq!(
        VisQuery::new(view_origin, &frustum)
            .with_mode(VisCullMode::UsePvsAndFrustum)
            .collect(&world),
        res_pvs,
        "VisQuery::collect must match collect_visible_world"
    );
    assert!(
        res_pvs.visible_surfaces.len() < res_frustum.visible_surfaces.len(),
        "PVS + frustum must visit fewer surfaces than FrustumOnly"
    );
    assert!(
        res_frustum.visible_surfaces.len() < res_nocull.visible_surfaces.len(),
        "FrustumOnly must visit fewer surfaces than NoCull"
    );
    assert_eq!(res_nocull.nodes_culled, 0, "NoCull must never cull nodes");
    assert!(
        res_pvs.nodes_culled > 0 && res_frustum.nodes_culled > 0,
        "PVS and frustum modes must report culled nodes"
    );

    let pvs_set: HashSet<usize> = res_pvs.visible_surfaces.iter().copied().collect();
    assert_eq!(
        pvs_set.len(),
        res_pvs.visible_surfaces.len(),
        "visible_surfaces must deduplicate multi-leaf surfaces"
    );
    assert!(
        pvs_set.contains(&0)
            && !pvs_set.contains(&1)
            && pvs_set.contains(&2)
            && !pvs_set.contains(&3)
            && pvs_set.contains(&4)
            && pvs_set.contains(&5),
        "unexpected PVS surface set: {pvs_set:?}"
    );

    // Camera inside solid leaf (cluster -1) disables PVS and reveals Room 1 in front of camera.
    let solid_origin = [-300.0, 0.0, 0.0];
    let solid_frustum = Frustum::from_camera(solid_origin, IDENTITY_AXIS, 90.0, 90.0);
    let res_solid = collect_visible_world(
        &world,
        solid_origin,
        &solid_frustum,
        None,
        &[],
        VisCullMode::UsePvsAndFrustum,
    );
    assert_eq!(
        res_solid.view_cluster, -1,
        "point in solid leaf must report view_cluster == -1"
    );
    assert!(
        res_solid.visible_surfaces.contains(&1),
        "view_cluster == -1 must fall back to frustum culling and show Room 1"
    );
}

#[test]
fn synthetic_areamask_portal_culling() {
    let world = build_four_room_world();
    let view_origin = [10.0, 20.0, 0.0];
    let frustum = Frustum::from_camera(view_origin, IDENTITY_AXIS, 120.0, 90.0);

    let area1_masked = [0b0000_0010_u8];
    let res_masked = VisQuery::new(view_origin, &frustum)
        .with_areamask(&area1_masked)
        .collect(&world);
    assert!(
        res_masked.visible_surfaces.contains(&0),
        "area 0 surface must stay visible when only area 1 is masked"
    );
    assert!(
        !res_masked.visible_surfaces.contains(&2),
        "area 1 surface must be hidden when area 1 is masked"
    );

    let all_masked = [0xff_u8; 32];
    let res_none = collect_visible_world(
        &world,
        view_origin,
        &frustum,
        Some(&all_masked),
        &[],
        VisCullMode::UsePvsAndFrustum,
    );
    assert!(
        res_none.visible_surfaces.is_empty() && res_none.visible_leaves.is_empty(),
        "full areamask must hide all leaves and surfaces"
    );
}

#[test]
fn synthetic_dlight_world_marking_and_multileaf_merge() {
    let world = build_four_room_world();
    let view_origin = [10.0, 20.0, 0.0];
    let frustum = Frustum::from_camera(view_origin, IDENTITY_AXIS, 120.0, 90.0);
    let dlights = [
        DLight {
            origin: [65.0, -35.0, 0.0],
            color: [1.0, 0.6, 0.2],
            radius: 30.0,
            transformed: [0.0; 3],
        },
        DLight {
            origin: [150.0, 0.0, 0.0],
            color: [0.2, 0.6, 1.0],
            radius: 30.0,
            transformed: [0.0; 3],
        },
    ];

    let res_pvs = VisQuery::new(view_origin, &frustum)
        .with_dlights(&dlights)
        .collect(&world);
    let res_frustum = VisQuery::new(view_origin, &frustum)
        .with_dlights(&dlights)
        .with_mode(VisCullMode::FrustumOnly)
        .collect(&world);
    let res_nocull = VisQuery::new(view_origin, &frustum)
        .with_dlights(&dlights)
        .with_mode(VisCullMode::NoCull)
        .collect(&world);

    assert_eq!(
        dlight_bits_for(&res_pvs, 0),
        0,
        "Room 0 face is out of range of dlight 0 in Room 2"
    );
    assert_eq!(
        dlight_bits_for(&res_pvs, 2),
        0b01,
        "Room 2 Bezier grid must receive dlight 0"
    );
    assert_eq!(
        dlight_bits_for(&res_pvs, 4),
        0b01,
        "shared surface 4 must merge dlight 0 from leaf 2 after leaf 0 was visited first"
    );
    assert_eq!(
        dlight_bits_for(&res_pvs, 5),
        0,
        "flare surface must never receive dlight bits"
    );
    assert_eq!(
        dlight_bits_for(&res_frustum, 1),
        0b10,
        "Room 1 trisurf in FrustumOnly must receive dlight 1"
    );
    assert_eq!(
        dlight_bits_for(&res_nocull, 3),
        0,
        "far Room 3 face must remain unlit even in NoCull"
    );
}

#[test]
fn synthetic_brush_model_culling_and_dlights() {
    let mut bsp = SyntheticBsp::default();
    bsp.set_entities("{ \"classname\" \"worldspawn\" }\n");
    let shader = bsp.push_shader("textures/test/door", 0, 0);

    let _world_face = bsp.push_quad_face(
        shader,
        [
            [0.0, -50.0, -50.0],
            [0.0, 50.0, -50.0],
            [0.0, 50.0, 50.0],
            [0.0, -50.0, 50.0],
        ],
        [1.0, 0.0, 0.0],
    );
    let bmodel_face_a = bsp.push_quad_face(
        shader,
        [
            [0.0, -10.0, -10.0],
            [100.0, -10.0, -10.0],
            [100.0, 10.0, -10.0],
            [0.0, 10.0, -10.0],
        ],
        [0.0, 0.0, -1.0],
    );
    let bmodel_face_b = bsp.push_quad_face(
        shader,
        [
            [0.0, -10.0, 10.0],
            [100.0, -10.0, 10.0],
            [100.0, 10.0, 10.0],
            [0.0, 10.0, 10.0],
        ],
        [0.0, 0.0, 1.0],
    );
    bsp.push_leaf_surface(0);
    bsp.push_leaf(0, 0, [-100, -100, -100], [100, 100, 100], 0, 1);
    bsp.push_model([-100.0, -100.0, -100.0], [100.0, 100.0, 100.0], 0, 1);
    bsp.push_model([0.0, -10.0, -10.0], [100.0, 10.0, 10.0], bmodel_face_a, 2);

    let world = load_synthetic(&bsp);
    let frustum = Frustum::from_camera([0.0, 0.0, 0.0], IDENTITY_AXIS, 90.0, 90.0);

    assert!(
        cull_brush_model(&world, 99, [0.0; 3], IDENTITY_AXIS, &frustum, &[]).is_none(),
        "out-of-range model_index must return None"
    );

    let Some(culled) =
        cull_brush_model(&world, 1, [-200.0, 0.0, 0.0], IDENTITY_AXIS, &frustum, &[])
    else {
        panic!("valid submodel *1 must return Some");
    };
    assert!(
        !culled.visible && culled.surface_indices.is_empty() && culled.dlight_bits == 0,
        "submodel behind camera must be culled cleanly"
    );

    let yaw_90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let dlights = [
        DLight {
            origin: [150.0, 80.0, 0.0],
            color: [1.0, 1.0, 1.0],
            radius: 15.0,
            transformed: [0.0; 3],
        },
        DLight {
            origin: [230.0, 0.0, 0.0],
            color: [1.0, 0.0, 0.0],
            radius: 15.0,
            transformed: [0.0; 3],
        },
    ];
    let Some(vis) = cull_brush_model(&world, 1, [150.0, 0.0, 0.0], yaw_90, &frustum, &dlights)
    else {
        panic!("valid submodel *1 must return Some");
    };
    assert!(
        vis.visible && vis.model_index == 1,
        "rotated submodel in front of camera must be visible"
    );
    assert_eq!(
        vis.surface_indices,
        vec![
            usize::try_from(bmodel_face_a).unwrap_or(0),
            usize::try_from(bmodel_face_b).unwrap_or(0),
        ],
        "visible submodel must report its surface indices"
    );
    assert_eq!(
        vis.dlight_bits, 0b01,
        "only dlight 0 intersecting the rotated local bounds must be marked"
    );
}

#[test]
fn synthetic_lightgrid_boundary_clamping_and_empty_cells() {
    let world = build_synthetic_lightgrid_world();
    assert!(
        world.light_grid().is_some(),
        "synthetic BSP with valid lightgrid must load LightGrid"
    );

    // Midpoint [32, 32, 32] weights 1 empty wall cell (0.125) and 7 identical lit cells (0.875 < 0.99).
    let Some(mid) = light_for_point(&world, [32.0, 32.0, 32.0], &[]) else {
        panic!("light_for_point must return Some when LightGrid is present");
    };
    assert!(
        approx_eq(mid.ambient_light[0], 100.0 * DEFAULT_AMBIENT_SCALE, 1e-3)
            && approx_eq(mid.ambient_light[1], 80.0 * DEFAULT_AMBIENT_SCALE, 1e-3)
            && approx_eq(mid.ambient_light[2], 60.0 * DEFAULT_AMBIENT_SCALE, 1e-3),
        "empty wall cell renormalization mismatch for ambient: {:?}",
        mid.ambient_light
    );
    assert!(
        approx_eq(mid.directed_light[0], 120.0 * DEFAULT_DIRECTED_SCALE, 1e-3),
        "empty wall cell renormalization mismatch for directed: {:?}",
        mid.directed_light
    );
    assert!(
        approx_eq(mid.light_dir[0], 0.0, 1e-3)
            && approx_eq(mid.light_dir[1], 0.0, 1e-3)
            && approx_eq(mid.light_dir[2], 1.0, 1e-3),
        "lng=0, lat=0 must decode to +Z unit vector: got {:?}",
        mid.light_dir
    );
    assert_eq!(
        mid.lighting_origin,
        [32.0, 32.0, 32.0],
        "lighting_origin must record sample point"
    );

    for extreme in [[-5000.0, -5000.0, -5000.0], [5000.0, 5000.0, 5000.0]] {
        let Some(sample) = light_for_point(&world, extreme, &[]) else {
            panic!("light_for_point must return Some at clamped boundary {extreme:?}");
        };
        for val in sample
            .ambient_light
            .into_iter()
            .chain(sample.directed_light)
            .chain(sample.light_dir)
        {
            assert!(
                val.is_finite(),
                "clamped boundary light value must be finite at {extreme:?}"
            );
        }
    }

    let Some(high) = light_for_point(&world, [5000.0, 5000.0, 5000.0], &[]) else {
        panic!("upper boundary light sample must succeed");
    };
    assert!(
        approx_eq(high.directed_light[0], 120.0, 1e-3),
        "upper clamped corner must read cell (1,1,1): got {:?}",
        high.directed_light
    );
}

#[test]
fn synthetic_entity_lighting_rotation_clamping_and_dlights() {
    let world = build_synthetic_lightgrid_world();

    let pitch_90_down = angles_to_axis(&[90.0, 0.0, 0.0]);
    let clamped_amb =
        setup_entity_lighting(&world, [32.0, 32.0, 32.0], pitch_90_down, &[], 5.0, 1.0);
    assert_eq!(
        clamped_amb.ambient_light,
        [255.0, 255.0, 255.0],
        "ambient_light must clamp at 255.0"
    );
    assert!(
        approx_eq(clamped_amb.light_dir[0], -1.0, 1e-3)
            && approx_eq(vector_length(&clamped_amb.light_dir), 1.0, 1e-4),
        "world +Z light_dir rotated by 90-deg pitch must map to local -X: got {:?}",
        clamped_amb.light_dir
    );

    // Zero-distance dlight clamps at DLIGHT_MINIMUM_RADIUS (16.0): 16 * 160^2 / 16^2 = 1600.0.
    let zero_dist = [DLight {
        origin: [32.0, 32.0, 32.0],
        color: [1.0, 0.5, 0.0],
        radius: 160.0,
        transformed: [0.0; 3],
    }];
    let with_dl = setup_entity_lighting(
        &world,
        [32.0, 32.0, 32.0],
        IDENTITY_AXIS,
        &zero_dist,
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );
    assert!(
        approx_eq(with_dl.directed_light[0], 120.0 + 1600.0, 1e-2)
            && approx_eq(with_dl.directed_light[1], 100.0 + 800.0, 1e-2)
            && approx_eq(with_dl.directed_light[2], 80.0, 1e-2),
        "zero-distance dlight must clamp at DLIGHT_MINIMUM_RADIUS: got {:?}",
        with_dl.directed_light
    );

    let side_dlight = [DLight {
        origin: [96.0, 32.0, 32.0],
        color: [1.0, 1.0, 1.0],
        radius: 256.0,
        transformed: [0.0; 3],
    }];
    let biased = setup_entity_lighting(
        &world,
        [32.0, 32.0, 32.0],
        IDENTITY_AXIS,
        &side_dlight,
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );
    assert!(
        biased.light_dir[0] > 0.5 && approx_eq(vector_length(&biased.light_dir), 1.0, 1e-4),
        "bright +X dlight must bias unit light_dir strongly toward +X: got {:?}",
        biased.light_dir
    );
}

#[test]
fn synthetic_nolight_world_fallback_lighting() {
    let mut bsp = SyntheticBsp::default();
    bsp.set_entities("{ \"classname\" \"worldspawn\" }\n");
    let shader = bsp.push_shader("textures/test/floor", 0, 0);
    let _s0 = bsp.push_quad_face(
        shader,
        [
            [0.0, 0.0, 0.0],
            [64.0, 0.0, 0.0],
            [64.0, 64.0, 0.0],
            [0.0, 64.0, 0.0],
        ],
        [0.0, 0.0, 1.0],
    );
    bsp.push_leaf_surface(0);
    bsp.push_leaf(0, 0, [0, 0, 0], [64, 64, 64], 0, 1);
    bsp.push_model([0.0, 0.0, 0.0], [64.0, 64.0, 64.0], 0, 1);

    let world = load_synthetic(&bsp);
    assert!(
        world.light_grid().is_none(),
        "map without LUMP_LIGHTGRID must have light_grid() == None"
    );
    assert!(
        light_for_point(&world, [32.0, 32.0, 32.0], &[]).is_none(),
        "light_for_point must return None when world has no LightGrid"
    );

    let fallback = setup_entity_lighting(
        &world,
        [32.0, 32.0, 32.0],
        IDENTITY_AXIS,
        &[],
        DEFAULT_AMBIENT_SCALE,
        DEFAULT_DIRECTED_SCALE,
    );
    assert_eq!(
        fallback.ambient_light,
        [182.0, 182.0, 182.0],
        "fallback ambient must be 150 + 32 = 182"
    );
    assert_eq!(
        fallback.directed_light,
        [150.0, 150.0, 150.0],
        "fallback directed must be 150"
    );
    assert!(
        approx_eq(fallback.light_dir[2], 1.0, 1e-5),
        "fallback light_dir must point along +Z sun direction: got {:?}",
        fallback.light_dir
    );
}

#[test]
fn real_q3dm1_pvs_frustum_areamask_and_dlights() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm1.bsp");
    verify_real_map_world_vis(&world, "maps/q3dm1.bsp");
}

#[test]
fn real_q3dm17_pvs_frustum_areamask_and_dlights() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm17.bsp");
    verify_real_map_world_vis(&world, "maps/q3dm17.bsp");
}

#[test]
fn real_q3dm7_brush_submodel_culling() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm7.bsp");
    verify_real_map_brush_models(&world, "maps/q3dm7.bsp");
}

#[test]
fn real_q3dm17_brush_submodel_culling() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm17.bsp");
    verify_real_map_brush_models(&world, "maps/q3dm17.bsp");
}

#[test]
fn real_q3dm1_entity_lightgrid_and_dlight_shading() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm1.bsp");
    assert!(world.light_grid().is_some(), "q3dm1 must have a LightGrid");
    let spawns = find_deathmatch_spawns(world.entity_string());
    assert!(!spawns.is_empty(), "q3dm1 must have player spawn points");

    let rotated_axis = angles_to_axis(&[0.0, 60.0, 0.0]);
    for &(spawn, _) in spawns.iter().take(6) {
        verify_spawn_lighting(&world, spawn, rotated_axis);
    }
}

#[test]
fn real_q3dm17_entity_lightgrid_and_dlight_shading() {
    let Some(paks) = open_baseq3_paks() else {
        return;
    };
    let world = load_real_map(&paks, "maps/q3dm17.bsp");
    assert!(world.light_grid().is_some(), "q3dm17 must have a LightGrid");
    let spawns = find_deathmatch_spawns(world.entity_string());
    assert!(!spawns.is_empty(), "q3dm17 must have player spawn points");

    let rotated_axis = angles_to_axis(&[15.0, -45.0, 0.0]);
    for &(spawn, _) in spawns.iter().take(6) {
        verify_spawn_lighting(&world, spawn, rotated_axis);
    }
}
