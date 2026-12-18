//! Weapon muzzle, spread, and hitscan mechanics (`code/game/g_weapon.c`).

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::q_math::{
    cross_product, dot_product, perpendicular_vector, q_crandom, vector_ma, vector_normalize,
    vector_normalize2, vector_subtract,
};

use crate::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost};
use crate::bg_public::{CONTENTS_SOLID, MASK_SHOT};

pub use crate::bg_public::{DEFAULT_SHOTGUN_COUNT, DEFAULT_SHOTGUN_SPREAD, LIGHTNING_RANGE};

/// Direct damage per shotgun pellet (`DEFAULT_SHOTGUN_DAMAGE`).
pub const DEFAULT_SHOTGUN_DAMAGE: i32 = 10;
/// Machinegun spread cone scale (`MACHINEGUN_SPREAD`).
pub const MACHINEGUN_SPREAD: f32 = 200.0;
/// Machinegun damage in non-team modes (`MACHINEGUN_DAMAGE`).
pub const MACHINEGUN_DAMAGE: i32 = 7;
/// Machinegun damage in teamplay (`MACHINEGUN_TEAM_DAMAGE`).
pub const MACHINEGUN_TEAM_DAMAGE: i32 = 5;
/// Railgun direct hit damage (`weapon_railgun_fire`).
pub const RAILGUN_DAMAGE: i32 = 100;
/// Railgun trace range in world units (`weapon_railgun_fire`).
pub const RAILGUN_RANGE: f32 = 8192.0;
/// Maximum number of penetrated entities for a single railgun shot (`MAX_RAIL_HITS`).
pub const MAX_RAIL_HITS: usize = 4;
/// Lightning gun damage per tick (`Weapon_LightningFire`).
pub const LIGHTNING_DAMAGE: i32 = 8;
/// Gauntlet melee reach in world units (`CheckGauntletAttack`).
pub const GAUNTLET_DISTANCE: f32 = 32.0;
/// Gauntlet melee damage (`CheckGauntletAttack`).
pub const GAUNTLET_DAMAGE: i32 = 50;
/// Bullet and shotgun pellet trace distance (`8192 * 16`).
pub const BULLET_RANGE: f32 = 8192.0 * 16.0;
/// Forward offset from the player's eye position to the weapon muzzle (`CalcMuzzlePoint`).
pub const MUZZLE_FORWARD_OFFSET: f32 = 14.0;
/// `SURF_NOIMPACT` surface flag from `surfaceflags.h`.
pub const SURF_NOIMPACT: i32 = 0x10;
/// Maximum non-world entity number (`ENTITYNUM_MAX_NORMAL`).
pub const ENTITYNUM_MAX_NORMAL: i32 = ENTITYNUM_WORLD;

/// Bit-exact IEEE-754 round-to-nearest-even conversion from `i32` to `f32`
/// without `as` casts.
#[must_use]
pub(crate) fn i32_to_f32(value: i32) -> f32 {
    let abs = value.unsigned_abs();
    if abs == 0 {
        return 0.0;
    }
    let lz = abs.leading_zeros();
    let norm = abs << lz;
    let exp = 158_u32 - lz;
    let sig = norm >> 8;
    let rem = norm & 0xff;
    let round_up = rem > 0x80 || (rem == 0x80 && (sig & 1) != 0);
    let sign = if value < 0 { 0x8000_0000_u32 } else { 0 };
    let bits = sign | ((exp << 23) + (sig & 0x007f_ffff) + u32::from(round_up));
    f32::from_bits(bits)
}

/// `SnapVector`: truncates each component toward zero for integer network encoding.
pub fn snap_vector(v: &mut [f32; 3]) {
    for component in v {
        *component = component.trunc();
    }
}

/// `SnapVectorTowards`: rounds each component of `v` to an integer nudged toward
/// `to` (floor when `to[i] <= v[i]`, ceil otherwise) so impact points do not
/// snap inside solid walls.
pub fn snap_vector_towards(v: &mut [f32; 3], to: [f32; 3]) {
    for (component, target) in v.iter_mut().zip(to) {
        if target <= *component {
            *component = component.floor();
        } else {
            *component = component.ceil();
        }
    }
}

/// `CalcMuzzlePoint`: computes the snapped weapon muzzle position 14 units
/// forward of the player's eye (`origin + [0, 0, view_height] + 14 * forward`).
///
/// `right` and `up` are kept in the parameter list for parity with C
/// `CalcMuzzlePoint`.
#[must_use]
pub fn calc_muzzle_point(
    origin: [f32; 3],
    view_height: i32,
    forward: [f32; 3],
    _right: [f32; 3],
    _up: [f32; 3],
) -> [f32; 3] {
    let mut muzzle = origin;
    muzzle[2] += i32_to_f32(view_height);
    let mut muzzle = vector_ma(&muzzle, MUZZLE_FORWARD_OFFSET, &forward);
    snap_vector(&mut muzzle);
    muzzle
}

/// `ShotgunPattern`: deterministically generates the `DEFAULT_SHOTGUN_COUNT`
/// (11) pellet trace endpoints matching server `ShotgunPattern` and client
/// `CG_ShotgunPattern` using `Q_crandom(&seed)`.
///
/// `origin2` is the (typically snapped/scaled) forward aim vector from which
/// local right and up basis vectors are reconstructed via `VectorNormalize2`,
/// `PerpendicularVector`, and `CrossProduct`.
#[must_use]
pub fn shotgun_pattern(origin: [f32; 3], origin2: [f32; 3], seed: i32) -> Vec<[f32; 3]> {
    let (_, local_forward) = vector_normalize2(&origin2);
    let local_right = perpendicular_vector(&local_forward);
    let local_up = cross_product(&local_forward, &local_right);

    let count = usize::try_from(DEFAULT_SHOTGUN_COUNT).unwrap_or(0);
    let spread = i32_to_f32(DEFAULT_SHOTGUN_SPREAD);
    let mut rng_seed = seed;
    let mut endpoints = Vec::with_capacity(count);

    for _ in 0..count {
        let r = q_crandom(&mut rng_seed) * spread * 16.0;
        let u = q_crandom(&mut rng_seed) * spread * 16.0;
        let end = vector_ma(&origin, BULLET_RANGE, &local_forward);
        let end = vector_ma(&end, r, &local_right);
        let end = vector_ma(&end, u, &local_up);
        endpoints.push(end);
    }

    endpoints
}

/// Computes a machinegun (or chaingun) bullet trace endpoint matching
/// `Bullet_Fire` in `code/game/g_weapon.c`.
///
/// `r` and `u` are the unitless right/up spread factors (e.g.
/// `cos(theta) * crandom()` and `sin(theta) * crandom()` in `[-1.0, 1.0]`),
/// scaled by `spread * 16.0` at range `8192 * 16`.
#[must_use]
pub fn machinegun_spread_end(
    muzzle: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    spread: f32,
    r: f32,
    u: f32,
) -> [f32; 3] {
    let end = vector_ma(&muzzle, BULLET_RANGE, &forward);
    let end = vector_ma(&end, r * spread * 16.0, &right);
    vector_ma(&end, u * spread * 16.0, &up)
}

/// `G_BounceProjectile`: reflects an incoming ray from `start` to `impact`
/// across normal `dir`, returning a new endpoint `8192` units along the
/// reflected unit vector.
#[must_use]
pub fn bounce_projectile(start: [f32; 3], impact: [f32; 3], dir: [f32; 3]) -> [f32; 3] {
    let incoming = vector_subtract(&impact, &start);
    let d = dot_product(&incoming, &dir);
    let mut reflected = vector_ma(&incoming, -2.0 * d, &dir);
    let _ = vector_normalize(&mut reflected);
    vector_ma(&impact, RAILGUN_RANGE, &reflected)
}

/// Minimal [`PmoveHost`] adapter that traces directly against a BSP [`ClipMap`].
#[derive(Debug)]
pub struct ClipMapHost<'a> {
    map: &'a ClipMap,
}

impl<'a> ClipMapHost<'a> {
    /// Wraps a [`ClipMap`] for world-geometry collision traces.
    #[must_use]
    pub const fn new(map: &'a ClipMap) -> Self {
        Self { map }
    }
}

impl PmoveHost for ClipMapHost<'_> {
    fn trace(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        _pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let tr = box_trace(self.map, start, end, mins, maxs, 0, mask, false);
        let entity_num = if tr.fraction < 1.0 || tr.startsolid || tr.allsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        (tr, entity_num)
    }

    fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
        self.map.point_contents(point, 0)
    }
}

/// Result of tracing a railgun beam (`weapon_railgun_fire`).
#[derive(Clone, Debug, PartialEq)]
pub struct RailgunTrace {
    /// Visual trail start offset from the muzzle (`muzzle + 4*right - 1*up`).
    pub trail_start: [f32; 3],
    /// Terminal beam endpoint snapped toward `muzzle` via [`snap_vector_towards`].
    pub end: [f32; 3],
    /// Final collision trace that terminated the beam.
    pub final_trace: TraceResult,
    /// Normal entity numbers pierced/hit along the beam (up to [`MAX_RAIL_HITS`]).
    pub hit_entities: Vec<i32>,
    /// True when the final surface has `SURF_NOIMPACT` (suppress impact mark).
    pub no_impact: bool,
}

/// Traces a railgun beam up to [`RAILGUN_RANGE`] (8192 units), penetrating up
/// to [`MAX_RAIL_HITS`] (4) non-solid entities (`weapon_railgun_fire`).
pub fn railgun_trace_endpoints(
    host: &mut impl PmoveHost,
    muzzle: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    pass_entity: i32,
) -> RailgunTrace {
    let target_end = vector_ma(&muzzle, RAILGUN_RANGE, &forward);
    let mut start = muzzle;
    let mut pass = pass_entity;
    let mut hit_entities = Vec::new();
    let mut penetrations = 0_usize;
    let final_trace = loop {
        let (tr, entity_num) = host.trace(start, target_end, [0.0; 3], [0.0; 3], pass, MASK_SHOT);

        if tr.fraction >= 1.0 || entity_num >= ENTITYNUM_MAX_NORMAL {
            break tr;
        }

        if entity_num >= 0 {
            hit_entities.push(entity_num);
        }

        if tr.contents & CONTENTS_SOLID != 0 {
            break tr;
        }

        penetrations += 1;
        if penetrations >= MAX_RAIL_HITS {
            break tr;
        }

        start = tr.endpos;
        pass = entity_num;
    };

    let mut snapped_end = final_trace.endpos;
    snap_vector_towards(&mut snapped_end, muzzle);

    let trail_start = vector_ma(&muzzle, 4.0, &right);
    let trail_start = vector_ma(&trail_start, -1.0, &up);

    RailgunTrace {
        trail_start,
        end: snapped_end,
        no_impact: final_trace.surface_flags & SURF_NOIMPACT != 0,
        final_trace,
        hit_entities,
    }
}

/// Result of tracing a lightning gun beam (`Weapon_LightningFire`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightningTrace {
    /// Terminal beam endpoint (`tr.endpos`).
    pub end: [f32; 3],
    /// Underlying collision trace result.
    pub trace: TraceResult,
    /// Entity hit by the beam (`ENTITYNUM_NONE` when nothing is hit).
    pub entity_num: i32,
}

/// Traces a lightning gun beam up to [`LIGHTNING_RANGE`] (768 units) using
/// `MASK_SHOT` (`Weapon_LightningFire`).
pub fn lightning_trace_endpoint(
    host: &mut impl PmoveHost,
    muzzle: [f32; 3],
    forward: [f32; 3],
    pass_entity: i32,
) -> LightningTrace {
    let target_end = vector_ma(&muzzle, LIGHTNING_RANGE, &forward);
    let (trace, entity_num) = host.trace(
        muzzle,
        target_end,
        [0.0; 3],
        [0.0; 3],
        pass_entity,
        MASK_SHOT,
    );
    LightningTrace {
        end: trace.endpos,
        trace,
        entity_num,
    }
}

#[cfg(test)]
mod tests {
    use super::i32_to_f32;

    #[test]
    fn i32_to_f32_matches_ieee754_rounding_edges() {
        let cases = [
            (0_i32, 0.0_f32),
            (1, 1.0),
            (-1, -1.0),
            (26, 26.0),
            (-16, -16.0),
            (700, 700.0),
            (16_777_215, 16_777_215.0),
            (16_777_216, 16_777_216.0),
            (16_777_217, 16_777_216.0),
            (16_777_219, 16_777_220.0),
            (33_554_431, 33_554_432.0),
            (i32::MAX, 2_147_483_648.0),
            (i32::MIN, -2_147_483_648.0),
        ];
        for (input, expected) in cases {
            assert_eq!(
                i32_to_f32(input).to_bits(),
                expected.to_bits(),
                "i32_to_f32({input}) bit-exact match"
            );
        }
    }
}
