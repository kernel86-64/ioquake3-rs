//! Projectile firing, bounce, and flight step (`code/game/g_missile.c`).

use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::q_math::{
    dot_product, vector_add, vector_length, vector_ma, vector_normalize, vector_scale,
};

use crate::bg_misc::{TR_GRAVITY, TR_LINEAR, TR_STATIONARY, delta, eval};
use crate::bg_pmove::ENTITYNUM_WORLD;
use crate::bg_public::{
    DEFAULT_GRAVITY, EF_BOUNCE, EF_BOUNCE_HALF, ET_GENERAL, ET_GRAPPLE, ET_MISSILE, MASK_SHOT,
    MOD_BFG, MOD_BFG_SPLASH, MOD_GRAPPLE, MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_PLASMA,
    MOD_PLASMA_SPLASH, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_UNKNOWN, WP_BFG, WP_GRAPPLING_HOOK,
    WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_ROCKET_LAUNCHER,
};
use crate::g_combat::f64_to_i32_trunc;
use crate::g_utils::{GEntity, set_origin};
use crate::g_weapon::{SURF_NOIMPACT, i32_to_f32, snap_vector, snap_vector_towards};

/// Initial trajectory time prestep in milliseconds (`MISSILE_PRESTEP_TIME`) so
/// projectiles advance slightly on their spawn frame.
pub const MISSILE_PRESTEP_TIME: i32 = 50;
/// Velocity retention factor for `EF_BOUNCE_HALF` projectiles (`G_BounceMissile`).
pub const MISSILE_BOUNCE_ELASTICITY: f32 = 0.65;
/// Minimum surface normal Z component required for a bouncing missile to come to rest.
pub const MISSILE_STOP_MIN_NORMAL_Z: f32 = 0.2;
/// Speed threshold below which an `EF_BOUNCE_HALF` missile stops on a floor.
pub const MISSILE_STOP_MAX_SPEED: f32 = 40.0;
/// `SURF_METALSTEPS` surface flag from `surfaceflags.h`.
pub const SURF_METALSTEPS: i32 = 0x1000;

const fn weapon_id(weapon: usize) -> i32 {
    match weapon {
        WP_GRENADE_LAUNCHER => 4,
        WP_ROCKET_LAUNCHER => 5,
        WP_PLASMAGUN => 8,
        WP_BFG => 9,
        WP_GRAPPLING_HOOK => 10,
        _ => 0,
    }
}

/// Static ballistic, lifetime, and damage specification for a Quake 3 projectile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissileSpec {
    /// Entity classname (`"rocket"`, `"plasma"`, `"grenade"`, `"bfg"`, `"hook"`).
    pub classname: &'static str,
    /// `WP_*` weapon identifier stored in `EntityState::weapon`.
    pub weapon: i32,
    /// Trajectory type (`TR_LINEAR` or `TR_GRAVITY`).
    pub tr_type: i32,
    /// Initial entity flags (`0` or `EF_BOUNCE_HALF`).
    pub e_flags: i32,
    /// Launch speed in units per second.
    pub speed: f32,
    /// Fuse / timeout duration in milliseconds (`nextthink - level_time`).
    pub lifetime_ms: i32,
    /// Direct impact damage (`bolt->damage`).
    pub damage: i32,
    /// Splash damage (`bolt->splashDamage`).
    pub splash_damage: i32,
    /// Splash radius in world units (`bolt->splashRadius`).
    pub splash_radius: i32,
    /// Direct hit means of death (`MOD_*`).
    pub method_of_death: i32,
    /// Splash hit means of death (`MOD_*`).
    pub splash_method_of_death: i32,
    /// Collision trace contents mask (`MASK_SHOT`).
    pub clipmask: i32,
}

impl MissileSpec {
    /// Rocket launcher projectile (`fire_rocket`): 900 u/s, 100 dmg, 100 splash dmg, 120 radius.
    pub const ROCKET: Self = Self {
        classname: "rocket",
        weapon: weapon_id(WP_ROCKET_LAUNCHER),
        tr_type: TR_LINEAR,
        e_flags: 0,
        speed: 900.0,
        lifetime_ms: 15_000,
        damage: 100,
        splash_damage: 100,
        splash_radius: 120,
        method_of_death: MOD_ROCKET,
        splash_method_of_death: MOD_ROCKET_SPLASH,
        clipmask: MASK_SHOT,
    };

    /// Plasma gun projectile (`fire_plasma`): 2000 u/s, 20 dmg, 15 splash dmg, 20 radius.
    pub const PLASMA: Self = Self {
        classname: "plasma",
        weapon: weapon_id(WP_PLASMAGUN),
        tr_type: TR_LINEAR,
        e_flags: 0,
        speed: 2000.0,
        lifetime_ms: 10_000,
        damage: 20,
        splash_damage: 15,
        splash_radius: 20,
        method_of_death: MOD_PLASMA,
        splash_method_of_death: MOD_PLASMA_SPLASH,
        clipmask: MASK_SHOT,
    };

    /// Grenade launcher projectile (`fire_grenade`): 700 u/s, gravity + bounce, 100 dmg, 150 radius.
    pub const GRENADE: Self = Self {
        classname: "grenade",
        weapon: weapon_id(WP_GRENADE_LAUNCHER),
        tr_type: TR_GRAVITY,
        e_flags: EF_BOUNCE_HALF,
        speed: 700.0,
        lifetime_ms: 2_500,
        damage: 100,
        splash_damage: 100,
        splash_radius: 150,
        method_of_death: MOD_GRENADE,
        splash_method_of_death: MOD_GRENADE_SPLASH,
        clipmask: MASK_SHOT,
    };

    /// BFG10K projectile (`fire_bfg`): 2000 u/s, 100 dmg, 100 splash dmg, 120 radius.
    pub const BFG: Self = Self {
        classname: "bfg",
        weapon: weapon_id(WP_BFG),
        tr_type: TR_LINEAR,
        e_flags: 0,
        speed: 2000.0,
        lifetime_ms: 10_000,
        damage: 100,
        splash_damage: 100,
        splash_radius: 120,
        method_of_death: MOD_BFG,
        splash_method_of_death: MOD_BFG_SPLASH,
        clipmask: MASK_SHOT,
    };

    /// Grappling hook projectile (`fire_grapple`): 800 u/s, linear, no splash.
    pub const GRAPPLE: Self = Self {
        classname: "hook",
        weapon: weapon_id(WP_GRAPPLING_HOOK),
        tr_type: TR_LINEAR,
        e_flags: 0,
        speed: 800.0,
        lifetime_ms: 10_000,
        damage: 0,
        splash_damage: 0,
        splash_radius: 0,
        method_of_death: MOD_GRAPPLE,
        splash_method_of_death: MOD_UNKNOWN,
        clipmask: MASK_SHOT,
    };

    /// Looks up the Q3A base projectile specification for a `WP_*` weapon id.
    #[must_use]
    pub const fn for_weapon(weapon: i32) -> Option<Self> {
        match weapon {
            4 => Some(Self::GRENADE),
            5 => Some(Self::ROCKET),
            8 => Some(Self::PLASMA),
            9 => Some(Self::BFG),
            10 => Some(Self::GRAPPLE),
            _ => None,
        }
    }

    /// Constructs a spawned missile [`GEntity`] with normalized, snapped launch
    /// velocity and [`MISSILE_PRESTEP_TIME`] trajectory prestep.
    #[must_use]
    pub fn spawn(
        &self,
        owner_num: i32,
        start: [f32; 3],
        dir: [f32; 3],
        level_time: i32,
    ) -> GEntity {
        let mut unit_dir = dir;
        let _ = vector_normalize(&mut unit_dir);
        let mut velocity = vector_scale(&unit_dir, self.speed);
        snap_vector(&mut velocity);

        let mut ent = GEntity {
            inuse: true,
            classname: self.classname.to_owned(),
            origin: start,
            current_origin: start,
            speed: self.speed,
            damage: self.damage,
            nextthink: level_time.wrapping_add(self.lifetime_ms),
            ..GEntity::default()
        };
        ent.s.e_type = ET_MISSILE;
        ent.s.weapon = self.weapon;
        ent.s.e_flags = self.e_flags;
        ent.s.origin = start;
        ent.s.pos.tr_type = self.tr_type;
        ent.s.pos.tr_time = level_time.wrapping_sub(MISSILE_PRESTEP_TIME);
        ent.s.pos.tr_base = start;
        ent.s.pos.tr_delta = velocity;
        if self.weapon == weapon_id(WP_GRAPPLING_HOOK) {
            ent.s.other_entity_num = owner_num;
        }
        ent
    }
}

/// `fire_rocket`: spawns a 900 u/s linear rocket (100 direct / 100 splash / 120 radius).
#[must_use]
pub fn fire_rocket(owner_num: i32, start: [f32; 3], dir: [f32; 3], level_time: i32) -> GEntity {
    MissileSpec::ROCKET.spawn(owner_num, start, dir, level_time)
}

/// `fire_plasma`: spawns a 2000 u/s linear plasma bolt (20 direct / 15 splash / 20 radius).
#[must_use]
pub fn fire_plasma(owner_num: i32, start: [f32; 3], dir: [f32; 3], level_time: i32) -> GEntity {
    MissileSpec::PLASMA.spawn(owner_num, start, dir, level_time)
}

/// `fire_grenade`: spawns a 700 u/s gravity-driven `EF_BOUNCE_HALF` grenade
/// (100 direct / 100 splash / 150 radius, 2500 ms fuse).
#[must_use]
pub fn fire_grenade(owner_num: i32, start: [f32; 3], dir: [f32; 3], level_time: i32) -> GEntity {
    MissileSpec::GRENADE.spawn(owner_num, start, dir, level_time)
}

/// `fire_bfg`: spawns a 2000 u/s linear BFG plasma ball (100 direct / 100 splash / 120 radius).
#[must_use]
pub fn fire_bfg(owner_num: i32, start: [f32; 3], dir: [f32; 3], level_time: i32) -> GEntity {
    MissileSpec::BFG.spawn(owner_num, start, dir, level_time)
}

/// `fire_grapple`: spawns an 800 u/s linear grappling hook projectile.
#[must_use]
pub fn fire_grapple(owner_num: i32, start: [f32; 3], dir: [f32; 3], level_time: i32) -> GEntity {
    MissileSpec::GRAPPLE.spawn(owner_num, start, dir, level_time)
}

fn bounce_missile_at(
    ent: &mut GEntity,
    plane_normal: [f32; 3],
    hit_pos: [f32; 3],
    hit_time: i32,
    level_time: i32,
) {
    let velocity = delta(&ent.s.pos, hit_time);
    let dot = dot_product(&velocity, &plane_normal);
    let mut reflected = vector_ma(&velocity, -2.0 * dot, &plane_normal);

    if ent.s.e_flags & EF_BOUNCE_HALF != 0 {
        reflected = vector_scale(&reflected, MISSILE_BOUNCE_ELASTICITY);
        if plane_normal[2] > MISSILE_STOP_MIN_NORMAL_Z
            && vector_length(&reflected) < MISSILE_STOP_MAX_SPEED
        {
            set_origin(ent, hit_pos);
            ent.s.time = level_time / 4;
            return;
        }
    }

    ent.s.pos.tr_delta = reflected;
    let nudged = vector_add(&hit_pos, &plane_normal);
    ent.current_origin = nudged;
    ent.s.pos.tr_base = nudged;
    ent.s.pos.tr_time = level_time;
}

fn estimate_hit_time(
    ent: &GEntity,
    prev_origin: [f32; 3],
    target_origin: [f32; 3],
    hit_pos: [f32; 3],
    level_time: i32,
) -> i32 {
    if ent.s.pos.tr_type != TR_GRAVITY {
        return level_time;
    }
    let dt_end_ms = level_time.saturating_sub(ent.s.pos.tr_time).max(0);
    let dt_end = i32_to_f32(dt_end_ms) * 0.001;
    let base = ent.s.pos.tr_base;
    let vel = ent.s.pos.tr_delta;

    let dt_hit = if vel[0].abs() >= vel[1].abs() && vel[0].abs() > 1.0e-3 {
        ((hit_pos[0] - base[0]) / vel[0]).clamp(0.0, dt_end)
    } else if vel[1].abs() > 1.0e-3 {
        ((hit_pos[1] - base[1]) / vel[1]).clamp(0.0, dt_end)
    } else {
        let half_g = 0.5 * DEFAULT_GRAVITY;
        let dz = hit_pos[2] - base[2];
        let disc = (vel[2] * vel[2] - 4.0 * half_g * dz).max(0.0);
        let root_span = disc.sqrt();
        let t_up = (vel[2] - root_span) / DEFAULT_GRAVITY;
        let t_down = (vel[2] + root_span) / DEFAULT_GRAVITY;
        let chosen = if target_origin[2] <= prev_origin[2] {
            t_down
        } else {
            t_up
        };
        chosen.clamp(0.0, dt_end)
    };

    let elapsed_ms = f64_to_i32_trunc((f64::from(dt_hit) * 1000.0).round());
    ent.s.pos.tr_time.wrapping_add(elapsed_ms)
}

/// `G_BounceMissile`: reflects the missile's evaluated velocity across
/// `plane_normal`, applies `0.65` elasticity when `EF_BOUNCE_HALF` is set, and
/// brings the projectile to rest (`TR_STATIONARY`) on gentle floors
/// (`plane_normal[2] > 0.2`) when post-bounce speed falls below `40.0`.
pub fn bounce_missile(
    ent: &mut GEntity,
    plane_normal: [f32; 3],
    hit_pos: [f32; 3],
    level_time: i32,
) {
    bounce_missile_at(ent, plane_normal, hit_pos, level_time, level_time);
}

/// Result of advancing a projectile one server frame (`G_RunMissile`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MissileStepOutcome {
    /// Projectile continued along its trajectory without colliding.
    InFlight {
        /// Updated world origin at `level_time`.
        pos: [f32; 3],
    },
    /// Bouncing projectile deflected off a non-damageable world surface.
    Bounced {
        /// New origin (nudged off the surface, or resting `hit_pos` if stopped).
        pos: [f32; 3],
        /// Surface plane normal at the bounce point.
        normal: [f32; 3],
        /// True when the projectile came to rest (`TR_STATIONARY`).
        stopped: bool,
    },
    /// Projectile impacted a solid wall or damageable entity (`G_MissileImpact`).
    Impact {
        /// Impact position snapped toward `tr_base` via [`snap_vector_towards`].
        pos: [f32; 3],
        /// Impact surface normal.
        normal: [f32; 3],
        /// Entity number hit (`ENTITYNUM_WORLD` for world geometry).
        entity_num: i32,
        /// Full collision trace result.
        trace: TraceResult,
    },
    /// Projectile struck a `SURF_NOIMPACT` surface (such as sky) and was removed.
    NoImpact {
        /// Impact point on the `SURF_NOIMPACT` surface.
        pos: [f32; 3],
        /// Full collision trace result.
        trace: TraceResult,
    },
    /// Projectile reached its `nextthink` fuse timeout and exploded (`G_ExplodeMissile`).
    Expired {
        /// Snapped detonation position.
        pos: [f32; 3],
    },
}

/// `G_RunMissile`: evaluates the projectile trajectory at `level_time`, traces
/// from its previous `current_origin` via `trace_fn`, and resolves sky removal,
/// bounce, impact, or fuse expiration.
///
/// `EF_BOUNCE` / `EF_BOUNCE_HALF` projectiles bounce off world geometry
/// (`entity_num == ENTITYNUM_WORLD`) and detonate directly when colliding with
/// normal entities (`entity_num < ENTITYNUM_WORLD`).
pub fn step_missile(
    ent: &mut GEntity,
    level_time: i32,
    mut trace_fn: impl FnMut([f32; 3], [f32; 3]) -> (TraceResult, i32),
) -> MissileStepOutcome {
    let prev_origin = ent.current_origin;
    let origin = eval(&ent.s.pos, level_time);
    let (mut tr, mut hit_entity) = trace_fn(prev_origin, origin);

    if tr.startsolid || tr.allsolid {
        let (stuck_tr, stuck_ent) = trace_fn(prev_origin, prev_origin);
        tr = stuck_tr;
        hit_entity = stuck_ent;
        tr.fraction = 0.0;
        tr.endpos = prev_origin;
    } else {
        ent.current_origin = tr.endpos;
    }

    if tr.fraction < 1.0 {
        if tr.surface_flags & SURF_NOIMPACT != 0 {
            ent.inuse = false;
            return MissileStepOutcome::NoImpact {
                pos: tr.endpos,
                trace: tr,
            };
        }

        let bounces = ent.s.e_flags & (EF_BOUNCE | EF_BOUNCE_HALF) != 0;
        if bounces && hit_entity == ENTITYNUM_WORLD {
            let hit_time =
                estimate_hit_time(ent, prev_origin, origin, ent.current_origin, level_time);
            bounce_missile_at(
                ent,
                tr.plane.normal,
                ent.current_origin,
                hit_time,
                level_time,
            );
            if ent.nextthink > 0 && level_time >= ent.nextthink {
                let mut explode_pos = eval(&ent.s.pos, level_time);
                snap_vector(&mut explode_pos);
                set_origin(ent, explode_pos);
                ent.s.e_type = ET_GENERAL;
                ent.nextthink = 0;
                return MissileStepOutcome::Expired { pos: explode_pos };
            }
            return MissileStepOutcome::Bounced {
                pos: ent.current_origin,
                normal: tr.plane.normal,
                stopped: ent.s.pos.tr_type == TR_STATIONARY,
            };
        }

        let mut impact_pos = tr.endpos;
        snap_vector_towards(&mut impact_pos, ent.s.pos.tr_base);
        set_origin(ent, impact_pos);
        ent.s.e_type = if ent.s.weapon == weapon_id(WP_GRAPPLING_HOOK) {
            ET_GRAPPLE
        } else {
            ET_GENERAL
        };
        return MissileStepOutcome::Impact {
            pos: impact_pos,
            normal: tr.plane.normal,
            entity_num: hit_entity,
            trace: tr,
        };
    }

    if ent.nextthink > 0 && level_time >= ent.nextthink {
        let mut explode_pos = origin;
        snap_vector(&mut explode_pos);
        set_origin(ent, explode_pos);
        ent.s.e_type = ET_GENERAL;
        ent.nextthink = 0;
        return MissileStepOutcome::Expired { pos: explode_pos };
    }

    MissileStepOutcome::InFlight {
        pos: ent.current_origin,
    }
}
