use std::cell::RefCell;
use std::collections::HashMap;

use ioq3_cgame::cg_ents::{
    CEntity, CgameMediaLookup, DEFAULT_GRAVITY, DefaultMediaLookup, EF_AWARD_EXCELLENT, EF_BOUNCE,
    EF_BOUNCE_HALF, EF_CONNECTION, EF_DEAD, EF_FIRING, EF_KAMIKAZE, EF_MOVER_STOP, EF_NODRAW,
    EF_PLAYER_EVENT, EF_TALK, EF_TELEPORT_BIT, EF_TICKING, EF_VOTED, ENTITYNUM_MAX_NORMAL, ET_BEAM,
    ET_EVENTS, ET_GENERAL, ET_GRAPPLE, ET_INVISIBLE, ET_ITEM, ET_MISSILE, ET_MOVER, ET_PLAYER,
    ET_PORTAL, ET_PUSH_TRIGGER, ET_SPEAKER, ET_TEAM, ET_TELEPORT_TRIGGER, EntityDisposition,
    GrappleOwnerPose, ITEM_SCALEUP_TIME, ItemCategory, ItemRenderMode, MAX_CLIENTS, MissileDlight,
    MissileTrailSpec, PW_BATTLESUIT, PW_INVIS, PW_QUAD, PW_REGEN, PortalCamera, SOLID_BMODEL,
    TR_GRAVITY, TR_INTERPOLATE, TR_LINEAR, TR_LINEAR_STOP, TR_SINE, TR_STATIONARY, TagAttachResult,
    WP_BFG, WP_GRAPPLING_HOOK, WP_PLASMAGUN, WP_ROCKET_LAUNCHER, add_beam, add_centity,
    add_general, add_grapple, add_item, add_missile, add_mover, add_packet_entities, add_portal,
    add_ref_entity_with_powerups, adjust_position_for_mover, calc_entity_lerp_positions,
    compute_frame_interpolation, evaluate_entity_trajectory, evaluate_entity_trajectory_delta,
    interpolate_entity_position, item_auto_angles, item_auto_angles_fast, position_entity_on_tag,
    position_rotated_entity_on_tag,
};
use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, angles_to_axis, byte_to_dir, dot_product, matrix_multiply, vector_length,
};
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RF_MINLIGHT, RF_NOSHADOW,
    RefDef, RefEntity, RefEntityType, RefExport, StereoFrame,
};

#[derive(Clone, Debug)]
struct RecordedLight {
    origin: [f32; 3],
    intensity: f32,
    rgb: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
struct LerpTagCall {
    model: QHandle,
    start_frame: i32,
    end_frame: i32,
    frac: f32,
    tag_name: String,
}

#[derive(Default)]
struct MockRefExport {
    entities: Vec<RefEntity>,
    lights: Vec<RecordedLight>,
    tags: HashMap<(i32, String), Orientation>,
    tag_calls: RefCell<Vec<LerpTagCall>>,
}

impl MockRefExport {
    fn register_tag(&mut self, model: QHandle, tag_name: &str, orientation: Orientation) {
        self.tags
            .insert((model.raw(), tag_name.to_owned()), orientation);
    }

    fn clear_recorded(&mut self) {
        self.entities.clear();
        self.lights.clear();
        self.tag_calls.borrow_mut().clear();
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

    fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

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
        model: QHandle,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<Orientation> {
        self.tag_calls.borrow_mut().push(LerpTagCall {
            model,
            start_frame,
            end_frame,
            frac,
            tag_name: tag_name.to_owned(),
        });
        self.tags.get(&(model.raw(), tag_name.to_owned())).copied()
    }

    fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }

    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

#[derive(Default)]
struct CustomMediaLookup {
    item_categories: HashMap<i32, ItemCategory>,
    item_secondary: HashMap<i32, QHandle>,
    item_midpoints: HashMap<i32, [f32; 3]>,
    item_barrels: HashMap<i32, QHandle>,
    render_mode: ItemRenderMode,
    portal_cameras: HashMap<i32, PortalCamera>,
    quad_shader: QHandle,
    invis_shader: QHandle,
    battlesuit_shader: QHandle,
    regen_shader: QHandle,
    missile_renderfx: HashMap<i32, i32>,
}

impl CgameMediaLookup for CustomMediaLookup {
    fn game_model(&self, model_index: i32) -> QHandle {
        DefaultMediaLookup.game_model(model_index)
    }

    fn inline_model(&self, model_index: i32) -> QHandle {
        DefaultMediaLookup.inline_model(model_index)
    }

    fn item_model(&self, item_index: i32) -> QHandle {
        DefaultMediaLookup.item_model(item_index)
    }

    fn item_secondary_model(&self, item_index: i32) -> QHandle {
        self.item_secondary
            .get(&item_index)
            .copied()
            .unwrap_or(QHandle::INVALID)
    }

    fn item_category(&self, item_index: i32) -> ItemCategory {
        self.item_categories
            .get(&item_index)
            .copied()
            .unwrap_or(ItemCategory::Generic)
    }

    fn item_render_mode(&self) -> ItemRenderMode {
        self.render_mode
    }

    fn item_icon(&self, item_index: i32) -> QHandle {
        DefaultMediaLookup.item_icon(item_index)
    }

    fn item_weapon_midpoint(&self, item_index: i32) -> [f32; 3] {
        self.item_midpoints
            .get(&item_index)
            .copied()
            .unwrap_or([0.0; 3])
    }

    fn item_weapon_barrel_model(&self, item_index: i32) -> QHandle {
        self.item_barrels
            .get(&item_index)
            .copied()
            .unwrap_or(QHandle::INVALID)
    }

    fn missile_model(&self, weapon: i32) -> QHandle {
        DefaultMediaLookup.missile_model(weapon)
    }

    fn missile_dlight(&self, weapon: i32) -> Option<MissileDlight> {
        DefaultMediaLookup.missile_dlight(weapon)
    }

    fn missile_renderfx(&self, weapon: i32) -> i32 {
        self.missile_renderfx.get(&weapon).copied().unwrap_or(0)
    }

    fn missile_trail(&self, weapon: i32) -> Option<MissileTrailSpec> {
        DefaultMediaLookup.missile_trail(weapon)
    }

    fn plasma_ball_shader(&self) -> QHandle {
        DefaultMediaLookup.plasma_ball_shader()
    }

    fn beam_shader(&self) -> QHandle {
        DefaultMediaLookup.beam_shader()
    }

    fn portal_camera(&self, entity_num: i32) -> Option<PortalCamera> {
        self.portal_cameras.get(&entity_num).copied()
    }

    fn team_base_model(&self, team: i32) -> QHandle {
        DefaultMediaLookup.team_base_model(team)
    }

    fn player_model(&self, client_num: i32) -> QHandle {
        DefaultMediaLookup.player_model(client_num)
    }

    fn quad_shader(&self) -> QHandle {
        self.quad_shader
    }

    fn invis_shader(&self) -> QHandle {
        self.invis_shader
    }

    fn battlesuit_shader(&self) -> QHandle {
        self.battlesuit_shader
    }

    fn regen_shader(&self) -> QHandle {
        self.regen_shader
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

fn approx_mat3(actual: [[f32; 3]; 3], expected: [[f32; 3]; 3], eps: f32, label: &str) {
    for row in 0..3 {
        approx_vec3(actual[row], expected[row], eps, label);
    }
}

fn assert_orthonormal(axis: [[f32; 3]; 3], eps: f32, label: &str) {
    for row in &axis {
        approx_eq(vector_length(row), 1.0, eps, label);
    }
    approx_eq(dot_product(&axis[0], &axis[1]), 0.0, eps, label);
    approx_eq(dot_product(&axis[0], &axis[2]), 0.0, eps, label);
    approx_eq(dot_product(&axis[1], &axis[2]), 0.0, eps, label);
}

fn pack_constant_light(r: u8, g: u8, b: u8, intensity_div_4: u8) -> i32 {
    i32::from_le_bytes([r, g, b, intensity_div_4])
}

// ---------------------------------------------------------------------------
// Constants parity tests
// ---------------------------------------------------------------------------

#[test]
fn constants_match_q3a_bg_public() {
    assert_eq!(ET_GENERAL, 0, "ET_GENERAL must be 0");
    assert_eq!(ET_PLAYER, 1, "ET_PLAYER must be 1");
    assert_eq!(ET_ITEM, 2, "ET_ITEM must be 2");
    assert_eq!(ET_MISSILE, 3, "ET_MISSILE must be 3");
    assert_eq!(ET_MOVER, 4, "ET_MOVER must be 4");
    assert_eq!(ET_BEAM, 5, "ET_BEAM must be 5");
    assert_eq!(ET_PORTAL, 6, "ET_PORTAL must be 6");
    assert_eq!(ET_SPEAKER, 7, "ET_SPEAKER must be 7");
    assert_eq!(ET_PUSH_TRIGGER, 8, "ET_PUSH_TRIGGER must be 8");
    assert_eq!(ET_TELEPORT_TRIGGER, 9, "ET_TELEPORT_TRIGGER must be 9");
    assert_eq!(ET_INVISIBLE, 10, "ET_INVISIBLE must be 10");
    assert_eq!(ET_GRAPPLE, 11, "ET_GRAPPLE must be 11");
    assert_eq!(ET_TEAM, 12, "ET_TEAM must be 12");
    assert_eq!(ET_EVENTS, 13, "ET_EVENTS must be 13");

    assert_eq!(EF_DEAD, 0x0000_0001, "EF_DEAD bit mismatch");
    assert_eq!(EF_TICKING, 0x0000_0002, "EF_TICKING bit mismatch");
    assert_eq!(EF_TELEPORT_BIT, 0x0000_0004, "EF_TELEPORT_BIT mismatch");
    assert_eq!(
        EF_AWARD_EXCELLENT, 0x0000_0008,
        "EF_AWARD_EXCELLENT mismatch"
    );
    assert_eq!(EF_PLAYER_EVENT, 0x0000_0010, "EF_PLAYER_EVENT mismatch");
    assert_eq!(EF_BOUNCE, 0x0000_0010, "EF_BOUNCE mismatch");
    assert_eq!(EF_BOUNCE_HALF, 0x0000_0020, "EF_BOUNCE_HALF mismatch");
    assert_eq!(EF_NODRAW, 0x0000_0080, "EF_NODRAW mismatch");
    assert_eq!(EF_FIRING, 0x0000_0100, "EF_FIRING mismatch");
    assert_eq!(EF_KAMIKAZE, 0x0000_0200, "EF_KAMIKAZE mismatch");
    assert_eq!(EF_MOVER_STOP, 0x0000_0400, "EF_MOVER_STOP mismatch");
    assert_eq!(EF_TALK, 0x0000_1000, "EF_TALK mismatch");
    assert_eq!(EF_CONNECTION, 0x0000_2000, "EF_CONNECTION mismatch");
    assert_eq!(EF_VOTED, 0x0000_4000, "EF_VOTED mismatch");

    assert_eq!(TR_STATIONARY, 0, "TR_STATIONARY must be 0");
    assert_eq!(TR_INTERPOLATE, 1, "TR_INTERPOLATE must be 1");
    assert_eq!(TR_LINEAR, 2, "TR_LINEAR must be 2");
    assert_eq!(TR_LINEAR_STOP, 3, "TR_LINEAR_STOP must be 3");
    assert_eq!(TR_SINE, 4, "TR_SINE must be 4");
    assert_eq!(TR_GRAVITY, 5, "TR_GRAVITY must be 5");

    assert_eq!(SOLID_BMODEL, 0x00ff_ffff, "SOLID_BMODEL mismatch");
    assert_eq!(ITEM_SCALEUP_TIME, 1000, "ITEM_SCALEUP_TIME must be 1000 ms");
    assert_eq!(MAX_CLIENTS, 64, "MAX_CLIENTS must be 64");
    assert_eq!(
        ENTITYNUM_MAX_NORMAL, 1022,
        "ENTITYNUM_MAX_NORMAL must be 1022"
    );
    approx_eq(DEFAULT_GRAVITY, 800.0, 1e-6, "DEFAULT_GRAVITY");
}

// ---------------------------------------------------------------------------
// Trajectory evaluation tests (all 6 TR_* types + delta)
// ---------------------------------------------------------------------------

#[test]
fn trajectory_stationary_and_interpolate_return_base() {
    let base = [12.5, -44.0, 320.25];
    for tr_type in [TR_STATIONARY, TR_INTERPOLATE, 99] {
        let tr = Trajectory {
            tr_type,
            tr_time: 1000,
            tr_duration: 500,
            tr_base: base,
            tr_delta: [100.0, -50.0, 25.0],
        };
        approx_vec3(
            evaluate_entity_trajectory(&tr, 2500),
            base,
            1e-6,
            "stationary/interpolate/unknown position",
        );
        approx_vec3(
            evaluate_entity_trajectory_delta(&tr, 2500),
            [0.0, 0.0, 0.0],
            1e-6,
            "stationary/interpolate/unknown velocity",
        );
    }
}

#[test]
fn trajectory_linear_advances_proportionally_to_seconds() {
    let tr = Trajectory {
        tr_type: TR_LINEAR,
        tr_time: 1000,
        tr_duration: 0,
        tr_base: [10.0, 20.0, 30.0],
        tr_delta: [100.0, -200.0, 50.0],
    };

    approx_vec3(
        evaluate_entity_trajectory(&tr, 1000),
        [10.0, 20.0, 30.0],
        1e-5,
        "linear at t=tr_time",
    );
    approx_vec3(
        evaluate_entity_trajectory(&tr, 1500),
        [60.0, -80.0, 55.0],
        1e-5,
        "linear at +0.5s",
    );
    approx_vec3(
        evaluate_entity_trajectory(&tr, 500),
        [-40.0, 120.0, 5.0],
        1e-5,
        "linear at -0.5s",
    );
    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 2500),
        [100.0, -200.0, 50.0],
        1e-5,
        "linear velocity is constant",
    );
}

#[test]
fn trajectory_linear_stop_clamps_before_and_after_duration() {
    let tr = Trajectory {
        tr_type: TR_LINEAR_STOP,
        tr_time: 2000,
        tr_duration: 1000,
        tr_base: [0.0, 10.0, 20.0],
        tr_delta: [200.0, -100.0, 50.0],
    };

    // Before tr_time: clamped to tr_base.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 1500),
        [0.0, 10.0, 20.0],
        1e-5,
        "linear_stop before start",
    );
    // Mid-way (t = 2500 -> dt = 0.5s).
    approx_vec3(
        evaluate_entity_trajectory(&tr, 2500),
        [100.0, -40.0, 45.0],
        1e-5,
        "linear_stop midpoint",
    );
    // Exactly at stop time (t = 3000 -> dt = 1.0s).
    approx_vec3(
        evaluate_entity_trajectory(&tr, 3000),
        [200.0, -90.0, 70.0],
        1e-5,
        "linear_stop at stop",
    );
    // Well past stop time: remains clamped at stop position.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 9999),
        [200.0, -90.0, 70.0],
        1e-5,
        "linear_stop after stop",
    );

    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 2500),
        [200.0, -100.0, 50.0],
        1e-5,
        "linear_stop velocity while active",
    );
    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 3001),
        [0.0, 0.0, 0.0],
        1e-5,
        "linear_stop velocity after stop",
    );
}

#[test]
fn trajectory_sine_oscillation_and_zero_duration_guard() {
    let tr = Trajectory {
        tr_type: TR_SINE,
        tr_time: 1000,
        tr_duration: 4000,
        tr_base: [10.0, 20.0, 30.0],
        tr_delta: [0.0, 50.0, 100.0],
    };

    // Phase 0 -> sin(0) = 0.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 1000),
        [10.0, 20.0, 30.0],
        1e-4,
        "sine phase 0",
    );
    // Quarter period -> sin(pi/2) = +1.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 2000),
        [10.0, 70.0, 130.0],
        1e-4,
        "sine phase 1/4",
    );
    // Half period -> sin(pi) = 0.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 3000),
        [10.0, 20.0, 30.0],
        1e-4,
        "sine phase 1/2",
    );
    // Three-quarter period -> sin(3*pi/2) = -1.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 4000),
        [10.0, -30.0, -70.0],
        1e-4,
        "sine phase 3/4",
    );
    // Full period -> sin(2*pi) = 0.
    approx_vec3(
        evaluate_entity_trajectory(&tr, 5000),
        [10.0, 20.0, 30.0],
        1e-4,
        "sine phase 1",
    );

    // Derivative at phase 0: cos(0) * 0.5 * tr_delta.
    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 1000),
        [0.0, 25.0, 50.0],
        1e-4,
        "sine delta at phase 0",
    );

    // Zero duration must never divide by zero or produce NaN.
    let zero_dur = Trajectory {
        tr_duration: 0,
        ..tr
    };
    let pos = evaluate_entity_trajectory(&zero_dur, 2000);
    assert!(
        pos.iter().all(|c| c.is_finite()),
        "zero-duration sine position must be finite"
    );
    approx_vec3(pos, tr.tr_base, 1e-6, "zero-duration sine fallback");
    approx_vec3(
        evaluate_entity_trajectory_delta(&zero_dur, 2000),
        [0.0, 0.0, 0.0],
        1e-6,
        "zero-duration sine delta fallback",
    );
}

#[test]
fn trajectory_gravity_parabola_and_velocity() {
    // Launch at vz = 400 u/s under g = 800 u/s^2:
    //   apex at t = 0.5 s => z = 10 + 400*0.5 - 0.5*800*0.25 = 110
    //   return to z = 10 at t = 1.0 s
    let tr = Trajectory {
        tr_type: TR_GRAVITY,
        tr_time: 1000,
        tr_duration: 0,
        tr_base: [0.0, 5.0, 10.0],
        tr_delta: [300.0, -100.0, 400.0],
    };

    approx_vec3(
        evaluate_entity_trajectory(&tr, 1500),
        [150.0, -45.0, 110.0],
        1e-4,
        "gravity apex at 0.5s",
    );
    approx_vec3(
        evaluate_entity_trajectory(&tr, 2000),
        [300.0, -95.0, 10.0],
        1e-4,
        "gravity return height at 1.0s",
    );
    approx_vec3(
        evaluate_entity_trajectory(&tr, 2500),
        [450.0, -145.0, -290.0],
        1e-3,
        "gravity descending at 1.5s",
    );

    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 1500),
        [300.0, -100.0, 0.0],
        1e-4,
        "gravity velocity at apex has vz=0",
    );
    approx_vec3(
        evaluate_entity_trajectory_delta(&tr, 2000),
        [300.0, -100.0, -400.0],
        1e-4,
        "gravity velocity at landing has vz=-400",
    );
}

// ---------------------------------------------------------------------------
// Snapshot interpolation & lerp position tests
// ---------------------------------------------------------------------------

#[test]
fn frame_interpolation_fraction_and_zero_delta() {
    approx_eq(
        compute_frame_interpolation(1025, 1000, 1050),
        0.5,
        1e-6,
        "midpoint fraction",
    );
    approx_eq(
        compute_frame_interpolation(1000, 1000, 1000),
        0.0,
        1e-6,
        "zero snapshot delta returns 0.0",
    );
}

#[test]
fn interpolate_entity_position_shortest_arc_yaw_wraparound() {
    // 350 deg -> 10 deg must cross 0/360 deg (delta = +20 deg), NOT 180 deg!
    let mut cent = CEntity {
        interpolate: true,
        current_state: EntityState {
            pos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [0.0, 100.0, -20.0],
                ..Trajectory::default()
            },
            apos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [355.0, 350.0, 10.0],
                ..Trajectory::default()
            },
            ..EntityState::default()
        },
        next_state: EntityState {
            pos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [100.0, 200.0, 20.0],
                ..Trajectory::default()
            },
            apos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [5.0, 10.0, 350.0],
                ..Trajectory::default()
            },
            ..EntityState::default()
        },
        ..CEntity::default()
    };

    interpolate_entity_position(&mut cent, 1000, 1050, 0.25);
    approx_vec3(
        cent.lerp_origin,
        [25.0, 125.0, -10.0],
        1e-5,
        "origin at f=0.25",
    );
    approx_eq(
        cent.lerp_angles[1].rem_euclid(360.0),
        355.0,
        1e-4,
        "yaw 350->10 at f=0.25 is 355",
    );

    interpolate_entity_position(&mut cent, 1000, 1050, 0.5);
    approx_vec3(
        cent.lerp_origin,
        [50.0, 150.0, 0.0],
        1e-5,
        "origin at f=0.5",
    );
    // Midpoint of 350 -> 10 is 360 (== 0 deg mod 360), definitely not 180!
    approx_eq(
        cent.lerp_angles[1].rem_euclid(360.0),
        0.0,
        1e-4,
        "yaw 350->10 at f=0.5 crosses 0 deg",
    );
    assert!(
        (cent.lerp_angles[1] - 180.0).abs() > 90.0,
        "yaw 350->10 must never pass near 180 deg"
    );
    approx_eq(
        cent.lerp_angles[0].rem_euclid(360.0),
        0.0,
        1e-4,
        "pitch 355->5 at f=0.5 crosses 0 deg",
    );
    approx_eq(
        cent.lerp_angles[2].rem_euclid(360.0),
        0.0,
        1e-4,
        "roll 10->350 at f=0.5 crosses 0 deg",
    );

    interpolate_entity_position(&mut cent, 1000, 1050, 0.75);
    approx_eq(
        cent.lerp_angles[1].rem_euclid(360.0),
        5.0,
        1e-4,
        "yaw 350->10 at f=0.75 is 5",
    );
    approx_eq(
        cent.lerp_angles[2].rem_euclid(360.0),
        355.0,
        1e-4,
        "roll 10->350 at f=0.75 is 355",
    );
}

#[test]
fn calc_entity_lerp_positions_dispatch_rules() {
    // 1. TR_INTERPOLATE with interpolate = true uses snapshot interpolation.
    let mut cent = CEntity {
        interpolate: true,
        current_state: EntityState {
            number: 100,
            pos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [0.0, 0.0, 0.0],
                ..Trajectory::default()
            },
            ..EntityState::default()
        },
        next_state: EntityState {
            pos: Trajectory {
                tr_type: TR_INTERPOLATE,
                tr_base: [80.0, 0.0, 0.0],
                ..Trajectory::default()
            },
            ..EntityState::default()
        },
        ..CEntity::default()
    };
    calc_entity_lerp_positions(&mut cent, 1025, 1000, 1050, 0.5);
    approx_vec3(
        cent.lerp_origin,
        [40.0, 0.0, 0.0],
        1e-5,
        "TR_INTERPOLATE interpolates when cent.interpolate is true",
    );

    // 2. Client entity (number < MAX_CLIENTS) with TR_LINEAR_STOP and interpolate = true interpolates.
    let mut client = CEntity {
        interpolate: true,
        current_state: EntityState {
            number: 3,
            pos: Trajectory {
                tr_type: TR_LINEAR_STOP,
                tr_time: 1000,
                tr_duration: 100,
                tr_base: [0.0, 0.0, 0.0],
                tr_delta: [1000.0, 0.0, 0.0],
            },
            ..EntityState::default()
        },
        next_state: EntityState {
            pos: Trajectory {
                tr_type: TR_LINEAR_STOP,
                tr_time: 1050,
                tr_duration: 100,
                tr_base: [200.0, 0.0, 0.0],
                tr_delta: [0.0, 0.0, 0.0],
            },
            ..EntityState::default()
        },
        ..CEntity::default()
    };
    calc_entity_lerp_positions(&mut client, 1025, 1000, 1050, 0.5);
    approx_vec3(
        client.lerp_origin,
        [100.0, 0.0, 0.0],
        1e-5,
        "client TR_LINEAR_STOP interpolates between snapshots",
    );

    // 3. Non-client entity (number >= MAX_CLIENTS) with TR_LINEAR_STOP evaluates directly at now_ms.
    let mut non_client = client.clone();
    non_client.current_state.number = MAX_CLIENTS;
    calc_entity_lerp_positions(&mut non_client, 1025, 1000, 1050, 0.5);
    approx_vec3(
        non_client.lerp_origin,
        [25.0, 0.0, 0.0],
        1e-5,
        "non-client TR_LINEAR_STOP evaluates trajectory directly",
    );
}

// ---------------------------------------------------------------------------
// Mover rider adjustment tests (`CG_AdjustPositionForMover`)
// ---------------------------------------------------------------------------

#[test]
fn adjust_position_for_mover_pure_translation() {
    let mover = EntityState {
        number: 12,
        e_type: ET_MOVER,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [0.0, 0.0, 0.0],
            tr_delta: [100.0, -50.0, 20.0],
            ..Trajectory::default()
        },
        apos: Trajectory {
            tr_type: TR_STATIONARY,
            ..Trajectory::default()
        },
        ..EntityState::default()
    };

    let (out_pos, delta_angles) = adjust_position_for_mover([10.0, 20.0, 30.0], &mover, 1000, 1500);
    approx_vec3(
        out_pos,
        [60.0, -5.0, 40.0],
        1e-4,
        "translating mover shifts rider by exact delta",
    );
    approx_vec3(
        delta_angles,
        [0.0, 0.0, 0.0],
        1e-5,
        "non-rotating mover has zero delta_angles",
    );
}

#[test]
fn adjust_position_for_mover_yaw_rotation_standing_rider() {
    // Rotating platform spinning +90 deg/s in yaw around origin.
    let positive_mover = EntityState {
        number: 15,
        e_type: ET_MOVER,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [0.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        apos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [0.0, 0.0, 0.0],
            tr_delta: [0.0, 90.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    };

    let (left_pos, left_angles) =
        adjust_position_for_mover([100.0, 0.0, 24.0], &positive_mover, 1000, 2000);
    approx_vec3(
        left_pos,
        [0.0, 100.0, 24.0],
        1e-3,
        "+90 deg yaw rotates rider [100,0,24] to [0,100,24]",
    );
    approx_vec3(
        left_angles,
        [0.0, 90.0, 0.0],
        1e-4,
        "+90 deg yaw delta_angles",
    );

    // Opposite rotation (-90 deg yaw).
    let mut reverse_mover = positive_mover;
    reverse_mover.apos.tr_delta = [0.0, -90.0, 0.0];
    let (right_pos, right_angles) =
        adjust_position_for_mover([100.0, 0.0, 24.0], &reverse_mover, 1000, 2000);
    approx_vec3(
        right_pos,
        [0.0, -100.0, 24.0],
        1e-3,
        "-90 deg yaw rotates rider [100,0,24] to [0,-100,24]",
    );
    approx_vec3(
        right_angles,
        [0.0, -90.0, 0.0],
        1e-4,
        "-90 deg yaw delta_angles",
    );
}

#[test]
fn adjust_position_for_mover_combined_translation_and_off_origin_rotation() {
    // Mover starts at [10, 0, 0], translates by [+50, -20, +10] over 1s AND rotates +90 deg yaw.
    // Rider stands at [110, 0, 5] => relative offset [100, 0, 5].
    // After +90 deg yaw, relative offset becomes [0, 100, 5].
    // New mover origin is [60, -20, 10], so rider lands at [60, 80, 15].
    let mover = EntityState {
        number: 16,
        e_type: ET_MOVER,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 0,
            tr_base: [10.0, 0.0, 0.0],
            tr_delta: [50.0, -20.0, 10.0],
            ..Trajectory::default()
        },
        apos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 0,
            tr_base: [0.0, 0.0, 0.0],
            tr_delta: [0.0, 90.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    };

    let (out_pos, delta_angles) = adjust_position_for_mover([110.0, 0.0, 5.0], &mover, 0, 1000);
    approx_vec3(
        out_pos,
        [60.0, 80.0, 15.0],
        1e-3,
        "combined translation + off-origin yaw rotation",
    );
    approx_vec3(
        delta_angles,
        [0.0, 90.0, 0.0],
        1e-4,
        "combined delta_angles",
    );
}

#[test]
fn adjust_position_for_mover_ignores_non_mover() {
    let non_mover = EntityState {
        number: 20,
        e_type: ET_GENERAL,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 0,
            tr_delta: [500.0, 500.0, 500.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    };

    let (out_pos, delta_angles) = adjust_position_for_mover([1.0, 2.0, 3.0], &non_mover, 0, 1000);
    approx_vec3(
        out_pos,
        [1.0, 2.0, 3.0],
        1e-6,
        "non-mover leaves position unchanged",
    );
    approx_vec3(
        delta_angles,
        [0.0, 0.0, 0.0],
        1e-6,
        "non-mover returns zero delta_angles",
    );
}

// ---------------------------------------------------------------------------
// Per-type entity renderer tests
// ---------------------------------------------------------------------------

#[test]
fn add_general_submits_model_and_skips_zero_modelindex() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut invisible = CEntity::from_state(EntityState {
        number: 40,
        e_type: ET_GENERAL,
        modelindex: 0,
        ..EntityState::default()
    });
    invisible.lerp_origin = [1.0, 2.0, 3.0];
    assert_eq!(
        add_general(&invisible, &media, &mut renderer),
        0,
        "ET_GENERAL with modelindex=0 must be skipped"
    );
    assert!(
        renderer.entities.is_empty(),
        "skipped ET_GENERAL must not submit any RefEntity"
    );

    let mut visible = CEntity::from_state(EntityState {
        number: 41,
        e_type: ET_GENERAL,
        modelindex: 7,
        frame: 12,
        ..EntityState::default()
    });
    visible.lerp_origin = [10.0, 20.0, 30.0];
    visible.lerp_angles = [0.0, 90.0, 0.0];
    assert_eq!(
        add_general(&visible, &media, &mut renderer),
        1,
        "ET_GENERAL with nonzero modelindex must submit one RefEntity"
    );
    assert_eq!(renderer.entities.len(), 1, "expected 1 RefEntity");
    let ent = renderer.entities[0];
    assert_eq!(ent.re_type, RefEntityType::Model, "ET_GENERAL re_type");
    assert_eq!(
        ent.h_model,
        media.game_model(7),
        "ET_GENERAL h_model lookup"
    );
    assert_eq!(ent.frame, 12, "ET_GENERAL frame");
    assert_eq!(ent.oldframe, 12, "ET_GENERAL oldframe matches frame");
    approx_eq(ent.backlerp, 0.0, 1e-6, "ET_GENERAL backlerp");
    approx_vec3(ent.origin, [10.0, 20.0, 30.0], 1e-6, "ET_GENERAL origin");
    approx_mat3(
        ent.axis,
        angles_to_axis(&[0.0, 90.0, 0.0]),
        1e-5,
        "ET_GENERAL axis",
    );
}

#[test]
fn add_item_bobbing_rotation_and_spawn_scale_in() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let base_state = EntityState {
        number: 50,
        e_type: ET_ITEM,
        modelindex: 4,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [100.0, 200.0, 32.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    };

    // Halfway through 1000ms respawn scale-in (misc_time = 2000, now = 2500 -> frac = 0.5).
    let mut ent_half = CEntity::from_state(base_state);
    ent_half.misc_time = 2000;
    ent_half.lerp_origin = base_state.pos.tr_base;
    assert_eq!(
        add_item(&mut ent_half, 2500, &media, &mut renderer),
        1,
        "ET_ITEM submits 1 RefEntity"
    );
    assert_eq!(renderer.entities.len(), 1, "expected 1 item entity");
    let half_ref = renderer.entities[0];
    assert_eq!(
        half_ref.h_model,
        media.item_model(4),
        "ET_ITEM resolves item_model"
    );
    assert!(
        half_ref.non_normalized_axes,
        "scaling item must set non_normalized_axes"
    );
    for row in &half_ref.axis {
        approx_eq(
            vector_length(row),
            0.5,
            1e-4,
            "item axis scaled to 0.5 at 500/1000ms",
        );
    }

    // Verify exact Q3A cosine vertical bobbing range and formula.
    let scale = 0.005_f64 + f64::from(base_state.number) * 0.00001_f64;
    let expected_bob = 4.0_f64 + (f64::from(2500_i32 + 1000) * scale).cos() * 4.0_f64;
    assert!(
        (f64::from(half_ref.origin[2]) - (32.0_f64 + expected_bob)).abs() < 1e-4,
        "item Z must match Q3A cosine bobbing formula"
    );
    assert!(
        (32.0..=40.0).contains(&half_ref.origin[2]),
        "item Z bob must stay in [base_z, base_z + 8]"
    );

    // Verify standard auto-rotation yaw at t = 2500.
    approx_vec3(
        ent_half.lerp_angles,
        item_auto_angles(2500),
        1e-5,
        "item auto-rotation angles",
    );

    // After 1000ms (now = 3000): scale reaches 1.0, normalized axes, different bob & yaw.
    renderer.clear_recorded();
    let mut ent_full = CEntity::from_state(base_state);
    ent_full.misc_time = 2000;
    ent_full.lerp_origin = base_state.pos.tr_base;
    assert_eq!(
        add_item(&mut ent_full, 3000, &media, &mut renderer),
        1,
        "full-scale ET_ITEM submits 1 RefEntity"
    );
    let full_ref = renderer.entities[0];
    assert!(
        !full_ref.non_normalized_axes,
        "full-size generic item must have normalized axes"
    );
    assert_orthonormal(full_ref.axis, 1e-4, "full-size item axis is orthonormal");
    assert!(
        (full_ref.origin[2] - half_ref.origin[2]).abs() > 0.1,
        "item vertical bobbing must change over 500ms"
    );
    assert!(
        (ent_full.lerp_angles[1] - ent_half.lerp_angles[1]).abs() > 1.0,
        "item yaw rotation must advance over 500ms"
    );

    // Verify fast auto-rotation is double standard speed for ItemCategory::Health.
    let mut health_media = CustomMediaLookup::default();
    health_media.item_categories.insert(4, ItemCategory::Health);
    let mut ent_health = CEntity::from_state(base_state);
    ent_health.lerp_origin = base_state.pos.tr_base;
    let _ = add_item(&mut ent_health, 256, &health_media, &mut renderer);
    approx_vec3(
        ent_health.lerp_angles,
        item_auto_angles_fast(256),
        1e-5,
        "health item uses fast auto-rotation",
    );
    approx_eq(
        ent_health.lerp_angles[1],
        90.0,
        1e-4,
        "fast auto-rotation is 90 deg at 256ms",
    );
}

#[test]
fn add_item_weapon_with_barrel_and_armor_minlight() {
    let mut renderer = MockRefExport::default();
    let mut media = CustomMediaLookup::default();
    media.item_categories.insert(1, ItemCategory::Weapon);
    media.item_midpoints.insert(1, [4.0, 0.0, 0.0]);
    media.item_barrels.insert(1, QHandle::new(8888));
    media.item_categories.insert(2, ItemCategory::Armor);

    let weapon_model = media.item_model(1);
    renderer.register_tag(
        weapon_model,
        "tag_barrel",
        Orientation {
            origin: [10.0, 0.0, 2.0],
            axis: AXIS_DEFAULT,
        },
    );

    // Weapon item: RF_MINLIGHT, 1.5x scale, +8 Z boost, barrel attached on tag_barrel.
    let mut weapon_ent = CEntity::from_state(EntityState {
        number: 60,
        e_type: ET_ITEM,
        modelindex: 1,
        ..EntityState::default()
    });
    assert_eq!(
        add_item(&mut weapon_ent, 2048, &media, &mut renderer),
        2,
        "weapon item with barrel must submit 2 RefEntities"
    );
    let main_weapon = renderer.entities[0];
    let barrel = renderer.entities[1];
    assert_ne!(
        main_weapon.renderfx & RF_MINLIGHT,
        0,
        "weapon item must set RF_MINLIGHT"
    );
    assert!(
        main_weapon.non_normalized_axes,
        "1.5x weapon item must set non_normalized_axes"
    );
    approx_eq(
        vector_length(&main_weapon.axis[0]),
        1.5,
        1e-4,
        "weapon item axis length is 1.5",
    );
    assert_eq!(
        barrel.h_model,
        QHandle::new(8888),
        "barrel model handle must match"
    );
    assert!(
        barrel.non_normalized_axes,
        "barrel inherits non_normalized_axes from weapon"
    );

    // Armor item: RF_MINLIGHT and normalized axes after scale-in.
    renderer.clear_recorded();
    let mut armor_ent = CEntity::from_state(EntityState {
        number: 61,
        e_type: ET_ITEM,
        modelindex: 2,
        ..EntityState::default()
    });
    assert_eq!(
        add_item(&mut armor_ent, 3000, &media, &mut renderer),
        1,
        "armor item submits 1 RefEntity"
    );
    assert_ne!(
        renderer.entities[0].renderfx & RF_MINLIGHT,
        0,
        "armor item must set RF_MINLIGHT"
    );
}

#[test]
fn add_item_powerup_ring_and_simple_sprites() {
    let mut renderer = MockRefExport::default();
    let mut media = CustomMediaLookup::default();
    media.item_categories.insert(2, ItemCategory::Armor);
    media.item_categories.insert(3, ItemCategory::Powerup);
    media.item_secondary.insert(3, QHandle::new(9999));
    media.item_categories.insert(5, ItemCategory::Team);

    // Powerup item: primary model + counter-rotating ring at origin.z + 12.
    let mut powerup_ent = CEntity::from_state(EntityState {
        number: 62,
        e_type: ET_ITEM,
        modelindex: 3,
        ..EntityState::default()
    });
    assert_eq!(
        add_item(&mut powerup_ent, 3000, &media, &mut renderer),
        2,
        "powerup with ring submits 2 RefEntities"
    );
    let primary = renderer.entities[0];
    let ring = renderer.entities[1];
    assert_eq!(
        ring.h_model,
        QHandle::new(9999),
        "powerup ring uses secondary model"
    );
    approx_eq(
        ring.origin[2] - primary.origin[2],
        12.0,
        1e-4,
        "powerup ring is elevated +12 units",
    );

    // SimpleSprites mode: armor renders as 2D sprite, Team item still renders as 3D model.
    media.render_mode = ItemRenderMode::SimpleSprites;
    renderer.clear_recorded();
    let mut simple_armor = CEntity::from_state(EntityState {
        number: 63,
        e_type: ET_ITEM,
        modelindex: 2,
        ..EntityState::default()
    });
    assert_eq!(
        add_item(&mut simple_armor, 3000, &media, &mut renderer),
        1,
        "simple item submits 1 sprite"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Sprite,
        "simple non-team item must be RefEntityType::Sprite"
    );
    approx_eq(
        renderer.entities[0].radius,
        14.0,
        1e-5,
        "simple item sprite radius is 14",
    );

    renderer.clear_recorded();
    let mut team_flag = CEntity::from_state(EntityState {
        number: 64,
        e_type: ET_ITEM,
        modelindex: 5,
        ..EntityState::default()
    });
    assert_eq!(
        add_item(&mut team_flag, 3000, &media, &mut renderer),
        1,
        "team item submits 1 model"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Model,
        "IT_TEAM must remain 3D model even in SimpleSprites mode"
    );
}

#[test]
fn add_missile_rocket_velocity_axis_dlight_and_trail() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    // Rocket moving along [300, 400, 0] -> normalized forward [0.6, 0.8, 0.0].
    let mut rocket = CEntity::from_state(EntityState {
        number: 70,
        e_type: ET_MISSILE,
        weapon: WP_ROCKET_LAUNCHER,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [0.0, 0.0, 10.0],
            tr_delta: [300.0, 400.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    rocket.lerp_origin = evaluate_entity_trajectory(&rocket.current_state.pos, 1500);

    let res = add_missile(&mut rocket, 1500, &media, &mut renderer);
    assert_eq!(res.ref_entities_added, 1, "rocket submits 1 RefEntity");
    assert_eq!(res.lights_added, 1, "rocket submits 1 dynamic light");
    assert_eq!(
        rocket.trail_time, 1500,
        "rocket trail_time updated to now_ms"
    );

    let Some(trail) = res.trail else {
        panic!("moving rocket must emit a MissileTrailEmit");
    };
    assert_eq!(trail.entity_num, 70, "trail entity_num");
    assert_eq!(trail.weapon, WP_ROCKET_LAUNCHER, "trail weapon");
    approx_vec3(
        trail.start_origin,
        [0.0, 0.0, 10.0],
        1e-4,
        "trail starts at tr_time origin",
    );
    approx_vec3(
        trail.end_origin,
        [150.0, 200.0, 10.0],
        1e-4,
        "trail ends at current missile lerp_origin",
    );

    assert_eq!(renderer.entities.len(), 1, "expected 1 rocket RefEntity");
    let ent = renderer.entities[0];
    assert_eq!(ent.re_type, RefEntityType::Model, "rocket is Model");
    assert_eq!(
        ent.h_model,
        media.missile_model(WP_ROCKET_LAUNCHER),
        "rocket model handle"
    );
    assert_ne!(
        ent.renderfx & RF_NOSHADOW,
        0,
        "missile must set RF_NOSHADOW"
    );
    approx_vec3(
        ent.axis[0],
        [0.6, 0.8, 0.0],
        1e-4,
        "rocket axis[0] matches normalized velocity",
    );
    assert_orthonormal(ent.axis, 1e-4, "rocket axis is orthonormal");

    assert_eq!(renderer.lights.len(), 1, "expected 1 rocket dlight");
    approx_eq(
        renderer.lights[0].intensity,
        200.0,
        1e-4,
        "rocket dlight intensity",
    );
    approx_vec3(
        renderer.lights[0].rgb,
        [1.0, 0.75, 0.0],
        1e-4,
        "rocket dlight RGB",
    );
}

#[test]
fn add_missile_stationary_fallback_and_plasma_sprite() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    // Stationary missile with zero velocity falls back to +Z forward axis and no trail.
    let mut stationary = CEntity::from_state(EntityState {
        number: 71,
        e_type: ET_MISSILE,
        weapon: WP_BFG,
        time: 90,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [5.0, 6.0, 7.0],
            tr_delta: [0.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    stationary.lerp_origin = [5.0, 6.0, 7.0];
    let stat_res = add_missile(&mut stationary, 1500, &media, &mut renderer);
    assert!(
        stat_res.trail.is_none(),
        "stationary missile must not emit a moving trail"
    );
    approx_vec3(
        renderer.entities[0].axis[0],
        [0.0, 0.0, 1.0],
        1e-5,
        "zero-velocity missile defaults forward axis to +Z",
    );

    // Plasma bolt renders as RT_SPRITE with radius 16 and plasma shader.
    renderer.clear_recorded();
    let mut plasma = CEntity::from_state(EntityState {
        number: 72,
        e_type: ET_MISSILE,
        weapon: WP_PLASMAGUN,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_delta: [2000.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    plasma.lerp_origin = [400.0, 0.0, 0.0];
    let plasma_res = add_missile(&mut plasma, 1200, &media, &mut renderer);
    assert_eq!(
        plasma_res.ref_entities_added, 1,
        "plasma bolt submits 1 sprite"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Sprite,
        "plasma bolt must be RefEntityType::Sprite"
    );
    approx_eq(
        renderer.entities[0].radius,
        16.0,
        1e-5,
        "plasma sprite radius is 16",
    );
    assert_eq!(
        renderer.entities[0].custom_shader,
        media.plasma_ball_shader(),
        "plasma uses plasma_ball_shader"
    );
}

#[test]
fn add_ref_entity_with_powerups_emits_overlay_passes() {
    let mut renderer = MockRefExport::default();
    let media = CustomMediaLookup {
        quad_shader: QHandle::new(91),
        invis_shader: QHandle::new(92),
        battlesuit_shader: QHandle::new(93),
        regen_shader: QHandle::new(94),
        ..CustomMediaLookup::default()
    };

    let base = RefEntity {
        h_model: QHandle::new(10),
        ..RefEntity::default()
    };

    // Quad + BattleSuit + Regen during pulse window ((1100 / 100) % 10 == 1) -> base + 3 shells.
    let state_all = EntityState {
        powerups: (1 << PW_QUAD) | (1 << PW_BATTLESUIT) | (1 << PW_REGEN),
        ..EntityState::default()
    };
    let count = add_ref_entity_with_powerups(&base, &state_all, 1100, &media, &mut renderer);
    assert_eq!(count, 4, "base + quad + regen + battlesuit = 4 passes");
    assert_eq!(
        renderer.entities[0].custom_shader,
        QHandle::INVALID,
        "base pass"
    );
    assert_eq!(
        renderer.entities[1].custom_shader,
        QHandle::new(91),
        "quad pass"
    );
    assert_eq!(
        renderer.entities[2].custom_shader,
        QHandle::new(94),
        "regen pass"
    );
    assert_eq!(
        renderer.entities[3].custom_shader,
        QHandle::new(93),
        "battlesuit pass"
    );

    // Invisibility replaces all passes with a single invis shader pass.
    renderer.clear_recorded();
    let state_invis = EntityState {
        powerups: (1 << PW_INVIS) | (1 << PW_QUAD),
        ..EntityState::default()
    };
    let invis_count =
        add_ref_entity_with_powerups(&base, &state_invis, 1100, &media, &mut renderer);
    assert_eq!(invis_count, 1, "PW_INVIS renders only 1 pass");
    assert_eq!(
        renderer.entities[0].custom_shader,
        QHandle::new(92),
        "PW_INVIS applies invis_shader"
    );
}

#[test]
fn add_mover_inline_bmodel_secondary_model_and_constant_light() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut mover = CEntity::from_state(EntityState {
        number: 80,
        e_type: ET_MOVER,
        solid: SOLID_BMODEL,
        modelindex: 3,
        modelindex2: 9,
        constant_light: pack_constant_light(255, 128, 0, 50),
        ..EntityState::default()
    });
    mover.lerp_origin = [20.0, 40.0, 60.0];
    mover.lerp_angles = [0.0, 180.0, 0.0];

    // At now_ms = 64 -> (64 >> 6) & 1 == 1.
    let res = add_mover(&mover, 64, &media, &mut renderer);
    assert_eq!(
        res.ref_entities_added, 2,
        "mover with modelindex2 submits 2 RefEntities"
    );
    assert_eq!(res.lights_added, 1, "mover constant_light submits 1 light");

    let primary = renderer.entities[0];
    let secondary = renderer.entities[1];
    assert_eq!(
        primary.h_model,
        media.inline_model(3),
        "SOLID_BMODEL uses inline_model"
    );
    assert_eq!(
        primary.skin_num, 1,
        "primary mover skin flickers via now_ms >> 6"
    );
    assert_ne!(primary.renderfx & RF_NOSHADOW, 0, "mover sets RF_NOSHADOW");
    assert_eq!(
        secondary.h_model,
        media.game_model(9),
        "mover modelindex2 uses game_model"
    );
    assert_eq!(secondary.skin_num, 0, "secondary mover skin_num is 0");

    assert_eq!(renderer.lights.len(), 1, "expected 1 constant light");
    let light = &renderer.lights[0];
    approx_vec3(light.origin, [20.0, 40.0, 60.0], 1e-5, "mover light origin");
    approx_eq(
        light.intensity,
        200.0,
        1e-4,
        "constant_light intensity = 50 * 4",
    );
    approx_vec3(
        light.rgb,
        [1.0, 128.0 / 255.0, 0.0],
        1e-4,
        "constant_light unpacked RGB",
    );

    // Non-bmodel mover uses game_model instead of inline_model.
    renderer.clear_recorded();
    mover.current_state.solid = 0;
    mover.current_state.modelindex2 = 0;
    mover.current_state.constant_light = 0;
    let non_bmodel_res = add_mover(&mover, 0, &media, &mut renderer);
    assert_eq!(
        non_bmodel_res.ref_entities_added, 1,
        "non-bmodel mover submits 1 entity"
    );
    assert_eq!(
        renderer.entities[0].h_model,
        media.game_model(3),
        "non-bmodel mover uses game_model"
    );
}

#[test]
fn add_beam_submits_beam_endpoints_and_shader() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let cent = CEntity::from_state(EntityState {
        number: 90,
        e_type: ET_BEAM,
        pos: Trajectory {
            tr_base: [10.0, 20.0, 30.0],
            ..Trajectory::default()
        },
        origin2: [110.0, 220.0, 330.0],
        ..EntityState::default()
    });

    assert_eq!(
        add_beam(&cent, &media, &mut renderer),
        1,
        "ET_BEAM submits 1"
    );
    let beam = renderer.entities[0];
    assert_eq!(beam.re_type, RefEntityType::Beam, "ET_BEAM re_type");
    approx_vec3(beam.origin, [10.0, 20.0, 30.0], 1e-5, "beam start origin");
    approx_vec3(
        beam.oldorigin,
        [110.0, 220.0, 330.0],
        1e-5,
        "beam end oldorigin",
    );
    approx_mat3(beam.axis, AXIS_DEFAULT, 1e-6, "beam uses identity axis");
    assert_ne!(beam.renderfx & RF_NOSHADOW, 0, "beam sets RF_NOSHADOW");
    assert_eq!(
        beam.custom_shader,
        media.beam_shader(),
        "beam uses media.beam_shader"
    );
}

#[test]
fn add_portal_sway_roll_camera_override_and_invalid_dir_guard() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut portal = CEntity::from_state(EntityState {
        number: 95,
        e_type: ET_PORTAL,
        origin2: [500.0, -100.0, 64.0],
        event_parm: 12,
        powerups: 3,     // sway flags -> oldframe
        frame: 45,       // rotation speed -> frame
        client_num: 128, // roll offset: 128/256 * 360 = 180 deg -> skin_num
        ..EntityState::default()
    });
    portal.lerp_origin = [0.0, 0.0, 64.0];

    assert_eq!(
        add_portal(&portal, &media, &mut renderer),
        1,
        "ET_PORTAL submits 1 RefEntity"
    );
    let ent = renderer.entities[0];
    assert_eq!(
        ent.re_type,
        RefEntityType::PortalSurface,
        "ET_PORTAL re_type"
    );
    approx_vec3(ent.origin, [0.0, 0.0, 64.0], 1e-5, "portal surface origin");
    approx_vec3(
        ent.oldorigin,
        [500.0, -100.0, 64.0],
        1e-5,
        "portal destination oldorigin",
    );
    approx_vec3(
        ent.axis[0],
        byte_to_dir(12),
        1e-5,
        "portal forward matches byte_to_dir",
    );
    assert_orthonormal(ent.axis, 1e-4, "portal camera axis is orthonormal");
    assert_eq!(ent.oldframe, 3, "portal sway mapped to oldframe");
    assert_eq!(ent.frame, 45, "portal rotation speed mapped to frame");
    assert_eq!(ent.skin_num, 180, "portal roll 128/256*360 = 180");

    // Out-of-range event_parm (byte_to_dir returns zero) must not produce NaN.
    renderer.clear_recorded();
    portal.current_state.event_parm = 999;
    assert_eq!(
        add_portal(&portal, &media, &mut renderer),
        1,
        "out-of-range event_parm still submits finite portal"
    );
    assert_orthonormal(
        renderer.entities[0].axis,
        1e-4,
        "fallback portal axis is finite and orthonormal",
    );

    // Custom portal_camera override takes precedence.
    renderer.clear_recorded();
    let mut custom_media = CustomMediaLookup::default();
    custom_media.portal_cameras.insert(
        95,
        PortalCamera {
            target_origin: [999.0, 888.0, 777.0],
            forward_dir: [0.0, 2.0, 0.0],
            sway_flags: 7,
            rotation_speed: 30,
            roll_degrees: 90,
        },
    );
    assert_eq!(
        add_portal(&portal, &custom_media, &mut renderer),
        1,
        "portal camera override submits 1 RefEntity"
    );
    let over = renderer.entities[0];
    approx_vec3(
        over.oldorigin,
        [999.0, 888.0, 777.0],
        1e-5,
        "override target_origin",
    );
    approx_vec3(
        over.axis[0],
        [0.0, 1.0, 0.0],
        1e-5,
        "override forward_dir normalized",
    );
    assert_eq!(over.oldframe, 7, "override sway_flags");
    assert_eq!(over.frame, 30, "override rotation_speed");
    assert_eq!(over.skin_num, 90, "override roll_degrees");
}

#[test]
fn add_grapple_hook_and_owner_cable_threshold() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut grapple = CEntity::from_state(EntityState {
        number: 110,
        e_type: ET_GRAPPLE,
        weapon: WP_GRAPPLING_HOOK,
        pos: Trajectory {
            tr_delta: [0.0, 500.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    grapple.lerp_origin = [200.0, 0.0, 20.0];

    // Owner far away (>= 64 units): emits lightning cable + grapple model.
    let far_owner = GrappleOwnerPose {
        origin: [0.0, 0.0, 0.0],
        angles: [0.0, 0.0, 0.0],
    };
    assert_eq!(
        add_grapple(&mut grapple, 1000, Some(far_owner), &media, &mut renderer),
        2,
        "grapple with far owner submits cable + hook"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Lightning,
        "first grapple submission is Lightning cable"
    );
    assert_eq!(
        renderer.entities[0].custom_shader,
        media.beam_shader(),
        "grapple cable uses beam_shader"
    );
    approx_vec3(
        renderer.entities[0].origin,
        [0.0, 0.0, 20.0],
        1e-4,
        "grapple cable starts at owner.z + 26 - 6",
    );
    assert_eq!(
        renderer.entities[1].re_type,
        RefEntityType::Model,
        "second grapple submission is hook model"
    );
    approx_vec3(
        renderer.entities[1].axis[0],
        [0.0, 1.0, 0.0],
        1e-4,
        "hook axis[0] points along velocity",
    );

    // Owner closer than 64 units: suppresses cable, submits hook only.
    renderer.clear_recorded();
    let near_owner = GrappleOwnerPose {
        origin: [180.0, 0.0, 0.0],
        angles: [0.0, 0.0, 0.0],
    };
    assert_eq!(
        add_grapple(&mut grapple, 1000, Some(near_owner), &media, &mut renderer),
        1,
        "grapple closer than 64 units omits cable"
    );
    assert_eq!(
        renderer.entities[0].re_type,
        RefEntityType::Model,
        "near grapple emits only hook model"
    );
}

// ---------------------------------------------------------------------------
// Full packet-entity batch & EF_NODRAW skipping tests
// ---------------------------------------------------------------------------

fn build_visual_packet_entities() -> Vec<CEntity> {
    let mut item = CEntity::from_state(EntityState {
        number: 10,
        e_type: ET_ITEM,
        modelindex: 2,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [10.0, 20.0, 30.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    item.misc_time = 1000;

    let missile = CEntity::from_state(EntityState {
        number: 11,
        e_type: ET_MISSILE,
        weapon: WP_ROCKET_LAUNCHER,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [0.0, 0.0, 50.0],
            tr_delta: [900.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });

    let mover = CEntity::from_state(EntityState {
        number: 12,
        e_type: ET_MOVER,
        solid: SOLID_BMODEL,
        modelindex: 2,
        constant_light: pack_constant_light(0, 255, 255, 25),
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [0.0, 0.0, 0.0],
            tr_delta: [100.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });

    let rider = CEntity::from_state(EntityState {
        number: 13,
        e_type: ET_GENERAL,
        modelindex: 5,
        ground_entity_num: 12,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [5.0, 0.0, 16.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });

    let beam = CEntity::from_state(EntityState {
        number: 14,
        e_type: ET_BEAM,
        pos: Trajectory {
            tr_base: [0.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        origin2: [0.0, 100.0, 0.0],
        ..EntityState::default()
    });

    let portal = CEntity::from_state(EntityState {
        number: 15,
        e_type: ET_PORTAL,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [200.0, 0.0, 32.0],
            ..Trajectory::default()
        },
        origin2: [-200.0, 0.0, 32.0],
        event_parm: 0,
        frame: 15,
        client_num: 64,
        ..EntityState::default()
    });

    vec![item, missile, mover, rider, beam, portal]
}

fn build_auxiliary_packet_entities() -> Vec<CEntity> {
    let nodraw_item = CEntity::from_state(EntityState {
        number: 16,
        e_type: ET_ITEM,
        e_flags: EF_NODRAW,
        modelindex: 3,
        ..EntityState::default()
    });
    let nodraw_missile = CEntity::from_state(EntityState {
        number: 17,
        e_type: ET_MISSILE,
        e_flags: EF_NODRAW,
        weapon: WP_ROCKET_LAUNCHER,
        constant_light: pack_constant_light(255, 255, 255, 100),
        ..EntityState::default()
    });
    let event_ent = CEntity::from_state(EntityState {
        number: 18,
        e_type: ET_EVENTS + 5,
        ..EntityState::default()
    });
    let push_trigger = CEntity::from_state(EntityState {
        number: 19,
        e_type: ET_PUSH_TRIGGER,
        ..EntityState::default()
    });
    let speaker = CEntity::from_state(EntityState {
        number: 20,
        e_type: ET_SPEAKER,
        client_num: 1,
        frame: 5,
        ..EntityState::default()
    });
    let team_base = CEntity::from_state(EntityState {
        number: 21,
        e_type: ET_TEAM,
        modelindex: 1,
        ..EntityState::default()
    });
    let invisible = CEntity::from_state(EntityState {
        number: 22,
        e_type: ET_INVISIBLE,
        ..EntityState::default()
    });
    let tele_trigger = CEntity::from_state(EntityState {
        number: 23,
        e_type: ET_TELEPORT_TRIGGER,
        ..EntityState::default()
    });
    let player = CEntity::from_state(EntityState {
        number: 1,
        e_type: ET_PLAYER,
        client_num: 1,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [0.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    let grapple = CEntity::from_state(EntityState {
        number: 24,
        e_type: ET_GRAPPLE,
        weapon: WP_GRAPPLING_HOOK,
        other_entity_num: 1,
        pos: Trajectory {
            tr_type: TR_STATIONARY,
            tr_base: [200.0, 0.0, 20.0],
            tr_delta: [1.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });

    vec![
        nodraw_item,
        nodraw_missile,
        event_ent,
        push_trigger,
        speaker,
        team_base,
        invisible,
        tele_trigger,
        player,
        grapple,
    ]
}

#[test]
fn add_packet_entities_full_scene_and_nodraw_skipping() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut entities = build_visual_packet_entities();
    entities.extend(build_auxiliary_packet_entities());

    let stats = add_packet_entities(&mut entities, 1500, 1000, 1500, 1.0, &media, &mut renderer);

    assert_eq!(stats.entities_processed, 16, "all 16 entities processed");
    assert_eq!(stats.skipped_nodraw, 2, "2 EF_NODRAW entities skipped");
    assert_eq!(stats.skipped_events, 1, "1 ET_EVENTS entity skipped");
    assert_eq!(
        stats.skipped_non_visual, 3,
        "push_trigger + invisible + tele_trigger = 3 non-visual"
    );
    assert_eq!(stats.speakers_triggered, 1, "1 speaker triggered");
    // Rendered RefEntities: item(1) + missile(1) + mover(1) + rider(1) + beam(1)
    //   + portal(1) + team_base(1) + player(1) + grapple_cable(1) + grapple_hook(1) = 10.
    assert_eq!(stats.ref_entities_added, 10, "expected 10 RefEntities");
    assert_eq!(
        renderer.entities.len(),
        10,
        "mock renderer recorded 10 RefEntities"
    );
    // Lights: missile(1) + mover constant_light(1) = 2 (no duplicate mover light, no nodraw light!).
    assert_eq!(stats.lights_added, 2, "expected exactly 2 dynamic lights");
    assert_eq!(
        renderer.lights.len(),
        2,
        "mock renderer recorded exactly 2 dynamic lights"
    );
    assert_eq!(
        stats.missile_trails.len(),
        1,
        "expected 1 missile trail emission"
    );

    // Verify rider (index 3 in renderer.entities) moved +50 along X from [5, 0, 16] to [55, 0, 16].
    approx_vec3(
        renderer.entities[3].origin,
        [55.0, 0.0, 16.0],
        1e-4,
        "entity standing on ET_MOVER has its origin adjusted",
    );
    // Verify speaker next trigger time updated: 1500 + 5 * 100 = 2000.
    assert_eq!(
        entities[10].misc_time, 2000,
        "speaker misc_time advances by frame * 100"
    );
}

#[test]
fn add_centity_dispositions_for_event_and_nodraw() {
    let mut renderer = MockRefExport::default();
    let media = DefaultMediaLookup;

    let mut ev = CEntity::from_state(EntityState {
        e_type: ET_EVENTS + 2,
        ..EntityState::default()
    });
    let ev_out = add_centity(&mut ev, 1000, 950, 1000, 1.0, &media, &mut renderer);
    assert_eq!(
        ev_out.disposition,
        EntityDisposition::SkippedEvent,
        "ET_EVENTS returns SkippedEvent"
    );

    let mut hidden = CEntity::from_state(EntityState {
        e_type: ET_ITEM,
        e_flags: EF_NODRAW,
        modelindex: 1,
        pos: Trajectory {
            tr_type: TR_LINEAR,
            tr_time: 1000,
            tr_base: [10.0, 0.0, 0.0],
            tr_delta: [100.0, 0.0, 0.0],
            ..Trajectory::default()
        },
        ..EntityState::default()
    });
    let nd_out = add_centity(&mut hidden, 1500, 1000, 1500, 1.0, &media, &mut renderer);
    assert_eq!(
        nd_out.disposition,
        EntityDisposition::SkippedNoDraw,
        "EF_NODRAW returns SkippedNoDraw"
    );
    assert!(
        renderer.entities.is_empty(),
        "EF_NODRAW submits no RefEntity"
    );
    // Lerp origin is still updated even when EF_NODRAW is set.
    approx_vec3(
        hidden.lerp_origin,
        [60.0, 0.0, 0.0],
        1e-4,
        "EF_NODRAW entity still updates lerp_origin",
    );
}

// ---------------------------------------------------------------------------
// Tag attachment matrix composition tests
// ---------------------------------------------------------------------------

#[test]
fn position_entity_on_tag_transform_and_backlerp() {
    let mut renderer = MockRefExport::default();
    let parent_model = QHandle::new(42);

    // Parent at [10, 20, 30], rotated +90 deg yaw:
    //   axis[0] = [0, 1, 0], axis[1] = [-1, 0, 0], axis[2] = [0, 0, 1].
    let parent = RefEntity {
        origin: [10.0, 20.0, 30.0],
        axis: angles_to_axis(&[0.0, 90.0, 0.0]),
        oldframe: 4,
        frame: 5,
        backlerp: 0.25,
        ..RefEntity::default()
    };

    // Tag offset [5, 3, 2] in parent space, rotated +90 deg yaw relative to parent.
    // World offset = 5*[0,1,0] + 3*[-1,0,0] + 2*[0,0,1] = [-3, 5, 2] -> origin [7, 25, 32].
    // Combined axis = rotZ(90) * rotZ(90) = rotZ(180).
    let tag_orient = Orientation {
        origin: [5.0, 3.0, 2.0],
        axis: angles_to_axis(&[0.0, 90.0, 0.0]),
    };
    renderer.register_tag(parent_model, "tag_weapon", tag_orient);

    let mut child = RefEntity {
        backlerp: 0.9,
        ..RefEntity::default()
    };
    let status = position_entity_on_tag(&mut child, &parent, parent_model, "tag_weapon", &renderer);
    assert_eq!(status, TagAttachResult::Attached, "tag must be found");

    // Verify exact lerp_tag query arguments (frac = 1.0 - backlerp = 0.75).
    let calls = renderer.tag_calls.borrow();
    assert_eq!(calls.len(), 1, "expected 1 lerp_tag call");
    assert_eq!(calls[0].model, parent_model, "lerp_tag model");
    assert_eq!(calls[0].start_frame, 4, "lerp_tag start_frame");
    assert_eq!(calls[0].end_frame, 5, "lerp_tag end_frame");
    approx_eq(calls[0].frac, 0.75, 1e-6, "lerp_tag frac = 1.0 - backlerp");
    assert_eq!(calls[0].tag_name, "tag_weapon", "lerp_tag name");
    drop(calls);

    approx_vec3(
        child.origin,
        [7.0, 25.0, 32.0],
        1e-4,
        "child origin transformed by parent axis",
    );
    approx_mat3(
        child.axis,
        angles_to_axis(&[0.0, 180.0, 0.0]),
        1e-4,
        "child axis is lerped.axis * parent.axis = 180 deg yaw",
    );
    approx_eq(
        child.backlerp,
        0.25,
        1e-6,
        "position_entity_on_tag copies parent.backlerp",
    );

    // Missing tag falls back gracefully to parent origin/axis and reports TagMissing.
    let mut fallback = RefEntity::default();
    let missing =
        position_entity_on_tag(&mut fallback, &parent, parent_model, "tag_none", &renderer);
    assert_eq!(
        missing,
        TagAttachResult::TagMissing,
        "missing tag returns TagMissing"
    );
    approx_vec3(
        fallback.origin,
        parent.origin,
        1e-5,
        "missing tag fallback origin equals parent.origin",
    );
    approx_mat3(
        fallback.axis,
        parent.axis,
        1e-5,
        "missing tag fallback axis equals parent.axis",
    );
}

#[test]
fn position_rotated_entity_on_tag_non_commuting_matrix_order() {
    let mut renderer = MockRefExport::default();
    let parent_model = QHandle::new(77);

    // Use three distinct non-commuting 3D rotations (pitch, yaw, roll) so only
    // `(entity.axis * lerped.axis) * parent.axis` produces the exact expected matrix.
    let entity_local = angles_to_axis(&[30.0, 0.0, 0.0]); // pitch 30
    let tag_local = angles_to_axis(&[0.0, 45.0, 0.0]); // yaw 45
    let parent_world = angles_to_axis(&[0.0, 0.0, 60.0]); // roll 60

    let parent = RefEntity {
        origin: [100.0, -50.0, 25.0],
        axis: parent_world,
        oldframe: 10,
        frame: 11,
        backlerp: 0.4,
        ..RefEntity::default()
    };
    let tag_orient = Orientation {
        origin: [8.0, -4.0, 2.0],
        axis: tag_local,
    };
    renderer.register_tag(parent_model, "tag_head", tag_orient);

    let mut head = RefEntity {
        axis: entity_local,
        backlerp: 0.125,
        ..RefEntity::default()
    };

    let status =
        position_rotated_entity_on_tag(&mut head, &parent, parent_model, "tag_head", &renderer);
    assert_eq!(status, TagAttachResult::Attached, "tag_head must attach");

    let expected_axis = matrix_multiply(&matrix_multiply(&entity_local, &tag_local), &parent_world);
    let wrong_order = matrix_multiply(&parent_world, &matrix_multiply(&tag_local, &entity_local));

    approx_mat3(
        head.axis,
        expected_axis,
        1e-5,
        "position_rotated_entity_on_tag computes (entity * tag) * parent",
    );
    assert_orthonormal(head.axis, 1e-4, "composed axis remains orthonormal");
    // Prove the test genuinely distinguishes multiplication order.
    let order_diff: f32 = (0..3)
        .flat_map(|r| (0..3).map(move |c| (expected_axis[r][c] - wrong_order[r][c]).abs()))
        .fold(0.0_f32, f32::max);
    assert!(
        order_diff > 0.2,
        "test rotations must be non-commuting (max diff={order_diff})"
    );
    // Unlike position_entity_on_tag, backlerp is preserved on rotated tag attachment.
    approx_eq(
        head.backlerp,
        0.125,
        1e-6,
        "position_rotated_entity_on_tag preserves entity.backlerp",
    );
}
