//! AAS client movement prediction and physics queries (`be_aas_move.c`, `be_aas_move.h`).
//!
//! Ports Quake III Arena's botlib movement settings, ground/swimming/ladder
//! predicates, jump-trajectory math, AAS bounding-box tracing
//! (`AAS_TraceClientBBox`), and multi-frame movement prediction
//! (`AAS_PredictClientMovement`).

use ioq3_qcommon::cm_load::{
    CONTENTS_LAVA, CONTENTS_SLIME, CONTENTS_SOLID, CONTENTS_WATER, ClipMap,
};
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::q_math::{
    VEC3_ORIGIN, angle_vectors, dot_product, vector_add, vector_length, vector_ma,
    vector_normalize, vector_scale, vector_subtract,
};

use crate::aas_data::AasReachability;
use crate::aas_world::{
    AREA_LADDER, AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA,
    AREACONTENTS_SLIME, AREACONTENTS_TELEPORTER, AREACONTENTS_WATER, AasWorld, AreaId, FACE_LADDER,
    PRESENCE_CROUCH, PRESENCE_NORMAL,
};
use crate::libvar::LibVarSystem;

/// Movement prediction stop event: no stop event occurred (`SE_NONE`).
pub const SE_NONE: i32 = 0;
/// Movement prediction stop event: walkable ground was hit (`SE_HITGROUND`).
pub const SE_HITGROUND: i32 = 1;
/// Movement prediction stop event: client left the ground (`SE_LEAVEGROUND`).
pub const SE_LEAVEGROUND: i32 = 2;
/// Movement prediction stop event: water was entered (`SE_ENTERWATER`).
pub const SE_ENTERWATER: i32 = 4;
/// Movement prediction stop event: slime was entered (`SE_ENTERSLIME`).
pub const SE_ENTERSLIME: i32 = 8;
/// Movement prediction stop event: lava was entered (`SE_ENTERLAVA`).
pub const SE_ENTERLAVA: i32 = 16;
/// Movement prediction stop event: ground was hit hard enough for falling damage (`SE_HITGROUNDDAMAGE`).
pub const SE_HITGROUNDDAMAGE: i32 = 32;
/// Movement prediction stop event: a drop-off gap was detected ahead (`SE_GAP`).
pub const SE_GAP: i32 = 64;
/// Movement prediction stop event: a jump-pad area was touched (`SE_TOUCHJUMPPAD`).
pub const SE_TOUCHJUMPPAD: i32 = 128;
/// Movement prediction stop event: a teleporter area was touched (`SE_TOUCHTELEPORTER`).
pub const SE_TOUCHTELEPORTER: i32 = 256;
/// Movement prediction stop event: the requested stop area was entered (`SE_ENTERAREA`).
pub const SE_ENTERAREA: i32 = 512;
/// Movement prediction stop event: ground was hit inside the requested stop area (`SE_HITGROUNDAREA`).
pub const SE_HITGROUNDAREA: i32 = 1024;
/// Movement prediction stop event: the specified bounding box was hit (`SE_HITBOUNDINGBOX`).
pub const SE_HITBOUNDINGBOX: i32 = 2048;
/// Movement prediction stop event: a cluster portal area was touched (`SE_TOUCHCLUSTERPORTAL`).
pub const SE_TOUCHCLUSTERPORTAL: i32 = 4096;

const C_TRACE_STACK_LIMIT: usize = 127;
const ON_EPSILON: f32 = 0.0;
const TRACEPLANE_EPSILON: f32 = 0.125;
const UP: [f32; 3] = [0.0, 0.0, 1.0];
const VEC_UP: [f32; 3] = [0.0, -1.0, 0.0];
const MOVEDIR_UP: [f32; 3] = [0.0, 0.0, 1.0];
const VEC_DOWN: [f32; 3] = [0.0, -2.0, 0.0];
const MOVEDIR_DOWN: [f32; 3] = [0.0, 0.0, -1.0];
const LIQUID_CONTENTS_MASK: i32 = CONTENTS_LAVA | CONTENTS_SLIME | CONTENTS_WATER;
const AREA_STOP_EVENTS_MASK: i32 =
    SE_ENTERAREA | SE_TOUCHJUMPPAD | SE_TOUCHTELEPORTER | SE_TOUCHCLUSTERPORTAL;

/// AAS physics constants and reachability-scoring weights (`aas_settings_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AasMoveSettings {
    pub phys_gravitydirection: [f32; 3],
    pub phys_friction: f32,
    pub phys_stopspeed: f32,
    pub phys_gravity: f32,
    pub phys_waterfriction: f32,
    pub phys_watergravity: f32,
    pub phys_maxvelocity: f32,
    pub phys_maxwalkvelocity: f32,
    pub phys_maxcrouchvelocity: f32,
    pub phys_maxswimvelocity: f32,
    pub phys_walkaccelerate: f32,
    pub phys_airaccelerate: f32,
    pub phys_swimaccelerate: f32,
    pub phys_maxstep: f32,
    pub phys_maxsteepness: f32,
    pub phys_maxwaterjump: f32,
    pub phys_maxbarrier: f32,
    pub phys_jumpvel: f32,
    pub phys_falldelta5: f32,
    pub phys_falldelta10: f32,
    pub rs_waterjump: f32,
    pub rs_teleport: f32,
    pub rs_barrierjump: f32,
    pub rs_startcrouch: f32,
    pub rs_startgrapple: f32,
    pub rs_startwalkoffledge: f32,
    pub rs_startjump: f32,
    pub rs_rocketjump: f32,
    pub rs_bfgjump: f32,
    pub rs_jumppad: f32,
    pub rs_aircontrolledjumppad: f32,
    pub rs_funcbob: f32,
    pub rs_startelevator: f32,
    pub rs_falldamage5: f32,
    pub rs_falldamage10: f32,
    pub rs_maxfallheight: f32,
    pub rs_maxjumpfallheight: f32,
}

impl AasMoveSettings {
    /// Return ioquake3's built-in default AAS physics settings (`AAS_InitSettings`).
    #[must_use]
    pub const fn ioq3_defaults() -> Self {
        Self {
            phys_gravitydirection: [0.0, 0.0, -1.0],
            phys_friction: 6.0,
            phys_stopspeed: 100.0,
            phys_gravity: 800.0,
            phys_waterfriction: 1.0,
            phys_watergravity: 400.0,
            phys_maxvelocity: 320.0,
            phys_maxwalkvelocity: 320.0,
            phys_maxcrouchvelocity: 100.0,
            phys_maxswimvelocity: 150.0,
            phys_walkaccelerate: 10.0,
            phys_airaccelerate: 1.0,
            phys_swimaccelerate: 4.0,
            phys_maxstep: 19.0,
            phys_maxsteepness: 0.7,
            phys_maxwaterjump: 18.0,
            phys_maxbarrier: 33.0,
            phys_jumpvel: 270.0,
            phys_falldelta5: 40.0,
            phys_falldelta10: 60.0,
            rs_waterjump: 400.0,
            rs_teleport: 50.0,
            rs_barrierjump: 100.0,
            rs_startcrouch: 300.0,
            rs_startgrapple: 500.0,
            rs_startwalkoffledge: 70.0,
            rs_startjump: 300.0,
            rs_rocketjump: 500.0,
            rs_bfgjump: 500.0,
            rs_jumppad: 250.0,
            rs_aircontrolledjumppad: 300.0,
            rs_funcbob: 300.0,
            rs_startelevator: 50.0,
            rs_falldamage5: 300.0,
            rs_falldamage10: 500.0,
            rs_maxfallheight: 0.0,
            rs_maxjumpfallheight: 450.0,
        }
    }

    /// Initialize settings from a [`LibVarSystem`], registering missing keys with
    /// ioquake3 defaults (`AAS_InitSettings`).
    #[must_use]
    pub fn from_libvars(libvars: &mut LibVarSystem) -> Self {
        Self {
            phys_gravitydirection: [0.0, 0.0, -1.0],
            phys_friction: libvars.lib_var_value(b"phys_friction", b"6"),
            phys_stopspeed: libvars.lib_var_value(b"phys_stopspeed", b"100"),
            phys_gravity: libvars.lib_var_value(b"phys_gravity", b"800"),
            phys_waterfriction: libvars.lib_var_value(b"phys_waterfriction", b"1"),
            phys_watergravity: libvars.lib_var_value(b"phys_watergravity", b"400"),
            phys_maxvelocity: libvars.lib_var_value(b"phys_maxvelocity", b"320"),
            phys_maxwalkvelocity: libvars.lib_var_value(b"phys_maxwalkvelocity", b"320"),
            phys_maxcrouchvelocity: libvars.lib_var_value(b"phys_maxcrouchvelocity", b"100"),
            phys_maxswimvelocity: libvars.lib_var_value(b"phys_maxswimvelocity", b"150"),
            phys_walkaccelerate: libvars.lib_var_value(b"phys_walkaccelerate", b"10"),
            phys_airaccelerate: libvars.lib_var_value(b"phys_airaccelerate", b"1"),
            phys_swimaccelerate: libvars.lib_var_value(b"phys_swimaccelerate", b"4"),
            phys_maxstep: libvars.lib_var_value(b"phys_maxstep", b"19"),
            phys_maxsteepness: libvars.lib_var_value(b"phys_maxsteepness", b"0.7"),
            phys_maxwaterjump: libvars.lib_var_value(b"phys_maxwaterjump", b"18"),
            phys_maxbarrier: libvars.lib_var_value(b"phys_maxbarrier", b"33"),
            phys_jumpvel: libvars.lib_var_value(b"phys_jumpvel", b"270"),
            phys_falldelta5: libvars.lib_var_value(b"phys_falldelta5", b"40"),
            phys_falldelta10: libvars.lib_var_value(b"phys_falldelta10", b"60"),
            rs_waterjump: libvars.lib_var_value(b"rs_waterjump", b"400"),
            rs_teleport: libvars.lib_var_value(b"rs_teleport", b"50"),
            rs_barrierjump: libvars.lib_var_value(b"rs_barrierjump", b"100"),
            rs_startcrouch: libvars.lib_var_value(b"rs_startcrouch", b"300"),
            rs_startgrapple: libvars.lib_var_value(b"rs_startgrapple", b"500"),
            rs_startwalkoffledge: libvars.lib_var_value(b"rs_startwalkoffledge", b"70"),
            rs_startjump: libvars.lib_var_value(b"rs_startjump", b"300"),
            rs_rocketjump: libvars.lib_var_value(b"rs_rocketjump", b"500"),
            rs_bfgjump: libvars.lib_var_value(b"rs_bfgjump", b"500"),
            rs_jumppad: libvars.lib_var_value(b"rs_jumppad", b"250"),
            rs_aircontrolledjumppad: libvars.lib_var_value(b"rs_aircontrolledjumppad", b"300"),
            rs_funcbob: libvars.lib_var_value(b"rs_funcbob", b"300"),
            rs_startelevator: libvars.lib_var_value(b"rs_startelevator", b"50"),
            rs_falldamage5: libvars.lib_var_value(b"rs_falldamage5", b"300"),
            rs_falldamage10: libvars.lib_var_value(b"rs_falldamage10", b"500"),
            rs_maxfallheight: libvars.lib_var_value(b"rs_maxfallheight", b"0"),
            rs_maxjumpfallheight: libvars.lib_var_value(b"rs_maxjumpfallheight", b"450"),
        }
    }
}

impl Default for AasMoveSettings {
    fn default() -> Self {
        Self::ioq3_defaults()
    }
}

/// Starting ground-contact state for client movement prediction.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum GroundState {
    /// Client starts airborne (not on walkable ground).
    #[default]
    Airborne,
    /// Client starts standing on walkable ground.
    OnGround,
}

impl GroundState {
    /// Return `true` when the client is on the ground.
    #[must_use]
    pub const fn is_on_ground(self) -> bool {
        matches!(self, Self::OnGround)
    }
}

/// World-space axis-aligned bounding box target for `SE_HITBOUNDINGBOX`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HitBBox {
    /// Minimum corner coordinates.
    pub mins: [f32; 3],
    /// Maximum corner coordinates.
    pub maxs: [f32; 3],
}

/// Result of sweeping a client bounding box through the AAS BSP tree (`aas_trace_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasTrace {
    /// `true` if the start point lies in a solid leaf or an area lacking `presence_type`.
    pub startsolid: bool,
    /// Fraction of the trace completed (`1.0` = no collision).
    pub fraction: f32,
    /// Final position of the swept point.
    pub endpos: [f32; 3],
    /// Entity number blocking the trace (`0` for AAS world geometry).
    pub ent: i32,
    /// Last valid area traversed (`0` if none).
    pub lastarea: i32,
    /// Area that blocked the trace (`0` for a solid leaf or no hit).
    pub area: i32,
    /// AAS plane index of the hit surface (`0` if none).
    pub planenum: i32,
}

/// Result of predicting client movement (`aas_clientmove_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasClientMove {
    /// Position at the end of movement prediction.
    pub endpos: [f32; 3],
    /// Area number at `endpos` (`0` if in solid).
    pub endarea: i32,
    /// Velocity at the end of movement prediction.
    pub velocity: [f32; 3],
    /// Last trace recorded when stopping on collision/ground/gap/area events.
    pub trace: AasTrace,
    /// Presence type at the end of movement prediction (`PRESENCE_*`).
    pub presencetype: i32,
    /// Stop event bitmask that ended prediction (`SE_*`).
    pub stopevent: i32,
    /// Point contents at the end of movement prediction (populated on liquid stop events).
    pub endcontents: i32,
    /// Total simulated time in seconds.
    pub time: f32,
    /// Number of simulated frames.
    pub frames: i32,
}

/// Input parameters for [`aas_predict_client_movement`] (`AAS_PredictClientMovement`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PredictMovementInput {
    /// Entity number to ignore during entity collision (`-1` for none).
    pub ent_num: i32,
    /// Starting world-space origin.
    pub origin: [f32; 3],
    /// Starting presence type (`PRESENCE_NORMAL` or `PRESENCE_CROUCH`).
    pub presence_type: i32,
    /// Starting ground-contact state.
    pub ground: GroundState,
    /// Starting velocity (units per second).
    pub velocity: [f32; 3],
    /// Client command movement vector applied during the first `cmd_frames` frames.
    pub cmd_move: [f32; 3],
    /// Number of frames during which `cmd_move` is active.
    pub cmd_frames: i32,
    /// Maximum number of frames to simulate.
    pub max_frames: i32,
    /// Duration of one simulated frame in seconds (`<= 0.0` defaults to `0.1`).
    pub frame_time: f32,
    /// Bitmask of `SE_*` stop events that terminate prediction early.
    pub stop_event: i32,
    /// Target area number for `SE_ENTERAREA` and `SE_HITGROUNDAREA`.
    pub stop_area_num: i32,
    /// Optional target bounding box for `SE_HITBOUNDINGBOX`.
    pub hit_bbox: Option<HitBBox>,
}

impl Default for PredictMovementInput {
    fn default() -> Self {
        Self {
            ent_num: -1,
            origin: VEC3_ORIGIN,
            presence_type: PRESENCE_NORMAL,
            ground: GroundState::Airborne,
            velocity: VEC3_ORIGIN,
            cmd_move: VEC3_ORIGIN,
            cmd_frames: 0,
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_NONE,
            stop_area_num: 0,
            hit_bbox: None,
        }
    }
}

#[derive(Clone, Copy)]
struct TraceStackEntry {
    start: [f32; 3],
    end: [f32; 3],
    planenum: i32,
    nodenum: i32,
}

#[derive(Clone, Copy)]
enum LiquidState {
    Dry,
    Swimming,
}

impl LiquidState {
    const fn is_swimming(self) -> bool {
        matches!(self, Self::Swimming)
    }
}

struct MoveContext<'a> {
    world: &'a AasWorld,
    clip_map: Option<&'a ClipMap>,
    settings: &'a AasMoveSettings,
    input: &'a PredictMovementInput,
}

#[derive(Clone, Copy)]
struct PredictState {
    org: [f32; 3],
    frame_test_vel: [f32; 3],
    presence_type: i32,
    ground: GroundState,
    jump_frame: i32,
    frame_time: f32,
}

impl PredictState {
    fn scaled_velocity(&self) -> [f32; 3] {
        vector_scale(&self.frame_test_vel, 1.0_f32 / self.frame_time)
    }

    fn stopped_move(
        &self,
        endpos: [f32; 3],
        endarea: i32,
        trace: AasTrace,
        stopevent: i32,
        frame_idx: i32,
    ) -> AasClientMove {
        AasClientMove {
            endpos,
            endarea,
            velocity: self.scaled_velocity(),
            trace,
            presencetype: self.presence_type,
            stopevent,
            endcontents: 0,
            time: i32_to_f32_c(frame_idx) * self.frame_time,
            frames: frame_idx,
        }
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C calls double-precision sqrt on float promoted to double and rounds back to float"
)]
fn sqrt_c(value: f32) -> f32 {
    f64::from(value).sqrt() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates mixed double literals in double precision then stores to float"
)]
fn f64_to_f32_c(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts int frame count to float when computing time = n * frametime"
)]
fn i32_to_f32_c(value: i32) -> f32 {
    value as f32
}

fn point_area_i32(world: &AasWorld, point: [f32; 3]) -> i32 {
    world.point_area_num(point).map_or(0, AreaId::as_i32)
}

fn plane_for_num(world: &AasWorld, plane_num: i32) -> Option<&crate::aas_data::AasPlane> {
    let idx = usize::try_from(plane_num).ok()?;
    world.plane(idx)
}

/// Return BSP-style `CONTENTS_*` flags at `point` derived from the AAS world.
///
/// Maps solid leaves to `CONTENTS_SOLID` and `AREACONTENTS_{WATER,SLIME,LAVA}`
/// to `CONTENTS_{WATER,SLIME,LAVA}`.
#[must_use]
pub fn aas_point_contents(world: &AasWorld, point: [f32; 3]) -> i32 {
    let Some(area) = world.point_area_num(point) else {
        return CONTENTS_SOLID;
    };
    let Some(settings) = world.area_settings(area) else {
        return 0;
    };
    let mut contents = 0_i32;
    if (settings.contents & AREACONTENTS_WATER) != 0 {
        contents |= CONTENTS_WATER;
    }
    if (settings.contents & AREACONTENTS_SLIME) != 0 {
        contents |= CONTENTS_SLIME;
    }
    if (settings.contents & AREACONTENTS_LAVA) != 0 {
        contents |= CONTENTS_LAVA;
    }
    contents
}

fn point_contents_env(world: &AasWorld, clip_map: Option<&ClipMap>, point: [f32; 3]) -> i32 {
    match clip_map {
        Some(cm) => cm.point_contents(point, 0),
        None => aas_point_contents(world, point),
    }
}

fn finalize_solid_hit(
    world: &AasWorld,
    trace: &mut AasTrace,
    start: [f32; 3],
    end: [f32; 3],
    entry: TraceStackEntry,
    blocking_area: i32,
) {
    #[expect(
        clippy::float_cmp,
        reason = "mirrors C AAS_TraceClientBBox exact start-point equality check for startsolid"
    )]
    let starts_in_solid = entry.start == start;
    let mut endpos = entry.start;
    let mut dir = VEC3_ORIGIN;

    if starts_in_solid {
        trace.startsolid = true;
        trace.fraction = 0.0;
    } else {
        trace.startsolid = false;
        dir = vector_subtract(&end, &start);
        let delta = vector_subtract(&entry.start, &start);
        let total_len = vector_normalize(&mut dir);
        trace.fraction = if total_len > 0.0 {
            vector_length(&delta) / total_len
        } else {
            0.0
        };
        endpos = vector_ma(&entry.start, -TRACEPLANE_EPSILON, &dir);
    }

    trace.endpos = endpos;
    trace.ent = 0;
    trace.area = blocking_area;
    trace.planenum = entry.planenum;

    if let Some(plane) = plane_for_num(world, trace.planenum)
        && dot_product(&dir, &plane.normal) > 0.0
    {
        let flipped = trace.planenum ^ 1;
        if plane_for_num(world, flipped).is_some() {
            trace.planenum = flipped;
        }
    }
}

fn push_node_children(
    stack: &mut Vec<TraceStackEntry>,
    entry: TraceStackEntry,
    node: &crate::aas_data::AasNode,
    plane: &crate::aas_data::AasPlane,
) -> bool {
    let cur_start = entry.start;
    let cur_end = entry.end;
    let mut front = dot_product(&cur_start, &plane.normal) - plane.dist;
    let back = dot_product(&cur_end, &plane.normal) - plane.dist;

    if front >= -ON_EPSILON && back >= -ON_EPSILON {
        stack.push(TraceStackEntry {
            start: cur_start,
            end: cur_end,
            planenum: entry.planenum,
            nodenum: node.children[0],
        });
        return stack.len() < C_TRACE_STACK_LIMIT;
    }

    if front < ON_EPSILON && back < ON_EPSILON {
        stack.push(TraceStackEntry {
            start: cur_start,
            end: cur_end,
            planenum: entry.planenum,
            nodenum: node.children[1],
        });
        return stack.len() < C_TRACE_STACK_LIMIT;
    }

    let tmp_planenum = entry.planenum;
    #[expect(
        clippy::float_cmp,
        reason = "mirrors C AAS_TraceClientBBox divide-by-zero guard"
    )]
    if front == back {
        front -= 0.001;
    }
    let raw_frac = if front < 0.0 {
        (front + TRACEPLANE_EPSILON) / (front - back)
    } else {
        (front - TRACEPLANE_EPSILON) / (front - back)
    };
    let frac = if raw_frac < 0.0 {
        0.001
    } else if raw_frac > 1.0 {
        0.999
    } else {
        raw_frac
    };
    let cur_mid = [
        cur_start[0] + (cur_end[0] - cur_start[0]) * frac,
        cur_start[1] + (cur_end[1] - cur_start[1]) * frac,
        cur_start[2] + (cur_end[2] - cur_start[2]) * frac,
    ];
    let side = usize::from(front < 0.0);

    // Push back segment first so the near segment is popped and tested first.
    stack.push(TraceStackEntry {
        start: cur_mid,
        end: cur_end,
        planenum: node.plane_num,
        nodenum: node.children[1 - side],
    });
    if stack.len() >= C_TRACE_STACK_LIMIT {
        return false;
    }
    stack.push(TraceStackEntry {
        start: cur_start,
        end: cur_mid,
        planenum: tmp_planenum,
        nodenum: node.children[side],
    });
    stack.len() < C_TRACE_STACK_LIMIT
}

/// Sweep a client bounding box through the AAS BSP tree (`AAS_TraceClientBBox`).
///
/// Traces `[start, end]` against solid AAS leaves and areas whose presence mask
/// does not intersect `presence_type`. Dynamic entity collision (`pass_ent`) is
/// not linked into [`AasWorld`], so only static AAS geometry is tested.
#[must_use]
pub fn trace_client_bbox(
    world: &AasWorld,
    start: [f32; 3],
    end: [f32; 3],
    presence_type: i32,
    pass_ent: i32,
) -> AasTrace {
    let _ = pass_ent;
    let mut trace = AasTrace::default();
    let data = world.data();
    if data.nodes.len() <= 1 {
        return trace;
    }

    let mut stack = Vec::with_capacity(C_TRACE_STACK_LIMIT);
    stack.push(TraceStackEntry {
        start,
        end,
        planenum: 0,
        nodenum: 1,
    });

    while let Some(entry) = stack.pop() {
        let nodenum = entry.nodenum;
        if nodenum < 0 {
            let area_raw = nodenum.wrapping_neg();
            let area_settings = world
                .area_id(area_raw)
                .and_then(|id| world.area_settings(id));
            let Some(settings) = area_settings else {
                return trace;
            };
            if (settings.presence_type & presence_type) == 0 {
                finalize_solid_hit(world, &mut trace, start, end, entry, area_raw);
                return trace;
            }
            trace.lastarea = area_raw;
            continue;
        }

        if nodenum == 0 {
            finalize_solid_hit(world, &mut trace, start, end, entry, 0);
            return trace;
        }

        let Some(node_idx) = usize::try_from(nodenum).ok() else {
            return trace;
        };
        let Some(node) = data.nodes.get(node_idx) else {
            return trace;
        };
        let Some(plane) = plane_for_num(world, node.plane_num) else {
            return trace;
        };

        if !push_node_children(&mut stack, entry, node, plane) {
            return trace;
        }
    }

    trace.startsolid = false;
    trace.fraction = 1.0;
    trace.endpos = end;
    trace.ent = 0;
    trace.area = 0;
    trace.planenum = 0;
    trace
}

/// Drop `origin` up to 100 units straight down to the floor using AAS geometry (`AAS_DropToFloor`).
///
/// Returns `None` if `origin` starts inside solid; otherwise returns the landed position.
/// For exact BSP brush collision with arbitrary `mins`/`maxs`, use
/// [`aas_drop_to_floor_with_clipmap`].
#[must_use]
pub fn aas_drop_to_floor(
    world: &AasWorld,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<[f32; 3]> {
    let end = [origin[0], origin[1], origin[2] - 100.0];
    let presence_type = if maxs[2] - mins[2] > 32.0 {
        PRESENCE_NORMAL
    } else {
        PRESENCE_NORMAL | PRESENCE_CROUCH
    };
    let trace = trace_client_bbox(world, origin, end, presence_type, 0);
    if trace.startsolid {
        None
    } else {
        Some(trace.endpos)
    }
}

/// Drop `origin` up to 100 units straight down using BSP brush collision (`AAS_DropToFloor`).
///
/// Returns `None` if the box starts inside `CONTENTS_SOLID`; otherwise returns `trace.endpos`.
#[must_use]
pub fn aas_drop_to_floor_with_clipmap(
    clip_map: &ClipMap,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<[f32; 3]> {
    let end = [origin[0], origin[1], origin[2] - 100.0];
    let trace = box_trace(clip_map, origin, end, mins, maxs, 0, CONTENTS_SOLID, false);
    if trace.startsolid {
        None
    } else {
        Some(trace.endpos)
    }
}

/// Return `true` if `origin` is pressed against a climbable ladder face (`AAS_AgainstLadder`).
#[must_use]
pub fn aas_against_ladder(world: &AasWorld, origin: [f32; 3]) -> bool {
    let mut org = origin;
    let mut area_id = world.point_area_num(org);
    if area_id.is_none() {
        org[0] += 1.0;
        area_id = world.point_area_num(org);
    }
    if area_id.is_none() {
        org[1] += 1.0;
        area_id = world.point_area_num(org);
    }
    if area_id.is_none() {
        org[0] -= 2.0;
        area_id = world.point_area_num(org);
    }
    if area_id.is_none() {
        org[1] -= 2.0;
        area_id = world.point_area_num(org);
    }

    let Some(area_id) = area_id else {
        return false;
    };
    let Some(settings) = world.area_settings(area_id) else {
        return false;
    };
    if (settings.area_flags & AREA_LADDER) == 0 {
        return false;
    }
    if (settings.presence_type & PRESENCE_NORMAL) == 0 {
        return false;
    }

    let Some(area) = world.area(area_id) else {
        return false;
    };
    let Ok(first_face) = usize::try_from(area.first_face) else {
        return false;
    };
    let Ok(num_faces) = usize::try_from(area.num_faces) else {
        return false;
    };
    let Some(end_face) = first_face.checked_add(num_faces) else {
        return false;
    };
    let data = world.data();
    let Some(face_refs) = data.face_index.get(first_face..end_face) else {
        return false;
    };

    for &face_ref in face_refs {
        let side = i32::from(face_ref < 0);
        let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
            continue;
        };
        let Some(face) = data.faces.get(face_idx) else {
            continue;
        };
        if (face.face_flags & FACE_LADDER) == 0 {
            continue;
        }
        let plane = plane_for_num(world, face.plane_num ^ side)
            .or_else(|| plane_for_num(world, face.plane_num));
        let Some(plane) = plane else {
            continue;
        };
        if (dot_product(&plane.normal, &origin) - plane.dist).abs() < 3.0
            && world.point_inside_face(face_idx, origin, 0.1)
        {
            return true;
        }
    }
    false
}

/// Return `true` if a client at `origin` is standing on walkable ground (`AAS_OnGround`).
#[must_use]
pub fn aas_on_ground(
    world: &AasWorld,
    settings: &AasMoveSettings,
    origin: [f32; 3],
    presence_type: i32,
    pass_ent: i32,
) -> bool {
    let end = [origin[0], origin[1], origin[2] - 10.0];
    let trace = trace_client_bbox(world, origin, end, presence_type, pass_ent);
    if trace.startsolid || trace.fraction >= 1.0 {
        return false;
    }
    if origin[2] - trace.endpos[2] > 10.0 {
        return false;
    }
    let Some(plane) = plane_for_num(world, trace.planenum) else {
        return false;
    };
    dot_product(&plane.normal, &UP) >= settings.phys_maxsteepness
}

/// Return `true` if a client at `origin` is swimming using AAS area contents (`AAS_Swimming`).
#[must_use]
pub fn aas_swimming(world: &AasWorld, origin: [f32; 3]) -> bool {
    let test_org = [origin[0], origin[1], origin[2] - 2.0];
    (aas_point_contents(world, test_org) & LIQUID_CONTENTS_MASK) != 0
}

/// Return `true` if a client at `origin` is swimming using BSP point contents (`AAS_Swimming`).
#[must_use]
pub fn aas_swimming_with_clipmap(clip_map: &ClipMap, origin: [f32; 3]) -> bool {
    let test_org = [origin[0], origin[1], origin[2] - 2.0];
    (clip_map.point_contents(test_org, 0) & LIQUID_CONTENTS_MASK) != 0
}

fn swimming_env(world: &AasWorld, clip_map: Option<&ClipMap>, origin: [f32; 3]) -> bool {
    let test_org = [origin[0], origin[1], origin[2] - 2.0];
    (point_contents_env(world, clip_map, test_org) & LIQUID_CONTENTS_MASK) != 0
}

/// Convert Quake entity move angles into a unit movement direction (`AAS_SetMovedir`).
#[must_use]
pub fn aas_set_movedir(angles: [f32; 3]) -> [f32; 3] {
    if angles == VEC_UP {
        MOVEDIR_UP
    } else if angles == VEC_DOWN {
        MOVEDIR_DOWN
    } else {
        angle_vectors(&angles).0
    }
}

/// Compute the run-up starting point for a jump reachability (`AAS_JumpReachRunStart`).
#[must_use]
pub fn aas_jump_reach_run_start(
    world: &AasWorld,
    settings: &AasMoveSettings,
    reach: &AasReachability,
) -> [f32; 3] {
    let mut hor_dir = [
        reach.start[0] - reach.end[0],
        reach.start[1] - reach.end[1],
        0.0,
    ];
    let _ = vector_normalize(&mut hor_dir);
    let mut start = reach.start;
    start[2] += 1.0;
    let cmd_move = vector_scale(&hor_dir, 400.0);

    let input = PredictMovementInput {
        ent_num: -1,
        origin: start,
        presence_type: PRESENCE_NORMAL,
        ground: GroundState::OnGround,
        velocity: VEC3_ORIGIN,
        cmd_move,
        cmd_frames: 1,
        max_frames: 2,
        frame_time: 0.1,
        stop_event: SE_ENTERWATER | SE_ENTERSLIME | SE_ENTERLAVA | SE_HITGROUNDDAMAGE | SE_GAP,
        stop_area_num: 0,
        hit_bbox: None,
    };

    match aas_predict_client_movement(world, settings, &input) {
        Some(client_move) => {
            if (client_move.stopevent & (SE_ENTERSLIME | SE_ENTERLAVA | SE_HITGROUNDDAMAGE)) != 0 {
                start
            } else {
                client_move.endpos
            }
        }
        None => start,
    }
}

fn weapon_jump_z_velocity_from_impact(
    settings: &AasMoveSettings,
    origin: [f32; 3],
    impact_endpos: [f32; 3],
    radius_damage: f32,
) -> f32 {
    let bot_mins = [-16.0_f32, -16.0, -24.0];
    let bot_maxs = [16.0_f32, 16.0, 32.0];
    let sum = vector_add(&bot_mins, &bot_maxs);
    let center = vector_ma(&origin, 0.5, &sum);
    let offset = vector_subtract(&impact_endpos, &center);

    let mut points =
        f64_to_f32_c(f64::from(radius_damage) - 0.5 * f64::from(vector_length(&offset)));
    if points < 0.0 {
        points = 0.0;
    }
    points *= 0.5;

    let mass = 200.0_f64;
    let knockback = f64::from(points);
    let mut dir = vector_subtract(&origin, &impact_endpos);
    let _ = vector_normalize(&mut dir);
    let scale = f64_to_f32_c(1600.0_f64 * knockback / mass);
    let kvel = vector_scale(&dir, scale);
    kvel[2] + settings.phys_jumpvel
}

fn weapon_jump_ray(origin: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let rocket_offset = [8.0_f32, 8.0, -8.0];
    let view_angles = [90.0_f32, 0.0, 0.0];
    let (forward, right, _) = angle_vectors(&view_angles);
    let start = [
        origin[0] + forward[0] * rocket_offset[0] + right[0] * rocket_offset[1],
        origin[1] + forward[1] * rocket_offset[0] + right[1] * rocket_offset[1],
        origin[2]
            + 8.0
            + forward[2] * rocket_offset[0]
            + right[2] * rocket_offset[1]
            + rocket_offset[2],
    ];
    let end = vector_ma(&start, 500.0, &forward);
    (start, end)
}

/// Estimate upward velocity from a rocket jump at `origin` using AAS geometry
/// (`AAS_RocketJumpZVelocity`).
#[must_use]
pub fn aas_rocket_jump_z_velocity(
    world: &AasWorld,
    settings: &AasMoveSettings,
    origin: [f32; 3],
) -> f32 {
    let (start, end) = weapon_jump_ray(origin);
    let trace = trace_client_bbox(world, start, end, PRESENCE_NORMAL | PRESENCE_CROUCH, 1);
    weapon_jump_z_velocity_from_impact(settings, origin, trace.endpos, 120.0)
}

/// Estimate upward velocity from a rocket jump at `origin` using BSP collision
/// (`AAS_RocketJumpZVelocity`).
#[must_use]
pub fn aas_rocket_jump_z_velocity_with_clipmap(
    clip_map: &ClipMap,
    settings: &AasMoveSettings,
    origin: [f32; 3],
) -> f32 {
    let (start, end) = weapon_jump_ray(origin);
    let trace = box_trace(
        clip_map,
        start,
        end,
        VEC3_ORIGIN,
        VEC3_ORIGIN,
        0,
        CONTENTS_SOLID,
        false,
    );
    weapon_jump_z_velocity_from_impact(settings, origin, trace.endpos, 120.0)
}

/// Estimate upward velocity from a BFG jump at `origin` using AAS geometry
/// (`AAS_BFGJumpZVelocity`).
///
/// Mirrors ioquake3 `be_aas_move.c`, which passes `120.0` radius damage to
/// `AAS_WeaponJumpZVelocity`.
#[must_use]
pub fn aas_bfg_jump_z_velocity(
    world: &AasWorld,
    settings: &AasMoveSettings,
    origin: [f32; 3],
) -> f32 {
    aas_rocket_jump_z_velocity(world, settings, origin)
}

/// Estimate upward velocity from a BFG jump at `origin` using BSP collision
/// (`AAS_BFGJumpZVelocity`).
#[must_use]
pub fn aas_bfg_jump_z_velocity_with_clipmap(
    clip_map: &ClipMap,
    settings: &AasMoveSettings,
    origin: [f32; 3],
) -> f32 {
    aas_rocket_jump_z_velocity_with_clipmap(clip_map, settings, origin)
}

/// Apply Quake-style wish-direction acceleration to `velocity` (`AAS_Accelerate`).
pub fn aas_accelerate(
    velocity: &mut [f32; 3],
    frame_time: f32,
    wish_dir: [f32; 3],
    wish_speed: f32,
    accel: f32,
) {
    let current_speed = dot_product(velocity, &wish_dir);
    let add_speed = wish_speed - current_speed;
    if add_speed <= 0.0 {
        return;
    }
    let mut accel_speed = accel * frame_time * wish_speed;
    if accel_speed > add_speed {
        accel_speed = add_speed;
    }
    for axis in 0..3 {
        velocity[axis] += accel_speed * wish_dir[axis];
    }
}

/// Apply horizontal ground/water friction to `velocity` (`AAS_ApplyFriction`).
pub fn aas_apply_friction(
    velocity: &mut [f32; 3],
    friction: f32,
    stop_speed: f32,
    frame_time: f32,
) {
    let speed = sqrt_c(velocity[0] * velocity[0] + velocity[1] * velocity[1]);
    if speed > 0.0 {
        let control = if speed < stop_speed {
            stop_speed
        } else {
            speed
        };
        let mut new_speed = speed - frame_time * control * friction;
        if new_speed < 0.0 {
            new_speed = 0.0;
        }
        new_speed /= speed;
        velocity[0] *= new_speed;
        velocity[1] *= new_speed;
    }
}

/// Clip a swept client bounding box against an axis-aligned box `[mins, maxs]` (`AAS_ClipToBBox`).
///
/// Matches C `AAS_ClipToBBox` side effects on `trace`: initializes `trace.endpos = end`
/// and `trace.fraction = 1.0`, and overwrites the hit fields when returning `true`.
pub fn aas_clip_to_bbox(
    trace: &mut AasTrace,
    start: [f32; 3],
    end: [f32; 3],
    presence_type: i32,
    mins: [f32; 3],
    maxs: [f32; 3],
) -> bool {
    let (bbox_mins, bbox_maxs) = AasWorld::presence_type_bounding_box(presence_type)
        .unwrap_or(([-15.0, -15.0, -24.0], [15.0, 15.0, 8.0]));
    let abs_mins = vector_subtract(&mins, &bbox_maxs);
    let abs_maxs = vector_subtract(&maxs, &bbox_mins);

    trace.endpos = end;
    trace.fraction = 1.0;

    for axis in 0..3 {
        if start[axis] < abs_mins[axis] && end[axis] < abs_mins[axis] {
            return false;
        }
        if start[axis] > abs_maxs[axis] && end[axis] > abs_maxs[axis] {
            return false;
        }
    }

    let dir = vector_subtract(&end, &start);
    let mut hit_frac = None;

    for axis in 0..3 {
        let plane_dist = if dir[axis] > 0.0 {
            abs_mins[axis]
        } else {
            abs_maxs[axis]
        };
        let front = start[axis] - plane_dist;
        let back = end[axis] - plane_dist;
        let frac = front / (front - back);

        let side1 = (axis + 1) % 3;
        let mid1 = start[side1] + dir[side1] * frac;
        if mid1 > abs_mins[side1] && mid1 < abs_maxs[side1] {
            let side2 = (side1 + 1) % 3;
            let mid2 = start[side2] + dir[side2] * frac;
            if mid2 > abs_mins[side2] && mid2 < abs_maxs[side2] {
                hit_frac = Some(frac);
                break;
            }
        }
    }

    if let Some(frac) = hit_frac {
        trace.startsolid = false;
        trace.fraction = frac;
        trace.ent = 0;
        trace.planenum = 0;
        trace.area = 0;
        trace.lastarea = 0;
        trace.endpos = [
            start[0] + dir[0] * frac,
            start[1] + dir[1] * frac,
            start[2] + dir[2] * frac,
        ];
        return true;
    }

    false
}

/// Calculate the horizontal launch speed required for a parabolic jump from
/// `start` to `end` with initial upward velocity `z_vel` (`AAS_HorizontalVelocityForJump`).
///
/// Returns `Some(speed)` when the jump is physically reachable within
/// `settings.phys_maxvelocity`, or `None` if `end` is too high, flight time is
/// zero, gravity is non-positive, or the required horizontal speed exceeds
/// `settings.phys_maxvelocity`.
#[must_use]
pub fn aas_horizontal_velocity_for_jump(
    settings: &AasMoveSettings,
    z_vel: f32,
    start: [f32; 3],
    end: [f32; 3],
) -> Option<f32> {
    let phys_gravity = settings.phys_gravity;
    let phys_maxvelocity = settings.phys_maxvelocity;
    if phys_gravity <= 0.0 {
        return None;
    }

    let z_over_g = z_vel / phys_gravity;
    let max_jump =
        f64_to_f32_c(0.5_f64 * f64::from(phys_gravity) * f64::from(z_over_g) * f64::from(z_over_g));
    let top = start[2] + max_jump;
    let height_to_fall = top - end[2];
    if height_to_fall < 0.0 {
        return None;
    }

    let fall_time =
        f64_to_f32_c((f64::from(height_to_fall) / (0.5_f64 * f64::from(phys_gravity))).sqrt());
    let dir = vector_subtract(&end, &start);
    let total_time = fall_time + z_over_g;
    if total_time == 0.0 {
        return None;
    }

    let horiz_dist = f64::from(dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
    let velocity = f64_to_f32_c(horiz_dist / f64::from(total_time));
    if velocity > phys_maxvelocity {
        return None;
    }
    Some(velocity)
}

fn step_frame_physics(
    ctx: &MoveContext<'_>,
    state: &mut PredictState,
    frame_idx: i32,
) -> LiquidState {
    let swimming = swimming_env(ctx.world, ctx.clip_map, state.org);
    let liquid_state = if swimming {
        LiquidState::Swimming
    } else {
        LiquidState::Dry
    };
    let gravity = if swimming {
        ctx.settings.phys_watergravity
    } else {
        ctx.settings.phys_gravity
    };
    let phys_jump_vel = ctx.settings.phys_jumpvel * state.frame_time;
    let inv_frame_time = 1.0_f32 / state.frame_time;

    state.frame_test_vel[2] = f64_to_f32_c(
        f64::from(state.frame_test_vel[2])
            - f64::from(gravity) * 0.1_f64 * f64::from(state.frame_time),
    );

    if state.ground.is_on_ground() || swimming {
        let friction = if swimming {
            ctx.settings.phys_waterfriction
        } else {
            ctx.settings.phys_friction
        };
        state.frame_test_vel = vector_scale(&state.frame_test_vel, inv_frame_time);
        aas_apply_friction(
            &mut state.frame_test_vel,
            friction,
            ctx.settings.phys_stopspeed,
            state.frame_time,
        );
        state.frame_test_vel = vector_scale(&state.frame_test_vel, state.frame_time);
    }

    let mut crouch = false;
    if frame_idx < ctx.input.cmd_frames {
        let mut max_vel = ctx.settings.phys_maxwalkvelocity;
        let mut accelerate = ctx.settings.phys_airaccelerate;
        let mut wish_dir = ctx.input.cmd_move;

        if state.ground.is_on_ground() {
            if ctx.input.cmd_move[2] < -300.0 {
                crouch = true;
                max_vel = ctx.settings.phys_maxcrouchvelocity;
            }
            if !swimming && ctx.input.cmd_move[2] > 1.0 {
                state.frame_test_vel[2] = f64_to_f32_c(
                    f64::from(phys_jump_vel)
                        - f64::from(gravity) * 0.1_f64 * f64::from(state.frame_time)
                        + 5.0_f64,
                );
                state.jump_frame = frame_idx;
                accelerate = ctx.settings.phys_airaccelerate;
            } else {
                accelerate = ctx.settings.phys_walkaccelerate;
            }
        }

        if swimming {
            max_vel = ctx.settings.phys_maxswimvelocity;
            accelerate = ctx.settings.phys_swimaccelerate;
        } else {
            wish_dir[2] = 0.0;
        }

        let mut wish_speed = vector_normalize(&mut wish_dir);
        if wish_speed > max_vel {
            wish_speed = max_vel;
        }
        state.frame_test_vel = vector_scale(&state.frame_test_vel, inv_frame_time);
        aas_accelerate(
            &mut state.frame_test_vel,
            state.frame_time,
            wish_dir,
            wish_speed,
            accelerate,
        );
        state.frame_test_vel = vector_scale(&state.frame_test_vel, state.frame_time);
    }

    if crouch {
        state.presence_type = PRESENCE_CROUCH;
    } else if state.presence_type == PRESENCE_CROUCH
        && (ctx.world.point_presence_type(state.org) & PRESENCE_NORMAL) != 0
    {
        state.presence_type = PRESENCE_NORMAL;
    }

    liquid_state
}

fn check_area_stop_events(
    ctx: &MoveContext<'_>,
    state: &PredictState,
    trace: AasTrace,
    frame_idx: i32,
) -> Option<AasClientMove> {
    if (ctx.input.stop_event & AREA_STOP_EVENTS_MASK) == 0 {
        return None;
    }
    let traced = ctx.world.trace_areas(state.org, trace.endpos, 20);
    for (area_id, entry_point) in traced {
        let area_num = area_id.as_i32();
        let contents = ctx.world.area_settings(area_id).map_or(0, |s| s.contents);
        let triggered =
            if (ctx.input.stop_event & SE_ENTERAREA) != 0 && area_num == ctx.input.stop_area_num {
                Some(SE_ENTERAREA)
            } else if (ctx.input.stop_event & SE_TOUCHJUMPPAD) != 0
                && frame_idx != 0
                && (contents & AREACONTENTS_JUMPPAD) != 0
            {
                Some(SE_TOUCHJUMPPAD)
            } else if (ctx.input.stop_event & SE_TOUCHTELEPORTER) != 0
                && (contents & AREACONTENTS_TELEPORTER) != 0
            {
                Some(SE_TOUCHTELEPORTER)
            } else if (ctx.input.stop_event & SE_TOUCHCLUSTERPORTAL) != 0
                && (contents & AREACONTENTS_CLUSTERPORTAL) != 0
            {
                Some(SE_TOUCHCLUSTERPORTAL)
            } else {
                None
            };

        if let Some(event) = triggered {
            return Some(state.stopped_move(entry_point, area_num, trace, event, frame_idx));
        }
    }
    None
}

fn try_step_up(
    ctx: &MoveContext<'_>,
    state: &mut PredictState,
    plane_normal: [f32; 3],
    end: [f32; 3],
    left_test_vel: &mut [f32; 3],
    frame_idx: i32,
) -> bool {
    let is_vertical_wall = plane_normal[2] == 0.0;
    if !is_vertical_wall || (state.jump_frame >= 0 && frame_idx - state.jump_frame <= 2) {
        return false;
    }

    let mut start = vector_ma(&state.org, -0.25, &plane_normal);
    let step_end = start;
    start[2] += ctx.settings.phys_maxstep;

    let step_trace = trace_client_bbox(
        ctx.world,
        start,
        step_end,
        state.presence_type,
        ctx.input.ent_num,
    );
    if step_trace.startsolid {
        return false;
    }

    let Some(step_plane) = plane_for_num(ctx.world, step_trace.planenum) else {
        return false;
    };
    if dot_product(&step_plane.normal, &UP) <= ctx.settings.phys_maxsteepness {
        return false;
    }

    *left_test_vel = vector_subtract(&end, &step_trace.endpos);
    left_test_vel[2] = 0.0;
    state.frame_test_vel[2] = 0.0;
    state.org[2] = step_trace.endpos[2];
    true
}

fn check_ground_damage_stop(
    ctx: &MoveContext<'_>,
    state: &PredictState,
    old_frame_test_vel: [f32; 3],
    trace: AasTrace,
    frame_idx: i32,
    liquid_state: LiquidState,
) -> Option<AasClientMove> {
    if (ctx.input.stop_event & SE_HITGROUNDDAMAGE) == 0 {
        return None;
    }
    let mut delta = 0.0_f32;
    if old_frame_test_vel[2] < 0.0
        && state.frame_test_vel[2] > old_frame_test_vel[2]
        && !state.ground.is_on_ground()
    {
        delta = old_frame_test_vel[2];
    } else if state.ground.is_on_ground() {
        delta = state.frame_test_vel[2] - old_frame_test_vel[2];
    }

    if delta == 0.0 {
        return None;
    }
    delta *= 10.0;
    delta = f64_to_f32_c(f64::from(delta * delta) * 0.0001_f64);
    if liquid_state.is_swimming() {
        delta = 0.0;
    }
    if delta > 40.0 {
        // C intentionally copies frame_test_vel directly (unscaled) on SE_HITGROUNDDAMAGE.
        return Some(AasClientMove {
            endpos: state.org,
            endarea: point_area_i32(ctx.world, state.org),
            velocity: state.frame_test_vel,
            trace,
            presencetype: state.presence_type,
            stopevent: SE_HITGROUNDDAMAGE,
            endcontents: 0,
            time: i32_to_f32_c(frame_idx) * state.frame_time,
            frames: frame_idx,
        });
    }
    None
}

fn check_liquid_stop_events(
    ctx: &MoveContext<'_>,
    state: &PredictState,
    frame_idx: i32,
) -> Option<AasClientMove> {
    if state.frame_test_vel[2] > 10.0 {
        return None;
    }
    let feet = [state.org[0], state.org[1], state.org[2] - 22.0];
    let pc = point_contents_env(ctx.world, ctx.clip_map, feet);
    let mut event = SE_NONE;
    if (pc & CONTENTS_LAVA) != 0 {
        event |= SE_ENTERLAVA;
    }
    if (pc & CONTENTS_SLIME) != 0 {
        event |= SE_ENTERSLIME;
    }
    if (pc & CONTENTS_WATER) != 0 {
        event |= SE_ENTERWATER;
    }

    let area_id = ctx.world.point_area_num(state.org);
    let area_num = area_id.map_or(0, AreaId::as_i32);
    if let Some(settings) = area_id.and_then(|id| ctx.world.area_settings(id)) {
        if (settings.contents & AREACONTENTS_LAVA) != 0 {
            event |= SE_ENTERLAVA;
        }
        if (settings.contents & AREACONTENTS_SLIME) != 0 {
            event |= SE_ENTERSLIME;
        }
        if (settings.contents & AREACONTENTS_WATER) != 0 {
            event |= SE_ENTERWATER;
        }
    }

    let matched = event & ctx.input.stop_event;
    if matched != 0 {
        let mut stopped =
            state.stopped_move(state.org, area_num, AasTrace::default(), matched, frame_idx);
        stopped.endcontents = pc;
        return Some(stopped);
    }
    None
}

fn check_ground_and_gap_stop_events(
    ctx: &MoveContext<'_>,
    state: &mut PredictState,
    last_org: [f32; 3],
    trace: AasTrace,
    frame_idx: i32,
) -> Option<AasClientMove> {
    state.ground = if aas_on_ground(
        ctx.world,
        ctx.settings,
        state.org,
        state.presence_type,
        ctx.input.ent_num,
    ) {
        GroundState::OnGround
    } else {
        GroundState::Airborne
    };

    if state.ground.is_on_ground() {
        if (ctx.input.stop_event & SE_HITGROUND) != 0 {
            return Some(state.stopped_move(
                state.org,
                point_area_i32(ctx.world, state.org),
                trace,
                SE_HITGROUND,
                frame_idx,
            ));
        }
    } else if (ctx.input.stop_event & SE_LEAVEGROUND) != 0 {
        return Some(state.stopped_move(
            state.org,
            point_area_i32(ctx.world, state.org),
            trace,
            SE_LEAVEGROUND,
            frame_idx,
        ));
    } else if (ctx.input.stop_event & SE_GAP) != 0 {
        let gap_end = [
            state.org[0],
            state.org[1],
            state.org[2] - (48.0 + ctx.settings.phys_maxbarrier),
        ];
        let gap_trace = trace_client_bbox(ctx.world, state.org, gap_end, PRESENCE_CROUCH, -1);
        if !gap_trace.startsolid
            && gap_trace.endpos[2] < state.org[2] - ctx.settings.phys_maxstep - 1.0
            && (point_contents_env(ctx.world, ctx.clip_map, gap_end) & CONTENTS_WATER) == 0
        {
            return Some(state.stopped_move(
                last_org,
                point_area_i32(ctx.world, last_org),
                trace,
                SE_GAP,
                frame_idx,
            ));
        }
    }
    None
}

enum CollisionStepOutcome {
    FinishedFrame(AasTrace),
    Stopped(AasClientMove),
    Aborted,
}

fn resolve_frame_motion(
    ctx: &MoveContext<'_>,
    state: &mut PredictState,
    frame_idx: i32,
    liquid_state: LiquidState,
) -> CollisionStepOutcome {
    let mut left_test_vel = state.frame_test_vel;
    let mut iterations = 0_i32;

    loop {
        let end = vector_add(&state.org, &left_test_vel);
        let mut trace = trace_client_bbox(
            ctx.world,
            state.org,
            end,
            state.presence_type,
            ctx.input.ent_num,
        );

        if let Some(stopped) = check_area_stop_events(ctx, state, trace, frame_idx) {
            return CollisionStepOutcome::Stopped(stopped);
        }

        if (ctx.input.stop_event & SE_HITBOUNDINGBOX) != 0 {
            let bbox = ctx.input.hit_bbox.unwrap_or_default();
            let trace_end = trace.endpos;
            if aas_clip_to_bbox(
                &mut trace,
                state.org,
                trace_end,
                state.presence_type,
                bbox.mins,
                bbox.maxs,
            ) {
                return CollisionStepOutcome::Stopped(state.stopped_move(
                    trace.endpos,
                    point_area_i32(ctx.world, trace.endpos),
                    trace,
                    SE_HITBOUNDINGBOX,
                    frame_idx,
                ));
            }
        }

        state.org = trace.endpos;

        if trace.fraction < 1.0
            && let Some(hit_plane) = plane_for_num(ctx.world, trace.planenum)
        {
            let hit_normal = hit_plane.normal;
            if (ctx.input.stop_event & SE_HITGROUNDAREA) != 0
                && dot_product(&hit_normal, &UP) > ctx.settings.phys_maxsteepness
            {
                let start = [state.org[0], state.org[1], state.org[2] + 0.5];
                if point_area_i32(ctx.world, start) == ctx.input.stop_area_num {
                    return CollisionStepOutcome::Stopped(state.stopped_move(
                        start,
                        ctx.input.stop_area_num,
                        trace,
                        SE_HITGROUNDAREA,
                        frame_idx,
                    ));
                }
            }

            let stepped = try_step_up(ctx, state, hit_normal, end, &mut left_test_vel, frame_idx);
            if !stepped {
                left_test_vel = vector_ma(
                    &left_test_vel,
                    -dot_product(&left_test_vel, &hit_normal),
                    &hit_normal,
                );
                let old_frame_test_vel = state.frame_test_vel;
                state.frame_test_vel = vector_ma(
                    &state.frame_test_vel,
                    -dot_product(&state.frame_test_vel, &hit_normal),
                    &hit_normal,
                );
                if dot_product(&hit_normal, &UP) > ctx.settings.phys_maxsteepness {
                    state.ground = GroundState::OnGround;
                }
                if let Some(stopped) = check_ground_damage_stop(
                    ctx,
                    state,
                    old_frame_test_vel,
                    trace,
                    frame_idx,
                    liquid_state,
                ) {
                    return CollisionStepOutcome::Stopped(stopped);
                }
            }
        }

        iterations += 1;
        if iterations > 20 {
            return CollisionStepOutcome::Aborted;
        }
        if trace.fraction >= 1.0 {
            return CollisionStepOutcome::FinishedFrame(trace);
        }
    }
}

fn predict_client_movement_inner(
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
    settings: &AasMoveSettings,
    input: &PredictMovementInput,
) -> Option<AasClientMove> {
    let ctx = MoveContext {
        world,
        clip_map,
        settings,
        input,
    };
    let frame_time = if input.frame_time <= 0.0 {
        0.1
    } else {
        input.frame_time
    };
    let mut state = PredictState {
        org: [input.origin[0], input.origin[1], input.origin[2] + 0.25],
        frame_test_vel: vector_scale(&input.velocity, frame_time),
        presence_type: input.presence_type,
        ground: input.ground,
        jump_frame: -1,
        frame_time,
    };

    let max_frames = input.max_frames.max(0);
    for frame_idx in 0..max_frames {
        let liquid_state = step_frame_physics(&ctx, &mut state, frame_idx);
        let last_org = state.org;

        let trace = match resolve_frame_motion(&ctx, &mut state, frame_idx, liquid_state) {
            CollisionStepOutcome::FinishedFrame(trace) => trace,
            CollisionStepOutcome::Stopped(stopped) => return Some(stopped),
            CollisionStepOutcome::Aborted => return None,
        };

        if let Some(stopped) = check_liquid_stop_events(&ctx, &state, frame_idx) {
            return Some(stopped);
        }
        if let Some(stopped) =
            check_ground_and_gap_stop_events(&ctx, &mut state, last_org, trace, frame_idx)
        {
            return Some(stopped);
        }
    }

    Some(state.stopped_move(
        state.org,
        point_area_i32(world, state.org),
        AasTrace::default(),
        SE_NONE,
        max_frames,
    ))
}

/// Predict client movement through `world` (`AAS_PredictClientMovement`).
///
/// Simulates up to `input.max_frames` physics frames with gravity, ground/water
/// friction, command acceleration, vertical step-up, and `SE_*` stop-event
/// checks using AAS area contents for liquid tests. Returns `None` only when
/// more than 20 plane collisions occur within a single frame (the C loop guard).
#[must_use]
pub fn aas_predict_client_movement(
    world: &AasWorld,
    settings: &AasMoveSettings,
    input: &PredictMovementInput,
) -> Option<AasClientMove> {
    predict_client_movement_inner(world, None, settings, input)
}

/// Predict client movement through `world` using `clip_map` for BSP liquid
/// point-contents queries (`AAS_PredictClientMovement`).
#[must_use]
pub fn aas_predict_client_movement_with_clipmap(
    world: &AasWorld,
    clip_map: &ClipMap,
    settings: &AasMoveSettings,
    input: &PredictMovementInput,
) -> Option<AasClientMove> {
    predict_client_movement_inner(world, Some(clip_map), settings, input)
}

/// Predict client movement until hitting the bounding box `[mins, maxs]`
/// (`AAS_ClientMovementHitBBox`).
#[must_use]
pub fn aas_client_movement_hit_bbox(
    world: &AasWorld,
    settings: &AasMoveSettings,
    input: &PredictMovementInput,
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<AasClientMove> {
    let mut bbox_input = *input;
    bbox_input.stop_event = SE_HITBOUNDINGBOX;
    bbox_input.stop_area_num = 0;
    bbox_input.hit_bbox = Some(HitBBox { mins, maxs });
    aas_predict_client_movement(world, settings, &bbox_input)
}

/// Run the ioquake3 movement-prediction probe (`AAS_TestMovementPrediction`).
///
/// Clears initial velocity, normalizes `dir` (horizontally unless swimming),
/// sets `cmd_move = dir * 400` with `cmd_move[2] = 224`, and predicts 13 frames
/// at `0.1`s per frame stopping on `SE_HITGROUND`.
#[must_use]
pub fn aas_test_movement_prediction(
    world: &AasWorld,
    settings: &AasMoveSettings,
    ent_num: i32,
    origin: [f32; 3],
    mut dir: [f32; 3],
) -> Option<AasClientMove> {
    if !aas_swimming(world, origin) {
        dir[2] = 0.0;
    }
    let _ = vector_normalize(&mut dir);
    let mut cmd_move = vector_scale(&dir, 400.0);
    cmd_move[2] = 224.0;

    let input = PredictMovementInput {
        ent_num,
        origin,
        presence_type: PRESENCE_NORMAL,
        ground: GroundState::OnGround,
        velocity: VEC3_ORIGIN,
        cmd_move,
        cmd_frames: 13,
        max_frames: 13,
        frame_time: 0.1,
        stop_event: SE_HITGROUND,
        stop_area_num: 0,
        hit_bbox: None,
    };
    aas_predict_client_movement(world, settings, &input)
}
