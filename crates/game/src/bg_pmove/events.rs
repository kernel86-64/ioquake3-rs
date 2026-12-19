use super::{
    ANIM_TOGGLEBIT, BUTTON_ATTACK, BUTTON_GESTURE, BUTTON_USE_HOLDABLE, BUTTON_WALKING,
    ENTITYNUM_NONE, EV_CHANGE_WEAPON, EV_FALL_FAR, EV_FALL_MEDIUM, EV_FALL_SHORT, EV_FIRE_WEAPON,
    EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_NOAMMO, EV_NONE, EV_SWIM, EV_TAUNT,
    EV_USE_ITEM0, EV_WATER_CLEAR, EV_WATER_LEAVE, EV_WATER_TOUCH, EV_WATER_UNDER, Frame,
    HI_INVULNERABILITY, HI_MEDKIT, IT_HOLDABLE, PERS_TEAM, PM_DEAD, PMF_BACKWARDS_JUMP,
    PMF_BACKWARDS_RUN, PMF_DUCKED, PMF_RESPAWNED, PMF_USE_ITEM_HELD, PW_AMMOREGEN, PW_HASTE,
    PW_INVULNERABILITY, PW_SCOUT, PmoveHost, STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH,
    STAT_WEAPONS, TEAM_SPECTATOR, WEAPON_DROPPING, WEAPON_FIRING, WEAPON_RAISING, WEAPON_READY,
    WP_GAUNTLET, WP_MISSIONPACK_NUM_WEAPONS, WP_NONE,
};

#[expect(
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "C movement converts integer gravity to single precision."
)]
fn c_i32_to_f32(value: i32) -> f32 {
    value as f32
}
#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "C truncates the bounded bob-cycle calculation to an integer."
)]
fn c_f32_to_i32(value: f32) -> i32 {
    value as i32
}
#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "C truncates double-precision landing calculations when storing float results."
)]
fn c_f64_to_f32(value: f64) -> f32 {
    value as f32
}
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::as_conversions,
    reason = "C weapon constants and runtime weapon identifiers are 32-bit integers."
)]
fn c_usize_to_i32(value: usize) -> i32 {
    value as i32
}
#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "C truncates the double-precision integer delay division."
)]
fn c_i32_div_float(value: i32, divisor: f64) -> i32 {
    (f64::from(value) / divisor) as i32
}

const TIMER_LAND: i32 = 130;
const SURF_NODAMAGE: i32 = 0x1;
const SURF_NOSTEPS: i32 = 0x2000;
const SURF_METALSTEPS: i32 = 0x1000;
const ANIM_TORSO_GESTURE: i32 = 6;
const ANIM_TORSO_ATTACK: i32 = 7;
const ANIM_TORSO_ATTACK2: i32 = 8;
const ANIM_TORSO_DROP: i32 = 9;
const ANIM_TORSO_RAISE: i32 = 10;
const ANIM_TORSO_STAND: i32 = 11;
const ANIM_TORSO_STAND2: i32 = 12;
const ANIM_LEGS_WALKCR: i32 = 13;
const ANIM_LEGS_WALK: i32 = 14;
const ANIM_LEGS_RUN: i32 = 15;
const ANIM_LEGS_BACK: i32 = 16;
const ANIM_LEGS_SWIM: i32 = 17;
const ANIM_LEGS_JUMP: i32 = 18;
const ANIM_LEGS_LAND: i32 = 19;
const ANIM_LEGS_JUMPB: i32 = 20;
const ANIM_LEGS_LANDB: i32 = 21;
const ANIM_LEGS_IDLE: i32 = 22;
const ANIM_LEGS_IDLECR: i32 = 23;
const ANIM_LEGS_BACKCR: i32 = 32;
const ANIM_LEGS_BACKWALK: i32 = 33;

impl<H: PmoveHost> Frame<'_, H> {
    fn start_torso(&mut self, anim: i32) {
        if self.pm.ps.pm_type >= PM_DEAD {
            return;
        }
        self.pm.ps.torso_anim = ((self.pm.ps.torso_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT) | anim;
    }
    fn start_legs(&mut self, anim: i32) {
        if self.pm.ps.pm_type >= PM_DEAD || self.pm.ps.legs_timer > 0 {
            return;
        }
        self.pm.ps.legs_anim = ((self.pm.ps.legs_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT) | anim;
    }
    fn force_legs(&mut self, anim: i32) {
        self.pm.ps.legs_timer = 0;
        self.start_legs(anim);
    }
    fn continue_legs(&mut self, anim: i32) {
        if (self.pm.ps.legs_anim & !ANIM_TOGGLEBIT) != anim {
            self.start_legs(anim);
        }
    }
    fn continue_torso(&mut self, anim: i32) {
        if (self.pm.ps.torso_anim & !ANIM_TOGGLEBIT) != anim && self.pm.ps.torso_timer <= 0 {
            self.start_torso(anim);
        }
    }
    fn footstep_surface(&self) -> i32 {
        if self.ground.surface_flags & SURF_NOSTEPS != 0 {
            EV_NONE
        } else if self.ground.surface_flags & SURF_METALSTEPS != 0 {
            EV_FOOTSTEP_METAL
        } else {
            EV_FOOTSTEP
        }
    }
    pub(super) fn jump_anim(&mut self) {
        if self.pm.cmd.forward_move < 0 {
            self.pm.ps.pm_flags |= PMF_BACKWARDS_JUMP;
        } else {
            self.pm.ps.pm_flags &= !PMF_BACKWARDS_JUMP;
        }
        let backwards = self.pm.ps.pm_flags & PMF_BACKWARDS_JUMP != 0;
        self.force_legs(if backwards {
            ANIM_LEGS_JUMPB
        } else {
            ANIM_LEGS_JUMP
        });
    }
    pub(super) fn crash_land(&mut self) {
        self.force_legs(if self.pm.ps.pm_flags & PMF_BACKWARDS_JUMP != 0 {
            ANIM_LEGS_LANDB
        } else {
            ANIM_LEGS_LAND
        });
        self.pm.ps.legs_timer = TIMER_LAND;
        let dist = self.pm.ps.origin[2] - self.previous_origin[2];
        let vel = self.previous_velocity[2];
        let acc = -(c_i32_to_f32(self.pm.ps.gravity));
        let a = acc / 2.0;
        let b = vel;
        let c = -dist;
        let den = b * b - 4.0 * a * c;
        if den < 0.0 {
            return;
        }
        let t = c_f64_to_f32((-f64::from(b) - f64::from(den).sqrt()) / (2.0 * f64::from(a)));
        let impact_velocity = vel + t * acc;
        let mut delta =
            c_f64_to_f32(f64::from(impact_velocity) * f64::from(impact_velocity) * 0.0001);
        if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
            delta *= 2.0;
        }
        if self.pm.waterlevel == 3 {
            return;
        }
        if self.pm.waterlevel == 2 {
            delta *= 0.25;
        }
        if self.pm.waterlevel == 1 {
            delta *= 0.5;
        }
        if delta < 1.0 {
            return;
        }
        if self.ground.surface_flags & SURF_NODAMAGE == 0 {
            if delta > 60.0 {
                self.event(EV_FALL_FAR);
            } else if delta > 40.0 {
                if self.pm.ps.stats[STAT_HEALTH] > 0 {
                    self.event(EV_FALL_MEDIUM);
                }
            } else if delta > 7.0 {
                self.event(EV_FALL_SHORT);
            } else {
                let event = self.footstep_surface();
                self.event(event);
            }
        }
        self.pm.ps.bob_cycle = 0;
    }
    pub(super) fn animate(&mut self) {
        if self.pm.cmd.buttons & BUTTON_GESTURE != 0 && self.pm.ps.torso_timer == 0 {
            self.start_torso(ANIM_TORSO_GESTURE);
            self.pm.ps.torso_timer = 34 * 66 + 50;
            self.event(EV_TAUNT);
        }
    }
    pub(super) fn torso_animation(&mut self) {
        if self.pm.ps.weaponstate == WEAPON_READY {
            self.continue_torso(if self.pm.ps.weapon == c_usize_to_i32(WP_GAUNTLET) {
                ANIM_TORSO_STAND2
            } else {
                ANIM_TORSO_STAND
            });
        }
    }
    pub(super) fn footsteps(&mut self) {
        self.pm.xyspeed = (self.pm.ps.velocity[0].powi(2) + self.pm.ps.velocity[1].powi(2)).sqrt();
        if self.pm.ps.ground_entity_num == ENTITYNUM_NONE {
            if self.pm.ps.powerups[PW_INVULNERABILITY] != 0 {
                self.continue_legs(ANIM_LEGS_IDLECR);
            }
            if self.pm.waterlevel > 1 {
                self.continue_legs(ANIM_LEGS_SWIM);
            }
            return;
        }
        if self.pm.cmd.forward_move == 0 && self.pm.cmd.right_move == 0 {
            if self.pm.xyspeed < 5.0 {
                self.pm.ps.bob_cycle = 0;
                self.continue_legs(if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
                    ANIM_LEGS_IDLECR
                } else {
                    ANIM_LEGS_IDLE
                });
            }
            return;
        }
        let mut footstep = false;
        let bobmove: f32;
        if self.pm.ps.pm_flags & PMF_DUCKED != 0 {
            bobmove = 0.5;
            self.continue_legs(if self.pm.ps.pm_flags & PMF_BACKWARDS_RUN != 0 {
                ANIM_LEGS_BACKCR
            } else {
                ANIM_LEGS_WALKCR
            });
        } else if self.pm.cmd.buttons & BUTTON_WALKING == 0 {
            bobmove = 0.4;
            self.continue_legs(if self.pm.ps.pm_flags & PMF_BACKWARDS_RUN != 0 {
                ANIM_LEGS_BACK
            } else {
                ANIM_LEGS_RUN
            });
            footstep = true;
        } else {
            bobmove = 0.3;
            self.continue_legs(if self.pm.ps.pm_flags & PMF_BACKWARDS_RUN != 0 {
                ANIM_LEGS_BACKWALK
            } else {
                ANIM_LEGS_WALK
            });
        }
        let old = self.pm.ps.bob_cycle;
        self.pm.ps.bob_cycle =
            c_f32_to_i32(c_i32_to_f32(old) + bobmove * c_i32_to_f32(self.msec)) & 255;
        if ((old + 64) ^ (self.pm.ps.bob_cycle + 64)) & 128 != 0 {
            match self.pm.waterlevel {
                0 if footstep && !self.pm.no_footsteps => {
                    let ev = self.footstep_surface();
                    self.event(ev);
                }
                1 => self.event(EV_FOOTSPLASH),
                2 => self.event(EV_SWIM),
                _ => {}
            }
        }
    }
    pub(super) fn water_events(&mut self) {
        if self.previous_waterlevel == 0 && self.pm.waterlevel != 0 {
            self.event(EV_WATER_TOUCH);
        }
        if self.previous_waterlevel != 0 && self.pm.waterlevel == 0 {
            self.event(EV_WATER_LEAVE);
        }
        if self.previous_waterlevel != 3 && self.pm.waterlevel == 3 {
            self.event(EV_WATER_UNDER);
        }
        if self.previous_waterlevel == 3 && self.pm.waterlevel != 3 {
            self.event(EV_WATER_CLEAR);
        }
    }
    pub(super) fn weapon(&mut self) {
        if self.pm.ps.pm_flags & PMF_RESPAWNED != 0
            || self.pm.ps.persistant[PERS_TEAM] == TEAM_SPECTATOR
        {
            return;
        }
        if self.pm.ps.stats[STAT_HEALTH] <= 0 {
            self.pm.ps.weapon = c_usize_to_i32(WP_NONE);
            return;
        }
        if self.check_use_holdable() {
            return;
        }
        if self.pm.ps.weapon_time > 0 {
            self.pm.ps.weapon_time -= self.msec;
        }
        if (self.pm.ps.weapon_time <= 0 || self.pm.ps.weaponstate != WEAPON_FIRING)
            && self.pm.ps.weapon != i32::from(self.pm.cmd.weapon)
        {
            self.begin_weapon_change(i32::from(self.pm.cmd.weapon));
        }
        if self.pm.ps.weapon_time > 0 {
            return;
        }
        if self.pm.ps.weaponstate == WEAPON_DROPPING {
            self.finish_weapon_change();
            return;
        }
        if self.pm.ps.weaponstate == WEAPON_RAISING {
            self.pm.ps.weaponstate = WEAPON_READY;
            self.start_torso(if self.pm.ps.weapon == c_usize_to_i32(WP_GAUNTLET) {
                ANIM_TORSO_STAND2
            } else {
                ANIM_TORSO_STAND
            });
            return;
        }
        if self.pm.cmd.buttons & BUTTON_ATTACK == 0 {
            self.pm.ps.weapon_time = 0;
            self.pm.ps.weaponstate = WEAPON_READY;
            return;
        }
        if self.pm.ps.weapon == c_usize_to_i32(WP_GAUNTLET) {
            if !self.pm.gauntlet_hit {
                self.pm.ps.weapon_time = 0;
                self.pm.ps.weaponstate = WEAPON_READY;
                return;
            }
            self.start_torso(ANIM_TORSO_ATTACK2);
        } else {
            self.start_torso(ANIM_TORSO_ATTACK);
        }
        self.pm.ps.weaponstate = WEAPON_FIRING;
        let Some(wi) = usize::try_from(self.pm.ps.weapon)
            .ok()
            .filter(|index| *index < self.pm.ps.ammo.len())
        else {
            self.pm.ps.weaponstate = WEAPON_READY;
            return;
        };
        if self.pm.ps.ammo[wi] == 0 {
            self.event(EV_NOAMMO);
            self.pm.ps.weapon_time += 500;
            return;
        }
        if self.pm.ps.ammo[wi] != -1 {
            self.pm.ps.ammo[wi] -= 1;
        }
        self.event(EV_FIRE_WEAPON);
        let delay = match self.pm.ps.weapon {
            6 => 50,
            3 | 11 => 1000,
            2 | 8 => 100,
            4 | 5 | 12 => 800,
            7 => 1500,
            9 => 200,
            13 => 30,
            _ => 400,
        };
        let delay = if self.pm.ps.powerups[PW_SCOUT] != 0 {
            c_i32_div_float(delay, 1.5_f64)
        } else if self.pm.ps.powerups[PW_AMMOREGEN] != 0 || self.pm.ps.powerups[PW_HASTE] != 0 {
            c_i32_div_float(delay, 1.3_f64)
        } else {
            delay
        };
        self.pm.ps.weapon_time += delay;
    }
    fn check_use_holdable(&mut self) -> bool {
        if self.pm.cmd.buttons & BUTTON_USE_HOLDABLE == 0 {
            self.pm.ps.pm_flags &= !PMF_USE_ITEM_HELD;
            return false;
        }
        if self.pm.ps.pm_flags & PMF_USE_ITEM_HELD != 0 {
            return false;
        }
        let item = usize::try_from(self.pm.ps.stats[STAT_HOLDABLE_ITEM]).unwrap_or(0);
        let tag = crate::bg_misc::bg_itemlist()
            .get(item)
            .filter(|definition| definition.gi_type == IT_HOLDABLE)
            .map_or_else(
                || {
                    if (1..=HI_INVULNERABILITY).contains(&item) {
                        c_usize_to_i32(item)
                    } else {
                        0
                    }
                },
                |definition| definition.gi_tag,
            );
        let at_max = tag == c_usize_to_i32(HI_MEDKIT)
            && self.pm.ps.stats[STAT_HEALTH] >= self.pm.ps.stats[STAT_MAX_HEALTH] + 25;
        if at_max {
            return true;
        }
        self.pm.ps.pm_flags |= PMF_USE_ITEM_HELD;
        self.event(EV_USE_ITEM0 + tag);
        self.pm.ps.stats[STAT_HOLDABLE_ITEM] = 0;
        true
    }
    fn begin_weapon_change(&mut self, weapon: i32) {
        if weapon <= c_usize_to_i32(WP_NONE)
            || weapon >= c_usize_to_i32(WP_MISSIONPACK_NUM_WEAPONS)
            || self.pm.ps.stats[STAT_WEAPONS] & (1 << weapon) == 0
            || self.pm.ps.weaponstate == WEAPON_DROPPING
        {
            return;
        }
        self.event(EV_CHANGE_WEAPON);
        self.pm.ps.weaponstate = WEAPON_DROPPING;
        self.pm.ps.weapon_time += 200;
        self.start_torso(ANIM_TORSO_DROP);
    }
    fn finish_weapon_change(&mut self) {
        let mut weapon = i32::from(self.pm.cmd.weapon);
        if weapon < c_usize_to_i32(WP_NONE)
            || weapon >= c_usize_to_i32(WP_MISSIONPACK_NUM_WEAPONS)
            || self.pm.ps.stats[STAT_WEAPONS] & (1 << weapon) == 0
        {
            weapon = c_usize_to_i32(WP_NONE);
        }
        self.pm.ps.weapon = weapon;
        self.pm.ps.weaponstate = WEAPON_RAISING;
        self.pm.ps.weapon_time += 250;
        self.start_torso(ANIM_TORSO_RAISE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bg_pmove::{Pmove, PmoveHost};
    use crate::bg_public::{
        PMF_USE_ITEM_HELD, STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS,
        WEAPON_READY, WP_MACHINEGUN,
    };
    use ioq3_qcommon::{cm_trace::TraceResult, q_math::Vec3};

    struct TestHost;
    impl PmoveHost for TestHost {
        fn trace(
            &mut self,
            _: Vec3,
            _: Vec3,
            _: Vec3,
            _: Vec3,
            _: i32,
            _: i32,
        ) -> (TraceResult, i32) {
            (TraceResult::default(), 0)
        }
        fn point_contents(&mut self, _: Vec3, _: i32) -> i32 {
            0
        }
    }

    #[test]
    fn held_use_button_keeps_latch_while_weapon_fires() {
        let mut pm = Pmove::default();
        pm.ps.pm_flags |= PMF_USE_ITEM_HELD;
        pm.ps.weapon = 2;
        pm.ps.weaponstate = WEAPON_READY;
        pm.ps.stats[STAT_HEALTH] = 100;
        pm.ps.stats[STAT_WEAPONS] = 1 << WP_MACHINEGUN;
        pm.ps.ammo[WP_MACHINEGUN] = 1;
        pm.cmd.buttons = BUTTON_USE_HOLDABLE | BUTTON_ATTACK;
        pm.cmd.weapon = 2;
        let mut host = TestHost;
        let mut frame = Frame::new(&mut pm, &mut host, 8);
        frame.weapon();
        assert_ne!(frame.pm.ps.pm_flags & PMF_USE_ITEM_HELD, 0);
        assert_eq!(frame.pm.ps.ammo[WP_MACHINEGUN], 0);
    }

    #[test]
    fn max_health_medkit_use_returns_without_consuming_item() {
        let mut pm = Pmove::default();
        let medkit = crate::bg_misc::bg_itemlist()
            .iter()
            .position(|item| {
                item.gi_type == crate::bg_public::IT_HOLDABLE
                    && item.gi_tag == c_usize_to_i32(HI_MEDKIT)
            })
            .unwrap_or(0);
        pm.ps.stats[STAT_HOLDABLE_ITEM] = i32::try_from(medkit).unwrap_or(0);
        pm.ps.stats[STAT_HEALTH] = 125;
        pm.ps.stats[STAT_MAX_HEALTH] = 100;
        pm.ps.weapon_time = 100;
        pm.cmd.buttons = BUTTON_USE_HOLDABLE;
        let mut host = TestHost;
        let mut frame = Frame::new(&mut pm, &mut host, 8);
        frame.weapon();
        assert_eq!(
            frame.pm.ps.stats[STAT_HOLDABLE_ITEM],
            i32::try_from(medkit).unwrap_or(0)
        );
        assert_eq!(frame.pm.ps.weapon_time, 100);
        assert_eq!(frame.pm.ps.event_sequence, 0);
    }
}
