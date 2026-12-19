use std::path::Path;

use ioq3_cgame::cg_public::CgameSnapshot;
use ioq3_cgame::cg_view::{
    ActiveFrameContext, ActiveFrameStatus, BUFFERED_SOUND_INTERVAL_MS, CAMERA_DAMP_FACTOR,
    CROUCH_VIEWHEIGHT, CameraCollisionMode, CameraMode, CgCollisionWorld, CgPredictState,
    CgViewState, DAMAGE_DEFLECT_TIME, DAMAGE_RETURN_TIME, DEFAULT_FOV, DEFAULT_VIEWHEIGHT,
    DEFAULT_ZOOM_FOV, DUCK_TIME, EF_TELEPORT_BIT, ENTITYNUM_NONE, ENTITYNUM_WORLD, EV_FALL_MEDIUM,
    EV_STEP_8, EV_STEP_12, EV_STEP_16, FixedFovMode, FovScaling, HyperspaceMode,
    InterpolateAngleMode, LAND_DEFLECT_TIME, LAND_RETURN_TIME, MASK_SOLID, MAX_PREDICT_CMDS,
    MAX_SOUNDBUFFER, MAX_STEP_CHANGE, PERS_SPAWN_COUNT, PM_DEAD, PM_INTERMISSION, PM_NORMAL,
    PMF_DUCKED, PMF_FOLLOW, PmovePredictor, PredictionErrorDecay, PredictionOverflow,
    SNAPFLAG_NOT_ACTIVE, STAT_DEAD_YAW, STAT_HEALTH, STEP_TIME, SolidEntity, StepSmoothingMode,
    TeleportStatus, ThirdPersonClip, ViewConfig, WaterStatus, ZOOM_TIME, ZoomState,
    add_buffered_sound, calc_fov, calc_view_values, calc_vrect, cg_point_contents, cg_trace,
    draw_active_frame, offset_first_person_view, offset_third_person_view,
};
use ioq3_cgame::cl_input::{PITCH, ROLL, YAW, angle_to_short};
use ioq3_qcommon::cm_load::{CONTENTS_SOLID, CONTENTS_WATER, ClipMap};
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{Vec3, angle_vectors, dot_product, vector_length, vector_subtract};
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RDF_HYPERSPACE,
    RDF_NOWORLDMODEL, RefDef, RefEntity, RefEntityType, RefExport, StereoFrame,
};

const EPSILON: f32 = 1e-3;

fn assert_approx(actual: f32, expected: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= EPSILON,
        "{label}: expected {expected}, got {actual} (diff {diff})"
    );
}

fn assert_vec_approx(actual: Vec3, expected: Vec3, label: &str) {
    for axis in 0..3 {
        let diff = (actual[axis] - expected[axis]).abs();
        assert!(
            diff <= EPSILON,
            "{label}[{axis}]: expected {}, got {} (diff {diff})",
            expected[axis],
            actual[axis]
        );
    }
}

fn living_player(origin: Vec3) -> PlayerState {
    let mut ps = PlayerState {
        pm_type: PM_NORMAL,
        origin,
        viewheight: DEFAULT_VIEWHEIGHT,
        client_num: 0,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = 100;
    ps
}

/// Deterministic linear predictor: advances `ps.origin[0]` by `forward_move` units
/// per 100ms step (`dx = forward_move * dt_sec * 10.0`) and updates `command_time`.
struct LinearPredictor {
    steps: usize,
}

impl LinearPredictor {
    const fn new() -> Self {
        Self { steps: 0 }
    }
}

impl PmovePredictor for LinearPredictor {
    fn step(&mut self, ps: &mut PlayerState, cmd: &UserCmd, _clip_map: Option<&ClipMap>) {
        let dt_ms = cmd.server_time.saturating_sub(ps.command_time).max(0);
        let dx =
            f32::from(cmd.forward_move) * (f32::from(i16::try_from(dt_ms).unwrap_or(0)) / 100.0);
        let dy = f32::from(cmd.right_move) * (f32::from(i16::try_from(dt_ms).unwrap_or(0)) / 100.0);
        ps.origin[0] += dx;
        ps.origin[1] += dy;
        ps.command_time = cmd.server_time;
        self.steps += 1;
    }
}

#[derive(Default)]
struct RecordingRenderer {
    cleared_count: usize,
    entities: Vec<RefEntity>,
    rendered_refdefs: Vec<RefDef>,
}

impl RefExport for RecordingRenderer {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }
    fn register_model(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn load_world(&mut self, _name: &str) {}
    fn end_registration(&mut self) {}
    fn clear_scene(&mut self) {
        self.cleared_count += 1;
        self.entities.clear();
    }
    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.entities.push(*entity);
    }
    fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}
    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }
    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn render_scene(&mut self, refdef: &RefDef) {
        self.rendered_refdefs.push(refdef.clone());
    }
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

#[test]
fn constants_match_quake3_defaults() {
    assert_eq!(STEP_TIME, 200, "STEP_TIME must be 200ms");
    assert_eq!(DUCK_TIME, 100, "DUCK_TIME must be 100ms");
    assert_eq!(LAND_DEFLECT_TIME, 150, "LAND_DEFLECT_TIME must be 150ms");
    assert_eq!(LAND_RETURN_TIME, 300, "LAND_RETURN_TIME must be 300ms");
    assert_eq!(
        DAMAGE_DEFLECT_TIME, 100,
        "DAMAGE_DEFLECT_TIME must be 100ms"
    );
    assert_eq!(DAMAGE_RETURN_TIME, 400, "DAMAGE_RETURN_TIME must be 400ms");
    assert_eq!(ZOOM_TIME, 150, "ZOOM_TIME must be 150ms");
    assert_approx(MAX_STEP_CHANGE, 32.0, "MAX_STEP_CHANGE");
    assert_approx(CAMERA_DAMP_FACTOR, 0.2, "CAMERA_DAMP_FACTOR");
    assert_eq!(MAX_PREDICT_CMDS, 64, "MAX_PREDICT_CMDS must be 64");
    assert_approx(DEFAULT_FOV, 90.0, "DEFAULT_FOV");
    assert_approx(DEFAULT_ZOOM_FOV, 22.5, "DEFAULT_ZOOM_FOV");

    let cfg = ViewConfig::default();
    assert_approx(cfg.fov, 90.0, "default fov");
    assert_approx(cfg.zoom_fov, 22.5, "default zoom_fov");
    assert_eq!(cfg.zoom_state, ZoomState::Off, "default zoom state");
    assert_eq!(
        cfg.third_person,
        CameraMode::FirstPerson,
        "default camera mode"
    );
    assert_approx(cfg.third_person_range, 40.0, "default third_person_range");
    assert_approx(cfg.third_person_angle, 0.0, "default third_person_angle");
    assert_approx(cfg.bob_up, 0.005, "default bob_up");
    assert_approx(cfg.bob_pitch, 0.002, "default bob_pitch");
    assert_approx(cfg.bob_roll, 0.002, "default bob_roll");
    assert_approx(cfg.run_pitch, 0.002, "default run_pitch");
    assert_approx(cfg.run_roll, 0.005, "default run_roll");
    assert_eq!(cfg.view_size_pct, 100, "default view_size_pct");
}

#[test]
fn prediction_replays_multiple_usercmds_and_filters_old_and_restart_cmds() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    let mut snap_ps = living_player([10.0, 20.0, 0.0]);
    snap_ps.command_time = 1000;

    let cmds = [
        // Stale command from a previous map_restart (timestamp > latest 1060): skipped.
        UserCmd {
            server_time: 9999,
            forward_move: 100,
            ..UserCmd::default()
        },
        // Already acknowledged by server (<= 1000): skipped.
        UserCmd {
            server_time: 980,
            forward_move: 100,
            ..UserCmd::default()
        },
        UserCmd {
            server_time: 1000,
            forward_move: 100,
            ..UserCmd::default()
        },
        // Three unacknowledged commands of 20ms each with forward_move = 50 -> +10 each.
        UserCmd {
            server_time: 1020,
            forward_move: 50,
            ..UserCmd::default()
        },
        UserCmd {
            server_time: 1040,
            forward_move: 50,
            ..UserCmd::default()
        },
        UserCmd {
            server_time: 1060,
            forward_move: 50,
            right_move: 25,
            ..UserCmd::default()
        },
    ];

    let predicted = state.predict_player_state(&snap_ps, &cmds, 1060, 100.0, &mut predictor);
    assert_eq!(
        predicted.replayed_cmds, 3,
        "only commands with server_time in (command_time, latest_time] should replay"
    );
    assert_eq!(
        predictor.steps, 3,
        "predictor invoked once per replayed cmd"
    );
    assert_eq!(
        predicted.ps.command_time, 1060,
        "predicted command_time advances to latest cmd"
    );
    assert_vec_approx(
        predicted.ps.origin,
        [40.0, 25.0, 0.0],
        "origin integrates all three replayed commands",
    );
    assert_eq!(
        predicted.overflow,
        PredictionOverflow::Normal,
        "6 commands must not trigger backup overflow"
    );
    assert_eq!(
        predicted.teleport,
        TeleportStatus::None,
        "initial prediction is not a teleport"
    );
}

#[test]
fn prediction_error_decay_converges_smoothly_to_zero() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    // Frame 1 at t=1000: snapshot at origin [0,0,0], replay cmd at 1020 -> [20,0,0].
    let mut snap1 = living_player([0.0, 0.0, 0.0]);
    snap1.command_time = 1000;
    let cmd1020 = UserCmd {
        server_time: 1020,
        forward_move: 100,
        ..UserCmd::default()
    };
    let r1 = state.predict_player_state(&snap1, &[cmd1020], 1000, 100.0, &mut predictor);
    assert_vec_approx(r1.ps.origin, [20.0, 0.0, 0.0], "frame 1 predicted origin");
    assert_vec_approx(r1.error_offset, [0.0, 0.0, 0.0], "frame 1 zero error");

    // Frame 2 at t=1020: server acknowledges cmd1020 but places player at [10,0,0]
    // (10-unit prediction error!). Client also submits cmd1040.
    let mut snap2 = living_player([10.0, 0.0, 0.0]);
    snap2.command_time = 1020;
    let cmd1040 = UserCmd {
        server_time: 1040,
        forward_move: 100,
        ..UserCmd::default()
    };
    let r2 = state.predict_player_state(&snap2, &[cmd1020, cmd1040], 1020, 100.0, &mut predictor);
    assert_approx(r2.miss_distance, 10.0, "detected 10-unit prediction miss");
    // Error recorded with old_time = 1000; at server_time = 1020, elapsed = 20ms -> frac = 0.8.
    assert_vec_approx(r2.ps.origin, [30.0, 0.0, 0.0], "frame 2 predicted origin");
    assert_vec_approx(
        r2.error_offset,
        [8.0, 0.0, 0.0],
        "frame 2 decayed error offset (0.8 * 10)",
    );

    // Frame 3 at t=1050: no new server disagreement -> elapsed = 50ms -> frac = 0.5 -> [5,0,0].
    let r3 = state.predict_player_state(&snap2, &[cmd1020, cmd1040], 1050, 100.0, &mut predictor);
    assert_approx(r3.miss_distance, 0.0, "frame 3 no new miss");
    assert_vec_approx(
        r3.error_offset,
        [5.0, 0.0, 0.0],
        "frame 3 decayed error offset (0.5 * 10)",
    );

    // Frame 4 at t=1080: elapsed = 80ms -> frac = 0.2 -> [2,0,0].
    let r4 = state.predict_player_state(&snap2, &[cmd1020, cmd1040], 1080, 100.0, &mut predictor);
    assert_vec_approx(
        r4.error_offset,
        [2.0, 0.0, 0.0],
        "frame 4 decayed error offset (0.2 * 10)",
    );

    // Frame 5 at t=1100: elapsed = 100ms == error_decay_ms -> fully converged to [0,0,0].
    let r5 = state.predict_player_state(&snap2, &[cmd1020, cmd1040], 1100, 100.0, &mut predictor);
    assert_vec_approx(
        r5.error_offset,
        [0.0, 0.0, 0.0],
        "frame 5 error fully decayed to zero",
    );

    // Standalone PredictionErrorDecay check with double miss accumulation & disabled decay.
    let mut decay = PredictionErrorDecay::new();
    let miss1 = decay.record_miss([10.0, 0.0, 0.0], 200, 200, 100.0);
    assert_approx(miss1, 10.0, "first miss length");
    let miss2 = decay.record_miss([4.0, 0.0, 0.0], 250, 250, 100.0);
    assert_approx(miss2, 4.0, "second miss length");
    // Remaining half of first miss (5.0) + second miss (4.0) = 9.0 at t=250.
    assert_vec_approx(
        decay.sample(250, 100.0),
        [9.0, 0.0, 0.0],
        "double decay combines scaled prior error with new delta",
    );
    assert_vec_approx(
        decay.sample(250, 0.0),
        [0.0, 0.0, 0.0],
        "error_decay_ms == 0 disables decay offset",
    );
}

#[test]
fn prediction_teleport_bit_suppresses_error_decay() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    // Frame 1: establish predicted origin [20, 0, 0] at command_time 1020.
    let mut snap1 = living_player([0.0, 0.0, 0.0]);
    snap1.command_time = 1000;
    let cmd1020 = UserCmd {
        server_time: 1020,
        forward_move: 100,
        ..UserCmd::default()
    };
    let _ = state.predict_player_state(&snap1, &[cmd1020], 1000, 100.0, &mut predictor);

    // Frame 2: inject an active error decay first so we prove teleport clears existing error too.
    let mut snap_miss = living_player([12.0, 0.0, 0.0]);
    snap_miss.command_time = 1020;
    let r_miss = state.predict_player_state(&snap_miss, &[cmd1020], 1010, 100.0, &mut predictor);
    assert!(
        vector_length(&r_miss.error_offset) > 1.0,
        "pre-teleport error offset should be active"
    );

    // Frame 3: server teleports player to [500, 300, 64] and toggles EF_TELEPORT_BIT.
    let mut snap_tele = living_player([500.0, 300.0, 64.0]);
    snap_tele.command_time = 1020;
    snap_tele.e_flags = EF_TELEPORT_BIT;
    let cmd1040 = UserCmd {
        server_time: 1040,
        forward_move: 0,
        ..UserCmd::default()
    };
    let r_tele =
        state.predict_player_state(&snap_tele, &[cmd1020, cmd1040], 1040, 100.0, &mut predictor);
    assert_eq!(
        r_tele.teleport,
        TeleportStatus::Teleported,
        "toggling EF_TELEPORT_BIT must trigger TeleportStatus::Teleported"
    );
    assert_approx(
        r_tele.miss_distance,
        0.0,
        "teleport must not record a prediction miss",
    );
    assert_vec_approx(
        r_tele.error_offset,
        [0.0, 0.0, 0.0],
        "teleport must clear all prediction error decay immediately",
    );
    assert_vec_approx(
        r_tele.ps.origin,
        [500.0, 300.0, 64.0],
        "predicted origin snaps directly to teleport destination",
    );

    // Frame 4: keeping EF_TELEPORT_BIT steady resumes normal error detection.
    let mut snap_after = living_player([515.0, 300.0, 64.0]);
    snap_after.command_time = 1040;
    snap_after.e_flags = EF_TELEPORT_BIT;
    let r_after = state.predict_player_state(&snap_after, &[cmd1040], 1050, 100.0, &mut predictor);
    assert_eq!(
        r_after.teleport,
        TeleportStatus::None,
        "steady EF_TELEPORT_BIT is not a new teleport"
    );
    assert_approx(
        r_after.miss_distance,
        15.0,
        "normal miss detection resumes after teleport frame",
    );
}

#[test]
fn prediction_backup_overflow_freezes_at_last_valid_state() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    let mut snap_init = living_player([5.0, 0.0, 0.0]);
    snap_init.command_time = 100;
    let _ = state.predict_player_state(&snap_init, &[], 100, 100.0, &mut predictor);

    // Build a full 64-command window whose oldest command (200) is already newer than snap (100)
    // and older than server_time (2000).
    let cmds: Vec<UserCmd> = (0..MAX_PREDICT_CMDS)
        .map(|i| UserCmd {
            server_time: 200 + i32::try_from(i).unwrap_or(0) * 10,
            forward_move: 100,
            ..UserCmd::default()
        })
        .collect();

    let res = state.predict_player_state(&snap_init, &cmds, 2000, 100.0, &mut predictor);
    assert_eq!(
        res.overflow,
        PredictionOverflow::ExceededBackup,
        "full 64-cmd window past snap command_time must report overflow"
    );
    assert_eq!(
        res.replayed_cmds, 0,
        "overflow must freeze instead of replaying partial history"
    );
    assert_vec_approx(
        res.ps.origin,
        [5.0, 0.0, 0.0],
        "frozen origin remains at last valid predicted state",
    );
}

#[test]
fn interpolate_player_state_handles_lerp_bob_wrap_and_grab_angles() {
    let mut state = CgPredictState::new();
    let mut snap = living_player([0.0, 0.0, 0.0]);
    snap.bob_cycle = 250;
    snap.viewangles = [0.0, 350.0, 0.0];
    snap.velocity = [100.0, 0.0, 0.0];

    let mut next = living_player([100.0, 200.0, 50.0]);
    next.bob_cycle = 10; // wraps across 256 (delta = 16)
    next.viewangles = [20.0, 10.0, 0.0]; // shortest arc across 360 -> 0
    next.velocity = [300.0, 0.0, 0.0];

    let mid = state.interpolate_player_state(
        &snap,
        1000,
        Some(&next),
        1100,
        1050,
        InterpolateAngleMode::Interpolate,
    );
    assert_vec_approx(
        mid.origin,
        [50.0, 100.0, 25.0],
        "midpoint interpolated origin",
    );
    assert_vec_approx(
        mid.velocity,
        [200.0, 0.0, 0.0],
        "midpoint interpolated velocity",
    );
    assert_eq!(
        mid.bob_cycle, 258,
        "bobCycle wraps across 256 smoothly (250 + 0.5 * 16 = 258)"
    );
    assert_approx(mid.viewangles[PITCH], 10.0, "interpolated pitch");
    assert_approx(
        mid.viewangles[YAW],
        360.0,
        "interpolated yaw follows shortest arc through 360/0",
    );

    // GrabLatestCmd overrides angles directly from local UserCmd.
    let cmd = UserCmd {
        angles: [0, angle_to_short(90.0), 0],
        ..UserCmd::default()
    };
    let grabbed = state.interpolate_player_state(
        &snap,
        1000,
        Some(&next),
        1100,
        1050,
        InterpolateAngleMode::GrabLatestCmd(cmd),
    );
    assert_approx(
        grabbed.viewangles[YAW],
        90.0,
        "GrabLatestCmd updates yaw from UserCmd",
    );
}

#[test]
fn cg_point_contents_and_cg_trace_over_solid_entity_aabbs() {
    // Encode a 16x16x(24 down, 32 up) bbox like Q3's SV_LinkEntity.
    let encoded_solid = 16 | (24 << 8) | ((32 + 32) << 16);
    let es = EntityState {
        number: 7,
        origin: [100.0, 0.0, 0.0],
        solid: encoded_solid,
        ..EntityState::default()
    };
    let decoded = SolidEntity::from_entity_state(&es);
    assert!(decoded.is_some(), "non-zero solid EntityState must decode");

    let near_wall = SolidEntity::aabb(
        10,
        [60.0, 0.0, 0.0],
        [-10.0, -30.0, -30.0],
        [10.0, 30.0, 30.0],
        CONTENTS_SOLID,
    );
    let far_wall = SolidEntity::aabb(
        11,
        [120.0, 0.0, 0.0],
        [-10.0, -30.0, -30.0],
        [10.0, 30.0, 30.0],
        CONTENTS_SOLID,
    );
    let pool = SolidEntity::aabb(
        12,
        [0.0, 0.0, -20.0],
        [-20.0, -20.0, -20.0],
        [20.0, 20.0, 20.0],
        CONTENTS_WATER,
    );

    let entities = [far_wall, near_wall, pool];
    let world = CgCollisionWorld::new(None, &entities);

    // Point contents inside water volume vs dry air vs skipped entity.
    let wet = cg_point_contents(&world, [0.0, 0.0, -10.0], -1);
    assert!(wet.is_water(), "point inside water AABB reports water");
    assert_eq!(
        wet.water_status(),
        WaterStatus::Underwater,
        "water status is Underwater"
    );
    let skipped = cg_point_contents(&world, [0.0, 0.0, -10.0], 12);
    assert_eq!(
        skipped.raw(),
        0,
        "pass_entity_num skips matching solid entity"
    );

    // Box trace hits near_wall (entity 10) before far_wall (entity 11).
    let hit_near = cg_trace(
        &world,
        [0.0, 0.0, 0.0],
        [-4.0; 3],
        [4.0; 3],
        [200.0, 0.0, 0.0],
        -1,
        MASK_SOLID,
    );
    assert_eq!(hit_near.entity_num, 10, "closer solid entity wins trace");
    assert!(
        hit_near.trace.fraction < 0.3,
        "expected hit near x=46, got fraction {}",
        hit_near.trace.fraction
    );
    // Near wall min X is 50; moving box max X is +4; SURFACE_CLIP_EPSILON is 0.125 -> x = 45.875.
    assert_approx(hit_near.trace.endpos[0], 45.875, "hit X stops outside wall");

    // Skipping entity 10 lets the trace proceed to entity 11 (min X = 110 -> x = 105.875).
    let hit_far = cg_trace(
        &world,
        [0.0, 0.0, 0.0],
        [-4.0; 3],
        [4.0; 3],
        [200.0, 0.0, 0.0],
        10,
        MASK_SOLID,
    );
    assert_eq!(
        hit_far.entity_num, 11,
        "skipping entity 10 hits entity 11 behind it"
    );
    assert_approx(hit_far.trace.endpos[0], 105.875, "far wall hit X");

    // Unobstructed trace reports ENTITYNUM_NONE and fraction 1.0.
    let miss = cg_trace(
        &world,
        [0.0, 100.0, 0.0],
        [-4.0; 3],
        [4.0; 3],
        [200.0, 100.0, 0.0],
        -1,
        MASK_SOLID,
    );
    assert_eq!(
        miss.entity_num, ENTITYNUM_NONE,
        "miss returns ENTITYNUM_NONE"
    );
    assert_approx(miss.trace.fraction, 1.0, "miss fraction is 1.0");
}

#[test]
fn calc_vrect_100_50_clamped_30_and_intermission() {
    let mut cfg = ViewConfig {
        screen_width: 640,
        screen_height: 480,
        view_size_pct: 100,
        ..ViewConfig::default()
    };

    let full = calc_vrect(&cfg, PM_NORMAL);
    assert_eq!(
        (full.x, full.y, full.width, full.height),
        (0, 0, 640, 480),
        "100% viewsize fills 640x480"
    );

    cfg.view_size_pct = 50;
    let half = calc_vrect(&cfg, PM_NORMAL);
    assert_eq!(
        (half.x, half.y, half.width, half.height),
        (160, 120, 320, 240),
        "50% viewsize centers 320x240 in 640x480"
    );

    // Below minimum (10%) clamps to 30% -> 192x144 centered at (224, 168).
    cfg.view_size_pct = 10;
    let clamped_low = calc_vrect(&cfg, PM_NORMAL);
    assert_eq!(
        (
            clamped_low.x,
            clamped_low.y,
            clamped_low.width,
            clamped_low.height
        ),
        (224, 168, 192, 144),
        "viewsize < 30 clamps to 30%"
    );

    // Above maximum (140%) clamps to 100%.
    cfg.view_size_pct = 140;
    let clamped_high = calc_vrect(&cfg, PM_NORMAL);
    assert_eq!(
        (
            clamped_high.x,
            clamped_high.y,
            clamped_high.width,
            clamped_high.height
        ),
        (0, 0, 640, 480),
        "viewsize > 100 clamps to 100%"
    );

    // Intermission always overrides viewsize to 100%.
    cfg.view_size_pct = 30;
    let intermission = calc_vrect(&cfg, PM_INTERMISSION);
    assert_eq!(
        (
            intermission.x,
            intermission.y,
            intermission.width,
            intermission.height
        ),
        (0, 0, 640, 480),
        "PM_INTERMISSION forces 100% viewport"
    );

    // Odd result dimensions are rounded down to even pixels (& ~1).
    let odd_cfg = ViewConfig {
        screen_width: 100,
        screen_height: 100,
        view_size_pct: 35,
        ..ViewConfig::default()
    };
    let odd = calc_vrect(&odd_cfg, PM_NORMAL);
    assert_eq!(odd.width, 34, "odd width 35 masks to even 34");
    assert_eq!(odd.height, 34, "odd height 35 masks to even 34");
    assert_eq!(odd.x, 33, "centered x for 34 inside 100");
    assert_eq!(odd.y, 33, "centered y for 34 inside 100");
}

#[test]
fn calc_fov_standard_90_at_4x3_and_16x9() {
    let world = CgCollisionWorld::empty();

    // 4:3 (640x480), fov = 90 -> fov_x = 90.0, fov_y = 73.7398.
    let cfg_4x3 = ViewConfig {
        fov: 90.0,
        screen_width: 640,
        screen_height: 480,
        fov_scaling: FovScaling::Reference4x3,
        ..ViewConfig::default()
    };
    let rect_4x3 = calc_vrect(&cfg_4x3, PM_NORMAL);
    let fov_4x3 = calc_fov(&cfg_4x3, PM_NORMAL, &rect_4x3, &world, [0.0; 3], 1000);
    assert_approx(fov_4x3.fov_x, 90.0, "4:3 fov_x");
    assert_approx(fov_4x3.fov_y, 73.739_79, "4:3 fov_y");
    assert_eq!(fov_4x3.water, WaterStatus::Dry, "dry air water status");
    assert_approx(fov_4x3.zoom_sensitivity, 1.0, "unzoomed sensitivity");

    // 16:9 (1920x1080) with 4:3 reference scaling (Hor+):
    // vertical FOV stays 73.7398 deg, horizontal FOV expands to ~106.2602 deg.
    let cfg_16x9 = ViewConfig {
        fov: 90.0,
        screen_width: 1920,
        screen_height: 1080,
        fov_scaling: FovScaling::Reference4x3,
        ..ViewConfig::default()
    };
    let rect_16x9 = calc_vrect(&cfg_16x9, PM_NORMAL);
    let fov_16x9 = calc_fov(&cfg_16x9, PM_NORMAL, &rect_16x9, &world, [0.0; 3], 1000);
    assert_approx(fov_16x9.fov_x, 106.260_21, "16:9 Hor+ fov_x");
    assert_approx(fov_16x9.fov_y, 73.739_79, "16:9 Hor+ preserves 4:3 fov_y");
    let aspect_ratio =
        (fov_16x9.fov_x * 0.5).to_radians().tan() / (fov_16x9.fov_y * 0.5).to_radians().tan();
    assert_approx(
        aspect_ratio,
        16.0 / 9.0,
        "16:9 projection aspect preserves square pixels",
    );

    // Vanilla Q3A fixed-horizontal mode at 16:9 keeps fov_x = 90.0, fov_y = 58.7155.
    let cfg_vanilla = ViewConfig {
        fov_scaling: FovScaling::VanillaHorizontal,
        ..cfg_16x9
    };
    let fov_vanilla = calc_fov(&cfg_vanilla, PM_NORMAL, &rect_16x9, &world, [0.0; 3], 1000);
    assert_approx(fov_vanilla.fov_x, 90.0, "16:9 vanilla fov_x");
    assert_approx(fov_vanilla.fov_y, 58.715_51, "16:9 vanilla fov_y");

    // DF_FIXED_FOV forces 90 deg even when user sets 120 deg.
    let cfg_fixed = ViewConfig {
        fov: 120.0,
        fixed_fov: FixedFovMode::Fixed90,
        ..cfg_4x3
    };
    let fov_fixed = calc_fov(&cfg_fixed, PM_NORMAL, &rect_4x3, &world, [0.0; 3], 1000);
    assert_approx(fov_fixed.fov_x, 90.0, "DF_FIXED_FOV clamps to 90");
}

#[test]
fn calc_fov_zoom_interpolation_at_0_75_150ms_and_zoom_out() {
    let world = CgCollisionWorld::empty();
    let mut cfg = ViewConfig {
        fov: 90.0,
        zoom_fov: 22.5,
        screen_width: 640,
        screen_height: 480,
        ..ViewConfig::default()
    };
    let rect = calc_vrect(&cfg, PM_NORMAL);

    // Zoom in starting at t = 1000ms.
    cfg.zoom_state.zoom_down(1000);
    assert_eq!(
        cfg.zoom_state,
        ZoomState::ZoomingIn {
            start_time_ms: 1000
        },
        "zoom_down enters ZoomingIn"
    );

    let at_0 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 1000);
    assert_approx(at_0.fov_x, 90.0, "zoom in at dt=0ms starts at 90.0");

    let at_75 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 1075);
    assert_approx(at_75.fov_x, 56.25, "zoom in at dt=75ms is midpoint 56.25");

    let at_150 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 1150);
    assert_approx(at_150.fov_x, 22.5, "zoom in at dt=150ms reaches 22.5");
    assert_approx(
        at_150.zoom_sensitivity,
        at_150.fov_y / 75.0,
        "zoom sensitivity scales with zoomed fov_y / 75",
    );

    let at_300 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 1300);
    assert_approx(at_300.fov_x, 22.5, "zoom in past 150ms stays at 22.5");

    // Zoom out starting at t = 2000ms.
    cfg.zoom_state.zoom_up(2000);
    let out_0 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 2000);
    assert_approx(out_0.fov_x, 22.5, "zoom out at dt=0ms starts at 22.5");
    assert_approx(out_0.zoom_sensitivity, 1.0, "zoom out resets sensitivity");

    let out_75 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 2075);
    assert_approx(out_75.fov_x, 56.25, "zoom out at dt=75ms is midpoint 56.25");

    let out_150 = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0; 3], 2150);
    assert_approx(out_150.fov_x, 90.0, "zoom out at dt=150ms returns to 90.0");
}

#[test]
fn calc_fov_underwater_wave_distortion() {
    let water_box = [SolidEntity::aabb(
        1,
        [0.0, 0.0, 0.0],
        [-100.0; 3],
        [100.0; 3],
        CONTENTS_WATER,
    )];
    let world = CgCollisionWorld::new(None, &water_box);
    let cfg = ViewConfig::default();
    let rect = calc_vrect(&cfg, PM_NORMAL);

    let dry = calc_fov(&cfg, PM_NORMAL, &rect, &world, [250.0, 0.0, 0.0], 625);
    assert_eq!(dry.water, WaterStatus::Dry, "outside water box is dry");

    // WAVE_FREQUENCY = 0.4 Hz -> period = 2500ms; peak +1 at 625ms, trough -1 at 1875ms.
    let peak = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0, 0.0, 0.0], 625);
    assert_eq!(
        peak.water,
        WaterStatus::Underwater,
        "inside water box is underwater"
    );
    assert_approx(
        peak.fov_x,
        dry.fov_x + 1.0,
        "underwater peak adds +1.0 deg to fov_x",
    );
    assert_approx(
        peak.fov_y,
        dry.fov_y - 1.0,
        "underwater peak subtracts -1.0 deg from fov_y",
    );

    let trough = calc_fov(&cfg, PM_NORMAL, &rect, &world, [0.0, 0.0, 0.0], 1875);
    assert_approx(
        trough.fov_x,
        dry.fov_x - 1.0,
        "underwater trough subtracts 1.0 deg from fov_x",
    );
    assert_approx(
        trough.fov_y,
        dry.fov_y + 1.0,
        "underwater trough adds 1.0 deg to fov_y",
    );
}

#[test]
fn first_person_step_smoothing_land_deflection_and_duck_viewheight() {
    let cfg = ViewConfig {
        bob_up: 0.0,
        bob_pitch: 0.0,
        bob_roll: 0.0,
        run_pitch: 0.0,
        run_roll: 0.0,
        ..ViewConfig::default()
    };
    let ps = living_player([0.0, 0.0, 100.0]);

    // 1. Stair step-up smoothing over STEP_TIME (200ms).
    let mut step_state = CgViewState::new();
    step_state.record_step(1000, 16.0);
    assert_approx(step_state.step_change, 16.0, "recorded 16-unit step");

    let mut org0 = ps.origin;
    let mut ang0 = [0.0; 3];
    offset_first_person_view(&step_state, &ps, &cfg, 1000, &mut org0, &mut ang0);
    // base 100 + viewheight 26 - 16 * (200/200) = 110.
    assert_approx(org0[2], 110.0, "step smoothing at dt=0ms offsets full -16");

    let mut org_mid = ps.origin;
    let mut ang_mid = [0.0; 3];
    offset_first_person_view(&step_state, &ps, &cfg, 1100, &mut org_mid, &mut ang_mid);
    // base 100 + 26 - 16 * (100/200) = 118.
    assert_approx(org_mid[2], 118.0, "step smoothing at dt=100ms offsets -8");

    let mut org_done = ps.origin;
    let mut ang_done = [0.0; 3];
    offset_first_person_view(&step_state, &ps, &cfg, 1200, &mut org_done, &mut ang_done);
    assert_approx(
        org_done[2],
        126.0,
        "step smoothing at dt=200ms fully completed",
    );

    // Consecutive steps accumulate and clamp to MAX_STEP_CHANGE (32.0).
    step_state.record_step(1050, 16.0);
    step_state.record_step(1050, 16.0);
    assert_approx(
        step_state.step_change,
        MAX_STEP_CHANGE,
        "accumulated step clamps to MAX_STEP_CHANGE",
    );

    // 2. Landing deflection (0..150ms) and return (150..450ms).
    let mut land_state = CgViewState::new();
    land_state.record_land(2000, -16.0);

    let mut land_peak = ps.origin;
    let mut ang = [0.0; 3];
    offset_first_person_view(&land_state, &ps, &cfg, 2150, &mut land_peak, &mut ang);
    assert_approx(
        land_peak[2],
        110.0,
        "landing peaks at full -16 deflection at dt=150ms",
    );

    let mut land_half_ret = ps.origin;
    offset_first_person_view(&land_state, &ps, &cfg, 2300, &mut land_half_ret, &mut ang);
    assert_approx(
        land_half_ret[2],
        118.0,
        "landing halfway back (-8) at dt=300ms",
    );

    let mut land_done = ps.origin;
    offset_first_person_view(&land_state, &ps, &cfg, 2450, &mut land_done, &mut ang);
    assert_approx(land_done[2], 126.0, "landing fully returned at dt=450ms");

    // 3. Ducking viewheight transition (26 -> 12 over DUCK_TIME = 100ms).
    let mut duck_state = CgViewState::new();
    duck_state.record_duck(3000, DEFAULT_VIEWHEIGHT, CROUCH_VIEWHEIGHT);
    let mut crouched_ps = ps;
    crouched_ps.viewheight = CROUCH_VIEWHEIGHT;
    crouched_ps.pm_flags = PMF_DUCKED;

    let mut duck_start = crouched_ps.origin;
    offset_first_person_view(
        &duck_state,
        &crouched_ps,
        &cfg,
        3000,
        &mut duck_start,
        &mut ang,
    );
    // 100 + 12 - (-14) * 1.0 = 126 (starts smoothly at old standing height).
    assert_approx(
        duck_start[2],
        126.0,
        "duck start preserves standing eye height at dt=0ms",
    );

    let mut duck_mid = crouched_ps.origin;
    offset_first_person_view(
        &duck_state,
        &crouched_ps,
        &cfg,
        3050,
        &mut duck_mid,
        &mut ang,
    );
    assert_approx(duck_mid[2], 119.0, "duck midpoint at dt=50ms");

    let mut duck_end = crouched_ps.origin;
    offset_first_person_view(
        &duck_state,
        &crouched_ps,
        &cfg,
        3100,
        &mut duck_end,
        &mut ang,
    );
    assert_approx(
        duck_end[2],
        112.0,
        "duck finishes at CROUCH_VIEWHEIGHT (12) at dt=100ms",
    );
}

#[test]
fn first_person_bob_cycle_and_run_tilt() {
    let cfg = ViewConfig::default();
    let mut view_state = CgViewState::new();

    // Moving forward at 320 u/s at peak bob phase (bobCycle = 64 -> sin(64/127*pi) ~ 1.0).
    let mut ps = living_player([0.0, 0.0, 0.0]);
    ps.velocity = [320.0, 0.0, 0.0];
    ps.bob_cycle = 64; // half-cycle 0 (even)
    view_state.update_bob_from_ps(&ps);
    assert_eq!(view_state.bob_cycle, 0, "bobCycle 64 is cycle 0");
    assert!(
        view_state.bob_frac_sin > 0.99,
        "bobCycle 64 is near sin(pi/2) == 1.0, got {}",
        view_state.bob_frac_sin
    );
    assert_approx(view_state.xyspeed, 320.0, "xyspeed equals 320");

    let mut org_even = ps.origin;
    let mut ang_even = [0.0; 3];
    offset_first_person_view(&view_state, &ps, &cfg, 1000, &mut org_even, &mut ang_even);
    // Vertical bob: 1.0 * 320 * 0.005 = 1.6 -> z = 26 + 1.6 = 27.6.
    assert!(
        org_even[2] > 27.5 && org_even[2] < 27.7,
        "bob height raises eye z to ~27.6, got {}",
        org_even[2]
    );
    // Pitch gets run_pitch (320 * 0.002 = 0.64) + bob_pitch (1.0 * 0.002 * 320 = 0.64) ~ 1.28.
    assert!(
        ang_even[PITCH] > 1.25 && ang_even[PITCH] < 1.30,
        "forward velocity + bob pitch tilts pitch to ~1.28, got {}",
        ang_even[PITCH]
    );
    // Roll bob is positive on cycle 0: +1.0 * 0.002 * 320 ~ +0.64.
    assert!(
        ang_even[ROLL] > 0.60,
        "cycle 0 roll bob is positive, got {}",
        ang_even[ROLL]
    );

    // Odd half-cycle (bobCycle = 128 + 64 = 192) flips roll bob sign.
    ps.bob_cycle = 192;
    view_state.update_bob_from_ps(&ps);
    assert_eq!(view_state.bob_cycle, 1, "bobCycle 192 is cycle 1");
    let mut org_odd = ps.origin;
    let mut ang_odd = [0.0; 3];
    offset_first_person_view(&view_state, &ps, &cfg, 1000, &mut org_odd, &mut ang_odd);
    assert_approx(
        ang_odd[ROLL],
        -ang_even[ROLL],
        "odd bob cycle negates roll bob",
    );

    // Crouching triples bob pitch/roll contribution.
    let mut crouch_ps = ps;
    crouch_ps.pm_flags = PMF_DUCKED;
    let mut org_cr = crouch_ps.origin;
    let mut ang_cr = [0.0; 3];
    offset_first_person_view(
        &view_state,
        &crouch_ps,
        &cfg,
        1000,
        &mut org_cr,
        &mut ang_cr,
    );
    assert_approx(
        ang_cr[ROLL],
        ang_odd[ROLL] * 3.0,
        "PMF_DUCKED triples roll bob",
    );
}

#[test]
fn first_person_damage_kick_and_dead_view() {
    let cfg = ViewConfig::default();

    // Damage feedback centered kick (255, 255) peaks at DAMAGE_DEFLECT_TIME (100ms).
    let mut dmg_state = CgViewState::new();
    let identity_axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    dmg_state.apply_damage_feedback(1000, 255, 255, 30, 100, &identity_axis);
    assert_approx(dmg_state.damage_value, 10.0, "damage kick clamped to 10.0");
    assert_approx(dmg_state.v_dmg_pitch, -10.0, "centered damage pitches -10");

    let stationary = living_player([0.0; 3]);
    let mut dmg_org = stationary.origin;
    let mut dmg_ang = [0.0; 3];
    offset_first_person_view(
        &dmg_state,
        &stationary,
        &cfg,
        1100,
        &mut dmg_org,
        &mut dmg_ang,
    );
    assert_approx(
        dmg_ang[PITCH],
        -10.0,
        "damage kick reaches full -10 pitch at dt=100ms",
    );

    // Halfway through return phase (dt = 100 + 200 = 300ms): -5 pitch.
    let mut dmg_ret_org = stationary.origin;
    let mut dmg_ret_ang = [0.0; 3];
    offset_first_person_view(
        &dmg_state,
        &stationary,
        &cfg,
        1300,
        &mut dmg_ret_org,
        &mut dmg_ret_ang,
    );
    assert_approx(
        dmg_ret_ang[PITCH],
        -5.0,
        "damage kick returns halfway to -5 pitch at dt=300ms",
    );

    // Dead player camera snaps to fixed pitch -15, roll 40, yaw = STAT_DEAD_YAW.
    let mut dead_ps = PlayerState {
        pm_type: PM_DEAD,
        viewheight: -16,
        ..PlayerState::default()
    };
    dead_ps.stats[STAT_HEALTH] = 0;
    dead_ps.stats[STAT_DEAD_YAW] = 135;
    let mut dead_org = [0.0, 0.0, 50.0];
    let mut dead_ang = [0.0; 3];
    offset_first_person_view(
        &dmg_state,
        &dead_ps,
        &cfg,
        1100,
        &mut dead_org,
        &mut dead_ang,
    );
    assert_approx(dead_ang[PITCH], -15.0, "dead pitch is -15");
    assert_approx(dead_ang[ROLL], 40.0, "dead roll is 40");
    assert_approx(dead_ang[YAW], 135.0, "dead yaw faces STAT_DEAD_YAW");
    assert_approx(dead_org[2], 34.0, "dead vieworg adds DEAD_VIEWHEIGHT (-16)");
}

#[test]
fn calc_view_values_populates_refdef_stereo_and_hyperspace() {
    let mut view_state = CgViewState::new();
    view_state.hyperspace = HyperspaceMode::Hyperspace;

    let mut ps = living_player([100.0, 200.0, 50.0]);
    ps.viewangles = [0.0, 90.0, 0.0]; // facing +Y

    let cfg = ViewConfig {
        screen_width: 1280,
        screen_height: 720,
        stereo_separation: 4.0,
        ..ViewConfig::default()
    };
    let world = CgCollisionWorld::empty();

    let center = calc_view_values(
        &mut view_state,
        &ps,
        &cfg,
        &world,
        [2.0, 0.0, 0.0],
        5000,
        StereoFrame::Center,
    );
    assert_eq!(center.refdef.width, 1280, "refdef width");
    assert_eq!(center.refdef.height, 720, "refdef height");
    assert_eq!(center.refdef.time, 5000, "refdef time");
    assert_eq!(
        center.refdef.rdflags,
        RDF_NOWORLDMODEL | RDF_HYPERSPACE,
        "hyperspace rdflags set"
    );
    assert_vec_approx(
        center.refdef.vieworg,
        [102.0, 200.0, 76.0],
        "center vieworg includes origin + error_offset + viewheight",
    );
    // Facing +Y: forward = [0,1,0], left = [-1,0,0], up = [0,0,1].
    assert_vec_approx(center.refdef.viewaxis[0], [0.0, 1.0, 0.0], "forward axis");
    assert_vec_approx(center.refdef.viewaxis[1], [-1.0, 0.0, 0.0], "left axis");
    assert_vec_approx(center.refdef.viewaxis[2], [0.0, 0.0, 1.0], "up axis");
    assert_approx(
        dot_product(&center.refdef.viewaxis[0], &center.refdef.viewaxis[1]),
        0.0,
        "viewaxis is orthogonal",
    );

    let left = calc_view_values(
        &mut view_state,
        &ps,
        &cfg,
        &world,
        [2.0, 0.0, 0.0],
        5000,
        StereoFrame::Left,
    );
    let right = calc_view_values(
        &mut view_state,
        &ps,
        &cfg,
        &world,
        [2.0, 0.0, 0.0],
        5000,
        StereoFrame::Right,
    );
    let eye_sep = vector_length(&vector_subtract(
        &left.refdef.vieworg,
        &right.refdef.vieworg,
    ));
    assert_approx(
        eye_sep,
        4.0,
        "left and right eyes separated by stereo_separation",
    );
}

#[test]
fn buffered_sounds_fifo_throttle_and_wraparound() {
    let mut view_state = CgViewState::new();

    // Zero handle is ignored; valid handles queue in FIFO order.
    add_buffered_sound(&mut view_state, 0);
    assert_eq!(view_state.buffered_sound_count(), 0, "zero sfx ignored");
    add_buffered_sound(&mut view_state, 101);
    add_buffered_sound(&mut view_state, 102);
    assert_eq!(view_state.buffered_sound_count(), 2, "two sounds queued");

    assert_eq!(
        view_state.poll_buffered_sound(1000),
        Some(101),
        "first buffered announcer sound plays immediately"
    );
    assert_eq!(
        view_state.poll_buffered_sound(1000 + BUFFERED_SOUND_INTERVAL_MS),
        None,
        "second sound held until time strictly exceeds 750ms cooldown"
    );
    assert_eq!(
        view_state.poll_buffered_sound(1000 + BUFFERED_SOUND_INTERVAL_MS + 1),
        Some(102),
        "second buffered sound plays after cooldown expires"
    );
    assert_eq!(
        view_state.poll_buffered_sound(5000),
        None,
        "empty buffer returns None"
    );

    // Ring buffer wraparound stress test (> MAX_SOUNDBUFFER pushes must never panic).
    for i in 1..=(i32::try_from(MAX_SOUNDBUFFER).unwrap_or(20) + 5) {
        add_buffered_sound(&mut view_state, i);
    }
    assert_eq!(
        view_state.buffered_sound_count(),
        MAX_SOUNDBUFFER - 1,
        "ring buffer caps cleanly without out-of-bounds panic"
    );
}

#[test]
fn draw_active_frame_skips_inactive_snapshots() {
    let mut renderer = RecordingRenderer::default();
    let mut predict_state = CgPredictState::new();
    let mut view_state = CgViewState::new();
    let mut predictor = LinearPredictor::new();
    let world = CgCollisionWorld::empty();
    let cfg = ViewConfig::default();

    let inactive_snap = CgameSnapshot {
        snap_flags: SNAPFLAG_NOT_ACTIVE,
        ..CgameSnapshot::default()
    };
    let inactive_out = draw_active_frame(
        &mut renderer,
        &mut predict_state,
        &mut view_state,
        &inactive_snap,
        &[],
        &ActiveFrameContext {
            server_time: 1000,
            stereo_view: StereoFrame::Center,
            error_decay_ms: 100.0,
            config: &cfg,
            world: &world,
            blood_shader: QHandle::new(5),
        },
        &mut predictor,
    );
    assert_eq!(
        inactive_out.status,
        ActiveFrameStatus::NotActive,
        "SNAPFLAG_NOT_ACTIVE skips rendering"
    );
    assert_eq!(renderer.cleared_count, 1, "scene cleared");
    assert!(
        renderer.rendered_refdefs.is_empty(),
        "render_scene not called for inactive snapshot"
    );
}

#[test]
fn draw_active_frame_renders_scene_transitions_and_damage_blend() {
    let mut renderer = RecordingRenderer::default();
    let mut predict_state = CgPredictState::new();
    let mut view_state = CgViewState::new();
    let mut predictor = LinearPredictor::new();
    add_buffered_sound(&mut view_state, 77);

    let world = CgCollisionWorld::empty();
    let cfg = ViewConfig::default();
    let make_ctx = |server_time: i32| ActiveFrameContext {
        server_time,
        stereo_view: StereoFrame::Center,
        error_decay_ms: 100.0,
        config: &cfg,
        world: &world,
        blood_shader: QHandle::new(5),
    };

    // Frame 1: active snapshot with living player.
    let mut ps = living_player([0.0, 0.0, 0.0]);
    ps.command_time = 1000;
    let mut snap = CgameSnapshot {
        server_time: 1000,
        areamask: [0xaa; 32],
        ps,
        ..CgameSnapshot::default()
    };
    let cmd1 = UserCmd {
        server_time: 1020,
        forward_move: 50,
        ..UserCmd::default()
    };
    let out1 = draw_active_frame(
        &mut renderer,
        &mut predict_state,
        &mut view_state,
        &snap,
        &[cmd1],
        &make_ctx(1020),
        &mut predictor,
    );
    assert_eq!(out1.status, ActiveFrameStatus::Rendered, "frame 1 rendered");
    assert_eq!(
        out1.buffered_sound,
        Some(77),
        "buffered announcer sound popped on active frame"
    );
    assert_eq!(
        renderer.rendered_refdefs.len(),
        1,
        "render_scene called once"
    );
    assert_eq!(
        renderer.rendered_refdefs[0].areamask, [0xaa; 32],
        "snapshot areamask copied into refdef"
    );

    // Frame 2: trigger damage, step, and fall transitions; Frame 3 verifies damage blend sprite.
    snap.ps.damage_event = 1;
    snap.ps.damage_yaw = 255;
    snap.ps.damage_pitch = 255;
    snap.ps.damage_count = 25;
    snap.ps.event_sequence = 2;
    snap.ps.events = [EV_STEP_8, EV_FALL_MEDIUM];

    let _ = draw_active_frame(
        &mut renderer,
        &mut predict_state,
        &mut view_state,
        &snap,
        &[cmd1],
        &make_ctx(1120),
        &mut predictor,
    );
    assert_approx(
        view_state.step_change,
        8.0,
        "EV_STEP_8 recorded by transition",
    );
    assert_approx(
        view_state.land_change,
        -16.0,
        "EV_FALL_MEDIUM recorded by transition",
    );

    let _ = draw_active_frame(
        &mut renderer,
        &mut predict_state,
        &mut view_state,
        &snap,
        &[cmd1],
        &make_ctx(1220),
        &mut predictor,
    );
    assert_eq!(
        renderer.entities.len(),
        1,
        "first-person damage blend blob submitted to RefExport"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Sprite,
        "damage blend blob is an RT_SPRITE"
    );
}

#[test]
fn third_person_camera_clips_against_synthetic_wall() {
    // Wall located at X in [-30, -10], right behind player at X = 0 facing +X (yaw = 0).
    let wall = [SolidEntity::aabb(
        1,
        [-20.0, 0.0, 26.0],
        [-10.0, -100.0, -100.0],
        [10.0, 100.0, 100.0],
        CONTENTS_SOLID,
    )];
    let world = CgCollisionWorld::new(None, &wall);
    let ps = living_player([0.0, 0.0, 0.0]);
    let cfg = ViewConfig {
        third_person: CameraMode::ThirdPerson,
        third_person_range: 60.0,
        third_person_angle: 0.0,
        camera_collision: CameraCollisionMode::ClipToWorld,
        ..ViewConfig::default()
    };

    let mut cam_org = ps.origin;
    let mut cam_ang = [0.0, 0.0, 0.0]; // facing +X, camera tries to go to X = -60
    let clip = offset_third_person_view(&ps, &cfg, &world, &mut cam_org, &mut cam_ang);

    assert!(
        matches!(clip, ThirdPersonClip::Clipped { fraction } if fraction > 0.0 && fraction < 1.0),
        "wall behind player must clip third-person camera, got {clip:?}"
    );
    // Wall front face is X = -10, camera half-width is 4 -> camera X must remain >= -6.0.
    assert!(
        cam_org[0] >= -6.0,
        "camera pulled forward in front of wall X=-10 with 4-unit margin, got X={}",
        cam_org[0]
    );
    assert!(
        !cg_point_contents(&world, cam_org, -1).is_solid(),
        "clipped camera position must not lie inside solid geometry"
    );
}

fn load_q3dm1_clip_map() -> Option<ClipMap> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping third_person_camera_collision_against_q3dm1_walls: {DEFAULT_BASEDIR} missing"
        );
        return None;
    }
    let paks = match PakSet::open(basedir) {
        Ok(paks) => paks,
        Err(err) => {
            eprintln!("skipping q3dm1 test (could not open pk3 archives): {err}");
            return None;
        }
    };
    let bytes = match paks.load_bsp("q3dm1") {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("skipping q3dm1 test (maps/q3dm1.bsp absent): {err}");
            return None;
        }
    };
    match ClipMap::load(&bytes) {
        Ok(map) => Some(map),
        Err(err) => panic!("failed to parse maps/q3dm1.bsp collision map: {err}"),
    }
}

fn find_nearest_wall_from_eye(world: &CgCollisionWorld<'_>, eye: Vec3) -> Option<(f32, Vec3, f32)> {
    let mut best_wall: Option<(f32, Vec3, f32)> = None;
    for step in 0..8 {
        let yaw_deg = f32::from(u8::try_from(step).unwrap_or(0)) * 45.0;
        let (dir, _, _) = angle_vectors(&[0.0, yaw_deg, 0.0]);
        let target = [
            eye[0] + dir[0] * 512.0,
            eye[1] + dir[1] * 512.0,
            eye[2] + dir[2] * 512.0,
        ];
        let tr = cg_trace(world, eye, [-4.0; 3], [4.0; 3], target, -1, MASK_SOLID);
        if tr.entity_num == ENTITYNUM_WORLD && tr.trace.fraction < 1.0 && !tr.trace.startsolid {
            let dist = tr.trace.fraction * 512.0;
            if dist > 24.0 && best_wall.is_none_or(|(_, _, best_dist)| dist < best_dist) {
                best_wall = Some((yaw_deg, tr.trace.endpos, dist));
            }
        }
    }
    best_wall
}

#[test]
fn third_person_camera_collision_against_q3dm1_walls() {
    let Some(clip_map) = load_q3dm1_clip_map() else {
        return;
    };
    let world = CgCollisionWorld::from_clip_map(&clip_map);

    // Known open spawn origin in q3dm1 (`crates/qcommon/src/cm_trace.rs` / `cm_load.rs`).
    let spawn = [936.0_f32, 824.0, -16.0];
    let eye = [spawn[0], spawn[1], spawn[2] + 26.0];
    assert_eq!(
        clip_map.point_contents(eye, 0) & CONTENTS_SOLID,
        0,
        "q3dm1 spawn eye must start in open space"
    );

    let Some((wall_yaw, hit_pos, wall_dist)) = find_nearest_wall_from_eye(&world, eye) else {
        panic!("expected at least one solid wall within 512 units of q3dm1 spawn");
    };

    // Place player 20 units in front of the wall facing AWAY from it so the third-person
    // camera orbits directly toward the solid q3dm1 wall.
    let (to_wall, _, _) = angle_vectors(&[0.0, wall_yaw, 0.0]);
    let player_origin = [
        hit_pos[0] - to_wall[0] * 20.0,
        hit_pos[1] - to_wall[1] * 20.0,
        spawn[2],
    ];
    let mut ps = living_player(player_origin);
    ps.viewangles = [0.0, (wall_yaw + 180.0) % 360.0, 0.0];

    let cfg_clipped = ViewConfig {
        third_person: CameraMode::ThirdPerson,
        third_person_range: 120.0,
        camera_collision: CameraCollisionMode::ClipToWorld,
        ..ViewConfig::default()
    };
    let cfg_unclipped = ViewConfig {
        camera_collision: CameraCollisionMode::NoClip,
        ..cfg_clipped
    };

    let mut view_state = CgViewState::new();
    let clipped = calc_view_values(
        &mut view_state,
        &ps,
        &cfg_clipped,
        &world,
        [0.0; 3],
        5000,
        StereoFrame::Center,
    );
    let unclipped = calc_view_values(
        &mut view_state,
        &ps,
        &cfg_unclipped,
        &world,
        [0.0; 3],
        5000,
        StereoFrame::Center,
    );

    assert!(
        matches!(
            clipped.third_person_clip,
            Some(ThirdPersonClip::Clipped { fraction }) if fraction < 1.0
        ),
        "q3dm1 wall at dist {wall_dist:.1} must clip third-person camera, got {:?}",
        clipped.third_person_clip
    );

    let player_eye = [player_origin[0], player_origin[1], player_origin[2] + 26.0];
    let clipped_dist = vector_length(&vector_subtract(&clipped.refdef.vieworg, &player_eye));
    let unclipped_dist = vector_length(&vector_subtract(&unclipped.refdef.vieworg, &player_eye));
    assert!(
        clipped_dist < unclipped_dist - 10.0,
        "camera must pull forward when clipped by q3dm1 wall (clipped={clipped_dist:.2}, unclipped={unclipped_dist:.2})"
    );
    assert_eq!(
        clip_map.point_contents(clipped.refdef.vieworg, 0) & CONTENTS_SOLID,
        0,
        "clipped camera origin {:?} must not penetrate solid q3dm1 brushes",
        clipped.refdef.vieworg
    );

    // Unobstructed short orbit from spawn center facing toward wall orbits into open room.
    let mut open_ps = living_player(spawn);
    open_ps.viewangles = [0.0, wall_yaw, 0.0];
    let open_cfg = ViewConfig {
        third_person: CameraMode::ThirdPerson,
        third_person_range: 16.0,
        ..ViewConfig::default()
    };
    let open_view = calc_view_values(
        &mut view_state,
        &open_ps,
        &open_cfg,
        &world,
        [0.0; 3],
        5000,
        StereoFrame::Center,
    );
    assert_eq!(
        open_view.third_person_clip,
        Some(ThirdPersonClip::Unobstructed),
        "short open-room third-person orbit in q3dm1 should be unobstructed"
    );
}

#[test]
fn prediction_large_miss_over_200_units_snaps_immediately_without_decay() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    let mut snap1 = living_player([0.0, 0.0, 0.0]);
    snap1.command_time = 1000;
    let cmd1020 = UserCmd {
        server_time: 1020,
        forward_move: 100,
        ..UserCmd::default()
    };
    let _ = state.predict_player_state(&snap1, &[cmd1020], 1000, 100.0, &mut predictor);

    // Server jumps player by 250 units (>= 200 threshold) without setting EF_TELEPORT_BIT.
    let mut snap_warp = living_player([270.0, 0.0, 0.0]);
    snap_warp.command_time = 1020;
    let r_warp = state.predict_player_state(&snap_warp, &[cmd1020], 1020, 100.0, &mut predictor);
    assert_vec_approx(
        r_warp.error_offset,
        [0.0, 0.0, 0.0],
        "discrepancy >= 200 units must snap immediately with zero error decay",
    );
    assert_vec_approx(
        r_warp.ps.origin,
        [270.0, 0.0, 0.0],
        "predicted origin snaps directly to authoritative position",
    );
}

#[test]
fn prediction_applies_latest_local_mouse_angles_even_when_command_time_matches_snapshot() {
    let mut state = CgPredictState::new();
    let mut predictor = LinearPredictor::new();

    // Server snapshot has stale viewangles [0, 0, 0] and delta_angles yaw +45 deg.
    let mut snap = living_player([0.0, 0.0, 24.0]);
    snap.command_time = 2000;
    snap.delta_angles = [0, angle_to_short(45.0), 0];
    snap.viewangles = [0.0, 0.0, 0.0];

    // Local command has the SAME server_time (0 commands replayed), but fresh mouse yaw +30 deg.
    let cmd = UserCmd {
        server_time: 2000,
        angles: [angle_to_short(-10.0), angle_to_short(30.0), 0],
        ..UserCmd::default()
    };

    let res = state.predict_player_state(&snap, &[cmd], 2000, 100.0, &mut predictor);
    assert_eq!(
        res.replayed_cmds, 0,
        "no pmove steps replayed at equal time"
    );
    assert!(
        (res.ps.viewangles[YAW] - 75.0).abs() < 0.05,
        "viewangles yaw must reflect local cmd (30) + delta_angles (45) = 75, got {}",
        res.ps.viewangles[YAW]
    );
    assert!(
        (res.ps.viewangles[PITCH] - (-10.0)).abs() < 0.05,
        "viewangles pitch must reflect local cmd (-10), got {}",
        res.ps.viewangles[PITCH]
    );
}

#[test]
fn single_step_camera_rises_smoothly_over_step_time() {
    let cfg = ViewConfig {
        bob_up: 0.0,
        bob_pitch: 0.0,
        bob_roll: 0.0,
        run_pitch: 0.0,
        run_roll: 0.0,
        ..ViewConfig::default()
    };
    let world = CgCollisionWorld::empty();
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    let mut single_view = CgViewState::new();
    let mut ps = living_player([0.0, 0.0, 24.0]);
    single_view.seed_player_state(&ps);

    let mut time_ms = 1000;
    let initial_z = calc_view_values(
        &mut single_view,
        &ps,
        &cfg,
        &world,
        [0.0; 3],
        time_ms,
        StereoFrame::Center,
    )
    .refdef
    .vieworg[2];
    assert_approx(initial_z, 50.0, "starting eye z = 24 + 26");

    // Step up 16 units at t = 1016.
    time_ms += 16;
    ps.origin[2] += 16.0;
    ps.events[0] = EV_STEP_16;
    ps.event_sequence = 1;
    single_view.transition_player_state(time_ms, &ps, &axis);

    let mut prev_z = initial_z;
    let mut max_frame_jump = 0.0_f32;
    for _ in 0..15 {
        let z = calc_view_values(
            &mut single_view,
            &ps,
            &cfg,
            &world,
            [0.0; 3],
            time_ms,
            StereoFrame::Center,
        )
        .refdef
        .vieworg[2];
        let dz = z - prev_z;
        assert!(
            dz >= -1e-4,
            "single stair camera must rise monotonically without dipping (dz={dz:.4})"
        );
        max_frame_jump = max_frame_jump.max(dz);
        prev_z = z;
        time_ms += 16;
    }
    assert!(
        max_frame_jump < 3.5,
        "16ms frame camera rise must be smooth (< 3.5 units, got {max_frame_jump:.3})"
    );
    assert_approx(
        prev_z,
        66.0,
        "camera converges cleanly to 40 + 26 after 200ms",
    );
}

#[test]
fn rapid_multi_step_staircase_accumulates_and_clamps_to_max_step_change() {
    let cfg = ViewConfig {
        bob_up: 0.0,
        bob_pitch: 0.0,
        bob_roll: 0.0,
        run_pitch: 0.0,
        run_roll: 0.0,
        ..ViewConfig::default()
    };
    let world = CgCollisionWorld::empty();
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    // Four rapid consecutive 16-unit steps (every 48ms = 3 frames) clamp to MAX_STEP_CHANGE.
    let mut rapid_view = CgViewState::new();
    let mut rapid_ps = living_player([0.0, 0.0, 24.0]);
    rapid_view.seed_player_state(&rapid_ps);
    let mut t = 2000;
    let mut prev = 50.0_f32;
    let mut observed_clamp = false;

    for frame in 1..=35 {
        t += 16;
        if matches!(frame, 1 | 4 | 7 | 10) {
            rapid_ps.origin[2] += 16.0;
            let slot = usize::try_from(rapid_ps.event_sequence & 1).unwrap_or(0);
            rapid_ps.events[slot] = EV_STEP_16;
            rapid_ps.event_sequence += 1;
        }
        rapid_view.transition_player_state(t, &rapid_ps, &axis);
        assert!(
            rapid_view.step_change <= MAX_STEP_CHANGE + 1e-4,
            "step_change must never exceed MAX_STEP_CHANGE (got {})",
            rapid_view.step_change
        );
        if (rapid_view.step_change - MAX_STEP_CHANGE).abs() < 1e-3 {
            observed_clamp = true;
        }
        let z = calc_view_values(
            &mut rapid_view,
            &rapid_ps,
            &cfg,
            &world,
            [0.0; 3],
            t,
            StereoFrame::Center,
        )
        .refdef
        .vieworg[2];
        assert!(
            z >= prev - 1e-4,
            "rapid consecutive stairs must never dip downward (frame {frame}: prev={prev:.3}, z={z:.3})"
        );
        prev = z;
    }
    assert!(
        observed_clamp,
        "4 rapid 16-unit stairs should saturate MAX_STEP_CHANGE = 32.0"
    );
    assert_approx(
        prev,
        24.0 + 64.0 + 26.0,
        "camera reaches top of 4-step staircase",
    );
}

#[test]
fn transition_player_state_deduplicates_rollback_detects_replaced_events_and_clears_on_teleport_or_follow()
 {
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut view = CgViewState::new();
    let mut ps = living_player([0.0, 0.0, 24.0]);
    ps.event_sequence = 5;
    view.seed_player_state(&ps);

    // 1. Predicted EV_STEP_16 at seq 5 -> 6.
    ps.origin[2] = 40.0;
    ps.events[5 & 1] = EV_STEP_16;
    ps.event_sequence = 6;
    view.transition_player_state(1000, &ps, &axis);
    assert_approx(view.step_change, 16.0, "initial EV_STEP_16 recorded");

    // 2. Snapshot briefly arrives with event_sequence = 5, then prediction re-emits seq 6.
    let mut rolled_back = ps;
    rolled_back.event_sequence = 5;
    rolled_back.events[5 & 1] = 0;
    view.transition_player_state(1016, &rolled_back, &axis);
    view.transition_player_state(1032, &ps, &axis);
    assert_approx(
        view.step_change,
        16.0,
        "sequence rollback + replay must NOT double-apply the same EV_STEP_16",
    );
    assert_eq!(
        view.step_time, 1000,
        "step_time must stay anchored to the original step timestamp"
    );

    // 3. Server reconciliation replaces slot 5 with EV_STEP_12 at the same event_sequence = 6.
    let mut corrected = ps;
    corrected.events[5 & 1] = EV_STEP_12;
    view.transition_player_state(1050, &corrected, &axis);
    assert_eq!(
        view.step_time, 1050,
        "server-replaced predictable event at same sequence must trigger transition"
    );
    assert!(
        view.step_change > 20.0 && view.step_change <= MAX_STEP_CHANGE,
        "replaced EV_STEP_12 accumulated onto remaining step_change (got {})",
        view.step_change
    );

    // 4. Teleport clears active step_change immediately so camera never dips at destination.
    let mut teleported = corrected;
    teleported.e_flags ^= EF_TELEPORT_BIT;
    view.transition_player_state(1066, &teleported, &axis);
    assert_approx(view.step_change, 0.0, "teleport clears active step_change");

    // 5. Respawn clears active step_change as well.
    let mut post_tp = teleported;
    post_tp.events[6 & 1] = EV_STEP_16;
    post_tp.event_sequence = 7;
    view.transition_player_state(1082, &post_tp, &axis);
    assert_approx(view.step_change, 16.0, "step after teleport works normally");

    let mut respawned = post_tp;
    respawned.persistant[PERS_SPAWN_COUNT] += 1;
    view.transition_player_state(1098, &respawned, &axis);
    assert_approx(view.step_change, 0.0, "respawn clears active step_change");

    // 6. Interpolated modes (PMF_FOLLOW / StepSmoothingMode::Disabled) skip EV_STEP_*.
    let mut followed = respawned;
    followed.pm_flags |= PMF_FOLLOW;
    followed.events[7 & 1] = EV_STEP_16;
    followed.event_sequence = 8;
    view.transition_player_state(1114, &followed, &axis);
    assert_approx(
        view.step_change,
        0.0,
        "PMF_FOLLOW must suppress EV_STEP_* smoothing",
    );

    let mut nopredict = respawned;
    nopredict.events[8 & 1] = EV_STEP_16;
    nopredict.event_sequence = 9;
    view.transition_player_state_with_mode(1130, &nopredict, &axis, StepSmoothingMode::Disabled);
    assert_approx(
        view.step_change,
        0.0,
        "StepSmoothingMode::Disabled must suppress EV_STEP_* smoothing",
    );
}
