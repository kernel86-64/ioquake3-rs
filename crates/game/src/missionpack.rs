//! Quake III: Team Arena (`MISSIONPACK`) game modes, runes, holdables, and
//! weapons ported from `code/game/{bg_public.h,bg_misc.c,bg_pmove.c,g_active.c,g_combat.c,g_items.c,g_missile.c,g_team.c,g_weapon.c}`.
//!
//! Covers:
//! - Persistent team runes (`PW_SCOUT`, `PW_GUARD`, `PW_DOUBLER`, `PW_AMMOREGEN`).
//! - One-Flag CTF (`GT_1FCTF`) neutral white flag lifecycle and auto-return.
//! - Overload (`GT_OBELISK`) obelisk health, regeneration cooldown, destruction, and respawn.
//! - Harvester (`GT_HARVESTER`) skull generation, carrying cap, obelisk capture burst, and returns.
//! - Missionpack weapons (`WP_NAILGUN`, `WP_PROX_LAUNCHER`, `WP_CHAINGUN`) and
//!   holdables (`HI_KAMIKAZE`, `HI_PORTAL`, `HI_INVULNERABILITY`).

use std::collections::BTreeMap;
use std::f32::consts::TAU;

use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, dot_product, q_crandom, q_random, vector_length, vector_ma, vector_normalize,
    vector_scale, vector_subtract,
};

pub use crate::bg_public::{
    GT_1FCTF, GT_HARVESTER, GT_OBELISK, HI_INVULNERABILITY, HI_KAMIKAZE, HI_PORTAL, INVUL_RADIUS,
    PW_AMMOREGEN, PW_DOUBLER, PW_GUARD, PW_INVULNERABILITY, PW_SCOUT,
};
use crate::bg_public::{
    PW_NONE, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, WP_BFG, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use crate::g_combat::f64_to_i32_trunc;
use crate::g_team::{CTF_CAPTURE_BONUS, Team};
use crate::g_weapon::{BULLET_RANGE, calc_muzzle_point, i32_to_f32};

// ---------------------------------------------------------------------------
// Missionpack weapon, means-of-death, and timing constants
// ---------------------------------------------------------------------------

/// `WP_NAILGUN` weapon index from `#ifdef MISSIONPACK` in `bg_public.h`.
pub const WP_NAILGUN: usize = 11;
/// `WP_PROX_LAUNCHER` weapon index from `#ifdef MISSIONPACK` in `bg_public.h`.
pub const WP_PROX_LAUNCHER: usize = 12;
/// `WP_CHAINGUN` weapon index from `#ifdef MISSIONPACK` in `bg_public.h`.
pub const WP_CHAINGUN: usize = 13;
/// Total weapon slot count with Team Arena weapons enabled (`WP_NUM_WEAPONS` under `MISSIONPACK`).
pub const WP_MISSIONPACK_NUM_WEAPONS: usize = 14;

/// Means of death for the Nailgun (`MOD_NAIL`).
pub const MOD_NAIL: i32 = 24;
/// Means of death for the Chaingun (`MOD_CHAINGUN`).
pub const MOD_CHAINGUN: i32 = 25;
/// Means of death for the Proximity Mine Launcher (`MOD_PROXIMITY_MINE`).
pub const MOD_PROXIMITY_MINE: i32 = 26;
/// Means of death for the Kamikaze shockwave (`MOD_KAMIKAZE`).
pub const MOD_KAMIKAZE: i32 = 27;
/// Means of death when a proximity mine detonates on an invulnerable player (`MOD_JUICED`).
pub const MOD_JUICED: i32 = 28;

/// Scout rune movement speed multiplier (`1.5x` in `g_active.c`).
pub const SCOUT_SPEED_SCALE: f32 = 1.5;
/// Scout rune weapon fire-rate multiplier (`1.5x` in `bg_pmove.c`).
pub const SCOUT_FIRE_RATE_SCALE: f32 = 1.5;
/// Default maximum health granted by the Guard rune (`200` at standard 100 handicap).
pub const GUARD_MAX_HEALTH: i32 = 200;
/// Default maximum armor granted by the Guard rune (`200` at standard 100 handicap).
pub const GUARD_MAX_ARMOR: i32 = 200;
/// Guard passive health regen rate below half max health (`+15` HP/s in `g_active.c`).
pub const GUARD_REGEN_LOW_RATE: i32 = 15;
/// Guard passive health regen rate at or above half max health (`+5` HP/s in `g_active.c`).
pub const GUARD_REGEN_HIGH_RATE: i32 = 5;
/// Guard soft-cap multiplier applied to the `+15` regen burst (`1.1 * half_max` in `g_active.c`).
pub const GUARD_REGEN_SOFT_CAP_FACTOR: f64 = 1.1;
/// Guard passive health regeneration tick interval in milliseconds (`1000` ms).
pub const GUARD_REGEN_INTERVAL_MS: i32 = 1_000;
/// Doubler rune outgoing damage multiplier (`2.0x` in `g_weapon.c`).
pub const DOUBLER_DAMAGE_SCALE: f32 = 2.0;
/// Ammo Regen rune fire-rate multiplier (`1.33x`).
pub const AMMOREGEN_FIRE_RATE_SCALE: f32 = 1.33;

/// Default auto-return timeout for a dropped neutral flag in `GT_1FCTF` (`30_000` ms).
pub const ONE_FLAG_RETURN_TIME_MS: i32 = 30_000;

/// Authentic default Overload obelisk maximum health (`g_obeliskHealth = 2500`).
pub const OBELISK_DEFAULT_HEALTH: i32 = 2_500;
/// Authentic Overload obelisk regeneration rate (`g_obeliskRegenAmount = 15` HP/s).
pub const OBELISK_REGEN_RATE: i32 = 15;
/// Authentic Overload obelisk regeneration tick period (`g_obeliskRegenPeriod = 1` s).
pub const OBELISK_REGEN_PERIOD_MS: i32 = 1_000;
/// Cooldown after taking damage before an Overload obelisk resumes regenerating (`3000` ms).
pub const OBELISK_REGEN_COOLDOWN_MS: i32 = 3_000;
/// Authentic Overload obelisk respawn delay (`g_obeliskRespawnDelay = 10` s).
pub const OBELISK_RESPAWN_DELAY_MS: i32 = 10_000;
/// Shockwave blast radius emitted when an Overload obelisk is destroyed.
pub const OBELISK_SHOCKWAVE_RADIUS: f32 = 500.0;
/// Shockwave damage emitted when an Overload obelisk is destroyed.
pub const OBELISK_SHOCKWAVE_DAMAGE: i32 = 200;
/// Shockwave knockback velocity emitted when an Overload obelisk is destroyed.
pub const OBELISK_SHOCKWAVE_KNOCKBACK: f32 = 800.0;

/// Maximum enemy skulls a single player can carry in Harvester (`MAX_SKULLS = 10`).
pub const MAX_SKULLS: usize = 10;
/// Default lifetime of a spawned Harvester skull before expiring (`g_cubeTimeout = 30` s).
pub const HARVESTER_SKULL_TIMEOUT_MS: i32 = 30_000;
/// Vertical spawn offset above the neutral generator for Harvester skulls (`origin[2] += 44`).
pub const HARVESTER_SPAWN_Z_OFFSET: f32 = 44.0;

/// Number of nails fired per Nailgun shot (`NUM_NAILSHOTS = 15`).
pub const NUM_NAILSHOTS: usize = 15;
/// Nailgun spread cone scale (`NAILGUN_SPREAD = 500` in `g_missile.c`).
pub const NAILGUN_SPREAD: f32 = 500.0;
/// Direct damage per nail (`20` in `fire_nail`).
pub const NAILGUN_DAMAGE: i32 = 20;
/// Minimum launch speed of a nail in world units per second (`555.0` in `fire_nail`).
pub const NAILGUN_BASE_SPEED: f32 = 555.0;
/// Random extra speed range added to each nail (`1800.0` in `fire_nail`).
pub const NAILGUN_SPEED_VARIANCE: f32 = 1_800.0;
/// Nail projectile lifetime in milliseconds (`10_000` ms in `fire_nail`).
pub const NAILGUN_LIFETIME_MS: i32 = 10_000;
/// Nailgun base firing interval in milliseconds (`1000` ms in `bg_pmove.c`).
pub const NAILGUN_FIRE_INTERVAL_MS: i32 = 1_000;

/// Proximity mine arming delay after planting (`3000` ms).
pub const PROX_MINE_ARM_TIME_MS: i32 = 3_000;
/// Proximity mine enemy approach trigger radius (`100.0` world units).
pub const PROX_MINE_TRIGGER_RADIUS: f32 = 100.0;
/// Proximity mine splash damage (`100` in `fire_prox`).
pub const PROX_MINE_SPLASH_DAMAGE: i32 = 100;
/// Proximity mine splash radius (`150.0` world units in `fire_prox`).
pub const PROX_MINE_SPLASH_RADIUS: f32 = 150.0;
/// Proximity mine fuse delay after an enemy enters its trigger radius (`500` ms in `g_missile.c`).
pub const PROX_MINE_TRIGGER_FUSE_MS: i32 = 500;
/// Maximum lifetime of an armed proximity mine (`3` minutes = `180_000` ms).
pub const PROX_MINE_MAX_LIFETIME_MS: i32 = 180_000;
/// Proximity mine launcher base firing interval (`800` ms in `bg_pmove.c`).
pub const PROX_LAUNCHER_FIRE_INTERVAL_MS: i32 = 800;

/// Chaingun damage per hitscan bullet (`CHAINGUN_DAMAGE = 7`).
pub const CHAINGUN_DAMAGE: i32 = 7;
/// Chaingun spread scale (`CHAINGUN_SPREAD = 600`).
pub const CHAINGUN_SPREAD: f32 = 600.0;
/// Chaingun base firing interval (`30` ms in `bg_pmove.c`).
pub const CHAINGUN_FIRE_INTERVAL_MS: i32 = 30;

/// Kamikaze inner blast peak damage (`400` in `KamikazeDamage`).
pub const KAMIKAZE_INNER_DAMAGE: i32 = 400;
/// Kamikaze outer shockwave peak damage (`200`).
pub const KAMIKAZE_OUTER_DAMAGE: i32 = 200;
/// Kamikaze inner blast zone radius (`350.0` world units).
pub const KAMIKAZE_INNER_RADIUS: f32 = 350.0;
/// Kamikaze maximum shockwave radius (`700.0` world units).
pub const KAMIKAZE_MAX_RADIUS: f32 = 700.0;
/// Peak radial knockback velocity imparted by a Kamikaze shockwave (`1200.0` u/s).
pub const KAMIKAZE_BASE_KNOCKBACK: f32 = 1_200.0;
/// Minimum vertical velocity lift imparted to targets caught in a Kamikaze shockwave.
pub const KAMIKAZE_MIN_VERTICAL_KNOCKBACK: f32 = 100.0;
/// Self-destruction damage applied to the player who activates Kamikaze (`100_000` in `G_StartKamikaze`).
pub const KAMIKAZE_SELF_DAMAGE: i32 = 100_000;

/// Duration of the Invulnerability Sphere holdable in milliseconds (`10_000` ms in `g_active.c`).
pub const INVULN_DURATION_MS: i32 = 10_000;

// ---------------------------------------------------------------------------
// 1. Missionpack Runes (`TeamRune` and `apply_rune_modifiers`)
// ---------------------------------------------------------------------------

/// Persistent Team Arena rune powerup (`PW_SCOUT`..`PW_AMMOREGEN`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamRune {
    /// No active rune (`PW_NONE`).
    #[default]
    None,
    /// `PW_SCOUT`: `1.5x` movement speed and fire rate; disables armor pickup.
    Scout,
    /// `PW_GUARD`: `200` max health/armor with passive health regeneration up to `200`.
    Guard,
    /// `PW_DOUBLER`: `2.0x` outgoing weapon damage.
    Doubler,
    /// `PW_AMMOREGEN`: `1.33x` fire rate plus periodic ammo regeneration per weapon slot.
    AmmoRegen,
}

impl TeamRune {
    /// Returns the corresponding `PW_*` powerup index from `bg_public.h`.
    #[must_use]
    pub const fn powerup_tag(self) -> usize {
        match self {
            Self::None => PW_NONE,
            Self::Scout => PW_SCOUT,
            Self::Guard => PW_GUARD,
            Self::Doubler => PW_DOUBLER,
            Self::AmmoRegen => PW_AMMOREGEN,
        }
    }

    /// Decodes a `PW_*` powerup index into a [`TeamRune`], defaulting to [`TeamRune::None`].
    #[must_use]
    pub const fn from_powerup_tag(tag: usize) -> Self {
        match tag {
            PW_SCOUT => Self::Scout,
            PW_GUARD => Self::Guard,
            PW_DOUBLER => Self::Doubler,
            PW_AMMOREGEN => Self::AmmoRegen,
            _ => Self::None,
        }
    }
}

/// Whether armor items may be picked up while holding a given [`TeamRune`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ArmorPickupPolicy {
    /// Armor pickups are permitted up to `max_armor`.
    #[default]
    Allowed,
    /// Armor pickups are disabled (`PW_SCOUT` clears armor and rejects armor pickups).
    Disabled,
}

/// Passive health regeneration behavior granted by a [`TeamRune`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PassiveHealthRegen {
    /// No passive health regeneration.
    #[default]
    None,
    /// Guard passive regeneration: `+15` HP/s below half max health, `+5` HP/s up to `max_health`.
    Guard {
        /// Health restored per second below `half_max_health`.
        low_rate_per_sec: i32,
        /// Health restored per second between `half_max_health` and `max_health`.
        high_rate_per_sec: i32,
        /// Threshold (`max_health / 2`) switching from low-rate to high-rate regeneration.
        half_max_health: i32,
        /// Maximum health ceiling (`200` at standard 100 handicap).
        max_health: i32,
    },
}

/// Periodic ammo regeneration policy granted by a [`TeamRune`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AmmoRegenPolicy {
    /// No automatic ammo regeneration.
    #[default]
    Disabled,
    /// Periodic ammo regeneration across all standard and Team Arena weapon slots.
    Enabled,
}

/// Effective movement, combat, health/armor, and regeneration modifiers for a [`TeamRune`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuneModifiers {
    /// The rune from which these modifiers were derived.
    pub rune: TeamRune,
    /// Movement speed multiplier (`1.5` for `Scout`, `1.0` otherwise).
    pub speed_scale: f32,
    /// Fire-rate multiplier (`1.5` for `Scout`, `1.33` for `AmmoRegen`, `1.0` otherwise).
    pub fire_rate_scale: f32,
    /// Outgoing damage multiplier (`2.0` for `Doubler`, `1.0` otherwise).
    pub damage_scale: f32,
    /// Maximum health limit (`200` for `Guard`, `base_max_health` otherwise).
    pub max_health: i32,
    /// Maximum armor limit (`0` for `Scout`, `200` for `Guard`, `2 * base_max_health` otherwise).
    pub max_armor: i32,
    /// Armor pickup permission policy.
    pub armor_pickup: ArmorPickupPolicy,
    /// Passive health regeneration parameters.
    pub passive_health_regen: PassiveHealthRegen,
    /// Periodic ammo regeneration policy.
    pub ammo_regen: AmmoRegenPolicy,
}

impl RuneModifiers {
    /// Scales a player's base movement speed by `speed_scale`.
    #[must_use]
    pub fn scaled_speed(&self, base_speed: f32) -> f32 {
        base_speed * self.speed_scale
    }

    /// Scales a base weapon firing interval (ms) by dividing by `fire_rate_scale`.
    ///
    /// Positive intervals are clamped to at least `1` ms.
    #[must_use]
    pub fn scaled_fire_interval_ms(&self, base_interval_ms: i32) -> i32 {
        if base_interval_ms <= 0 {
            return 0;
        }
        let scaled = f64::from(base_interval_ms) / f64::from(self.fire_rate_scale);
        f64_to_i32_trunc(scaled).max(1)
    }

    /// Scales outgoing weapon damage by `damage_scale`.
    #[must_use]
    pub fn scaled_damage(&self, base_damage: i32) -> i32 {
        let scaled = f64::from(base_damage) * f64::from(self.damage_scale);
        f64_to_i32_trunc(scaled)
    }

    /// Returns whether a player with `current_armor` may pick up an armor item.
    #[must_use]
    pub const fn can_pickup_armor(&self, current_armor: i32) -> bool {
        matches!(self.armor_pickup, ArmorPickupPolicy::Allowed) && current_armor < self.max_armor
    }
}

/// Computes the [`RuneModifiers`] for `rune` given a player's `base_max_health`
/// (typically `100`, matching default handicap in `Pickup_PersistantPowerup`).
#[must_use]
pub fn apply_rune_modifiers(rune: TeamRune, base_max_health: i32) -> RuneModifiers {
    let clamped_base = if base_max_health > 0 {
        base_max_health
    } else {
        100
    };
    let double_base = clamped_base.saturating_mul(2);

    match rune {
        TeamRune::None => RuneModifiers {
            rune,
            speed_scale: 1.0,
            fire_rate_scale: 1.0,
            damage_scale: 1.0,
            max_health: clamped_base,
            max_armor: double_base,
            armor_pickup: ArmorPickupPolicy::Allowed,
            passive_health_regen: PassiveHealthRegen::None,
            ammo_regen: AmmoRegenPolicy::Disabled,
        },
        TeamRune::Scout => RuneModifiers {
            rune,
            speed_scale: SCOUT_SPEED_SCALE,
            fire_rate_scale: SCOUT_FIRE_RATE_SCALE,
            damage_scale: 1.0,
            max_health: clamped_base,
            max_armor: 0,
            armor_pickup: ArmorPickupPolicy::Disabled,
            passive_health_regen: PassiveHealthRegen::None,
            ammo_regen: AmmoRegenPolicy::Disabled,
        },
        TeamRune::Guard => {
            let guard_max = double_base.max(GUARD_MAX_HEALTH);
            RuneModifiers {
                rune,
                speed_scale: 1.0,
                fire_rate_scale: 1.0,
                damage_scale: 1.0,
                max_health: guard_max,
                max_armor: guard_max,
                armor_pickup: ArmorPickupPolicy::Allowed,
                passive_health_regen: PassiveHealthRegen::Guard {
                    low_rate_per_sec: GUARD_REGEN_LOW_RATE,
                    high_rate_per_sec: GUARD_REGEN_HIGH_RATE,
                    half_max_health: guard_max / 2,
                    max_health: guard_max,
                },
                ammo_regen: AmmoRegenPolicy::Disabled,
            }
        }
        TeamRune::Doubler => RuneModifiers {
            rune,
            speed_scale: 1.0,
            fire_rate_scale: 1.0,
            damage_scale: DOUBLER_DAMAGE_SCALE,
            max_health: clamped_base,
            max_armor: double_base,
            armor_pickup: ArmorPickupPolicy::Allowed,
            passive_health_regen: PassiveHealthRegen::None,
            ammo_regen: AmmoRegenPolicy::Disabled,
        },
        TeamRune::AmmoRegen => RuneModifiers {
            rune,
            speed_scale: 1.0,
            fire_rate_scale: AMMOREGEN_FIRE_RATE_SCALE,
            damage_scale: 1.0,
            max_health: clamped_base,
            max_armor: double_base,
            armor_pickup: ArmorPickupPolicy::Allowed,
            passive_health_regen: PassiveHealthRegen::None,
            ammo_regen: AmmoRegenPolicy::Enabled,
        },
    }
}

/// Applies immediate rune pickup effects onto a [`PlayerState`] (matching
/// `Pickup_PersistantPowerup` in `code/game/g_items.c`) and returns the active
/// [`RuneModifiers`].
pub fn apply_rune_pickup(
    ps: &mut PlayerState,
    rune: TeamRune,
    base_max_health: i32,
) -> RuneModifiers {
    let mods = apply_rune_modifiers(rune, base_max_health);
    ps.stats[STAT_MAX_HEALTH] = mods.max_health;

    match rune {
        TeamRune::Guard => {
            ps.stats[STAT_HEALTH] = mods.max_health;
            ps.stats[STAT_ARMOR] = mods.max_armor;
        }
        TeamRune::Scout => {
            ps.stats[STAT_ARMOR] = 0;
        }
        TeamRune::None | TeamRune::Doubler | TeamRune::AmmoRegen => {}
    }

    mods
}

/// Advances passive Guard health regeneration by `delta_ms` milliseconds
/// (`ClientTimerActions` in `code/game/g_active.c`), returning total health gained.
///
/// Dead players (`*health <= 0`) do not regenerate.
pub fn step_guard_health_regen(
    health: &mut i32,
    residual_ms: &mut i32,
    delta_ms: i32,
    max_health: i32,
) -> i32 {
    if delta_ms <= 0 || *health <= 0 || max_health <= 0 {
        return 0;
    }

    let half_max = max_health / 2;
    let soft_cap = f64_to_i32_trunc(f64::from(half_max) * GUARD_REGEN_SOFT_CAP_FACTOR);
    let mut gained = 0;
    *residual_ms = residual_ms.saturating_add(delta_ms);

    while *residual_ms >= GUARD_REGEN_INTERVAL_MS {
        *residual_ms -= GUARD_REGEN_INTERVAL_MS;
        if *health < half_max {
            let next = (*health + GUARD_REGEN_LOW_RATE).min(soft_cap);
            gained += next - *health;
            *health = next;
        } else if *health < max_health {
            let next = (*health + GUARD_REGEN_HIGH_RATE).min(max_health);
            gained += next - *health;
            *health = next;
        }
    }

    gained
}

/// Per-weapon ammo regeneration specification for `PW_AMMOREGEN` (`g_active.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmmoRegenSpec {
    /// Weapon index (`WP_*`).
    pub weapon: usize,
    /// Maximum ammo cap that `PW_AMMOREGEN` regenerates up to.
    pub max_ammo: i32,
    /// Ammo added per regeneration interval.
    pub increment: i32,
    /// Regeneration interval in milliseconds.
    pub interval_ms: i32,
}

/// Authentic Team Arena `PW_AMMOREGEN` table from `ClientTimerActions` in `code/game/g_active.c`.
pub const AMMO_REGEN_TABLE: [AmmoRegenSpec; 11] = [
    AmmoRegenSpec {
        weapon: WP_MACHINEGUN,
        max_ammo: 50,
        increment: 4,
        interval_ms: 1_000,
    },
    AmmoRegenSpec {
        weapon: WP_SHOTGUN,
        max_ammo: 10,
        increment: 1,
        interval_ms: 1_500,
    },
    AmmoRegenSpec {
        weapon: WP_GRENADE_LAUNCHER,
        max_ammo: 10,
        increment: 1,
        interval_ms: 2_000,
    },
    AmmoRegenSpec {
        weapon: WP_ROCKET_LAUNCHER,
        max_ammo: 10,
        increment: 1,
        interval_ms: 1_750,
    },
    AmmoRegenSpec {
        weapon: WP_LIGHTNING,
        max_ammo: 50,
        increment: 5,
        interval_ms: 1_500,
    },
    AmmoRegenSpec {
        weapon: WP_RAILGUN,
        max_ammo: 10,
        increment: 1,
        interval_ms: 1_750,
    },
    AmmoRegenSpec {
        weapon: WP_PLASMAGUN,
        max_ammo: 50,
        increment: 5,
        interval_ms: 1_500,
    },
    AmmoRegenSpec {
        weapon: WP_BFG,
        max_ammo: 10,
        increment: 1,
        interval_ms: 4_000,
    },
    AmmoRegenSpec {
        weapon: WP_NAILGUN,
        max_ammo: 10,
        increment: 1,
        interval_ms: 1_250,
    },
    AmmoRegenSpec {
        weapon: WP_PROX_LAUNCHER,
        max_ammo: 5,
        increment: 1,
        interval_ms: 2_000,
    },
    AmmoRegenSpec {
        weapon: WP_CHAINGUN,
        max_ammo: 100,
        increment: 5,
        interval_ms: 1_000,
    },
];

/// Per-weapon accumulator timers for `PW_AMMOREGEN` (`client->ammoTimes[]` in `g_active.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AmmoRegenTimers {
    /// Accumulated milliseconds per weapon slot.
    pub ammo_times_ms: [i32; WP_MISSIONPACK_NUM_WEAPONS],
}

impl AmmoRegenTimers {
    /// Creates zeroed ammo regeneration timers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ammo_times_ms: [0; WP_MISSIONPACK_NUM_WEAPONS],
        }
    }

    /// Resets all per-weapon timers (called when picking up `PW_AMMOREGEN`).
    pub fn reset(&mut self) {
        self.ammo_times_ms = [0; WP_MISSIONPACK_NUM_WEAPONS];
    }

    /// Advances all weapon ammo regeneration timers by `delta_ms` and adds ammo
    /// to each weapon slot below its cap, returning the number of weapon slots
    /// that gained ammo.
    pub fn step(&mut self, ammo: &mut [i32; WP_MISSIONPACK_NUM_WEAPONS], delta_ms: i32) -> usize {
        if delta_ms <= 0 {
            return 0;
        }

        let mut slots_updated = 0;
        for spec in AMMO_REGEN_TABLE {
            let slot = spec.weapon;
            self.ammo_times_ms[slot] = self.ammo_times_ms[slot].saturating_add(delta_ms);

            if ammo[slot] >= spec.max_ammo {
                self.ammo_times_ms[slot] = 0;
                continue;
            }

            if self.ammo_times_ms[slot] >= spec.interval_ms {
                let mut ticks = 0;
                while self.ammo_times_ms[slot] >= spec.interval_ms {
                    self.ammo_times_ms[slot] -= spec.interval_ms;
                    ticks += 1;
                }
                let added = spec.increment.saturating_mul(ticks);
                let next = ammo[slot].saturating_add(added).min(spec.max_ammo);
                if next > ammo[slot] {
                    ammo[slot] = next;
                    slots_updated += 1;
                }
            }
        }

        slots_updated
    }
}

// ---------------------------------------------------------------------------
// 2. One-Flag CTF (`GT_1FCTF`)
// ---------------------------------------------------------------------------

/// Origin from which a One-Flag CTF white flag pickup occurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagPickupSource {
    /// Flag was taken from the neutral center stand.
    Center,
    /// Flag was recovered from a dropped field position.
    Dropped,
}

/// Lifecycle state of the single neutral white flag in `GT_1FCTF`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OneFlagState {
    /// White flag is resting at the neutral center stand.
    #[default]
    AtCenter,
    /// White flag is carried by a player.
    Carried {
        /// Entity / client ID of the carrier.
        carrier_id: i32,
        /// Team of the carrier (`Team::Red` or `Team::Blue`).
        team: Team,
    },
    /// White flag was dropped in the field and is counting toward auto-return.
    Dropped {
        /// World-space drop position.
        origin: [f32; 3],
        /// Server timestamp (ms) when the flag was dropped.
        drop_time_ms: i32,
    },
}

/// Outcome emitted by [`OneFlagMatch`] actions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OneFlagEvent {
    /// Action had no effect (invalid team, flag unavailable, or wrong base).
    Ignored,
    /// A player picked up the neutral white flag.
    PickedUp {
        /// Entity / client ID of the new carrier.
        carrier_id: i32,
        /// Team of the new carrier.
        team: Team,
        /// Whether the flag was picked up from center or recovered from a drop.
        source: FlagPickupSource,
    },
    /// The carrier dropped the white flag in the field.
    Dropped {
        /// Entity / client ID of the former carrier.
        carrier_id: i32,
        /// Team of the former carrier.
        team: Team,
        /// World-space drop position.
        origin: [f32; 3],
        /// Timestamp (ms) when dropped.
        drop_time_ms: i32,
    },
    /// The carrier scored by bringing the white flag into the enemy base.
    Captured {
        /// Entity / client ID of the scoring carrier.
        carrier_id: i32,
        /// Team that earned the capture point.
        scoring_team: Team,
        /// Updated team capture score.
        new_team_score: i32,
        /// Individual capture bonus (`CTF_CAPTURE_BONUS`).
        player_bonus: i32,
    },
    /// The dropped white flag expired after [`ONE_FLAG_RETURN_TIME_MS`] and returned to center.
    AutoReturned {
        /// World-space drop position the flag returned from.
        from_origin: [f32; 3],
    },
}

/// Match state controller for One-Flag CTF (`GT_1FCTF`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneFlagMatch {
    /// Current state of the neutral white flag.
    pub state: OneFlagState,
    /// Neutral center flag stand origin.
    pub center_origin: [f32; 3],
    /// Red base flag/capture stand origin.
    pub red_base_origin: [f32; 3],
    /// Blue base flag/capture stand origin.
    pub blue_base_origin: [f32; 3],
    /// Red team capture score.
    pub red_score: i32,
    /// Blue team capture score.
    pub blue_score: i32,
    /// Milliseconds before a dropped white flag automatically returns (`30_000` ms default).
    pub return_timeout_ms: i32,
}

impl OneFlagMatch {
    /// Initializes a new One-Flag CTF match with the neutral flag at center.
    #[must_use]
    pub const fn new(
        center_origin: [f32; 3],
        red_base_origin: [f32; 3],
        blue_base_origin: [f32; 3],
    ) -> Self {
        Self {
            state: OneFlagState::AtCenter,
            center_origin,
            red_base_origin,
            blue_base_origin,
            red_score: 0,
            blue_score: 0,
            return_timeout_ms: ONE_FLAG_RETURN_TIME_MS,
        }
    }

    /// Returns the capture score for `team`.
    #[must_use]
    pub const fn team_score(&self, team: Team) -> i32 {
        match team {
            Team::Red => self.red_score,
            Team::Blue => self.blue_score,
            Team::Free | Team::Spectator => 0,
        }
    }

    /// Handles a player touching the neutral white flag (at center or dropped).
    pub fn touch_white_flag(&mut self, player_id: i32, team: Team) -> OneFlagEvent {
        if !matches!(team, Team::Red | Team::Blue) {
            return OneFlagEvent::Ignored;
        }

        let source = match self.state {
            OneFlagState::AtCenter => FlagPickupSource::Center,
            OneFlagState::Dropped { .. } => FlagPickupSource::Dropped,
            OneFlagState::Carried { .. } => return OneFlagEvent::Ignored,
        };

        self.state = OneFlagState::Carried {
            carrier_id: player_id,
            team,
        };

        OneFlagEvent::PickedUp {
            carrier_id: player_id,
            team,
            source,
        }
    }

    /// Handles a player touching a team base in `GT_1FCTF`.
    ///
    /// Scores a capture when `player_id` is carrying the white flag and touches
    /// the opposing team's base (`base_team == player_team.other_team()`).
    pub fn touch_enemy_base(
        &mut self,
        player_id: i32,
        player_team: Team,
        base_team: Team,
    ) -> OneFlagEvent {
        if !matches!(player_team, Team::Red | Team::Blue) {
            return OneFlagEvent::Ignored;
        }
        if base_team != player_team.other_team() {
            return OneFlagEvent::Ignored;
        }

        match self.state {
            OneFlagState::Carried { carrier_id, team }
                if carrier_id == player_id && team == player_team =>
            {
                let new_team_score = match player_team {
                    Team::Red => {
                        self.red_score += 1;
                        self.red_score
                    }
                    Team::Blue => {
                        self.blue_score += 1;
                        self.blue_score
                    }
                    Team::Free | Team::Spectator => return OneFlagEvent::Ignored,
                };
                self.state = OneFlagState::AtCenter;
                OneFlagEvent::Captured {
                    carrier_id: player_id,
                    scoring_team: player_team,
                    new_team_score,
                    player_bonus: CTF_CAPTURE_BONUS,
                }
            }
            _ => OneFlagEvent::Ignored,
        }
    }

    /// Drops the white flag at `drop_origin` if `player_id` is currently carrying it.
    pub fn drop_flag(
        &mut self,
        player_id: i32,
        drop_origin: [f32; 3],
        now_ms: i32,
    ) -> OneFlagEvent {
        match self.state {
            OneFlagState::Carried { carrier_id, team } if carrier_id == player_id => {
                self.state = OneFlagState::Dropped {
                    origin: drop_origin,
                    drop_time_ms: now_ms,
                };
                OneFlagEvent::Dropped {
                    carrier_id,
                    team,
                    origin: drop_origin,
                    drop_time_ms: now_ms,
                }
            }
            _ => OneFlagEvent::Ignored,
        }
    }

    /// Checks whether a dropped white flag has exceeded `return_timeout_ms` (`30` s)
    /// and returns it to the center stand.
    pub fn tick_auto_return(&mut self, now_ms: i32) -> OneFlagEvent {
        match self.state {
            OneFlagState::Dropped {
                origin,
                drop_time_ms,
            } if now_ms.saturating_sub(drop_time_ms) >= self.return_timeout_ms => {
                self.state = OneFlagState::AtCenter;
                OneFlagEvent::AutoReturned {
                    from_origin: origin,
                }
            }
            _ => OneFlagEvent::Ignored,
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Overload (`GT_OBELISK`)
// ---------------------------------------------------------------------------

/// Radial shockwave emitted when an Overload obelisk explodes (`EV_OBELISKEXPLODE`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObeliskShockwave {
    /// Center origin of the destroyed obelisk.
    pub origin: [f32; 3],
    /// Blast radius in world units.
    pub radius: f32,
    /// Peak shockwave damage.
    pub damage: i32,
    /// Radial knockback velocity magnitude.
    pub knockback: f32,
}

/// Team base obelisk in Overload (`GT_OBELISK`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obelisk {
    /// Team owning and defending this obelisk (`Team::Red` or `Team::Blue`).
    pub team: Team,
    /// World-space position of the obelisk.
    pub origin: [f32; 3],
    /// Current hit points (`0..=max_health`).
    pub health: i32,
    /// Maximum hit points (`2500` default).
    pub max_health: i32,
    /// Regeneration rate in hit points per second (`15` HP/s default).
    pub regen_rate: i32,
    /// Server timestamp (ms) when the obelisk last took damage, if ever.
    pub last_damaged_ms: Option<i32>,
    /// Whether the obelisk is currently destroyed and awaiting respawn.
    pub destroyed: bool,
    /// Server timestamp (ms) when the obelisk was destroyed.
    destroyed_at_ms: Option<i32>,
    /// Server timestamp (ms) of the last regeneration tick.
    last_regen_ms: Option<i32>,
}

impl Obelisk {
    /// Creates an intact obelisk with authentic `2500` HP and `15` HP/s regeneration.
    #[must_use]
    pub const fn new(team: Team, origin: [f32; 3]) -> Self {
        Self {
            team,
            origin,
            health: OBELISK_DEFAULT_HEALTH,
            max_health: OBELISK_DEFAULT_HEALTH,
            regen_rate: OBELISK_REGEN_RATE,
            last_damaged_ms: None,
            destroyed: false,
            destroyed_at_ms: None,
            last_regen_ms: None,
        }
    }

    /// Encodes current health into the `0..=255` `modelindex2` byte used by Q3A `ObeliskPain`/`ObeliskRegen`.
    #[must_use]
    pub fn health_byte(&self) -> u8 {
        if self.max_health <= 0 || self.health <= 0 {
            return 0;
        }
        let scaled = self.health.saturating_mul(0xff) / self.max_health;
        u8::try_from(scaled.clamp(0, 0xff)).unwrap_or(0xff)
    }
}

/// Outcome of calling [`OverloadMatch::damage_obelisk`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverloadDamageOutcome {
    /// Attack was ignored (friendly fire, invalid team, or non-positive damage).
    Ignored,
    /// Target obelisk is already destroyed and waiting to respawn.
    AlreadyDestroyed,
    /// Target obelisk took damage and survived.
    Damaged {
        /// Team whose obelisk was damaged.
        target_team: Team,
        /// Remaining obelisk health after damage.
        remaining_health: i32,
        /// Encoded health byte (`0..=255`).
        health_ratio_byte: u8,
        /// Attacker pain score bonus (`(damage / 10).max(1)` in `ObeliskPain`).
        attacker_score_bonus: i32,
    },
    /// Target obelisk dropped to 0 HP, scoring a capture for the attacking team.
    Destroyed {
        /// Team whose obelisk was destroyed.
        target_team: Team,
        /// Attacking team awarded the capture point.
        scoring_team: Team,
        /// Entity / client ID of the attacker who dealt the killing blow.
        attacker_id: i32,
        /// Updated team score for `scoring_team`.
        new_team_score: i32,
        /// Capture bonus awarded to the attacker (`CTF_CAPTURE_BONUS`).
        capture_bonus: i32,
        /// Destruction shockwave emitted from the obelisk.
        shockwave: ObeliskShockwave,
    },
}

/// Periodic tick event emitted by [`OverloadMatch::tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverloadTickEvent {
    /// Obelisk regenerated health after its post-damage cooldown elapsed.
    Regenerated {
        /// Team owning the obelisk.
        team: Team,
        /// Amount of health regenerated on this tick.
        healed: i32,
        /// Resulting obelisk health.
        new_health: i32,
    },
    /// Destroyed obelisk respawned at full health after `respawn_delay_ms`.
    Respawned {
        /// Team owning the respawned obelisk.
        team: Team,
        /// Restored full health.
        health: i32,
    },
}

/// Match state controller for Overload (`GT_OBELISK`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverloadMatch {
    /// Red team obelisk.
    pub red_obelisk: Obelisk,
    /// Blue team obelisk.
    pub blue_obelisk: Obelisk,
    /// Red team capture score (number of Blue obelisk destructions).
    pub red_score: i32,
    /// Blue team capture score (number of Red obelisk destructions).
    pub blue_score: i32,
    /// Milliseconds after damage before obelisk regeneration resumes (`3000` ms default).
    pub regen_cooldown_ms: i32,
    /// Milliseconds between regeneration ticks (`1000` ms default).
    pub regen_period_ms: i32,
    /// Milliseconds before a destroyed obelisk respawns (`10_000` ms default).
    pub respawn_delay_ms: i32,
}

impl OverloadMatch {
    /// Initializes a new Overload match with Red and Blue obelisks at full health.
    #[must_use]
    pub const fn new(red_origin: [f32; 3], blue_origin: [f32; 3]) -> Self {
        Self {
            red_obelisk: Obelisk::new(Team::Red, red_origin),
            blue_obelisk: Obelisk::new(Team::Blue, blue_origin),
            red_score: 0,
            blue_score: 0,
            regen_cooldown_ms: OBELISK_REGEN_COOLDOWN_MS,
            regen_period_ms: OBELISK_REGEN_PERIOD_MS,
            respawn_delay_ms: OBELISK_RESPAWN_DELAY_MS,
        }
    }

    /// Returns a reference to the obelisk belonging to `team`, if `Red` or `Blue`.
    #[must_use]
    pub const fn obelisk(&self, team: Team) -> Option<&Obelisk> {
        match team {
            Team::Red => Some(&self.red_obelisk),
            Team::Blue => Some(&self.blue_obelisk),
            Team::Free | Team::Spectator => None,
        }
    }

    /// Returns the capture score for `team`.
    #[must_use]
    pub const fn team_score(&self, team: Team) -> i32 {
        match team {
            Team::Red => self.red_score,
            Team::Blue => self.blue_score,
            Team::Free | Team::Spectator => 0,
        }
    }

    /// Applies attack damage to `target_team`'s obelisk (`CheckObeliskAttack` / `ObeliskPain` / `ObeliskDie`).
    pub fn damage_obelisk(
        &mut self,
        target_team: Team,
        attacker_id: i32,
        attacker_team: Team,
        damage: i32,
        now_ms: i32,
    ) -> OverloadDamageOutcome {
        if damage <= 0 || !matches!(target_team, Team::Red | Team::Blue) {
            return OverloadDamageOutcome::Ignored;
        }
        // Friendly fire cannot hurt a team's own obelisk (`CheckObeliskAttack`).
        if attacker_team == target_team {
            return OverloadDamageOutcome::Ignored;
        }

        let obelisk = match target_team {
            Team::Red => &mut self.red_obelisk,
            Team::Blue => &mut self.blue_obelisk,
            Team::Free | Team::Spectator => return OverloadDamageOutcome::Ignored,
        };

        if obelisk.destroyed {
            return OverloadDamageOutcome::AlreadyDestroyed;
        }

        obelisk.health = (obelisk.health - damage).max(0);
        obelisk.last_damaged_ms = Some(now_ms);
        obelisk.last_regen_ms = None;

        if obelisk.health == 0 {
            obelisk.destroyed = true;
            obelisk.destroyed_at_ms = Some(now_ms);
            let origin = obelisk.origin;
            let scoring_team = target_team.other_team();
            let new_team_score = match scoring_team {
                Team::Red => {
                    self.red_score += 1;
                    self.red_score
                }
                Team::Blue => {
                    self.blue_score += 1;
                    self.blue_score
                }
                Team::Free | Team::Spectator => 0,
            };

            OverloadDamageOutcome::Destroyed {
                target_team,
                scoring_team,
                attacker_id,
                new_team_score,
                capture_bonus: CTF_CAPTURE_BONUS,
                shockwave: ObeliskShockwave {
                    origin,
                    radius: OBELISK_SHOCKWAVE_RADIUS,
                    damage: OBELISK_SHOCKWAVE_DAMAGE,
                    knockback: OBELISK_SHOCKWAVE_KNOCKBACK,
                },
            }
        } else {
            OverloadDamageOutcome::Damaged {
                target_team,
                remaining_health: obelisk.health,
                health_ratio_byte: obelisk.health_byte(),
                attacker_score_bonus: (damage / 10).max(1),
            }
        }
    }

    /// Advances obelisk regeneration and respawn timers to `now_ms`.
    pub fn tick(&mut self, now_ms: i32) -> Vec<OverloadTickEvent> {
        let mut events = Vec::new();
        let cooldown = self.regen_cooldown_ms;
        let period = self.regen_period_ms.max(1);
        let respawn_delay = self.respawn_delay_ms;

        for obelisk in [&mut self.red_obelisk, &mut self.blue_obelisk] {
            if let Some(event) =
                tick_single_obelisk(obelisk, now_ms, cooldown, period, respawn_delay)
            {
                events.push(event);
            }
        }

        events
    }
}

fn tick_single_obelisk(
    obelisk: &mut Obelisk,
    now_ms: i32,
    regen_cooldown_ms: i32,
    regen_period_ms: i32,
    respawn_delay_ms: i32,
) -> Option<OverloadTickEvent> {
    if obelisk.destroyed {
        let destroyed_at = obelisk.destroyed_at_ms?;
        if now_ms.saturating_sub(destroyed_at) >= respawn_delay_ms {
            obelisk.destroyed = false;
            obelisk.health = obelisk.max_health;
            obelisk.destroyed_at_ms = None;
            obelisk.last_damaged_ms = None;
            obelisk.last_regen_ms = Some(now_ms);
            return Some(OverloadTickEvent::Respawned {
                team: obelisk.team,
                health: obelisk.health,
            });
        }
        return None;
    }

    if obelisk.health >= obelisk.max_health {
        return None;
    }

    let cooldown_end = obelisk
        .last_damaged_ms
        .map_or(now_ms, |dmg_ms| dmg_ms.saturating_add(regen_cooldown_ms));
    if now_ms < cooldown_end {
        return None;
    }

    let baseline = obelisk
        .last_regen_ms
        .unwrap_or_else(|| cooldown_end.saturating_sub(regen_period_ms));
    let elapsed = now_ms.saturating_sub(baseline);
    if elapsed < regen_period_ms {
        return None;
    }

    let ticks = elapsed / regen_period_ms;
    let heal_amount = obelisk.regen_rate.saturating_mul(ticks);
    let next_health = obelisk
        .health
        .saturating_add(heal_amount)
        .min(obelisk.max_health);
    let healed = next_health - obelisk.health;
    obelisk.health = next_health;
    obelisk.last_regen_ms = Some(baseline.saturating_add(ticks.saturating_mul(regen_period_ms)));

    if healed > 0 {
        Some(OverloadTickEvent::Regenerated {
            team: obelisk.team,
            healed,
            new_health: obelisk.health,
        })
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 4. Harvester (`GT_HARVESTER`)
// ---------------------------------------------------------------------------

/// A skull token spawned at the neutral center generator in Harvester (`GT_HARVESTER`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkullToken {
    /// Unique identifier for this skull token.
    pub id: u64,
    /// Team whose player died to generate this skull (`Team::Red` or `Team::Blue`).
    ///
    /// Players on the opposing team collect this skull; players on `team` clear/return it.
    pub team: Team,
    /// World-space spawn position (neutral center generator).
    pub origin: [f32; 3],
    /// Server timestamp (ms) when the skull was spawned.
    pub spawn_time_ms: i32,
}

/// Outcome of a Harvester death event (`TossClientCubes`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HarvesterKillOutcome {
    /// Newly spawned skull token at the center generator, if victim was on Red or Blue.
    pub spawned_skull: Option<SkullToken>,
    /// Number of enemy skulls the slain player was carrying that were destroyed on death.
    pub destroyed_carried_skulls: usize,
}

/// Outcome emitted by touching a skull or obelisk in [`HarvesterMatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HarvesterEvent {
    /// Touch had no effect (unknown skull, wrong obelisk, or carrying zero skulls).
    Ignored,
    /// Player collected an enemy skull.
    SkullCollected {
        /// Identifier of the collected skull.
        skull_id: u64,
        /// Entity / client ID of the collecting player.
        player_id: i32,
        /// Player's new total carried skulls (`1..=MAX_SKULLS`).
        carried_total: usize,
    },
    /// Player already holds [`MAX_SKULLS`] (`10`) skulls and cannot pick up another.
    CarryLimitReached {
        /// Entity / client ID of the player.
        player_id: i32,
        /// Current carried count (`MAX_SKULLS`).
        carried_total: usize,
    },
    /// Player touched a friendly skull, clearing/returning it from the arena.
    FriendlySkullReturned {
        /// Identifier of the removed friendly skull.
        skull_id: u64,
        /// Entity / client ID of the player who cleared it.
        player_id: i32,
        /// Team of the cleared skull.
        team: Team,
    },
    /// Player delivered `skulls_scored` enemy skulls into the enemy obelisk.
    SkullsCaptured {
        /// Entity / client ID of the scoring player.
        player_id: i32,
        /// Team that scored the points.
        scoring_team: Team,
        /// Number of skulls cashed in (`N`).
        skulls_scored: usize,
        /// Updated team score (`+N`).
        new_team_score: i32,
        /// Individual score bonus (`CTF_CAPTURE_BONUS * N`).
        player_bonus: i32,
    },
}

/// Match state controller for Harvester (`GT_HARVESTER`).
#[derive(Clone, Debug, PartialEq)]
pub struct HarvesterMatch {
    /// Neutral center generator origin where skulls spawn.
    pub generator_origin: [f32; 3],
    /// Red team score.
    pub red_score: i32,
    /// Blue team score.
    pub blue_score: i32,
    /// Maximum duration (ms) a skull remains on the ground before expiring.
    pub skull_timeout_ms: i32,
    next_skull_id: u64,
    skulls: Vec<SkullToken>,
    carried: BTreeMap<i32, usize>,
}

impl HarvesterMatch {
    /// Initializes a new Harvester match centered on `generator_origin`.
    #[must_use]
    pub const fn new(generator_origin: [f32; 3]) -> Self {
        Self {
            generator_origin,
            red_score: 0,
            blue_score: 0,
            skull_timeout_ms: HARVESTER_SKULL_TIMEOUT_MS,
            next_skull_id: 1,
            skulls: Vec::new(),
            carried: BTreeMap::new(),
        }
    }

    /// Returns the team score for `team`.
    #[must_use]
    pub const fn team_score(&self, team: Team) -> i32 {
        match team {
            Team::Red => self.red_score,
            Team::Blue => self.blue_score,
            Team::Free | Team::Spectator => 0,
        }
    }

    /// Returns the slice of currently active skulls in the arena.
    #[must_use]
    pub fn active_skulls(&self) -> &[SkullToken] {
        &self.skulls
    }

    /// Returns the number of enemy skulls currently carried by `player_id`.
    #[must_use]
    pub fn carried_skulls(&self, player_id: i32) -> usize {
        self.carried.get(&player_id).copied().unwrap_or(0)
    }

    /// Handles a player death in Harvester (`TossClientCubes`):
    /// - Destroys any skulls the slain player was carrying.
    /// - Spawns a new skull of `victim_team` at the center generator (an enemy
    ///   skull for the opposing team to collect).
    pub fn on_player_killed(
        &mut self,
        victim_id: i32,
        victim_team: Team,
        now_ms: i32,
    ) -> HarvesterKillOutcome {
        let destroyed_carried_skulls = self.carried.remove(&victim_id).unwrap_or(0);

        if !matches!(victim_team, Team::Red | Team::Blue) {
            return HarvesterKillOutcome {
                spawned_skull: None,
                destroyed_carried_skulls,
            };
        }

        let mut spawn_origin = self.generator_origin;
        spawn_origin[2] += HARVESTER_SPAWN_Z_OFFSET;

        let skull = SkullToken {
            id: self.next_skull_id,
            team: victim_team,
            origin: spawn_origin,
            spawn_time_ms: now_ms,
        };
        self.next_skull_id = self.next_skull_id.saturating_add(1);
        self.skulls.push(skull);

        HarvesterKillOutcome {
            spawned_skull: Some(skull),
            destroyed_carried_skulls,
        }
    }

    /// Handles a player touching a skull token (`Pickup_Team` under `GT_HARVESTER`).
    ///
    /// - Enemy skull (`skull.team != player_team`): collects up to [`MAX_SKULLS`] (`10`).
    /// - Friendly skull (`skull.team == player_team`): clears/returns the skull from the arena.
    pub fn touch_skull(
        &mut self,
        player_id: i32,
        player_team: Team,
        skull_id: u64,
    ) -> HarvesterEvent {
        if !matches!(player_team, Team::Red | Team::Blue) {
            return HarvesterEvent::Ignored;
        }

        let Some(index) = self.skulls.iter().position(|s| s.id == skull_id) else {
            return HarvesterEvent::Ignored;
        };
        let skull = self.skulls[index];

        if skull.team == player_team {
            self.skulls.swap_remove(index);
            return HarvesterEvent::FriendlySkullReturned {
                skull_id: skull.id,
                player_id,
                team: player_team,
            };
        }

        let current = self.carried_skulls(player_id);
        if current >= MAX_SKULLS {
            return HarvesterEvent::CarryLimitReached {
                player_id,
                carried_total: current,
            };
        }

        self.skulls.swap_remove(index);
        let carried_total = current + 1;
        self.carried.insert(player_id, carried_total);

        HarvesterEvent::SkullCollected {
            skull_id: skull.id,
            player_id,
            carried_total,
        }
    }

    /// Handles a player touching an obelisk in Harvester (`ObeliskTouch`).
    ///
    /// When `obelisk_team` is the enemy team and the player holds `N > 0` skulls,
    /// scores `N` team points and clears the player's carried skulls.
    pub fn touch_obelisk(
        &mut self,
        player_id: i32,
        player_team: Team,
        obelisk_team: Team,
    ) -> HarvesterEvent {
        if !matches!(player_team, Team::Red | Team::Blue) {
            return HarvesterEvent::Ignored;
        }
        if obelisk_team != player_team.other_team() {
            return HarvesterEvent::Ignored;
        }

        let skulls_scored = self.carried.remove(&player_id).unwrap_or(0);
        if skulls_scored == 0 {
            return HarvesterEvent::Ignored;
        }

        let points = i32::try_from(skulls_scored).unwrap_or(i32::MAX);
        let new_team_score = match player_team {
            Team::Red => {
                self.red_score = self.red_score.saturating_add(points);
                self.red_score
            }
            Team::Blue => {
                self.blue_score = self.blue_score.saturating_add(points);
                self.blue_score
            }
            Team::Free | Team::Spectator => return HarvesterEvent::Ignored,
        };

        HarvesterEvent::SkullsCaptured {
            player_id,
            scoring_team: player_team,
            skulls_scored,
            new_team_score,
            player_bonus: CTF_CAPTURE_BONUS.saturating_mul(points),
        }
    }

    /// Removes skulls that have exceeded `skull_timeout_ms`, returning the count removed.
    pub fn tick_expired_skulls(&mut self, now_ms: i32) -> usize {
        let before = self.skulls.len();
        let timeout = self.skull_timeout_ms;
        self.skulls
            .retain(|s| now_ms.saturating_sub(s.spawn_time_ms) < timeout);
        before - self.skulls.len()
    }
}

// ---------------------------------------------------------------------------
// 5. Missionpack Weapons & Holdables
// ---------------------------------------------------------------------------

/// Weapon muzzle origin and orthonormal aim basis (`forward`, `right`, `up`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FireAim {
    /// World-space muzzle launch position.
    pub muzzle: [f32; 3],
    /// Normalized forward aim vector.
    pub forward: [f32; 3],
    /// Normalized right aim vector.
    pub right: [f32; 3],
    /// Normalized up aim vector.
    pub up: [f32; 3],
}

impl FireAim {
    /// Constructs a [`FireAim`] directly from muzzle origin and aim basis vectors.
    #[must_use]
    pub const fn new(muzzle: [f32; 3], forward: [f32; 3], right: [f32; 3], up: [f32; 3]) -> Self {
        Self {
            muzzle,
            forward,
            right,
            up,
        }
    }

    /// Computes muzzle point and basis vectors from player origin, view height, and view angles.
    #[must_use]
    pub fn from_view_angles(origin: [f32; 3], view_height: i32, view_angles: [f32; 3]) -> Self {
        let (forward, right, up) = angle_vectors(&view_angles);
        let muzzle = calc_muzzle_point(origin, view_height, forward, right, up);
        Self {
            muzzle,
            forward,
            right,
            up,
        }
    }
}

/// A single nail projectile fired by the Nailgun (`WP_NAILGUN` / `fire_nail`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NailProjectile {
    /// Entity / client ID of the shooter.
    pub owner_id: i32,
    /// Launch origin (muzzle).
    pub origin: [f32; 3],
    /// Normalized direction vector inside the spread cone.
    pub direction: [f32; 3],
    /// Projectile velocity vector in world units per second (`speed >= 555.0`).
    pub velocity: [f32; 3],
    /// Launch speed in world units per second (`555.0 + random * 1800.0`).
    pub speed: f32,
    /// Direct impact damage (`20` scaled by active damage multiplier).
    pub damage: i32,
    /// Server timestamp (ms) when fired.
    pub spawn_time_ms: i32,
    /// Server timestamp (ms) when the nail expires (`spawn_time_ms + 10_000`).
    pub expire_time_ms: i32,
    /// Means of death (`MOD_NAIL`).
    pub method_of_death: i32,
}

/// Fires the Team Arena Nailgun (`Weapon_Nailgun_Fire` / `fire_nail`), spawning
/// [`NUM_NAILSHOTS`] (`15`) nails with random radial spread (`NAILGUN_SPREAD = 500`),
/// `20` base damage each, and `555+` u/s launch speed.
#[must_use]
pub fn fire_nailgun(
    owner_id: i32,
    aim: FireAim,
    now_ms: i32,
    damage_scale: f32,
    seed: &mut i32,
) -> [NailProjectile; NUM_NAILSHOTS] {
    let damage = f64_to_i32_trunc(f64::from(NAILGUN_DAMAGE) * f64::from(damage_scale));
    let expire_time_ms = now_ms.saturating_add(NAILGUN_LIFETIME_MS);

    std::array::from_fn(|_| {
        let angle = q_random(seed) * TAU;
        let u = angle.sin() * q_crandom(seed) * NAILGUN_SPREAD * 16.0;
        let r = angle.cos() * q_crandom(seed) * NAILGUN_SPREAD * 16.0;

        let end = vector_ma(&aim.muzzle, BULLET_RANGE, &aim.forward);
        let end = vector_ma(&end, r, &aim.right);
        let end = vector_ma(&end, u, &aim.up);

        let mut dir = vector_subtract(&end, &aim.muzzle);
        let _ = vector_normalize(&mut dir);

        let launch_speed = NAILGUN_BASE_SPEED + q_random(seed) * NAILGUN_SPEED_VARIANCE;
        let velocity = vector_scale(&dir, launch_speed);

        NailProjectile {
            owner_id,
            origin: aim.muzzle,
            direction: dir,
            velocity,
            speed: launch_speed,
            damage,
            spawn_time_ms: now_ms,
            expire_time_ms,
            method_of_death: MOD_NAIL,
        }
    })
}

/// Living status of a combatant snapshot for proximity mine and blast checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CombatantLife {
    /// Player is alive and can trigger mines or take blast damage.
    #[default]
    Alive,
    /// Player is dead and ignored by triggers and blasts.
    Dead,
}

/// Lightweight player spatial snapshot used by [`step_prox_mines`] and [`trigger_kamikaze`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CombatantSnapshot {
    /// Entity / client ID of the player.
    pub id: i32,
    /// Player's team affiliation.
    pub team: Team,
    /// Player's current world-space origin.
    pub origin: [f32; 3],
    /// Whether the player is alive or dead.
    pub life: CombatantLife,
}

/// Lifecycle state of a deployed [`ProxMine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxMineState {
    /// Mine is stuck to a surface and counting down [`PROX_MINE_ARM_TIME_MS`] (`3` s).
    Arming,
    /// Mine is armed and scanning for enemies within [`PROX_MINE_TRIGGER_RADIUS`] (`100` u).
    Armed,
    /// Mine has been triggered and will detonate at `detonate_time_ms`.
    Triggered {
        /// Server timestamp (ms) when triggered.
        trigger_time_ms: i32,
        /// Server timestamp (ms) when detonation occurs.
        detonate_time_ms: i32,
    },
    /// Mine has detonated and should be removed.
    Detonated,
}

/// Cause of a proximity mine detonation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxDetonationReason {
    /// An enemy entered the mine's trigger radius and its fuse elapsed.
    Triggered,
    /// The mine reached its maximum [`PROX_MINE_MAX_LIFETIME_MS`] (`3` minute) lifetime.
    Expired,
}

/// Splash damage suffered by a combatant from a detonating [`ProxMine`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProxMineSplashHit {
    /// Entity / client ID of the damaged player.
    pub target_id: i32,
    /// Distance in world units from the mine origin.
    pub distance: f32,
    /// Splash damage dealt (linearly falling off across `splash_radius`).
    pub damage: i32,
    /// Means of death (`MOD_PROXIMITY_MINE`).
    pub method_of_death: i32,
}

/// Event emitted while stepping proximity mines in [`step_prox_mines`].
#[derive(Clone, Debug, PartialEq)]
pub enum ProxMineEvent {
    /// Mine completed its 3-second arming period and became active.
    Armed {
        /// Identifier of the armed mine.
        mine_id: u64,
    },
    /// Mine detected a non-immune enemy within `trigger_radius`.
    Triggered {
        /// Identifier of the triggered mine.
        mine_id: u64,
        /// Entity / client ID of the enemy who tripped the mine.
        triggered_by: i32,
        /// Timestamp (ms) when the mine will explode.
        detonate_time_ms: i32,
    },
    /// Mine exploded, dealing splash damage within `splash_radius`.
    Detonated {
        /// Identifier of the detonated mine.
        mine_id: u64,
        /// World-space detonation center.
        origin: [f32; 3],
        /// Why the mine detonated.
        reason: ProxDetonationReason,
        /// All living players damaged within the splash radius.
        hits: Vec<ProxMineSplashHit>,
    },
}

/// Proximity Mine deployed by the Proximity Mine Launcher (`WP_PROX_LAUNCHER`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProxMine {
    /// Unique mine identifier.
    pub id: u64,
    /// Entity / client ID of the player who planted the mine.
    pub owner_id: i32,
    /// Team of the mine owner (`Team::Red`, `Team::Blue`, or `Team::Free`).
    pub owner_team: Team,
    /// World-space position where the mine is planted.
    pub origin: [f32; 3],
    /// Server timestamp (ms) when planted.
    pub plant_time_ms: i32,
    /// Server timestamp (ms) when the mine arms (`plant_time_ms + 3_000`).
    pub arm_time_ms: i32,
    /// Server timestamp (ms) when the mine expires (`plant_time_ms + 180_000`).
    pub expire_time_ms: i32,
    /// Enemy approach trigger radius (`100.0` u).
    pub trigger_radius: f32,
    /// Peak splash damage (`100`).
    pub splash_damage: i32,
    /// Splash damage radius (`150.0` u).
    pub splash_radius: f32,
    /// Current lifecycle state.
    pub state: ProxMineState,
}

impl ProxMine {
    /// Creates a newly planted proximity mine in the [`ProxMineState::Arming`] state.
    #[must_use]
    pub const fn new(
        id: u64,
        owner_id: i32,
        owner_team: Team,
        origin: [f32; 3],
        now_ms: i32,
    ) -> Self {
        Self {
            id,
            owner_id,
            owner_team,
            origin,
            plant_time_ms: now_ms,
            arm_time_ms: now_ms.saturating_add(PROX_MINE_ARM_TIME_MS),
            expire_time_ms: now_ms.saturating_add(PROX_MINE_MAX_LIFETIME_MS),
            trigger_radius: PROX_MINE_TRIGGER_RADIUS,
            splash_damage: PROX_MINE_SPLASH_DAMAGE,
            splash_radius: PROX_MINE_SPLASH_RADIUS,
            state: ProxMineState::Arming,
        }
    }

    /// Returns whether `player_id` on `player_team` is immune to triggering this mine.
    ///
    /// The mine owner is always immune to triggering their own mine, and teammates
    /// in team modes (`Team::Red` / `Team::Blue`) never trigger friendly mines.
    #[must_use]
    pub const fn is_immune_to_trigger(&self, player_id: i32, player_team: Team) -> bool {
        if player_id == self.owner_id {
            return true;
        }
        matches!(self.owner_team, Team::Red | Team::Blue)
            && matches!(
                (self.owner_team, player_team),
                (Team::Red, Team::Red) | (Team::Blue, Team::Blue)
            )
    }
}

/// Steps all active [`ProxMine`]s to `now_ms`, handling arming, enemy approach
/// triggering, fuse detonation, splash damage, and 3-minute lifetime expiry.
///
/// Detonated mines are removed from `mines` before returning.
pub fn step_prox_mines(
    mines: &mut Vec<ProxMine>,
    players: &[CombatantSnapshot],
    now_ms: i32,
) -> Vec<ProxMineEvent> {
    let mut events = Vec::new();

    for mine in mines.iter_mut() {
        if mine.state == ProxMineState::Detonated {
            continue;
        }

        if now_ms >= mine.expire_time_ms {
            mine.state = ProxMineState::Detonated;
            let hits = compute_prox_splash_hits(mine, players);
            events.push(ProxMineEvent::Detonated {
                mine_id: mine.id,
                origin: mine.origin,
                reason: ProxDetonationReason::Expired,
                hits,
            });
            continue;
        }

        if mine.state == ProxMineState::Arming && now_ms >= mine.arm_time_ms {
            mine.state = ProxMineState::Armed;
            events.push(ProxMineEvent::Armed { mine_id: mine.id });
        }

        match mine.state {
            ProxMineState::Armed => {
                if let Some(enemy) = players.iter().find(|p| {
                    p.life == CombatantLife::Alive
                        && !mine.is_immune_to_trigger(p.id, p.team)
                        && distance_between(mine.origin, p.origin) <= mine.trigger_radius
                }) {
                    let detonate_time_ms = now_ms.saturating_add(PROX_MINE_TRIGGER_FUSE_MS);
                    mine.state = ProxMineState::Triggered {
                        trigger_time_ms: now_ms,
                        detonate_time_ms,
                    };
                    events.push(ProxMineEvent::Triggered {
                        mine_id: mine.id,
                        triggered_by: enemy.id,
                        detonate_time_ms,
                    });
                }
            }
            ProxMineState::Triggered {
                detonate_time_ms, ..
            } if now_ms >= detonate_time_ms => {
                mine.state = ProxMineState::Detonated;
                let hits = compute_prox_splash_hits(mine, players);
                events.push(ProxMineEvent::Detonated {
                    mine_id: mine.id,
                    origin: mine.origin,
                    reason: ProxDetonationReason::Triggered,
                    hits,
                });
            }
            ProxMineState::Arming | ProxMineState::Triggered { .. } | ProxMineState::Detonated => {}
        }
    }

    mines.retain(|mine| mine.state != ProxMineState::Detonated);
    events
}

fn compute_prox_splash_hits(
    mine: &ProxMine,
    players: &[CombatantSnapshot],
) -> Vec<ProxMineSplashHit> {
    let mut hits = Vec::new();
    if mine.splash_radius <= 0.0 {
        return hits;
    }

    for player in players {
        if player.life != CombatantLife::Alive {
            continue;
        }
        let dist = distance_between(mine.origin, player.origin);
        if dist >= mine.splash_radius {
            continue;
        }
        let falloff = 1.0 - (dist / mine.splash_radius);
        let damage = f64_to_i32_trunc(f64::from(mine.splash_damage) * f64::from(falloff));
        if damage > 0 {
            hits.push(ProxMineSplashHit {
                target_id: player.id,
                distance: dist,
                damage,
                method_of_death: MOD_PROXIMITY_MINE,
            });
        }
    }

    hits
}

/// Result of firing a single Chaingun round (`WP_CHAINGUN` / `Bullet_Fire`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChaingunShot {
    /// Entity / client ID of the shooter.
    pub owner_id: i32,
    /// Muzzle start position.
    pub start: [f32; 3],
    /// Spread-perturbed hitscan trace endpoint at [`BULLET_RANGE`].
    pub end: [f32; 3],
    /// Normalized direction of the bullet trace.
    pub direction: [f32; 3],
    /// Bullet damage (`7` base, scaled by `Doubler`).
    pub damage: i32,
    /// Effective firing interval in milliseconds (`30` ms base, scaled by `Scout` / `AmmoRegen`).
    pub fire_interval_ms: i32,
    /// Means of death (`MOD_CHAINGUN`).
    pub method_of_death: i32,
}

/// Fires a single round from the Team Arena Chaingun (`7` base dmg, `600` spread,
/// `30` ms base fire interval), applying any active [`TeamRune`] modifiers.
#[must_use]
pub fn fire_chaingun(owner_id: i32, aim: FireAim, rune: TeamRune, seed: &mut i32) -> ChaingunShot {
    let mods = apply_rune_modifiers(rune, 100);
    let angle = q_random(seed) * TAU;
    let u = angle.sin() * q_crandom(seed) * CHAINGUN_SPREAD * 16.0;
    let r = angle.cos() * q_crandom(seed) * CHAINGUN_SPREAD * 16.0;

    let end = vector_ma(&aim.muzzle, BULLET_RANGE, &aim.forward);
    let end = vector_ma(&end, r, &aim.right);
    let end = vector_ma(&end, u, &aim.up);

    let mut direction = vector_subtract(&end, &aim.muzzle);
    let _ = vector_normalize(&mut direction);

    ChaingunShot {
        owner_id,
        start: aim.muzzle,
        end,
        direction,
        damage: mods.scaled_damage(CHAINGUN_DAMAGE),
        fire_interval_ms: mods.scaled_fire_interval_ms(CHAINGUN_FIRE_INTERVAL_MS),
        method_of_death: MOD_CHAINGUN,
    }
}

/// Blast zone classification for a target caught in a Kamikaze shockwave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KamikazeZone {
    /// The activating player themselves (instant self-nuke).
    ActivatorSelf,
    /// Inner high-damage sphere (`0..=350` u, `400` down to `200` damage).
    InnerBlast,
    /// Outer shockwave shell (`350..700` u, `200` tapering to `0` damage).
    OuterShockwave,
}

/// Damage and knockback applied to a single target by [`trigger_kamikaze`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KamikazeHit {
    /// Entity / client ID of the affected combatant.
    pub target_id: i32,
    /// Distance in world units from the blast origin.
    pub distance: f32,
    /// Shockwave blast zone.
    pub zone: KamikazeZone,
    /// Damage inflicted (`400` peak inner / `200` peak outer / `100_000` self).
    pub damage: i32,
    /// Radial knockback velocity impulse.
    pub knockback_velocity: [f32; 3],
    /// Means of death (`MOD_KAMIKAZE`).
    pub method_of_death: i32,
}

/// Full outcome of triggering the Kamikaze holdable (`HI_KAMIKAZE` / `G_StartKamikaze`).
#[derive(Clone, Debug, PartialEq)]
pub struct KamikazeExplosion {
    /// Entity / client ID of the player who triggered Kamikaze.
    pub activator_id: i32,
    /// Center origin of the explosion.
    pub origin: [f32; 3],
    /// Inner blast zone radius (`350.0` u).
    pub inner_radius: f32,
    /// Maximum outer shockwave radius (`700.0` u).
    pub max_radius: f32,
    /// All affected living combatants (including the activator's self-nuke).
    pub hits: Vec<KamikazeHit>,
}

/// Triggers the Kamikaze holdable (`HI_KAMIKAZE`) at `origin`, computing the
/// `400` dmg inner / `200` dmg outer shockwave up to `700` u radius with massive
/// radial knockback.
#[must_use]
pub fn trigger_kamikaze(
    activator_id: i32,
    origin: [f32; 3],
    targets: &[CombatantSnapshot],
) -> KamikazeExplosion {
    let mut hits = Vec::new();
    let inner_diff = i32_to_f32(KAMIKAZE_INNER_DAMAGE - KAMIKAZE_OUTER_DAMAGE);
    let inner_base = i32_to_f32(KAMIKAZE_INNER_DAMAGE);
    let outer_base = i32_to_f32(KAMIKAZE_OUTER_DAMAGE);
    let outer_span = KAMIKAZE_MAX_RADIUS - KAMIKAZE_INNER_RADIUS;

    for target in targets {
        if target.life != CombatantLife::Alive {
            continue;
        }

        if target.id == activator_id {
            hits.push(KamikazeHit {
                target_id: target.id,
                distance: 0.0,
                zone: KamikazeZone::ActivatorSelf,
                damage: KAMIKAZE_SELF_DAMAGE,
                knockback_velocity: [0.0, 0.0, 0.0],
                method_of_death: MOD_KAMIKAZE,
            });
            continue;
        }

        let mut delta = vector_subtract(&target.origin, &origin);
        let dist = vector_length(&delta);
        if dist >= KAMIKAZE_MAX_RADIUS {
            continue;
        }

        let (zone, damage_f) = if dist <= KAMIKAZE_INNER_RADIUS {
            let frac = dist / KAMIKAZE_INNER_RADIUS;
            (KamikazeZone::InnerBlast, inner_base - inner_diff * frac)
        } else {
            let frac = (dist - KAMIKAZE_INNER_RADIUS) / outer_span;
            (KamikazeZone::OuterShockwave, outer_base * (1.0 - frac))
        };

        let damage = f64_to_i32_trunc(f64::from(damage_f)).max(1);

        // Radial push with upward bias (`KamikazeShockWave` adds `+24` to Z and lifts velocity[2]).
        delta[2] += 24.0;
        if vector_normalize(&mut delta) == 0.0 {
            delta = [0.0, 0.0, 1.0];
        }
        let push_scale = KAMIKAZE_BASE_KNOCKBACK * (1.0 - dist / KAMIKAZE_MAX_RADIUS);
        let mut knockback_velocity = vector_scale(&delta, push_scale);
        if knockback_velocity[2] < KAMIKAZE_MIN_VERTICAL_KNOCKBACK {
            knockback_velocity[2] = KAMIKAZE_MIN_VERTICAL_KNOCKBACK;
        }

        hits.push(KamikazeHit {
            target_id: target.id,
            distance: dist,
            zone,
            damage,
            knockback_velocity,
            method_of_death: MOD_KAMIKAZE,
        });
    }

    KamikazeExplosion {
        activator_id,
        origin,
        inner_radius: KAMIKAZE_INNER_RADIUS,
        max_radius: KAMIKAZE_MAX_RADIUS,
        hits,
    }
}

/// Movement mobility state produced by [`InvulnShield::apply_immobilization`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldMobility {
    /// Invulnerability sphere is active; player input and velocity are zeroed (`PM_InvulnerabilityMove`).
    Immobilized,
    /// Invulnerability sphere has expired; normal player movement is permitted.
    Normal,
}

/// Result of filtering incoming damage against an [`InvulnShield`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldDamageOutcome {
    /// Damage was completely blocked by the active invulnerability sphere.
    Blocked,
    /// A proximity mine juiced the shielded player (`MOD_JUICED`), bypassing and ending the shield.
    Juiced {
        /// Damage delivered by the juiced explosion.
        damage: i32,
    },
    /// Shield was inactive or expired; full damage passes through.
    PassedThrough {
        /// Unblocked damage amount.
        damage: i32,
    },
}

/// Reflected projectile trajectory computed by [`InvulnShield::reflect_projectile`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShieldReflection {
    /// Point on the invulnerability sphere surface where the projectile impacted.
    pub impact_point: [f32; 3],
    /// Outward unit normal at `impact_point`.
    pub surface_normal: [f32; 3],
    /// Reflected velocity vector preserving projectile speed.
    pub reflected_velocity: [f32; 3],
}

/// Active Invulnerability Sphere holdable (`HI_INVULNERABILITY` / `PW_INVULNERABILITY`).
///
/// Lasts `10` seconds (`INVULN_DURATION_MS`), immobilizes the bearer, blocks
/// incoming damage (except `MOD_JUICED`), and reflects incoming projectiles off
/// its `42`-unit sphere (`INVUL_RADIUS`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InvulnShield {
    /// Entity / client ID of the shielded player.
    pub owner_id: i32,
    /// Center origin of the invulnerability sphere.
    pub origin: [f32; 3],
    /// Radius of the sphere in world units (`INVUL_RADIUS = 42.0`).
    pub radius: f32,
    /// Server timestamp (ms) when activated.
    pub activated_at_ms: i32,
    /// Server timestamp (ms) when the shield expires (`activated_at_ms + 10_000`).
    pub expires_at_ms: i32,
}

impl InvulnShield {
    /// Activates a `10`-second invulnerability sphere around `owner_id` at `origin`.
    #[must_use]
    pub const fn activate(owner_id: i32, origin: [f32; 3], now_ms: i32) -> Self {
        Self {
            owner_id,
            origin,
            radius: INVUL_RADIUS,
            activated_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(INVULN_DURATION_MS),
        }
    }

    /// Returns whether the invulnerability sphere is active at `now_ms`.
    #[must_use]
    pub const fn is_active(&self, now_ms: i32) -> bool {
        now_ms >= self.activated_at_ms && now_ms < self.expires_at_ms
    }

    /// Returns remaining active duration in milliseconds (`0` once expired).
    #[must_use]
    pub const fn remaining_ms(&self, now_ms: i32) -> i32 {
        if !self.is_active(now_ms) {
            return 0;
        }
        self.expires_at_ms.saturating_sub(now_ms)
    }

    /// Enforces `PM_InvulnerabilityMove` immobilization on `ps` and `cmd` while active.
    pub fn apply_immobilization(
        &self,
        ps: &mut PlayerState,
        cmd: &mut UserCmd,
        now_ms: i32,
    ) -> ShieldMobility {
        if self.is_active(now_ms) {
            cmd.forward_move = 0;
            cmd.right_move = 0;
            cmd.up_move = 0;
            ps.velocity = [0.0, 0.0, 0.0];
            ps.powerups[PW_INVULNERABILITY] = self.expires_at_ms;
            ShieldMobility::Immobilized
        } else {
            ps.powerups[PW_INVULNERABILITY] = 0;
            ShieldMobility::Normal
        }
    }

    /// Filters incoming damage against the invulnerability sphere (`G_Damage`).
    ///
    /// Blocks all normal damage while active; `MOD_JUICED` penetrates and terminates
    /// the sphere (`ProximityMine_ExplodeOnPlayer`).
    pub fn filter_damage(
        &mut self,
        incoming_damage: i32,
        method_of_death: i32,
        now_ms: i32,
    ) -> ShieldDamageOutcome {
        if !self.is_active(now_ms) {
            return ShieldDamageOutcome::PassedThrough {
                damage: incoming_damage,
            };
        }

        if method_of_death == MOD_JUICED {
            self.expires_at_ms = now_ms;
            return ShieldDamageOutcome::Juiced {
                damage: incoming_damage,
            };
        }

        ShieldDamageOutcome::Blocked
    }

    /// Reflects an incoming projectile off the invulnerability sphere
    /// (`G_InvulnerabilityEffect` + `G_BounceProjectile`), returning `None` if
    /// the shield is inactive or the projectile path does not intersect the sphere.
    #[must_use]
    pub fn reflect_projectile(
        &self,
        projectile_origin: [f32; 3],
        projectile_velocity: [f32; 3],
        now_ms: i32,
    ) -> Option<ShieldReflection> {
        if !self.is_active(now_ms) || self.radius <= 0.0 {
            return None;
        }

        let mut dir = projectile_velocity;
        if vector_normalize(&mut dir) == 0.0 {
            return None;
        }

        let (t_entry, t_exit) =
            ray_sphere_parameters(self.origin, self.radius, projectile_origin, dir)?;
        // Reject rays that have already passed completely beyond the sphere.
        if t_exit < 0.0 {
            return None;
        }

        let impact_point = vector_ma(&projectile_origin, t_entry, &dir);
        let mut normal = vector_subtract(&impact_point, &self.origin);
        if vector_normalize(&mut normal) == 0.0 {
            normal = vector_scale(&dir, -1.0);
        }

        let dot = dot_product(&projectile_velocity, &normal);
        let reflected_velocity = vector_ma(&projectile_velocity, -2.0 * dot, &normal);

        Some(ShieldReflection {
            impact_point,
            surface_normal: normal,
            reflected_velocity,
        })
    }
}

/// Computes ray-sphere intersection parameters `(t_near, t_far)` along a unit
/// direction `unit_dir` starting at `point` against a sphere `(center, radius)`
/// (`RaySphereIntersections` in `code/game/g_combat.c`).
#[must_use]
pub fn ray_sphere_parameters(
    center: [f32; 3],
    radius: f32,
    point: [f32; 3],
    unit_dir: [f32; 3],
) -> Option<(f32, f32)> {
    let oc = vector_subtract(&point, &center);
    let b = 2.0 * dot_product(&unit_dir, &oc);
    let c = dot_product(&oc, &oc) - radius * radius;
    let disc = b * b - 4.0 * c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_disc = disc.sqrt();
    let t_near = f32::midpoint(-b, -sqrt_disc);
    let t_far = f32::midpoint(-b, sqrt_disc);
    Some((t_near, t_far))
}

fn distance_between(a: [f32; 3], b: [f32; 3]) -> f32 {
    let diff = vector_subtract(&a, &b);
    vector_length(&diff)
}
