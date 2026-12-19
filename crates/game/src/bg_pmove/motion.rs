use super::{ENTITYNUM_NONE, Frame, PmoveHost, Vec3, clip_velocity};
use crate::bg_public::{
    CONTENTS_BODY, CONTENTS_PLAYERCLIP, CONTENTS_SOLID, EV_JUMP, PM_DEAD, PM_NOCLIP, PM_NORMAL,
    PM_SPECTATOR, PMF_ALL_TIMES, PMF_BACKWARDS_JUMP, PMF_DUCKED, PMF_GRAPPLE_PULL, PMF_JUMP_HELD,
    PMF_RESPAWNED, PMF_TIME_KNOCKBACK, PMF_TIME_WATERJUMP, PW_FLIGHT, PW_INVULNERABILITY,
};
use crate::bg_slidemove::Gravity;

#[expect(
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "C movement uses single-precision conversions of 32-bit movement state."
)]
fn c_i32_to_f32(value: i32) -> f32 {
    value as f32
}
#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "C rounds double-precision intermediate movement formulas back to float."
)]
fn c_f64_to_f32(value: f64) -> f32 {
    value as f32
}
const FRICTION: f32 = 6.0;
const STOPSPEED: f32 = 100.0;
const DUCK_SCALE: f32 = 0.25;
const SWIM_SCALE: f32 = 0.5;
const ACCELERATE: f32 = 10.0;
const AIR_ACCELERATE: f32 = 1.0;
const WATER_ACCELERATE: f32 = 4.0;
const FLY_ACCELERATE: f32 = 8.0;
const WATER_FRICTION: f32 = 1.0;
const FLIGHT_FRICTION: f32 = 3.0;
const SPECTATOR_FRICTION: f32 = 5.0;
const JUMP_VELOCITY: f32 = 270.0;
const SURF_SLICK: i32 = 2;

fn length(v: Vec3) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
fn normalize(v: &mut Vec3) -> f32 {
    ioq3_qcommon::q_math::vector_normalize(v)
}
fn scale(v: Vec3, s: f32) -> Vec3 {
    [v[0] * s, v[1] * s, v[2] * s]
}

impl<H: PmoveHost> Frame<'_, H> {
    fn friction(&mut self) {
        let mut v = self.pm.ps.velocity;
        if self.walking {
            v[2] = 0.0;
        }
        let speed = length(v);
        if speed < 1.0 {
            self.pm.ps.velocity[0] = 0.0;
            self.pm.ps.velocity[1] = 0.0;
            return;
        }
        let mut drop = 0.0;
        if self.pm.waterlevel <= 1
            && self.walking
            && self.ground.surface_flags & SURF_SLICK == 0
            && self.pm.ps.pm_flags & PMF_TIME_KNOCKBACK == 0
        {
            drop += speed.max(STOPSPEED) * FRICTION * self.dt;
        }
        if self.pm.waterlevel > 0 {
            drop += speed * WATER_FRICTION * c_i32_to_f32(self.pm.waterlevel) * self.dt;
        }
        if self.pm.ps.powerups[PW_FLIGHT] != 0 {
            drop += speed * FLIGHT_FRICTION * self.dt;
        }
        if self.pm.ps.pm_type == PM_SPECTATOR {
            drop += speed * SPECTATOR_FRICTION * self.dt;
        }
        self.pm.ps.velocity = scale(self.pm.ps.velocity, ((speed - drop).max(0.0)) / speed);
    }
    fn accelerate(&mut self, dir: Vec3, speed: f32, accel: f32) {
        let current = ioq3_qcommon::q_math::dot_product(&self.pm.ps.velocity, &dir);
        let add = speed - current;
        if add <= 0.0 {
            return;
        }
        let amount = (accel * self.dt * speed).min(add);
        for i in 0..3 {
            self.pm.ps.velocity[i] += amount * dir[i];
        }
    }
    fn cmd_scale(&self) -> f32 {
        let command = &self.pm.cmd;
        let forward_move = f32::from(command.forward_move);
        let right_move = f32::from(command.right_move);
        let up_move = f32::from(command.up_move);
        let max_move = forward_move.abs().max(right_move.abs()).max(up_move.abs());
        if max_move == 0.0 {
            return 0.0;
        }
        let total =
            (forward_move * forward_move + right_move * right_move + up_move * up_move).sqrt();
        let numerator = c_i32_to_f32(self.pm.ps.speed) * max_move;
        c_f64_to_f32(f64::from(numerator) / (127.0_f64 * f64::from(total)))
    }
    fn movement_dir(&mut self) {
        let (f, r) = (self.pm.cmd.forward_move, self.pm.cmd.right_move);
        if f != 0 || r != 0 {
            self.pm.ps.movement_dir = if r == 0 && f > 0 {
                0
            } else if r < 0 && f > 0 {
                1
            } else if r < 0 && f == 0 {
                2
            } else if r < 0 && f < 0 {
                3
            } else if r == 0 && f < 0 {
                4
            } else if r > 0 && f < 0 {
                5
            } else if r > 0 && f == 0 {
                6
            } else {
                7
            };
        } else if self.pm.ps.movement_dir == 2 {
            self.pm.ps.movement_dir = 1;
        } else if self.pm.ps.movement_dir == 6 {
            self.pm.ps.movement_dir = 7;
        }
    }
    fn check_jump(&mut self) -> bool {
        if self.pm.ps.pm_flags & PMF_RESPAWNED != 0 || self.pm.cmd.up_move < 10 {
            return false;
        }
        if self.pm.ps.pm_flags & PMF_JUMP_HELD != 0 {
            self.pm.cmd.up_move = 0;
            return false;
        }
        self.plane = false;
        self.walking = false;
        self.pm.ps.pm_flags |= PMF_JUMP_HELD;
        self.pm.ps.ground_entity_num = ENTITYNUM_NONE;
        self.pm.ps.velocity[2] = JUMP_VELOCITY;
        self.event(EV_JUMP);
        if self.pm.cmd.forward_move >= 0 {
            self.jump_anim();
            self.pm.ps.pm_flags &= !PMF_BACKWARDS_JUMP;
        } else {
            self.jump_anim();
            self.pm.ps.pm_flags |= PMF_BACKWARDS_JUMP;
        }
        true
    }
    pub(super) fn dead_move(&mut self) {
        if !self.walking {
            return;
        }
        let speed = length(self.pm.ps.velocity) - 20.0;
        if speed <= 0.0 {
            self.pm.ps.velocity = [0.0; 3];
        } else {
            let mut v = self.pm.ps.velocity;
            normalize(&mut v);
            self.pm.ps.velocity = scale(v, speed);
        }
    }
    pub(super) fn move_player(&mut self) {
        if self.pm.ps.pm_type == PM_SPECTATOR {
            self.fly_move();
            return;
        }
        if self.pm.ps.pm_type == PM_NOCLIP {
            self.noclip_move();
            return;
        }
        if self.pm.ps.pm_type != PM_NORMAL && self.pm.ps.pm_type != PM_DEAD {
            return;
        }
        if self.pm.ps.powerups[PW_INVULNERABILITY] != 0 {
            self.invulnerability_move();
        } else if self.pm.ps.powerups[PW_FLIGHT] != 0 {
            self.fly_move();
        } else if self.pm.ps.pm_flags & PMF_GRAPPLE_PULL != 0 {
            self.grapple_move();
            self.air_move();
        } else if self.pm.ps.pm_flags & PMF_TIME_WATERJUMP != 0 {
            self.water_jump_move();
        } else if self.pm.waterlevel > 1 {
            self.water_move();
        } else if self.walking {
            self.walk_move();
        } else {
            self.air_move();
        }
    }
    fn invulnerability_move(&mut self) {
        self.pm.cmd.forward_move = 0;
        self.pm.cmd.right_move = 0;
        self.pm.cmd.up_move = 0;
        self.pm.ps.velocity = [0.0; 3];
    }
    fn fly_move(&mut self) {
        self.friction();
        let s = self.cmd_scale();
        let mut w = [0.0; 3];
        for i in 0..3 {
            w[i] = s * self.forward[i] * f32::from(self.pm.cmd.forward_move)
                + s * self.right[i] * f32::from(self.pm.cmd.right_move);
        }
        w[2] += s * f32::from(self.pm.cmd.up_move);
        let mut d = w;
        let speed = normalize(&mut d);
        self.accelerate(d, speed, FLY_ACCELERATE);
        self.step_slide_move(Gravity::Off);
    }
    fn noclip_move(&mut self) {
        self.pm.ps.viewheight = 26;
        let speed = length(self.pm.ps.velocity);
        if speed < 1.0 {
            self.pm.ps.velocity = [0.0; 3];
        } else {
            let drop = speed.max(STOPSPEED) * FRICTION * 1.5 * self.dt;
            self.pm.ps.velocity = scale(self.pm.ps.velocity, (speed - drop).max(0.0) / speed);
        }
        let mut w = [0.0; 3];
        for i in 0..3 {
            w[i] = self.forward[i] * f32::from(self.pm.cmd.forward_move)
                + self.right[i] * f32::from(self.pm.cmd.right_move);
        }
        w[2] += f32::from(self.pm.cmd.up_move);
        let mut d = w;
        let n = normalize(&mut d) * self.cmd_scale();
        self.accelerate(d, n, ACCELERATE);
        for i in 0..3 {
            self.pm.ps.origin[i] += self.dt * self.pm.ps.velocity[i];
        }
    }
    fn grapple_move(&mut self) {
        let mut v = [0.0; 3];
        for i in 0..3 {
            v[i] = self.pm.ps.grapple_point[i] - 16.0 * self.forward[i] - self.pm.ps.origin[i];
        }
        let n = normalize(&mut v);
        self.pm.ps.velocity = scale(v, if n <= 100.0 { 10.0 * n } else { 800.0 });
        self.plane = false;
    }
    fn air_move(&mut self) {
        self.friction();
        let scale_cmd = self.cmd_scale();
        self.movement_dir();
        self.forward[2] = 0.0;
        self.right[2] = 0.0;
        normalize(&mut self.forward);
        normalize(&mut self.right);
        let mut w = [0.0; 3];
        for i in 0..2 {
            w[i] = self.forward[i] * f32::from(self.pm.cmd.forward_move)
                + self.right[i] * f32::from(self.pm.cmd.right_move);
        }
        let mut d = w;
        let speed = normalize(&mut d) * scale_cmd;
        self.accelerate(d, speed, AIR_ACCELERATE);
        if self.plane {
            self.pm.ps.velocity = clip_velocity(self.pm.ps.velocity, self.ground.plane.normal);
        }
        self.step_slide_move(Gravity::On);
    }
    fn walk_move(&mut self) {
        if self.pm.waterlevel > 2
            && ioq3_qcommon::q_math::dot_product(&self.forward, &self.ground.plane.normal) > 0.0
        {
            self.water_move();
            return;
        }
        if self.check_jump() {
            self.air_move();
            return;
        }
        self.friction();
        let scale_cmd = self.cmd_scale();
        self.movement_dir();
        self.forward[2] = 0.0;
        self.right[2] = 0.0;
        self.forward = clip_velocity(self.forward, self.ground.plane.normal);
        self.right = clip_velocity(self.right, self.ground.plane.normal);
        normalize(&mut self.forward);
        normalize(&mut self.right);
        let mut w = [0.0; 3];
        for i in 0..3 {
            w[i] = self.forward[i] * f32::from(self.pm.cmd.forward_move)
                + self.right[i] * f32::from(self.pm.cmd.right_move);
        }
        let mut d = w;
        let mut speed = normalize(&mut d) * scale_cmd;
        if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
            speed = speed.min(c_i32_to_f32(self.pm.ps.speed) * DUCK_SCALE);
        }
        if self.pm.waterlevel > 0 {
            let ws = 1.0 - (1.0 - SWIM_SCALE) * c_i32_to_f32(self.pm.waterlevel) / 3.0;
            speed = speed.min(c_i32_to_f32(self.pm.ps.speed) * ws);
        }
        let accel = if self.ground.surface_flags & SURF_SLICK != 0
            || self.pm.ps.pm_flags & PMF_TIME_KNOCKBACK != 0
        {
            AIR_ACCELERATE
        } else {
            ACCELERATE
        };
        self.accelerate(d, speed, accel);
        if self.ground.surface_flags & SURF_SLICK != 0
            || self.pm.ps.pm_flags & PMF_TIME_KNOCKBACK != 0
        {
            self.pm.ps.velocity[2] -= c_i32_to_f32(self.pm.ps.gravity) * self.dt;
        }
        let vel = length(self.pm.ps.velocity);
        self.pm.ps.velocity = clip_velocity(self.pm.ps.velocity, self.ground.plane.normal);
        let mut v = self.pm.ps.velocity;
        normalize(&mut v);
        self.pm.ps.velocity = scale(v, vel);
        if self.pm.ps.velocity[0] != 0.0 || self.pm.ps.velocity[1] != 0.0 {
            self.step_slide_move(Gravity::Off);
        }
    }
    fn water_move(&mut self) {
        if self.pm.ps.pm_time == 0 && self.pm.waterlevel == 2 {
            let mut flat = self.forward;
            flat[2] = 0.0;
            normalize(&mut flat);
            let mut spot = self.pm.ps.origin;
            for i in 0..3 {
                spot[i] += 30.0 * flat[i];
            }
            spot[2] += 4.0;
            let cont = self.host.point_contents(spot, self.pm.ps.client_num);
            if cont & CONTENTS_SOLID != 0 {
                spot[2] += 16.0;
                let cont = self.host.point_contents(spot, self.pm.ps.client_num);
                if cont & (CONTENTS_SOLID | CONTENTS_PLAYERCLIP | CONTENTS_BODY) == 0 {
                    self.pm.ps.velocity = scale(self.forward, 200.0);
                    self.pm.ps.velocity[2] = 350.0;
                    self.pm.ps.pm_flags |= PMF_TIME_WATERJUMP;
                    self.pm.ps.pm_time = 2000;
                    self.water_jump_move();
                    return;
                }
            }
        }
        self.friction();
        let s = self.cmd_scale();
        let mut w = [0.0; 3];
        if s == 0.0 {
            w[2] = -60.0;
        } else {
            for i in 0..3 {
                w[i] = s * self.forward[i] * f32::from(self.pm.cmd.forward_move)
                    + s * self.right[i] * f32::from(self.pm.cmd.right_move);
            }
            w[2] += s * f32::from(self.pm.cmd.up_move);
        }
        let mut d = w;
        let speed = normalize(&mut d).min(c_i32_to_f32(self.pm.ps.speed) * SWIM_SCALE);
        self.accelerate(d, speed, WATER_ACCELERATE);
        if self.plane
            && ioq3_qcommon::q_math::dot_product(&self.pm.ps.velocity, &self.ground.plane.normal)
                < 0.0
        {
            let vel = length(self.pm.ps.velocity);
            self.pm.ps.velocity = clip_velocity(self.pm.ps.velocity, self.ground.plane.normal);
            let mut v = self.pm.ps.velocity;
            normalize(&mut v);
            self.pm.ps.velocity = scale(v, vel);
        }
        self.slide_move(Gravity::Off);
    }
    fn water_jump_move(&mut self) {
        self.step_slide_move(Gravity::On);
        self.pm.ps.velocity[2] -= c_i32_to_f32(self.pm.ps.gravity) * self.dt;
        if self.pm.ps.velocity[2] < 0.0 {
            self.pm.ps.pm_flags &= !PMF_ALL_TIMES;
            self.pm.ps.pm_time = 0;
        }
    }
}
