//! Sliding and step movement helpers ported from `bg_slidemove.c`.

use ioq3_qcommon::q_math::{
    cross_product, dot_product, vector_add, vector_normalize, vector_scale,
};

use crate::{
    bg_pmove::{Frame, PmoveHost, clip_velocity},
    bg_public::{EV_STEP_4, EV_STEP_8, EV_STEP_12, EV_STEP_16},
};

const MAX_CLIP_PLANES: usize = 5;
const STEP_SIZE: f32 = 18.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Gravity {
    On,
    Off,
}

impl<H: PmoveHost> Frame<'_, H> {
    #[expect(
        clippy::too_many_lines,
        reason = "The routine follows the C collision-plane algorithm in one frame operation."
    )]
    pub(crate) fn slide_move(&mut self, gravity: Gravity) -> bool {
        let mut primal = self.pm.ps.velocity;
        let mut end_velocity = primal;
        if gravity == Gravity::On {
            #[expect(
                clippy::cast_precision_loss,
                clippy::as_conversions,
                reason = "Gravity is an integer C field used as a float acceleration."
            )]
            let gravity = self.pm.ps.gravity as f32;
            end_velocity[2] -= gravity * self.dt;
            #[expect(
                clippy::manual_midpoint,
                reason = "Preserve the C operation order for midpoint velocity."
            )]
            let midpoint_velocity = (self.pm.ps.velocity[2] + end_velocity[2]) * 0.5;
            self.pm.ps.velocity[2] = midpoint_velocity;
            primal[2] = end_velocity[2];
            if self.plane {
                self.pm.ps.velocity = clip_velocity(self.pm.ps.velocity, self.ground.plane.normal);
            }
        }
        let mut time_left = self.dt;
        let mut planes = [[0.0; 3]; MAX_CLIP_PLANES];
        let mut count = 0;
        if self.plane {
            planes[count] = self.ground.plane.normal;
            count += 1;
        }
        let mut initial_direction = self.pm.ps.velocity;
        vector_normalize(&mut initial_direction);
        planes[count] = initial_direction;
        count += 1;
        let mut collided = false;
        for _ in 0..4 {
            let end = vector_add(
                &self.pm.ps.origin,
                &vector_scale(&self.pm.ps.velocity, time_left),
            );
            let (trace, entity) = self.trace(self.pm.ps.origin, end);
            if trace.allsolid {
                self.pm.ps.velocity[2] = 0.0;
                return true;
            }
            if trace.fraction > 0.0 {
                self.pm.ps.origin = trace.endpos;
            }
            #[expect(
                clippy::float_cmp,
                reason = "Trace fraction 1.0 is the C no-collision sentinel."
            )]
            if trace.fraction == 1.0 {
                break;
            }
            collided = true;
            self.touch(entity);
            time_left -= time_left * trace.fraction;
            if count >= MAX_CLIP_PLANES {
                self.pm.ps.velocity = [0.0; 3];
                return true;
            }
            let mut duplicate = false;
            for plane in planes.iter().take(count) {
                if dot_product(&trace.plane.normal, plane) > 0.99 {
                    self.pm.ps.velocity = vector_add(&self.pm.ps.velocity, &trace.plane.normal);
                    duplicate = true;
                    break;
                }
            }
            if duplicate {
                continue;
            }
            planes[count] = trace.plane.normal;
            count += 1;
            for i in 0..count {
                if dot_product(&self.pm.ps.velocity, &planes[i]) >= 0.1 {
                    continue;
                }
                self.impact = self
                    .impact
                    .max(-dot_product(&self.pm.ps.velocity, &planes[i]));
                let mut clip = clip_velocity(self.pm.ps.velocity, planes[i]);
                let mut end_clip = if gravity == Gravity::On {
                    clip_velocity(end_velocity, planes[i])
                } else {
                    end_velocity
                };
                for j in 0..count {
                    if j == i || dot_product(&clip, &planes[j]) >= 0.1 {
                        continue;
                    }
                    clip = clip_velocity(clip, planes[j]);
                    if gravity == Gravity::On {
                        end_clip = clip_velocity(end_clip, planes[j]);
                    }
                    if dot_product(&clip, &planes[i]) >= 0.0 {
                        continue;
                    }
                    let mut direction = cross_product(&planes[i], &planes[j]);
                    vector_normalize(&mut direction);
                    clip = vector_scale(&direction, dot_product(&direction, &self.pm.ps.velocity));
                    if gravity == Gravity::On {
                        end_clip = vector_scale(&direction, dot_product(&direction, &end_velocity));
                    }
                    for (k, plane) in planes.iter().enumerate().take(count) {
                        if k != i && k != j && dot_product(&clip, plane) < 0.1 {
                            self.pm.ps.velocity = [0.0; 3];
                            return true;
                        }
                    }
                }
                self.pm.ps.velocity = clip;
                if gravity == Gravity::On {
                    end_velocity = end_clip;
                }
                break;
            }
        }
        if gravity == Gravity::On {
            self.pm.ps.velocity = end_velocity;
        }
        if self.pm.ps.pm_time != 0 {
            self.pm.ps.velocity = primal;
        }
        collided
    }

    pub(crate) fn step_slide_move(&mut self, gravity: Gravity) {
        let start_origin = self.pm.ps.origin;
        let start_velocity = self.pm.ps.velocity;
        if !self.slide_move(gravity) {
            return;
        }
        let mut down = start_origin;
        down[2] -= STEP_SIZE;
        let (trace, _) = self.trace(start_origin, down);
        #[expect(
            clippy::float_cmp,
            reason = "Trace fraction 1.0 is the C no-collision sentinel."
        )]
        if self.pm.ps.velocity[2] > 0.0
            && (trace.fraction == 1.0 || dot_product(&trace.plane.normal, &[0.0, 0.0, 1.0]) < 0.7)
        {
            return;
        }
        let mut up = start_origin;
        up[2] += STEP_SIZE;
        let (trace, _) = self.trace(start_origin, up);
        if trace.allsolid {
            return;
        }
        let step_size = trace.endpos[2] - start_origin[2];
        self.pm.ps.origin = trace.endpos;
        self.pm.ps.velocity = start_velocity;
        self.slide_move(gravity);
        down = self.pm.ps.origin;
        down[2] -= step_size;
        let (trace, _) = self.trace(self.pm.ps.origin, down);
        if !trace.allsolid {
            self.pm.ps.origin = trace.endpos;
        }
        if trace.fraction < 1.0 {
            self.pm.ps.velocity = clip_velocity(self.pm.ps.velocity, trace.plane.normal);
        }
        let delta = self.pm.ps.origin[2] - start_origin[2];
        if delta > 2.0 {
            let event = if delta < 7.0 {
                EV_STEP_4
            } else if delta < 11.0 {
                EV_STEP_8
            } else if delta < 15.0 {
                EV_STEP_12
            } else {
                EV_STEP_16
            };
            self.event(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bg_pmove::ENTITYNUM_NONE, bg_public::Pmove};
    use ioq3_qcommon::{cm_trace::TraceResult, player_state::PlayerState};

    struct Host {
        hit: bool,
    }
    impl PmoveHost for Host {
        fn trace(
            &mut self,
            _start: [f32; 3],
            end: [f32; 3],
            _mins: [f32; 3],
            _maxs: [f32; 3],
            _pass: i32,
            _mask: i32,
        ) -> (TraceResult, i32) {
            if self.hit {
                let trace = TraceResult {
                    fraction: 0.0,
                    ..TraceResult::default()
                };
                let mut trace = trace;
                trace.plane.normal = [-1.0, 0.0, 0.0];
                (trace, 7)
            } else {
                (
                    TraceResult {
                        endpos: end,
                        ..TraceResult::default()
                    },
                    ENTITYNUM_NONE,
                )
            }
        }
        fn point_contents(&mut self, _point: [f32; 3], _pass: i32) -> i32 {
            0
        }
    }
    fn frame<'a>(pm: &'a mut Pmove, host: &'a mut Host) -> Frame<'a, Host> {
        let frame = Frame::new(pm, host, 50);
        frame.pm.ps.gravity = 800;
        frame
    }
    #[test]
    fn free_gravity_move_does_not_trigger_step_retry() {
        let ps = PlayerState {
            velocity: [10.0, 0.0, 0.0],
            ..PlayerState::default()
        };
        let mut pm = Pmove {
            ps,
            ..Pmove::default()
        };
        let mut host = Host { hit: false };
        let mut frame = frame(&mut pm, &mut host);
        assert!(!frame.slide_move(Gravity::On));
        assert!(frame.pm.ps.origin[0] > 0.0);
        assert!(frame.pm.ps.velocity[2] < 0.0);
    }
    #[test]
    fn wall_contact_is_reported_as_collision() {
        let ps = PlayerState {
            velocity: [10.0, 0.0, 0.0],
            ..PlayerState::default()
        };
        let mut pm = Pmove {
            ps,
            ..Pmove::default()
        };
        let mut host = Host { hit: true };
        let mut frame = frame(&mut pm, &mut host);
        assert!(frame.slide_move(Gravity::Off));
        assert_eq!(frame.pm.numtouch, 1);
        assert_eq!(frame.pm.touchents[0], 7);
    }
}
