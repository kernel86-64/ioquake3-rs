//! Damage, armor absorption, knockback, and splash falloff (`code/game/g_combat.c`).

use ioq3_qcommon::q_math::{vector_length, vector_normalize, vector_scale, vector_subtract};

use crate::bg_pmove::{ENTITYNUM_NONE, PmoveHost};
use crate::bg_public::MASK_SOLID;
use crate::g_weapon::i32_to_f32;

/// Fraction of incoming damage absorbed by armor (`ARMOR_PROTECTION = 0.66`).
pub const ARMOR_PROTECTION: f32 = crate::bg_public::ARMOR_PROTECTION;
/// Indirect splash/explosion damage (`DAMAGE_RADIUS`).
pub const DAMAGE_RADIUS: i32 = 1;
/// Bypass armor absorption (`DAMAGE_NO_ARMOR`).
pub const DAMAGE_NO_ARMOR: i32 = 2;
/// Suppress velocity knockback (`DAMAGE_NO_KNOCKBACK`).
pub const DAMAGE_NO_KNOCKBACK: i32 = 4;
/// Bypass protection checks such as godmode/friendly-fire (`DAMAGE_NO_PROTECTION`).
pub const DAMAGE_NO_PROTECTION: i32 = 8;
/// Default `g_knockback` cvar scale (`1000.0`).
pub const DEFAULT_KNOCKBACK_SCALE: f32 = 1000.0;
/// Default player mass in `G_Damage` (`200`).
pub const DEFAULT_PLAYER_MASS: i32 = 200;
/// Maximum knockback clamp in `G_Damage` (`200`).
pub const MAX_KNOCKBACK: i32 = 200;
/// Minimum health clamp on death in `G_Damage` (`-999`).
pub const MIN_HEALTH_FLOOR: i32 = -999;
/// Upward Z bias added to splash knockback vectors in `G_RadiusDamage` (`24.0`).
pub const RADIUS_KNOCKBACK_Z_BOOST: f32 = 24.0;

// C `#define ARMOR_PROTECTION 0.66` promotes to `double` inside `ceil(damage * ARMOR_PROTECTION)`.
const ARMOR_PROTECTION_F64: f64 = 0.66;

const CAN_DAMAGE_CORNERS: [[f32; 3]; 8] = [
    [15.0, 15.0, 15.0],
    [15.0, -15.0, 15.0],
    [-15.0, 15.0, 15.0],
    [-15.0, -15.0, 15.0],
    [15.0, 15.0, -15.0],
    [15.0, -15.0, -15.0],
    [-15.0, 15.0, -15.0],
    [-15.0, -15.0, -15.0],
];

/// Saturating truncating conversion from `f64` to `i32` without `as` casts.
#[must_use]
pub(crate) fn f64_to_i32_trunc(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let neg = (bits >> 63) != 0;
    let exp_raw = (bits >> 52) & 0x7ff;
    if exp_raw < 1023 {
        return 0;
    }
    if exp_raw >= 1054 {
        return if neg { i32::MIN } else { i32::MAX };
    }
    let exp = exp_raw - 1023;
    let sig = (bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    let mag = sig >> (52 - exp);
    let signed = i32::try_from(mag).unwrap_or(i32::MAX);
    if neg { -signed } else { signed }
}

/// Pure result of a `G_Damage` calculation.
///
/// `health_delta` and `armor_delta` are signed state deltas (`<= 0`), so
/// applying an outcome updates state additively:
/// `new_health = health + outcome.health_delta`,
/// `new_armor = armor + outcome.armor_delta`,
/// `new_velocity = velocity + outcome.knockback_vel`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DamageOutcome {
    /// Signed change to health (`<= 0`, clamped so resulting health is `>= -999`).
    pub health_delta: i32,
    /// Signed change to armor (`-asave`, always `<= 0`).
    pub armor_delta: i32,
    /// Knockback velocity impulse added to the target (`kvel`).
    pub knockback_vel: [f32; 3],
    /// True when health damage reduced target health to `<= 0`.
    pub killed: bool,
}

/// `CheckArmor`: returns the amount of `damage` absorbed by `armor` using
/// `ceil(damage * ARMOR_PROTECTION)`, capped at `armor`.
///
/// Returns `0` when `damage <= 0`, `armor <= 0`, or `DAMAGE_NO_ARMOR` is set.
/// Matches C `CheckArmor`, which only bypasses armor on `DAMAGE_NO_ARMOR`
/// (not `DAMAGE_NO_PROTECTION` alone).
#[must_use]
pub fn check_armor(armor: i32, damage: i32, dflags: i32) -> i32 {
    if damage <= 0 || armor <= 0 || dflags & DAMAGE_NO_ARMOR != 0 {
        return 0;
    }
    let save = f64_to_i32_trunc((f64::from(damage) * ARMOR_PROTECTION_F64).ceil());
    save.min(armor).max(0)
}

/// `G_Damage` core math: computes knockback velocity, armor absorption, health
/// reduction, and kill detection for a single damage event.
///
/// Mirrors `code/game/g_combat.c`:
/// - `knockback` is clamped to `<= 200` and zeroed when `DAMAGE_NO_KNOCKBACK` is set.
/// - `knockback_vel = normalize(dir) * (1000.0 * knockback / mass)` (with `mass <= 0`
///   falling back to `DEFAULT_PLAYER_MASS = 200`).
/// - `damage < 1` is raised to `1`, matching Q3's minimum damage rule.
/// - Armor absorbs `check_armor(armor, damage, dflags)`, and remaining `take`
///   is deducted from `health` (clamped at `-999`). When `take == 0` (e.g.
///   1-2 damage fully absorbed by armor), `health_delta == 0` and `killed == false`.
#[must_use]
pub fn compute_damage(
    health: i32,
    armor: i32,
    damage: i32,
    knockback: i32,
    dir: [f32; 3],
    dflags: i32,
    mass: i32,
) -> DamageOutcome {
    let kb = if dflags & DAMAGE_NO_KNOCKBACK != 0 || knockback <= 0 {
        0
    } else {
        knockback.min(MAX_KNOCKBACK)
    };

    let mut norm_dir = dir;
    let dir_len = vector_normalize(&mut norm_dir);
    let eff_mass = if mass > 0 { mass } else { DEFAULT_PLAYER_MASS };
    let knockback_vel = if kb > 0 && dir_len > 0.0 {
        let scale = DEFAULT_KNOCKBACK_SCALE * i32_to_f32(kb) / i32_to_f32(eff_mass);
        vector_scale(&norm_dir, scale)
    } else {
        [0.0; 3]
    };

    let clamped_damage = damage.max(1);
    let asave = check_armor(armor, clamped_damage, dflags);
    let take = clamped_damage.saturating_sub(asave);

    let (health_delta, killed) = if take > 0 {
        let new_health = health.saturating_sub(take).max(MIN_HEALTH_FLOOR);
        (new_health.saturating_sub(health), new_health <= 0)
    } else {
        (0, false)
    };

    DamageOutcome {
        health_delta,
        armor_delta: -asave,
        knockback_vel,
        killed,
    }
}

/// `G_RadiusDamage` distance falloff and knockback direction.
///
/// Computes the Euclidean distance from `origin` to the target's axis-aligned
/// bounding box `[target_origin + target_mins, target_origin + target_maxs]`.
/// Returns `None` when `dist >= radius.max(1.0)`.
///
/// Otherwise returns `Some((points, dir))` where:
/// - `points = damage * (1.0 - dist / radius)`
/// - `dir = normalize(target_origin - origin + [0.0, 0.0, 24.0])` (matching
///   `G_RadiusDamage`'s +24 Z lift followed by `G_Damage`'s `VectorNormalize`).
#[must_use]
pub fn radius_damage_points(
    origin: [f32; 3],
    target_origin: [f32; 3],
    target_mins: [f32; 3],
    target_maxs: [f32; 3],
    damage: f32,
    radius: f32,
) -> Option<(f32, [f32; 3])> {
    let eff_radius = if radius < 1.0 { 1.0 } else { radius };
    let mut box_delta = [0.0_f32; 3];

    for axis in 0..3 {
        let absmin = target_origin[axis] + target_mins[axis];
        let absmax = target_origin[axis] + target_maxs[axis];
        if origin[axis] < absmin {
            box_delta[axis] = absmin - origin[axis];
        } else if origin[axis] > absmax {
            box_delta[axis] = origin[axis] - absmax;
        }
    }

    let dist = vector_length(&box_delta);
    if dist >= eff_radius {
        return None;
    }

    let points = damage * (1.0 - dist / eff_radius);
    let mut dir = vector_subtract(&target_origin, &origin);
    dir[2] += RADIUS_KNOCKBACK_Z_BOOST;
    let _ = vector_normalize(&mut dir);

    Some((points, dir))
}

/// `CanDamage`: returns `true` when `origin` has an unobstructed `MASK_SOLID`
/// line of sight to the midpoint of `[target_absmin, target_absmax]` or any of
/// the 8 `±15` corner offsets around that midpoint.
pub fn can_damage(
    host: &mut impl PmoveHost,
    target_entity_num: i32,
    target_absmin: [f32; 3],
    target_absmax: [f32; 3],
    origin: [f32; 3],
) -> bool {
    let midpoint = [
        f32::midpoint(target_absmin[0], target_absmax[0]),
        f32::midpoint(target_absmin[1], target_absmax[1]),
        f32::midpoint(target_absmin[2], target_absmax[2]),
    ];

    let (mid_trace, mid_ent) = host.trace(
        origin,
        midpoint,
        [0.0; 3],
        [0.0; 3],
        ENTITYNUM_NONE,
        MASK_SOLID,
    );
    if mid_trace.fraction >= 1.0 || mid_ent == target_entity_num {
        return true;
    }

    for offset in CAN_DAMAGE_CORNERS {
        let dest = [
            midpoint[0] + offset[0],
            midpoint[1] + offset[1],
            midpoint[2] + offset[2],
        ];
        let (corner_trace, _) =
            host.trace(origin, dest, [0.0; 3], [0.0; 3], ENTITYNUM_NONE, MASK_SOLID);
        if corner_trace.fraction >= 1.0 {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::f64_to_i32_trunc;

    #[test]
    fn f64_to_i32_trunc_handles_bounds_and_fractions() {
        let cases = [
            (0.0_f64, 0_i32),
            (-0.0, 0),
            (0.9999, 0),
            (-0.9999, 0),
            (1.0, 1),
            (-1.0, -1),
            (66.0, 66),
            (99.0, 99),
            (123.9, 123),
            (-123.9, -123),
            (f64::from(i32::MAX), i32::MAX),
            (f64::from(i32::MIN), i32::MIN),
            (f64::INFINITY, i32::MAX),
            (f64::NEG_INFINITY, i32::MIN),
            (f64::NAN, 0),
        ];
        for (input, expected) in cases {
            assert_eq!(
                f64_to_i32_trunc(input),
                expected,
                "f64_to_i32_trunc({input})"
            );
        }
    }
}
