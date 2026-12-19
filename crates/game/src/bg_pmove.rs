//! Shared player movement entry points and per-command state.

use ioq3_qcommon::{
    cm_trace::TraceResult,
    player_state::PlayerState,
    q_math::{Vec3, angle_vectors},
};

use crate::bg_public::{
    ANIM_TOGGLEBIT, CONTENTS_BODY, CROUCH_HEIGHT, DEAD_HEIGHT, DEFAULT_HEIGHT, EF_FIRING, EF_TALK,
    EV_CHANGE_WEAPON, EV_FALL_FAR, EV_FALL_MEDIUM, EV_FALL_SHORT, EV_FIRE_WEAPON, EV_FOOTSPLASH,
    EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_NOAMMO, EV_NONE, EV_SWIM, EV_TAUNT, EV_USE_ITEM0,
    EV_WATER_CLEAR, EV_WATER_LEAVE, EV_WATER_TOUCH, EV_WATER_UNDER, HI_INVULNERABILITY, HI_MEDKIT,
    INVUL_RADIUS, IT_HOLDABLE, MASK_WATER, MINS_Z, PERS_TEAM, PLAYER_WIDTH, PM_DEAD, PM_FREEZE,
    PM_INTERMISSION, PM_NOCLIP, PM_SPECTATOR, PM_SPINTERMISSION, PMF_ALL_TIMES, PMF_BACKWARDS_JUMP,
    PMF_BACKWARDS_RUN, PMF_DUCKED, PMF_INVULEXPAND, PMF_JUMP_HELD, PMF_RESPAWNED, PMF_TIME_LAND,
    PMF_TIME_WATERJUMP, PMF_USE_ITEM_HELD, PW_AMMOREGEN, PW_HASTE, PW_INVULNERABILITY, PW_SCOUT,
    Pmove, STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS, TEAM_SPECTATOR,
    WEAPON_DROPPING, WEAPON_FIRING, WEAPON_RAISING, WEAPON_READY, WP_GAUNTLET, WP_NONE,
};
use crate::missionpack::WP_MISSIONPACK_NUM_WEAPONS;

pub const ENTITYNUM_WORLD: i32 = 1022;
pub const ENTITYNUM_NONE: i32 = 1023;
pub const BUTTON_ATTACK: i32 = 1;
pub const BUTTON_TALK: i32 = 2;
pub const BUTTON_USE_HOLDABLE: i32 = 4;
pub const BUTTON_GESTURE: i32 = 8;
pub const BUTTON_WALKING: i32 = 16;

mod events;
mod motion;

pub trait PmoveHost {
    /// Sweep the player bounds; return the hit entity id separately from trace geometry.
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        mins: Vec3,
        maxs: Vec3,
        pass: i32,
        mask: i32,
    ) -> (TraceResult, i32);
    /// Return contents at a point, ignoring the entity identified by `pass`.
    fn point_contents(&mut self, point: Vec3, pass: i32) -> i32;
}

pub(crate) struct Frame<'a, H: PmoveHost> {
    pub(crate) pm: &'a mut Pmove,
    pub(crate) host: &'a mut H,
    pub(crate) dt: f32,
    pub(crate) msec: i32,
    pub(crate) ground: TraceResult,
    pub(crate) plane: bool,
    pub(crate) walking: bool,
    pub(crate) impact: f32,
    pub(crate) previous_origin: Vec3,
    pub(crate) previous_velocity: Vec3,
    pub(crate) previous_waterlevel: i32,
    pub(crate) forward: Vec3,
    pub(crate) right: Vec3,
}

impl<'a, H: PmoveHost> Frame<'a, H> {
    pub(crate) fn new(pm: &'a mut Pmove, host: &'a mut H, msec: i32) -> Self {
        let origin = pm.ps.origin;
        let velocity = pm.ps.velocity;
        // Match the C calculation's double precision integer-to-seconds conversion.
        Self {
            pm,
            host,
            // This bounded duration is converted through f64 to preserve the C seconds calculation.
            dt: duration_seconds(msec),
            msec,
            ground: TraceResult::default(),
            plane: false,
            walking: false,
            impact: 0.0,
            previous_origin: origin,
            previous_velocity: velocity,
            previous_waterlevel: 0,
            forward: [0.0; 3],
            right: [0.0; 3],
        }
    }
    pub(crate) fn trace(&mut self, start: Vec3, end: Vec3) -> (TraceResult, i32) {
        self.host.trace(
            start,
            end,
            self.pm.mins,
            self.pm.maxs,
            self.pm.ps.client_num,
            self.pm.tracemask,
        )
    }
    pub(crate) fn touch(&mut self, id: i32) {
        if id == ENTITYNUM_NONE
            || id == ENTITYNUM_WORLD
            || self.pm.numtouch >= self.pm.touchents.len()
        {
            return;
        }
        if self.pm.touchents[..self.pm.numtouch].contains(&id) {
            return;
        }
        self.pm.touchents[self.pm.numtouch] = id;
        self.pm.numtouch += 1;
    }
    pub(crate) fn event(&mut self, id: i32) {
        crate::bg_misc::bg_add_predictable_event_to_playerstate(id, 0, &mut self.pm.ps);
    }
}

impl<H: PmoveHost> Frame<'_, H> {
    pub(crate) fn check_duck(&mut self) {
        if self.pm.ps.powerups[PW_INVULNERABILITY] != 0 {
            if self.pm.ps.pm_flags & PMF_INVULEXPAND != 0 {
                self.pm.mins = [-INVUL_RADIUS; 3];
                self.pm.maxs = [INVUL_RADIUS; 3];
            } else {
                self.pm.mins = [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z];
                self.pm.maxs = [PLAYER_WIDTH, PLAYER_WIDTH, 16.0];
            }
            self.pm.ps.pm_flags |= PMF_DUCKED;
            self.pm.ps.viewheight = 12;
            return;
        }
        self.pm.ps.pm_flags &= !PMF_INVULEXPAND;
        self.pm.mins = [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z];
        self.pm.maxs = [PLAYER_WIDTH, PLAYER_WIDTH, DEFAULT_HEIGHT];
        if self.pm.ps.pm_type == PM_DEAD {
            self.pm.maxs[2] = DEAD_HEIGHT;
            self.pm.ps.viewheight = -16;
            return;
        }
        if self.pm.cmd.up_move < 0 {
            self.pm.ps.pm_flags |= PMF_DUCKED;
        } else if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
            let (trace, _) = self.trace(self.pm.ps.origin, self.pm.ps.origin);
            if !trace.allsolid {
                self.pm.ps.pm_flags &= !PMF_DUCKED;
            }
        }
        if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
            self.pm.maxs[2] = CROUCH_HEIGHT;
            self.pm.ps.viewheight = 12;
        } else {
            self.pm.ps.viewheight = 26;
        }
    }

    pub(crate) fn set_water_level(&mut self) {
        self.pm.waterlevel = 0;
        self.pm.watertype = 0;
        let mut point = self.pm.ps.origin;
        point[2] += MINS_Z + 1.0;
        let mut contents = self.host.point_contents(point, self.pm.ps.client_num);
        if contents & MASK_WATER == 0 {
            return;
        }
        let sample2 = self.pm.ps.viewheight + 24;
        let sample1 = sample2 / 2;
        self.pm.watertype = contents;
        self.pm.waterlevel = 1;
        point[2] = self.pm.ps.origin[2] - 24.0 + c_int_to_float(sample1);
        contents = self.host.point_contents(point, self.pm.ps.client_num);
        if contents & MASK_WATER == 0 {
            return;
        }
        self.pm.waterlevel = 2;
        point[2] = self.pm.ps.origin[2] - 24.0 + c_int_to_float(sample2);
        if self.host.point_contents(point, self.pm.ps.client_num) & MASK_WATER != 0 {
            self.pm.waterlevel = 3;
        }
    }

    pub(crate) fn ground_trace(&mut self) {
        let mut end = self.pm.ps.origin;
        end[2] -= 0.25;
        let (mut trace, mut entity) = self.trace(self.pm.ps.origin, end);
        if trace.allsolid {
            let origin = self.pm.ps.origin;
            let mut found = false;
            'jitter: for x in -1_i8..=1 {
                for y in -1_i8..=1 {
                    for z in -1_i8..=1 {
                        let point = [
                            origin[0] + f32::from(x),
                            origin[1] + f32::from(y),
                            origin[2] + f32::from(z),
                        ];
                        let (candidate, _) = self.trace(point, point);
                        if !candidate.allsolid {
                            let mut down = origin;
                            down[2] -= 0.25;
                            (trace, entity) = self.trace(origin, down);
                            found = true;
                            break 'jitter;
                        }
                    }
                }
            }
            if !found {
                self.pm.ps.ground_entity_num = ENTITYNUM_NONE;
                self.plane = false;
                self.walking = false;
                return;
            }
        }
        self.ground = trace;
        if trace_missed(trace.fraction) {
            if self.pm.ps.ground_entity_num != ENTITYNUM_NONE {
                let mut far = self.pm.ps.origin;
                far[2] -= 64.0;
                let (fall, _) = self.trace(self.pm.ps.origin, far);
                if trace_missed(fall.fraction) {
                    self.jump_anim();
                }
            }
            self.pm.ps.ground_entity_num = ENTITYNUM_NONE;
            self.plane = false;
            self.walking = false;
            return;
        }
        if self.pm.ps.velocity[2] > 0.0 && dot(self.pm.ps.velocity, trace.plane.normal) > 10.0 {
            self.jump_anim();
            self.pm.ps.ground_entity_num = ENTITYNUM_NONE;
            self.plane = false;
            self.walking = false;
            return;
        }
        self.plane = true;
        if trace.plane.normal[2] < 0.7 {
            self.pm.ps.ground_entity_num = ENTITYNUM_NONE;
            self.walking = false;
            return;
        }
        self.walking = true;
        if self.pm.ps.pm_flags & PMF_TIME_WATERJUMP != 0 {
            self.pm.ps.pm_flags &= !(PMF_TIME_WATERJUMP | PMF_TIME_LAND);
            self.pm.ps.pm_time = 0;
        }
        if self.pm.ps.ground_entity_num == ENTITYNUM_NONE {
            self.crash_land();
            if self.previous_velocity[2] < -200.0 {
                self.pm.ps.pm_flags |= PMF_TIME_LAND;
                self.pm.ps.pm_time = 250;
            }
        }
        self.pm.ps.ground_entity_num = entity;
        self.touch(entity);
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "C converts the integer water sample height directly to float."
)]
fn c_int_to_float(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::float_cmp,
    reason = "C trace fractions use exact 1.0 as their no-hit sentinel."
)]
fn trace_missed(fraction: f32) -> bool {
    fraction == 1.0
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn clip_velocity(v: Vec3, n: Vec3) -> Vec3 {
    let dot = v[0] * n[0] + v[1] * n[1] + v[2] * n[2];
    let backoff = if dot < 0.0 { dot * 1.001 } else { dot / 1.001 };
    [
        v[0] - n[0] * backoff,
        v[1] - n[1] * backoff,
        v[2] - n[2] * backoff,
    ]
}

fn duration_seconds(msec: i32) -> f32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::as_conversions,
        reason = "The bounded C frame duration is represented as f32 after double precision conversion."
    )]
    {
        (f64::from(msec) * 0.001) as f32
    }
}

fn drop_timers<H: PmoveHost>(frame: &mut Frame<'_, H>) {
    let ps = &mut frame.pm.ps;
    if ps.pm_time != 0 {
        if frame.msec >= ps.pm_time {
            ps.pm_flags &= !PMF_ALL_TIMES;
            ps.pm_time = 0;
        } else {
            ps.pm_time -= frame.msec;
        }
    }
    if ps.legs_timer > 0 {
        ps.legs_timer = ps.legs_timer.saturating_sub(frame.msec).max(0);
    }
    if ps.torso_timer > 0 {
        ps.torso_timer = ps.torso_timer.saturating_sub(frame.msec).max(0);
    }
}

pub fn pm_update_view_angles(ps: &mut PlayerState, cmd: &ioq3_qcommon::msg::UserCmd) {
    if ps.pm_type == PM_INTERMISSION
        || ps.pm_type == PM_SPINTERMISSION
        || (ps.pm_type != PM_SPECTATOR && ps.stats[STAT_HEALTH] <= 0)
    {
        return;
    }
    for i in 0..3 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::as_conversions,
            reason = "C wraps angle sums to a signed 16-bit word before clamping."
        )]
        let mut angle = i32::from(cmd.angles[i].wrapping_add(ps.delta_angles[i]) as i16);
        if i == 0 {
            if angle > 16000 {
                ps.delta_angles[i] = 16000_i32.wrapping_sub(cmd.angles[i]);
                angle = 16000;
            } else if angle < -16000 {
                ps.delta_angles[i] = (-16000_i32).wrapping_sub(cmd.angles[i]);
                angle = -16000;
            }
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::as_conversions,
            reason = "C serializes view angle words through a signed 16-bit value."
        )]
        let short_angle = angle as i16;
        ps.viewangles[i] = f32::from(short_angle) * (360.0 / 65536.0);
    }
}

pub fn pmove_single(pm: &mut Pmove, host: &mut impl PmoveHost) {
    pm.numtouch = 0;
    pm.watertype = 0;
    pm.waterlevel = 0;
    if pm.ps.stats[STAT_HEALTH] <= 0 {
        pm.tracemask &= !CONTENTS_BODY;
    }
    if pm.cmd.forward_move.unsigned_abs() > 64 || pm.cmd.right_move.unsigned_abs() > 64 {
        pm.cmd.buttons &= !BUTTON_WALKING;
    }
    if pm.cmd.buttons & BUTTON_TALK != 0 {
        pm.ps.e_flags |= EF_TALK;
    } else {
        pm.ps.e_flags &= !EF_TALK;
    }
    let weapon = usize::try_from(pm.ps.weapon).unwrap_or(0);
    if pm.ps.pm_flags & PMF_RESPAWNED == 0
        && pm.ps.pm_type != PM_INTERMISSION
        && pm.ps.pm_type != PM_NOCLIP
        && pm.cmd.buttons & BUTTON_ATTACK != 0
        && pm.ps.ammo.get(weapon).copied().unwrap_or(0) != 0
    {
        pm.ps.e_flags |= EF_FIRING;
    } else {
        pm.ps.e_flags &= !EF_FIRING;
    }
    if pm.ps.stats[STAT_HEALTH] > 0 && pm.cmd.buttons & (BUTTON_ATTACK | BUTTON_USE_HOLDABLE) == 0 {
        pm.ps.pm_flags &= !PMF_RESPAWNED;
    }
    if pm.cmd.buttons & BUTTON_TALK != 0 {
        pm.cmd.buttons = BUTTON_TALK;
        pm.cmd.forward_move = 0;
        pm.cmd.right_move = 0;
        pm.cmd.up_move = 0;
    }
    let msec = pm
        .cmd
        .server_time
        .saturating_sub(pm.ps.command_time)
        .clamp(1, 200);
    pm.ps.command_time = pm.cmd.server_time;
    let mut frame = Frame::new(pm, host, msec);
    pm_update_view_angles(&mut frame.pm.ps, &frame.pm.cmd);
    let (forward, right, _) = angle_vectors(&frame.pm.ps.viewangles);
    frame.forward = forward;
    frame.right = right;
    if frame.pm.cmd.up_move < 10 {
        frame.pm.ps.pm_flags &= !PMF_JUMP_HELD;
    }
    if frame.pm.cmd.forward_move < 0 {
        frame.pm.ps.pm_flags |= PMF_BACKWARDS_RUN;
    } else if frame.pm.cmd.forward_move > 0
        || (frame.pm.cmd.forward_move == 0 && frame.pm.cmd.right_move != 0)
    {
        frame.pm.ps.pm_flags &= !PMF_BACKWARDS_RUN;
    }
    if frame.pm.ps.pm_type >= PM_DEAD {
        frame.pm.cmd.forward_move = 0;
        frame.pm.cmd.right_move = 0;
        frame.pm.cmd.up_move = 0;
    }
    if frame.pm.ps.pm_type == PM_SPECTATOR {
        frame.check_duck();
        frame.move_player();
        drop_timers(&mut frame);
        return;
    }
    if frame.pm.ps.pm_type == PM_NOCLIP {
        frame.move_player();
        drop_timers(&mut frame);
        return;
    }
    if frame.pm.ps.pm_type == PM_FREEZE
        || frame.pm.ps.pm_type == PM_INTERMISSION
        || frame.pm.ps.pm_type == PM_SPINTERMISSION
    {
        return;
    }
    frame.set_water_level();
    frame.previous_waterlevel = frame.pm.waterlevel;
    frame.check_duck();
    frame.ground_trace();
    if frame.pm.ps.pm_type == PM_DEAD {
        frame.dead_move();
    }
    drop_timers(&mut frame);
    frame.move_player();
    frame.animate();
    frame.ground_trace();
    frame.set_water_level();
    frame.weapon();
    frame.torso_animation();
    frame.footsteps();
    frame.water_events();
    frame.pm.ps.velocity = frame.pm.ps.velocity.map(f32::round_ties_even);
}

pub fn pmove(pm: &mut Pmove, host: &mut impl PmoveHost) {
    let final_time = pm.cmd.server_time;
    if final_time < pm.ps.command_time {
        return;
    }
    if final_time > pm.ps.command_time.saturating_add(1000) {
        pm.ps.command_time = final_time - 1000;
    }
    pm.ps.pmove_framecount = pm.ps.pmove_framecount.wrapping_add(1) & 63;
    while pm.ps.command_time != final_time {
        let mut msec = final_time - pm.ps.command_time;
        let chunk = if pm.pmove_fixed != 0 {
            pm.pmove_msec.max(1)
        } else {
            66
        };
        if msec > chunk {
            msec = chunk;
        }
        pm.cmd.server_time = pm.ps.command_time + msec;
        pmove_single(pm, host);
        if pm.ps.pm_flags & PMF_JUMP_HELD != 0 {
            pm.cmd.up_move = 20;
        }
    }
}
