use std::path::Path;

use ioq3_cgame::cg_localents::{
    CONTENTS_NODROP, DEFAULT_GRAVITY, ExplosionKind, ExplosionParams, FragmentParams,
    ImpactMarkParams, LeBounceSound, LeMarkType, LocalEntityEvent, LocalEntityFlags,
    LocalEntityPool, LocalEntityType, MARK_FADE_TIME, MARK_TOTAL_TIME, MAX_LOCAL_ENTITIES,
    MAX_MARK_POLYS, MarkFadeMode, MarkPersistence, MarkPolyPool, SCORE_PLUM_NUMBER_SIZE, SINK_TIME,
    SmokePuffParams, Trajectory, TrajectoryType, evaluate_trajectory, evaluate_trajectory_delta,
};
use ioq3_qcommon::cm_load::{
    CBrush, CBrushSide, CLeaf, CModel, CNode, CONTENTS_SOLID, CPlane, ClipMap,
};
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{dot_product, vector_length, vector_subtract};
use ioq3_renderer::marks::MarkSurface;
use ioq3_renderer::shader::ShaderRegistry;
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RF_LIGHTING_ORIGIN,
    RefDef, RefEntity, RefEntityType, RefExport, StereoFrame,
};
use ioq3_renderer::world::RenderWorld;

#[derive(Clone, Debug)]
struct RecordedLight {
    origin: [f32; 3],
    intensity: f32,
    rgb: [f32; 3],
}

#[derive(Clone, Debug)]
struct RecordedPoly {
    shader: QHandle,
    verts: Vec<PolyVert>,
}

#[derive(Default)]
struct MockRefExport {
    entities: Vec<RefEntity>,
    lights: Vec<RecordedLight>,
    polys: Vec<RecordedPoly>,
}

impl MockRefExport {
    fn clear_recorded(&mut self) {
        self.entities.clear();
        self.lights.clear();
        self.polys.clear();
    }
}

impl RefExport for MockRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }

    fn register_model(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn load_world(&mut self, _name: &str) {}

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {
        self.clear_recorded();
    }

    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.entities.push(*entity);
    }

    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
        self.polys.push(RecordedPoly {
            shader,
            verts: verts.to_vec(),
        });
    }

    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }

    fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.lights.push(RecordedLight {
            origin: org,
            intensity,
            rgb,
        });
    }

    fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.lights.push(RecordedLight {
            origin: org,
            intensity,
            rgb,
        });
    }

    fn render_scene(&mut self, _refdef: &RefDef) {}

    fn set_color(&mut self, _rgba: Option<[f32; 4]>) {}

    fn draw_stretch_pic(
        &mut self,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
        _s1: f32,
        _t1: f32,
        _s2: f32,
        _t2: f32,
        _shader: QHandle,
    ) {
    }

    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }

    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        (Vec::new(), Vec::new())
    }

    fn lerp_tag(
        &self,
        _model: QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<Orientation> {
        None
    }

    fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }

    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

fn approx_eq(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: actual={actual}, expected={expected}, eps={eps}"
    );
}

fn approx_vec3(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for axis in 0..3 {
        approx_eq(actual[axis], expected[axis], eps, label);
    }
}

fn load_q3dm1_bsp() -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    let archive_path = basedir.join("pak0.pk3");
    if !basedir.is_dir() || !archive_path.is_file() {
        return None;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open baseq3 pak set at {}", basedir.display());
    };
    let Ok(bytes) = paks.load_bsp("q3dm1") else {
        panic!("failed to load maps/q3dm1.bsp from pak0.pk3");
    };
    Some(bytes)
}

fn probe_q3dm1_floor(clip: &ClipMap) -> TraceResult {
    let hit = box_trace(
        clip,
        [936.0, 824.0, -16.0],
        [936.0, 824.0, -120.0],
        [0.0; 3],
        [0.0; 3],
        0,
        CONTENTS_SOLID,
        false,
    );
    assert!(
        hit.fraction < 1.0 && hit.plane.normal[2] > 0.5,
        "expected floor hit under q3dm1 spawn; fraction={}, normal={:?}",
        hit.fraction,
        hit.plane.normal
    );
    hit
}

fn make_cplane(normal: [f32; 3], dist: f32) -> CPlane {
    let mut signbits = 0_u8;
    for (axis, &c) in normal.iter().enumerate() {
        if c < 0.0 {
            signbits |= 1_u8 << axis;
        }
    }
    CPlane {
        normal,
        dist,
        signbits,
    }
}

fn push_box_brush(
    planes: &mut Vec<CPlane>,
    mins: [f32; 3],
    maxs: [f32; 3],
    contents: i32,
) -> CBrush {
    let first = planes.len();
    planes.push(make_cplane([-1.0, 0.0, 0.0], -mins[0]));
    planes.push(make_cplane([1.0, 0.0, 0.0], maxs[0]));
    planes.push(make_cplane([0.0, -1.0, 0.0], -mins[1]));
    planes.push(make_cplane([0.0, 1.0, 0.0], maxs[1]));
    planes.push(make_cplane([0.0, 0.0, -1.0], -mins[2]));
    planes.push(make_cplane([0.0, 0.0, 1.0], maxs[2]));
    let sides = (0..6)
        .map(|offset| CBrushSide {
            plane_index: first + offset,
            surface_flags: 0,
            shader_num: 0,
        })
        .collect();
    CBrush {
        shader_num: 0,
        contents,
        bounds_min: mins,
        bounds_max: maxs,
        sides,
        check_count: 0,
    }
}

fn synthetic_floor_clipmap(floor_contents: i32, extra_volume_contents: Option<i32>) -> ClipMap {
    let mins = [-500.0, -500.0, -32.0];
    let maxs = [500.0, 500.0, 0.0];
    let mut planes = Vec::new();
    let mut brushes = vec![push_box_brush(&mut planes, mins, maxs, floor_contents)];
    let mut leaf_brushes = vec![0];

    if let Some(vol_contents) = extra_volume_contents {
        brushes.push(push_box_brush(
            &mut planes,
            [-500.0, -500.0, -32.0],
            [500.0, 500.0, 10.0],
            vol_contents,
        ));
        leaf_brushes.push(1);
    }

    ClipMap {
        planes,
        nodes: vec![CNode {
            plane_index: 0,
            children: [-1, -1],
        }],
        leafs: vec![CLeaf {
            cluster: 0,
            area: 0,
            mins,
            maxs: [500.0, 500.0, 10.0],
            first_leaf_surface: 0,
            num_leaf_surfaces: 0,
            first_leaf_brush: 0,
            num_leaf_brushes: leaf_brushes.len(),
        }],
        leaf_brushes,
        brushes,
        models: vec![CModel::default()],
        num_clusters: 1,
        cluster_bytes: 1,
        visibility: vec![0xff],
        num_areas: 1,
        area_portals: vec![0],
        ..ClipMap::default()
    }
}

fn assert_mark_verts_on_plane(
    pool: &MarkPolyPool,
    expected_shader: QHandle,
    hit_origin: [f32; 3],
    hit_normal: [f32; 3],
    radius: f32,
) {
    for mp in pool.iter() {
        assert_eq!(mp.shader, expected_shader, "mark shader preserved");
        assert!(
            mp.verts.len() >= 3,
            "clipped decal fragment must have at least 3 vertices"
        );
        for v in &mp.verts {
            let dist = vector_length(&vector_subtract(&v.xyz, &hit_origin));
            assert!(
                dist <= radius * 1.5 + 4.0,
                "mark vertex too far from impact point: dist={dist}"
            );
            let plane_offset =
                dot_product(&vector_subtract(&v.xyz, &hit_origin), &hit_normal).abs();
            assert!(
                plane_offset <= 2.0,
                "mark vertex should lie near hit plane: offset={plane_offset}"
            );
            assert!(
                (-0.05..=1.05).contains(&v.st[0]) && (-0.05..=1.05).contains(&v.st[1]),
                "projected UVs must lie within [0, 1] (+ clip epsilon), got {:?}",
                v.st
            );
        }
    }
}

#[test]
fn pool_alloc_expiration_and_oldest_recycling_at_512() {
    let mut pool = LocalEntityPool::new();
    assert!(pool.is_empty(), "fresh pool must be empty");

    for i in 0..MAX_LOCAL_ENTITIES {
        let ts = i32::try_from(i).unwrap_or(0) * 10;
        let le = pool.alloc(ts);
        le.le_type = LocalEntityType::Mark;
        le.end_time = ts + 10_000;
        le.ref_entity.frame = i32::try_from(i).unwrap_or(0);
    }
    assert_eq!(
        pool.len(),
        MAX_LOCAL_ENTITIES,
        "pool should hold exactly MAX_LOCAL_ENTITIES entries"
    );
    assert_eq!(
        pool.oldest().map(|e| e.ref_entity.frame),
        Some(0),
        "oldest entry before wrap should be id 0"
    );
    assert_eq!(
        pool.newest().map(|e| e.ref_entity.frame),
        Some(511),
        "newest entry before wrap should be id 511"
    );

    // Allocate 20 more entities; oldest 20 (ids 0..20) must be recycled in FIFO order.
    for extra in 0..20_i32 {
        let id = 512 + extra;
        let le = pool.alloc(id * 10);
        le.le_type = LocalEntityType::Mark;
        le.end_time = id * 10 + 10_000;
        le.ref_entity.frame = id;
    }
    assert_eq!(
        pool.len(),
        MAX_LOCAL_ENTITIES,
        "pool capacity must stay bounded at MAX_LOCAL_ENTITIES after recycling"
    );
    assert_eq!(
        pool.oldest().map(|e| e.ref_entity.frame),
        Some(20),
        "oldest 20 entries must have been recycled"
    );
    assert_eq!(
        pool.newest().map(|e| e.ref_entity.frame),
        Some(531),
        "newest entry after recycling should be id 531"
    );

    // Advance time to expire the first 31 remaining entries (ids 20..=50, end_time <= 10500).
    let mut renderer = MockRefExport::default();
    let events = pool.add_local_entities(10_500, None, &mut renderer);
    assert!(events.is_empty(), "LE_MARK entries emit no events");
    assert_eq!(
        pool.len(),
        MAX_LOCAL_ENTITIES - 31,
        "31 expired entries (ids 20..=50) should have been freed"
    );
    assert_eq!(
        pool.oldest().map(|e| e.ref_entity.frame),
        Some(51),
        "id 51 should now be the oldest surviving entity"
    );
}

#[test]
fn trajectory_stationary_linear_and_linear_stop() {
    let stationary = Trajectory {
        tr_type: TrajectoryType::Stationary,
        tr_time: 1000,
        tr_duration: 500,
        tr_base: [1.0, 2.0, 3.0],
        tr_delta: [100.0, 200.0, 300.0],
    };
    approx_vec3(
        evaluate_trajectory(&stationary, 5000),
        [1.0, 2.0, 3.0],
        1e-5,
        "stationary position",
    );
    approx_vec3(
        evaluate_trajectory_delta(&stationary, 5000),
        [0.0; 3],
        1e-5,
        "stationary delta",
    );

    let interp = Trajectory {
        tr_type: TrajectoryType::Interpolate,
        ..stationary
    };
    approx_vec3(
        evaluate_trajectory(&interp, 5000),
        [1.0, 2.0, 3.0],
        1e-5,
        "interpolate position",
    );

    let linear = Trajectory {
        tr_type: TrajectoryType::Linear,
        tr_time: 1000,
        tr_duration: 0,
        tr_base: [10.0, -20.0, 30.0],
        tr_delta: [100.0, 50.0, -25.0],
    };
    approx_vec3(
        evaluate_trajectory(&linear, 1500),
        [60.0, 5.0, 17.5],
        1e-4,
        "linear position at +500ms",
    );
    approx_vec3(
        evaluate_trajectory_delta(&linear, 1500),
        [100.0, 50.0, -25.0],
        1e-4,
        "linear velocity",
    );

    let linear_stop = Trajectory {
        tr_type: TrajectoryType::LinearStop,
        tr_time: 1000,
        tr_duration: 400,
        tr_base: [0.0, 0.0, 0.0],
        tr_delta: [200.0, 0.0, 0.0],
    };
    approx_vec3(
        evaluate_trajectory(&linear_stop, 800),
        [0.0, 0.0, 0.0],
        1e-4,
        "linear_stop before tr_time clamps to tr_base",
    );
    approx_vec3(
        evaluate_trajectory(&linear_stop, 1200),
        [40.0, 0.0, 0.0],
        1e-4,
        "linear_stop mid-duration",
    );
    approx_vec3(
        evaluate_trajectory(&linear_stop, 2000),
        [80.0, 0.0, 0.0],
        1e-4,
        "linear_stop clamped past end",
    );
    approx_vec3(
        evaluate_trajectory_delta(&linear_stop, 2000),
        [0.0, 0.0, 0.0],
        1e-4,
        "linear_stop velocity after stop is zero",
    );
}

#[test]
fn trajectory_sine_and_gravity() {
    let sine = Trajectory {
        tr_type: TrajectoryType::Sine,
        tr_time: 1000,
        tr_duration: 1000,
        tr_base: [5.0, 0.0, 0.0],
        tr_delta: [0.0, 10.0, 0.0],
    };
    approx_vec3(
        evaluate_trajectory(&sine, 1250),
        [5.0, 10.0, 0.0],
        1e-4,
        "sine quarter-period peak",
    );
    approx_vec3(
        evaluate_trajectory(&sine, 1500),
        [5.0, 0.0, 0.0],
        1e-4,
        "sine half-period zero crossing",
    );
    approx_vec3(
        evaluate_trajectory_delta(&sine, 1000),
        [0.0, 5.0, 0.0],
        1e-4,
        "sine initial derivative",
    );

    let zero_dur_sine = Trajectory {
        tr_duration: 0,
        ..sine
    };
    approx_vec3(
        evaluate_trajectory(&zero_dur_sine, 1500),
        [5.0, 0.0, 0.0],
        1e-5,
        "zero-duration sine safely returns tr_base",
    );

    let gravity = Trajectory {
        tr_type: TrajectoryType::Gravity,
        tr_time: 1000,
        tr_duration: 0,
        tr_base: [0.0, 0.0, 100.0],
        tr_delta: [50.0, 0.0, 200.0],
    };
    approx_vec3(
        evaluate_trajectory(&gravity, 1500),
        [25.0, 0.0, 100.0 + 100.0 - 0.5 * DEFAULT_GRAVITY * 0.25],
        1e-4,
        "gravity parabolic apex/return",
    );
    approx_vec3(
        evaluate_trajectory_delta(&gravity, 1500),
        [50.0, 0.0, 200.0 - DEFAULT_GRAVITY * 0.5],
        1e-4,
        "gravity velocity at +500ms",
    );
}

#[test]
fn model_explosion_dlight_decay() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();

    let _ = pool.spawn_explosion(&ExplosionParams {
        now_ms: 1000,
        origin: [10.0, 20.0, 30.0],
        dir: [0.0, 0.0, 1.0],
        model: QHandle::new(7),
        shader: QHandle::new(11),
        duration_ms: 1000,
        kind: ExplosionKind::Model,
        light: 300.0,
        light_color: [1.0, 0.75, 0.0],
    });

    // t = 1250 (25% lifetime): full dlight intensity.
    let _ = pool.add_local_entities(1250, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 1, "model explosion submitted");
    assert_eq!(renderer.lights.len(), 1, "model explosion emits dlight");
    approx_vec3(
        renderer.lights[0].origin,
        [10.0, 20.0, 30.0],
        1e-4,
        "model explosion dlight origin matches entity origin",
    );
    approx_eq(
        renderer.lights[0].intensity,
        300.0,
        1e-3,
        "model explosion full dlight in first half",
    );

    // t = 1750 (75% lifetime): decayed to 50%.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(1750, None, &mut renderer);
    approx_eq(
        renderer.lights[0].intensity,
        150.0,
        1e-3,
        "model explosion dlight at 50% at t=75%",
    );
    approx_vec3(
        renderer.lights[0].rgb,
        [1.0, 0.75, 0.0],
        1e-5,
        "model explosion dlight color preserved",
    );

    // t = 1900 (90% lifetime): decayed to 20%.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(1900, None, &mut renderer);
    approx_eq(
        renderer.lights[0].intensity,
        60.0,
        1e-2,
        "model explosion dlight at 20% at t=90%",
    );

    // t = 2000 (100% lifetime): expired and freed.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(2000, None, &mut renderer);
    assert!(renderer.entities.is_empty(), "expired explosion not drawn");
    assert!(
        renderer.lights.is_empty(),
        "expired explosion emits no light"
    );
    assert!(pool.is_empty(), "expired explosion removed from pool");
}

#[test]
fn sprite_explosion_expansion_and_dlight_decay() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();

    let _ = pool.spawn_explosion(&ExplosionParams {
        now_ms: 1000,
        origin: [100.0, 0.0, 0.0],
        dir: [0.0, 0.0, 1.0],
        model: QHandle::INVALID,
        shader: QHandle::new(11),
        duration_ms: 1000,
        kind: ExplosionKind::Sprite,
        light: 200.0,
        light_color: [1.0, 0.5, 0.25],
    });

    let _ = pool.add_local_entities(1250, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 1, "sprite explosion submitted");
    approx_vec3(
        renderer.entities[0].origin,
        [100.0, 0.0, 16.0],
        1e-4,
        "sprite explosion nudged 16 units along dir",
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Sprite,
        "sprite explosion submits RT_SPRITE"
    );
    approx_eq(
        renderer.lights[0].intensity,
        200.0,
        1e-3,
        "sprite explosion full dlight in first half",
    );
    let radius_early = renderer.entities[0].radius;
    let alpha_early = renderer.entities[0].shader_rgba[3];

    renderer.clear_recorded();
    let _ = pool.add_local_entities(1750, None, &mut renderer);
    approx_eq(
        renderer.lights[0].intensity,
        100.0,
        1e-3,
        "sprite explosion dlight at 50% at t=75%",
    );
    assert!(
        renderer.entities[0].radius > radius_early,
        "sprite explosion radius should expand over lifetime"
    );
    assert!(
        renderer.entities[0].shader_rgba[3] < alpha_early,
        "sprite explosion alpha should fade over lifetime"
    );

    renderer.clear_recorded();
    let _ = pool.add_local_entities(2000, None, &mut renderer);
    assert!(pool.is_empty(), "sprite explosion expires at end_time");
}

#[test]
fn smoke_puff_move_scale_fade_and_flags() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();
    let shader = QHandle::new(5);

    // Standard scaling puff with fade-in over [1000, 1200] and fade-out over [1200, 2000].
    let _ = pool.spawn_smoke_puff(&SmokePuffParams {
        start_time: 1000,
        origin: [0.0, 0.0, 0.0],
        velocity: [0.0, 0.0, 100.0],
        radius: 32.0,
        color: [0.8, 0.8, 0.8, 1.0],
        duration_ms: 1000,
        fade_in_time: 1200,
        flags: LocalEntityFlags::NONE,
        shader,
    });
    // Non-scaling puff (PUFF_DONT_SCALE).
    let _ = pool.spawn_smoke_puff(&SmokePuffParams {
        start_time: 1000,
        origin: [50.0, 0.0, 0.0],
        velocity: [10.0, 0.0, 0.0],
        radius: 12.0,
        color: [1.0, 1.0, 1.0, 0.5],
        duration_ms: 1000,
        fade_in_time: 0,
        flags: LocalEntityFlags::PUFF_DONT_SCALE,
        shader,
    });

    // Mid fade-in at t = 1100: c = 0.5 -> alpha ~ 127.
    let _ = pool.add_local_entities(1100, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 2, "two smoke puffs emitted");
    assert!(
        (126..=128).contains(&renderer.entities[0].shader_rgba[3]),
        "fade-in midpoint alpha should be ~127, got {}",
        renderer.entities[0].shader_rgba[3]
    );
    approx_vec3(
        renderer.entities[0].origin,
        [0.0, 0.0, 10.0],
        1e-4,
        "puff origin moved linearly at +100ms",
    );
    approx_eq(
        renderer.entities[1].radius,
        12.0,
        1e-4,
        "PUFF_DONT_SCALE keeps radius fixed",
    );

    // Peak at fade_in_time t = 1200: c = 1.0 -> alpha = 255, radius = 8.0.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(1200, None, &mut renderer);
    assert_eq!(
        renderer.entities[0].shader_rgba[3], 255,
        "puff alpha peaks at fade_in_time"
    );
    approx_eq(
        renderer.entities[0].radius,
        8.0,
        1e-4,
        "scaling puff radius is 8.0 when c = 1.0",
    );

    // Mid fade-out at t = 1600: c = (2000 - 1600) / 800 = 0.5 -> alpha ~ 127, radius = 24.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(1600, None, &mut renderer);
    assert!(
        (126..=128).contains(&renderer.entities[0].shader_rgba[3]),
        "fade-out midpoint alpha should be ~127, got {}",
        renderer.entities[0].shader_rgba[3]
    );
    approx_eq(
        renderer.entities[0].radius,
        24.0,
        1e-3,
        "scaling puff expands to radius*(1-c)+8 = 24.0",
    );
    approx_vec3(
        renderer.entities[0].origin,
        [0.0, 0.0, 60.0],
        1e-4,
        "puff origin at +600ms",
    );

    // Camera proximity culling removes puff when view_origin is inside its radius.
    pool.set_view_origin([0.0, 0.0, 70.0]);
    renderer.clear_recorded();
    let _ = pool.add_local_entities(1700, None, &mut renderer);
    assert_eq!(
        renderer.entities.len(),
        1,
        "puff overlapping camera view_origin must be culled"
    );
    assert_eq!(pool.len(), 1, "culled puff must be freed from pool");
}

#[test]
fn scale_fade_and_fall_scale_fade_update_correctly() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();

    let sf = pool.alloc(1000);
    sf.le_type = LocalEntityType::ScaleFade;
    sf.end_time = 2000;
    sf.life_rate = 1.0 / 1000.0;
    sf.radius = 20.0;
    sf.color = [1.0, 1.0, 1.0, 1.0];
    sf.ref_entity.re_type = RefEntityType::Sprite;
    sf.ref_entity.origin = [10.0, 20.0, 30.0];

    let fsf = pool.alloc(1000);
    fsf.le_type = LocalEntityType::FallScaleFade;
    fsf.end_time = 2000;
    fsf.life_rate = 1.0 / 1000.0;
    fsf.radius = 20.0;
    fsf.color = [1.0, 1.0, 1.0, 1.0];
    fsf.pos.tr_base = [0.0, 0.0, 100.0];
    fsf.pos.tr_delta = [0.0, 0.0, 40.0];
    fsf.ref_entity.re_type = RefEntityType::Sprite;
    fsf.ref_entity.origin = [0.0, 0.0, 100.0];

    let _ = pool.add_local_entities(1500, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 2, "both entities emitted");
    approx_eq(
        renderer.entities[0].radius,
        18.0,
        1e-4,
        "ScaleFade radius = 20*(1-0.5)+8",
    );
    approx_vec3(
        renderer.entities[0].origin,
        [10.0, 20.0, 30.0],
        1e-4,
        "ScaleFade remains stationary",
    );
    approx_eq(
        renderer.entities[1].radius,
        26.0,
        1e-4,
        "FallScaleFade radius = 20*(1-0.5)+16",
    );
    approx_eq(
        renderer.entities[1].origin[2],
        80.0,
        1e-4,
        "FallScaleFade sinks by (1-0.5)*40 = 20 units",
    );
}

#[test]
fn score_plum_rises_fades_and_splits_digits() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();
    let number_shaders = std::array::from_fn(|i| QHandle::new(100 + i32::try_from(i).unwrap_or(0)));
    pool.set_number_shaders(number_shaders);

    // Score +25 -> blue ([0, 0, 255]), 2 digit sprites ('2', '5').
    let _ = pool.spawn_score_plum(1000, [0.0, 0.0, 50.0], 25);

    let _ = pool.add_local_entities(1000, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 2, "score 25 emits 2 digit sprites");
    assert_eq!(
        renderer.entities[0].custom_shader, number_shaders[2],
        "first sprite uses digit '2' shader"
    );
    assert_eq!(
        renderer.entities[1].custom_shader, number_shaders[5],
        "second sprite uses digit '5' shader"
    );
    assert_eq!(
        renderer.entities[0].shader_rgba,
        [0x00, 0x00, 0xff, 0xff],
        "score >= 20 should be blue at full alpha"
    );
    approx_eq(
        renderer.entities[0].radius,
        SCORE_PLUM_NUMBER_SIZE * 0.5,
        1e-5,
        "score plum sprite radius",
    );
    let z_start = renderer.entities[0].origin[2];
    approx_eq(z_start, 60.0, 1e-4, "score plum initial z = base + 10");

    // t = 3000 (c = 0.5): z = 110, still full alpha.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(3000, None, &mut renderer);
    let z_mid = renderer.entities[0].origin[2];
    assert!(z_mid > z_start, "score plum must rise over time");
    approx_eq(z_mid, 110.0, 1e-4, "score plum midpoint z = base + 60");
    assert_eq!(
        renderer.entities[0].shader_rgba[3], 255,
        "score plum alpha stays 255 while c >= 0.25"
    );

    // t = 4500 (c = 0.125 < 0.25): rises further and fades alpha to ~127.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(4500, None, &mut renderer);
    approx_eq(
        renderer.entities[0].origin[2],
        147.5,
        1e-3,
        "score plum keeps rising during fade window",
    );
    assert!(
        (126..=128).contains(&renderer.entities[0].shader_rgba[3]),
        "score plum fades linearly during final 25% of lifetime, got {}",
        renderer.entities[0].shader_rgba[3]
    );

    // t = 5000: expired.
    renderer.clear_recorded();
    let _ = pool.add_local_entities(5000, None, &mut renderer);
    assert!(renderer.entities.is_empty(), "score plum expires at 4000ms");

    // Negative score -7 -> red ([0xff, 0x11, 0x11]), 2 sprites ('-', '7').
    let _ = pool.spawn_score_plum(6000, [0.0, 0.0, 100.0], -7);
    let _ = pool.add_local_entities(6000, None, &mut renderer);
    assert_eq!(
        renderer.entities.len(),
        2,
        "negative score -7 emits minus + digit"
    );
    assert_eq!(
        renderer.entities[0].custom_shader, number_shaders[10],
        "first sprite for negative score uses minus shader"
    );
    assert_eq!(
        renderer.entities[1].custom_shader, number_shaders[7],
        "second sprite for -7 uses digit '7' shader"
    );
    assert_eq!(
        renderer.entities[0].shader_rgba,
        [0xff, 0x11, 0x11, 0xff],
        "negative score should be red"
    );
}

#[test]
fn fade_rgb_rail_trail_fades_and_expires() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();
    let rail_shader = QHandle::new(42);

    let _ = pool.spawn_rail_trail_fade(
        1000,
        [0.0, 0.0, 24.0],
        [512.0, 0.0, 24.0],
        [1.0, 0.5, 0.0, 1.0],
        400,
        rail_shader,
    );

    let _ = pool.add_local_entities(1000, None, &mut renderer);
    assert_eq!(renderer.entities.len(), 1, "rail trail submitted");
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::RailCore,
        "rail trail uses RT_RAIL_CORE"
    );
    assert_eq!(
        renderer.entities[0].custom_shader, rail_shader,
        "rail trail uses rail shader"
    );
    approx_vec3(
        renderer.entities[0].origin,
        [0.0, 0.0, 24.0],
        1e-5,
        "rail start",
    );
    approx_vec3(
        renderer.entities[0].oldorigin,
        [512.0, 0.0, 24.0],
        1e-5,
        "rail end",
    );
    assert_eq!(
        renderer.entities[0].shader_rgba,
        [255, 127, 0, 255],
        "rail trail full color at t=start"
    );

    renderer.clear_recorded();
    let _ = pool.add_local_entities(1200, None, &mut renderer);
    assert_eq!(
        renderer.entities[0].shader_rgba,
        [127, 63, 0, 127],
        "rail trail faded to 50% at midpoint"
    );

    renderer.clear_recorded();
    let _ = pool.add_local_entities(1400, None, &mut renderer);
    assert!(
        renderer.entities.is_empty(),
        "rail trail expires at end_time"
    );
    assert!(pool.is_empty(), "expired rail trail freed");
}

#[test]
fn fragment_nodrop_removes_fragment() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();

    // Non-solid CONTENTS_NODROP volume enclosing a solid floor (Q3A pit-of-death setup).
    let nodrop_pit = synthetic_floor_clipmap(CONTENTS_SOLID, Some(CONTENTS_NODROP));
    let _ = pool.spawn_fragment(&FragmentParams {
        now_ms: 1000,
        origin: [0.0, 0.0, 20.0],
        velocity: [0.0, 0.0, -200.0],
        duration_ms: 5000,
        bounce_factor: 0.6,
        model: QHandle::new(3),
        bounce_sound: LeBounceSound::Gib,
        mark_type: LeMarkType::Blood,
        ..FragmentParams::default()
    });
    let events = pool.add_local_entities(1200, Some(&nodrop_pit), &mut renderer);
    assert!(
        events.is_empty(),
        "nodrop volume hit should remove fragment before emitting bounce events"
    );
    assert!(
        pool.is_empty(),
        "fragment entering CONTENTS_NODROP volume must be removed"
    );

    // Solid brush directly carrying CONTENTS_SOLID | CONTENTS_NODROP also removes fragment.
    let nodrop_solid = synthetic_floor_clipmap(CONTENTS_SOLID | CONTENTS_NODROP, None);
    let _ = pool.spawn_fragment(&FragmentParams {
        now_ms: 1500,
        origin: [0.0, 0.0, 20.0],
        velocity: [0.0, 0.0, -200.0],
        duration_ms: 5000,
        bounce_factor: 0.6,
        model: QHandle::new(3),
        bounce_sound: LeBounceSound::Gib,
        mark_type: LeMarkType::Blood,
        ..FragmentParams::default()
    });
    let events = pool.add_local_entities(1700, Some(&nodrop_solid), &mut renderer);
    assert!(
        events.is_empty(),
        "solid nodrop hit should remove fragment before emitting bounce events"
    );
    assert!(
        pool.is_empty(),
        "fragment hitting CONTENTS_SOLID | CONTENTS_NODROP must be removed"
    );
}

#[test]
fn fragment_tumble_rotates_brass_and_gib_emits_blood_trail() {
    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();
    let solid_map = synthetic_floor_clipmap(CONTENTS_SOLID, None);
    pool.set_blood_trail_shader(QHandle::new(88));

    let _ = pool.spawn_fragment(&FragmentParams {
        now_ms: 2000,
        origin: [0.0, 0.0, 100.0],
        velocity: [40.0, 0.0, 0.0],
        duration_ms: 5000,
        bounce_factor: 0.4,
        model: QHandle::new(4),
        bounce_sound: LeBounceSound::Brass,
        mark_type: LeMarkType::None,
        flags: LocalEntityFlags::TUMBLE,
        angles: [0.0, 0.0, 0.0],
        angular_velocity: [180.0, 90.0, 0.0],
    });
    let _ = pool.spawn_fragment(&FragmentParams {
        now_ms: 2000,
        origin: [10.0, 0.0, 200.0],
        velocity: [20.0, 0.0, 50.0],
        duration_ms: 5000,
        bounce_factor: 0.6,
        model: QHandle::new(5),
        bounce_sound: LeBounceSound::Gib,
        mark_type: LeMarkType::Blood,
        ..FragmentParams::default()
    });

    let _ = pool.add_local_entities(2200, Some(&solid_map), &mut renderer);
    assert!(
        renderer.entities.len() >= 3,
        "expected brass, gib, and at least one blood trail puff, got {}",
        renderer.entities.len()
    );
    let default_axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    assert_ne!(
        renderer.entities[0].axis, default_axis,
        "TUMBLE flag must rotate fragment axis in free fall"
    );
    assert!(
        pool.iter()
            .any(|e| e.le_type == LocalEntityType::FallScaleFade),
        "falling gib with blood_trail_shader must spawn FallScaleFade trail puffs"
    );
}

#[test]
fn fragment_bounce_against_q3dm1_bsp_floor() {
    let Some(bsp_bytes) = load_q3dm1_bsp() else {
        return;
    };
    let Ok(clip) = ClipMap::load(&bsp_bytes) else {
        panic!("ClipMap::load failed for q3dm1.bsp");
    };
    let floor_z = probe_q3dm1_floor(&clip).endpos[2];

    let mut pool = LocalEntityPool::new();
    let mut renderer = MockRefExport::default();
    let _ = pool.spawn_fragment(&FragmentParams {
        now_ms: 1000,
        origin: [936.0, 824.0, floor_z + 48.0],
        velocity: [30.0, 0.0, -40.0],
        duration_ms: 4000,
        bounce_factor: 0.6,
        model: QHandle::new(9),
        bounce_sound: LeBounceSound::Gib,
        mark_type: LeMarkType::Blood,
        ..FragmentParams::default()
    });

    let mut sound_events = Vec::new();
    let mut mark_events = Vec::new();
    let mut saw_upward_reflection = false;
    let mut saw_stationary = false;
    let mut saw_sinking = false;

    for step in 1..=200_i32 {
        let now_ms = 1000 + step * 20;
        renderer.clear_recorded();
        for ev in pool.add_local_entities(now_ms, Some(&clip), &mut renderer) {
            match ev {
                LocalEntityEvent::Sound { origin, kind } => sound_events.push((origin, kind)),
                LocalEntityEvent::SpawnMark {
                    origin,
                    normal,
                    kind,
                } => mark_events.push((origin, normal, kind)),
            }
        }
        if let Some(le) = pool.oldest() {
            if !saw_upward_reflection && !mark_events.is_empty() && le.pos.tr_delta[2] > 0.0 {
                saw_upward_reflection = true;
                approx_eq(
                    le.pos.tr_delta[0],
                    30.0 * 0.6,
                    2.0,
                    "horizontal velocity scaled by bounce_factor on floor bounce",
                );
            }
            if le.pos.tr_type == TrajectoryType::Stationary {
                saw_stationary = true;
                if le.end_time - now_ms < SINK_TIME
                    && let Some(re) = renderer.entities.first()
                    && (re.renderfx & RF_LIGHTING_ORIGIN) != 0
                    && re.origin[2] < le.ref_entity.origin[2]
                {
                    saw_sinking = true;
                }
            }
        }
    }

    assert_eq!(sound_events.len(), 1, "gib emits one bounce sound event");
    assert_eq!(
        sound_events[0].1,
        LeBounceSound::Gib,
        "bounce sound kind must be Gib"
    );
    assert_eq!(mark_events.len(), 1, "gib emits one blood mark event");
    assert_eq!(
        mark_events[0].2,
        LeMarkType::Blood,
        "bounce mark kind must be Blood"
    );
    assert!(
        mark_events[0].1[2] > 0.5 && (mark_events[0].0[2] - floor_z).abs() < 2.0,
        "bounce mark sits on q3dm1 floor with upward normal: {:?}",
        mark_events[0]
    );
    assert!(saw_upward_reflection, "fragment reflected upward velocity");
    assert!(saw_stationary, "fragment settled to Stationary");
    assert!(
        saw_sinking,
        "settled fragment sank with RF_LIGHTING_ORIGIN during SINK_TIME"
    );
    assert!(pool.is_empty(), "fragment expired at end_time");
}

#[test]
fn mark_pool_uv_rotation_and_fade_modes() {
    let mut pool = MarkPolyPool::new();
    let mut renderer = MockRefExport::default();
    let shader = QHandle::new(21);

    let verts = [
        [-100.0, -100.0, 0.0],
        [100.0, -100.0, 0.0],
        [100.0, 100.0, 0.0],
        [-100.0, 100.0, 0.0],
    ];
    let indices = [0_u32, 1, 2, 0, 2, 3];
    let surfaces = [MarkSurface::Face {
        plane_normal: [0.0, 0.0, 1.0],
        plane_dist: 0.0,
        verts: &verts,
        indices: &indices,
    }];

    assert_eq!(
        pool.impact_mark_surfaces(
            &surfaces,
            &ImpactMarkParams {
                radius: 0.0,
                ..ImpactMarkParams::default()
            },
        ),
        0,
        "zero radius must produce 0 fragments"
    );
    assert_eq!(
        pool.impact_mark_surfaces(
            &surfaces,
            &ImpactMarkParams {
                normal: [0.0; 3],
                ..ImpactMarkParams::default()
            },
        ),
        0,
        "zero normal must produce 0 fragments"
    );

    let alpha_params = ImpactMarkParams {
        shader,
        origin: [0.0; 3],
        normal: [0.0, 0.0, 1.0],
        orientation_deg: 0.0,
        color: [1.0, 0.5, 0.25, 1.0],
        fade_mode: MarkFadeMode::AlphaFade,
        radius: 16.0,
        now_ms: 1000,
    };
    let color_params = ImpactMarkParams {
        shader: QHandle::new(22),
        orientation_deg: 45.0,
        color: [1.0; 4],
        fade_mode: MarkFadeMode::ColorFade,
        ..alpha_params
    };
    let count_alpha = pool.impact_mark_surfaces(&surfaces, &alpha_params);
    let count_color = pool.impact_mark_surfaces(&surfaces, &color_params);
    assert!(
        count_alpha > 0 && count_color > 0,
        "both AlphaFade and ColorFade marks must clip fragments"
    );

    let submitted = pool.add_marks(1000 + MARK_TOTAL_TIME - MARK_FADE_TIME / 2, &mut renderer);
    assert_eq!(
        submitted,
        count_alpha + count_color,
        "all marks should submit during fade window"
    );
    let alpha_poly = &renderer.polys[0];
    assert_eq!(
        alpha_poly.shader, shader,
        "submitted alpha-fade mark keeps original shader handle"
    );
    assert_eq!(
        alpha_poly.verts[0].modulate[0], 255,
        "AlphaFade keeps R intact"
    );
    assert!(
        (126..=128).contains(&alpha_poly.verts[0].modulate[3]),
        "AlphaFade halves alpha at 50% fade window, got {}",
        alpha_poly.verts[0].modulate[3]
    );

    let color_poly = &renderer.polys[count_alpha];
    assert!(
        (126..=128).contains(&color_poly.verts[0].modulate[0])
            && color_poly.verts[0].modulate[3] == 255,
        "ColorFade halves RGB and preserves alpha, got {:?}",
        color_poly.verts[0].modulate
    );

    renderer.clear_recorded();
    assert_eq!(
        pool.add_marks(1000 + MARK_TOTAL_TIME, &mut renderer),
        0,
        "marks must expire exactly at MARK_TOTAL_TIME"
    );
    assert!(pool.is_empty(), "expired marks removed from pool");
}

#[test]
fn mark_pool_recycles_oldest_at_max_and_fades_energy_burst() {
    let mut pool = MarkPolyPool::new();
    let mut renderer = MockRefExport::default();
    let energy_shader = QHandle::new(99);
    pool.set_energy_mark_shader(energy_shader);

    let tri = vec![
        PolyVert {
            xyz: [0.0, 0.0, 0.0],
            st: [0.0, 0.0],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [1.0, 0.0, 0.0],
            st: [1.0, 0.0],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [0.0, 1.0, 0.0],
            st: [0.0, 1.0],
            modulate: [255; 4],
        },
    ];

    // Energy burst mark fades RGB smoothly to black by 3000ms.
    let _ = pool.add_mark_poly(
        energy_shader,
        1000,
        MarkFadeMode::AlphaFade,
        [255; 4],
        tri.clone(),
    );
    let _ = pool.add_marks(3000, &mut renderer);
    assert!(
        renderer.polys[0].verts[0].modulate[0] < 200 && renderer.polys[0].verts[0].modulate[0] > 0,
        "energy burst RGB partially faded at +2000ms: {:?}",
        renderer.polys[0].verts[0].modulate
    );
    renderer.clear_recorded();
    let _ = pool.add_marks(4000, &mut renderer);
    assert_eq!(
        renderer.polys[0].verts[0].modulate[0], 0,
        "energy burst RGB faded to 0 at +3000ms"
    );

    // Recycling oldest mark at MAX_MARK_POLYS = 256.
    pool.clear();
    for i in 0..(MAX_MARK_POLYS + 15) {
        let ts = i32::try_from(i).unwrap_or(0);
        let _ = pool.add_mark_poly(
            QHandle::new(ts + 1),
            ts,
            MarkFadeMode::AlphaFade,
            [255; 4],
            tri.clone(),
        );
    }
    assert_eq!(
        pool.len(),
        MAX_MARK_POLYS,
        "mark pool must recycle oldest marks at MAX_MARK_POLYS"
    );
    assert_eq!(
        pool.oldest().map(|m| m.time_ms),
        Some(15),
        "oldest 15 marks must have been recycled"
    );
    assert_eq!(
        pool.newest().map(|m| m.time_ms),
        Some(i32::try_from(MAX_MARK_POLYS + 14).unwrap_or(0)),
        "newest mark timestamp should be MAX_MARK_POLYS + 14"
    );
}

#[test]
fn impact_mark_clips_onto_q3dm1_bsp_and_fades_over_lifetime() {
    let Some(bsp_bytes) = load_q3dm1_bsp() else {
        return;
    };
    let Ok(clip) = ClipMap::load(&bsp_bytes) else {
        panic!("ClipMap::load failed for q3dm1.bsp");
    };
    let mut shaders = ShaderRegistry::new();
    let Ok(world) = RenderWorld::load(&bsp_bytes, &mut shaders, 0) else {
        panic!("RenderWorld::load failed for q3dm1.bsp");
    };
    let hit = probe_q3dm1_floor(&clip);

    let mark_shader = QHandle::new(77);
    let spawn_ms = 2_000;
    let radius = 16.0;
    let params = ImpactMarkParams {
        shader: mark_shader,
        origin: hit.endpos,
        normal: hit.plane.normal,
        orientation_deg: 35.0,
        color: [1.0, 1.0, 1.0, 1.0],
        fade_mode: MarkFadeMode::AlphaFade,
        radius,
        now_ms: spawn_ms,
    };

    let mut pool = MarkPolyPool::new();
    let frag_count = pool.impact_mark(&world, &params);
    assert!(
        frag_count > 0,
        "impact_mark must clip at least one decal fragment onto q3dm1 floor"
    );
    assert_eq!(
        pool.len(),
        frag_count,
        "stored mark count must equal fragment count"
    );
    assert_mark_verts_on_plane(&pool, mark_shader, hit.endpos, hit.plane.normal, radius);

    let mut renderer = MockRefExport::default();
    assert_eq!(
        pool.add_marks(spawn_ms, &mut renderer),
        frag_count,
        "all fragments submitted at age 0ms"
    );
    assert_eq!(
        renderer.polys[0].verts[0].modulate, [255; 4],
        "full RGBA at age 0ms"
    );

    renderer.clear_recorded();
    assert_eq!(
        pool.add_marks(spawn_ms + 9_000, &mut renderer),
        frag_count,
        "all fragments submitted at age 9000ms"
    );
    assert_eq!(
        renderer.polys[0].verts[0].modulate[3], 255,
        "alpha remains 255 at start of fade window (9000ms)"
    );

    // Monotonic alpha decay over 9000..10000ms.
    let mut prev_alpha = 255_u8;
    for age in [9_250_i32, 9_500, 9_750, 9_900] {
        renderer.clear_recorded();
        let n = pool.add_marks(spawn_ms + age, &mut renderer);
        assert_eq!(n, frag_count, "all fragments active at age {age}ms");
        let alpha = renderer.polys[0].verts[0].modulate[3];
        assert!(alpha < prev_alpha, "alpha decreases at {age}ms: {alpha}");
        prev_alpha = alpha;
    }
    assert!(
        (1..35).contains(&prev_alpha),
        "alpha near end of fade window (9900ms) low and positive, got {prev_alpha}"
    );

    // Expiration at age 10_000ms.
    renderer.clear_recorded();
    assert_eq!(
        pool.add_marks(spawn_ms + MARK_TOTAL_TIME, &mut renderer),
        0,
        "marks expire at age 10000ms"
    );
    assert!(
        renderer.polys.is_empty() && pool.is_empty(),
        "empty after expiration"
    );

    // Temporary mark submits immediately without storing in the pool.
    let temp_count = pool.impact_mark_with_persistence(
        &world,
        &params,
        MarkPersistence::Temporary,
        &mut renderer,
    );
    assert_eq!(temp_count, frag_count, "temporary mark fragment count");
    assert_eq!(renderer.polys.len(), temp_count, "temporary mark submitted");
    assert!(pool.is_empty(), "temporary mark not stored in pool");
}
