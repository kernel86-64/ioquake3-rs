//! Deathmatch bot tactical AI, node state machine, chat triggers, and team
//! chat command parser ported from `code/game/ai_dmq3.c`, `code/game/ai_dmnet.c`,
//! `code/game/ai_chat.c`, and `code/game/ai_cmd.c`.
//!
//! This module organizes the four core Quake III Arena bot deathmatch subsystems:
//! 1. **Weapon selection & ballistic lead aiming** ([`BotWeaponPrefs`],
//!    [`BotCombatContext`], [`choose_best_weapon`], [`compute_lead_aim_angles`]):
//!    range-band weapon scoring with underwater Lightning Gun exclusion,
//!    point-blank explosive splash self-damage safety, Quad Damage adjustments,
//!    and skill-scaled analytical projectile intercept + grenade arc elevation.
//! 2. **Deathmatch AI node state machine** ([`DmAiNode`], [`BotItemTimer`],
//!    [`DmPerception`], [`DmNodeAction`], [`DmNetState`], [`should_rocket_jump`]):
//!    transitions across `Intermission`, `Observer`, `SeekLtg`, `SeekNbg`,
//!    `BattleFight`, `BattleChase`, `BattleRetreat`, and `BattleNbg`, timed
//!    major item contesting (Mega Health 35s, Red Armor 25s, Quad Damage 120s),
//!    enemy lost-sight timers, low-health retreat, and rocket-jump eligibility.
//! 3. **Rate-limited bot chat trigger engine** ([`BotChatEvent`], [`KillStyle`],
//!    [`BotChatGate`]): authentic Quake III Arena chat type keys with cooldown
//!    enforcement and deterministic frequency gating.
//! 4. **Team chat command parser** ([`ParsedBotOrder`],
//!    [`parse_team_chat_command`]): color-code-stripped, case-insensitive
//!    parsing of addressed and broadcast team orders and checkpoints.

use ioq3_qcommon::q_math::{
    dot_product, q_random, vectoangles, vector_length, vector_ma, vector_subtract,
};

use crate::ai_main::{BOT_WEAPON_WEIGHT_COUNT, DEFAULT_WEAPON_WEIGHTS};
use crate::ai_team::strip_color_codes;
use crate::bg_public::{
    DEFAULT_GRAVITY, LIGHTNING_RANGE, MOD_BFG, MOD_BFG_SPLASH, MOD_CRUSH, MOD_FALLING,
    MOD_GAUNTLET, MOD_LAVA, MOD_RAILGUN, MOD_SLIME, MOD_SUICIDE, MOD_TARGET_LASER, MOD_TELEFRAG,
    MOD_TRIGGER_HURT, MOD_WATER, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use crate::g_bot::{DEFAULT_BOT_SKILL, MAX_BOT_SKILL, MIN_BOT_SKILL};
use crate::g_items::{RESPAWN_ARMOR, RESPAWN_MEGAHEALTH, RESPAWN_POWERUP};
use crate::g_missile::MissileSpec;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Mega Health respawn interval in milliseconds (`RESPAWN_MEGAHEALTH = 35s`).
pub const MEGA_HEALTH_RESPAWN_MS: i32 = RESPAWN_MEGAHEALTH * 1_000;

/// Red / Heavy Armor respawn interval in milliseconds (`RESPAWN_ARMOR = 25s`).
pub const RED_ARMOR_RESPAWN_MS: i32 = RESPAWN_ARMOR * 1_000;

/// Quad Damage (and standard powerup) respawn interval in milliseconds (`RESPAWN_POWERUP = 120s`).
pub const QUAD_DAMAGE_RESPAWN_MS: i32 = RESPAWN_POWERUP * 1_000;

/// Default minimum cooldown between bot chat messages (`TIME_BETWEENCHATTING = 25s` in `ai_chat.c`).
pub const DEFAULT_CHAT_INTERVAL_MS: i32 = 25_000;

/// Default maximum time in milliseconds a bot chases an unseen enemy (`ai_dmnet.c`).
pub const DEFAULT_CHASE_TIMEOUT_MS: i32 = 10_000;

/// Default time in milliseconds a retreating bot remembers an unseen enemy (`ai_dmnet.c`).
pub const DEFAULT_RETREAT_LOST_SIGHT_MS: i32 = 4_000;

/// Default nearby-goal detour expiration window in milliseconds (`ai_dmnet.c`).
pub const DEFAULT_NBG_DURATION_MS: i32 = 5_000;

/// Default lead window in milliseconds before respawn when a bot begins contesting a timed item.
pub const DEFAULT_ITEM_CONTEST_WINDOW_MS: i32 = 5_000;

/// Default health threshold below which a bot without strong armor prefers to retreat.
pub const DEFAULT_RETREAT_HEALTH: i32 = 35;

/// Default search radius in world units for opportunistic nearby goals (`ai_dmnet.c`).
pub const DEFAULT_NBG_RANGE: f32 = 150.0;

/// Minimum health required for rocket-jump eligibility (`BotCanAndWantsToRocketJump`).
pub const ROCKET_JUMP_MIN_HEALTH: i32 = 60;

/// Minimum vertical climb in world units that justifies a rocket jump over a normal jump.
pub const ROCKET_JUMP_MIN_HEIGHT: f32 = 64.0;

/// Maximum practical vertical height in world units reachable by a single rocket jump.
pub const ROCKET_JUMP_MAX_HEIGHT: f32 = 320.0;

/// Maximum horizontal distance in world units from a ledge to attempt a rocket jump.
pub const ROCKET_JUMP_MAX_HORIZ_DIST: f32 = 400.0;

/// Maximum ballistic lead flight-time horizon in seconds.
const MAX_LEAD_TIME_SECS: f32 = 2.5;

/// Proximity radius in world units for considering an `NBG` item reached.
const NBG_ARRIVAL_RADIUS: f32 = 32.0;

/// Proximity radius in world units for considering a chase destination reached.
const CHASE_ARRIVAL_RADIUS: f32 = 48.0;

/// Default deterministic RNG seed for [`BotChatGate`].
const DEFAULT_CHAT_RNG_SEED: i32 = 324_508_127;

// ---------------------------------------------------------------------------
// Internal Math & Weapon Helpers
// ---------------------------------------------------------------------------

/// Bitmask bit for `weapon` (`1 << weapon`), or `0` if out of range.
const fn weapon_bit(weapon: usize) -> i32 {
    match weapon {
        0 => 1,
        1 => 1 << 1,
        2 => 1 << 2,
        3 => 1 << 3,
        4 => 1 << 4,
        5 => 1 << 5,
        6 => 1 << 6,
        7 => 1 << 7,
        8 => 1 << 8,
        9 => 1 << 9,
        10 => 1 << 10,
        _ => 0,
    }
}

/// Returns `true` when `ammo[weapon]` represents available ammunition (`> 0` or `-1` infinite).
fn weapon_has_ammo(weapon: usize, ammo: &[i32; 16]) -> bool {
    if weapon == WP_GAUNTLET {
        return true;
    }
    let Some(&count) = ammo.get(weapon) else {
        return false;
    };
    count > 0 || count == -1
}

/// Returns the launch speed in units per second for projectile weapons, or `0.0` for hitscan.
const fn weapon_projectile_speed(weapon: usize) -> f32 {
    match weapon {
        WP_GRENADE_LAUNCHER => MissileSpec::GRENADE.speed,
        WP_ROCKET_LAUNCHER => MissileSpec::ROCKET.speed,
        WP_PLASMAGUN => MissileSpec::PLASMA.speed,
        WP_BFG => MissileSpec::BFG.speed,
        _ => 0.0,
    }
}

/// Wraps an angle in degrees into `[-180.0, 180.0]` while sanitizing non-finite values.
fn wrap_angle_180(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    let mut wrapped = angle % 360.0_f32;
    if wrapped > 180.0_f32 {
        wrapped -= 360.0_f32;
    } else if wrapped < -180.0_f32 {
        wrapped += 360.0_f32;
    }
    wrapped
}

/// Normalizes `vectoangles` output into `pitch in [-90, 90]`, `yaw in [-180, 180]`, `roll = 0`.
fn direction_to_view_angles(dir: [f32; 3]) -> [f32; 3] {
    let raw = vectoangles(&dir);
    [
        wrap_angle_180(raw[0]).clamp(-90.0_f32, 90.0_f32),
        wrap_angle_180(raw[1]),
        0.0,
    ]
}

/// Converts a finite `f64` value to nearest IEEE-754 `f32` without `as` casts.
fn f64_to_f32(value: f64) -> f32 {
    if !value.is_finite() || value == 0.0_f64 {
        return 0.0;
    }
    let bits = value.to_bits();
    let sign = u32::try_from((bits >> 63) & 1).unwrap_or(0) << 31;
    let exp64 = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0) - 1023;
    let mant64 = bits & 0x000f_ffff_ffff_ffff;

    let exp32 = exp64 + 127;
    if exp32 <= 0 {
        return f32::from_bits(sign);
    }
    if exp32 >= 255 {
        return f32::from_bits(sign | 0x7f80_0000);
    }

    let mant32 = u32::try_from(mant64 >> 29).unwrap_or(0);
    let round_bit = (mant64 >> 28) & 1;
    let sticky = (mant64 & 0x0fff_ffff) != 0;
    let round_up = u32::from(round_bit != 0 && (sticky || (mant32 & 1) != 0));
    let exp_u32 = u32::try_from(exp32).unwrap_or(0);
    f32::from_bits(sign | ((exp_u32 << 23) + mant32 + round_up))
}

/// Computes Euclidean distance between two 3D points.
fn distance_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let diff = vector_subtract(&b, &a);
    vector_length(&diff)
}

// ---------------------------------------------------------------------------
// Section 1: Weapon Choice & Ballistic Lead (`BotChooseWeapon`, `BotAimAtEnemy`)
// ---------------------------------------------------------------------------

/// Per-weapon preference weights indexed by `WP_*` (`0..10`, i.e. `WP_NONE..=WP_BFG`),
/// mirroring Quake III Arena's character weapon weight tables (`fw_weap.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotWeaponPrefs {
    /// Base desirability weight for each weapon slot (`WP_NONE..=WP_BFG`).
    pub weights: [f32; BOT_WEAPON_WEIGHT_COUNT],
}

impl Default for BotWeaponPrefs {
    fn default() -> Self {
        Self {
            weights: DEFAULT_WEAPON_WEIGHTS,
        }
    }
}

impl BotWeaponPrefs {
    /// Creates weapon preferences from an explicit 10-slot weight table.
    #[must_use]
    pub const fn new(weights: [f32; BOT_WEAPON_WEIGHT_COUNT]) -> Self {
        Self { weights }
    }

    /// Returns the non-negative preference weight for `weapon`, or `0.0` if out of range.
    #[must_use]
    pub fn weight(&self, weapon: usize) -> f32 {
        self.weights
            .get(weapon)
            .copied()
            .filter(|w| w.is_finite())
            .map_or(0.0, |w| w.max(0.0))
    }

    /// Returns a copy of these preferences with `weapon`'s weight replaced by `weight`.
    #[must_use]
    pub fn with_weight(mut self, weapon: usize, weight: f32) -> Self {
        if let Some(slot) = self.weights.get_mut(weapon) {
            *slot = if weight.is_finite() {
                weight.max(0.0)
            } else {
                0.0
            };
        }
        self
    }
}

/// Snapshot of combat geometry, inventory, and hazards evaluated by [`choose_best_weapon`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotCombatContext {
    /// Distance in world units from the bot to its current enemy.
    pub enemy_dist: f32,
    /// Estimated linear velocity of the enemy in units per second.
    pub enemy_vel: [f32; 3],
    /// Bot's current world origin.
    pub my_origin: [f32; 3],
    /// Enemy's current world origin.
    pub enemy_origin: [f32; 3],
    /// Bitmask of owned weapons (`1 << WP_*`).
    pub owned_weapons_mask: i32,
    /// Ammunition counts indexed by `WP_*` (`-1` denotes infinite ammo).
    pub ammo: [i32; 16],
    /// Whether the bot currently holds Quad Damage (`PW_QUAD`).
    pub has_quad: bool,
    /// Whether the bot is currently submerged in water (`CONTENTS_WATER`).
    pub underwater: bool,
}

impl Default for BotCombatContext {
    fn default() -> Self {
        let mut ammo = [0_i32; 16];
        ammo[WP_GAUNTLET] = -1;
        ammo[WP_MACHINEGUN] = 100;
        Self {
            enemy_dist: 300.0,
            enemy_vel: [0.0; 3],
            my_origin: [0.0; 3],
            enemy_origin: [300.0, 0.0, 0.0],
            owned_weapons_mask: weapon_bit(WP_GAUNTLET) | weapon_bit(WP_MACHINEGUN),
            ammo,
            has_quad: false,
            underwater: false,
        }
    }
}

/// Computes the base distance and splash-safety score multiplier for `weapon`.
fn weapon_range_multiplier(weapon: usize, dist: f32) -> f32 {
    match weapon {
        WP_GAUNTLET if dist <= 60.0 => 12.0,
        WP_GAUNTLET if dist <= 96.0 => 0.5,
        WP_GAUNTLET => 0.02,
        WP_MACHINEGUN if dist > LIGHTNING_RANGE => 2.2,
        WP_MACHINEGUN if dist <= 220.0 => 0.9,
        WP_MACHINEGUN => 1.0,
        WP_SHOTGUN if dist <= 220.0 => 1.9,
        WP_SHOTGUN if dist <= 450.0 => 0.8,
        WP_SHOTGUN if dist <= LIGHTNING_RANGE => 0.4,
        WP_SHOTGUN => 0.25,
        WP_GRENADE_LAUNCHER if dist < 160.0 => 0.04,
        WP_GRENADE_LAUNCHER if dist <= 500.0 => 1.1,
        WP_GRENADE_LAUNCHER if dist <= LIGHTNING_RANGE => 0.35,
        WP_GRENADE_LAUNCHER => 0.15,
        WP_ROCKET_LAUNCHER if dist < 140.0 => 0.05,
        WP_ROCKET_LAUNCHER if dist <= 220.0 => 0.85,
        WP_ROCKET_LAUNCHER if dist <= LIGHTNING_RANGE => 1.3,
        WP_ROCKET_LAUNCHER => 0.35,
        WP_LIGHTNING if dist <= 220.0 => 1.2,
        WP_LIGHTNING if dist <= LIGHTNING_RANGE => 1.1,
        WP_RAILGUN if dist < 220.0 => 0.55,
        WP_RAILGUN if dist <= LIGHTNING_RANGE => 0.95,
        WP_RAILGUN => 1.6,
        WP_PLASMAGUN if dist < 48.0 => 0.65,
        WP_PLASMAGUN if dist <= 220.0 => 1.1,
        WP_PLASMAGUN if dist <= LIGHTNING_RANGE => 1.35,
        WP_PLASMAGUN => 0.5,
        WP_BFG if dist < 150.0 => 0.05,
        WP_BFG if dist <= 220.0 => 0.85,
        WP_BFG if dist <= LIGHTNING_RANGE => 1.25,
        WP_BFG => 0.85,
        _ => 0.0,
    }
}

/// Computes range-band, splash self-damage safety, underwater, and Quad Damage
/// score multiplier for a single weapon.
fn weapon_tactical_multiplier(weapon: usize, ctx: &BotCombatContext) -> f32 {
    if weapon == WP_LIGHTNING && ctx.underwater {
        return 0.0;
    }

    let dist = if ctx.enemy_dist.is_finite() {
        ctx.enemy_dist.max(0.0)
    } else {
        distance_3d(ctx.my_origin, ctx.enemy_origin)
    };
    let base_mult = weapon_range_multiplier(weapon, dist);

    if !ctx.has_quad {
        return base_mult;
    }

    // With Quad Damage active, self-splash damage is tripled; penalize close
    // explosive weapons heavily and slightly favor safe rapid-fire/hitscan arms.
    match weapon {
        WP_ROCKET_LAUNCHER | WP_GRENADE_LAUNCHER | WP_BFG if dist < 220.0 => base_mult * 0.2,
        WP_MACHINEGUN | WP_SHOTGUN | WP_LIGHTNING | WP_PLASMAGUN => base_mult * 1.15,
        _ => base_mult,
    }
}

/// Chooses the best owned combat weapon for `ctx` given character weights `prefs`
/// (`BotChooseWeapon` in `code/game/ai_dmq3.c`).
///
/// Enforces:
/// - weapon ownership (`ctx.owned_weapons_mask`) and available ammo (`> 0` or `-1`,
///   with [`WP_GAUNTLET`] always usable without ammo),
/// - underwater Lightning Gun safety exclusion (`ctx.underwater` disqualifies [`WP_LIGHTNING`]),
/// - point-blank splash self-damage safety for [`WP_ROCKET_LAUNCHER`],
///   [`WP_GRENADE_LAUNCHER`], and [`WP_BFG`] (amplified when `ctx.has_quad` is set),
/// - authentic range preferences: Gauntlet at melee (`<= 60`), Shotgun at close
///   (`<= 220`), Rocket/Plasma at mid (`<= 768`), Railgun/Machinegun at long (`> 768`).
///
/// Falls back to [`WP_GAUNTLET`] when owned weapons have no ammunition, or
/// [`WP_NONE`] if no weapons are owned at all.
#[must_use]
pub fn choose_best_weapon(ctx: &BotCombatContext, prefs: &BotWeaponPrefs) -> usize {
    let mut best_weapon = WP_NONE;
    let mut best_score = 0.0_f32;

    for weapon in WP_GAUNTLET..BOT_WEAPON_WEIGHT_COUNT {
        if (ctx.owned_weapons_mask & weapon_bit(weapon)) == 0 {
            continue;
        }
        if !weapon_has_ammo(weapon, &ctx.ammo) {
            continue;
        }
        let score = prefs.weight(weapon) * weapon_tactical_multiplier(weapon, ctx);
        if score > best_score {
            best_score = score;
            best_weapon = weapon;
        }
    }

    if best_weapon != WP_NONE {
        return best_weapon;
    }

    if ctx.owned_weapons_mask == 0 {
        WP_NONE
    } else {
        WP_GAUNTLET
    }
}

/// Solves `|rel_pos + target_vel * t|^2 = (proj_speed * t)^2` for the smallest
/// positive intercept time `t` in seconds, falling back to `|rel_pos| / proj_speed`.
fn analytical_intercept_time(rel_pos: [f32; 3], target_vel: [f32; 3], proj_speed: f32) -> f32 {
    if proj_speed <= 0.0 {
        return 0.0;
    }

    let dist = vector_length(&rel_pos);
    let linear_t = (dist / proj_speed).clamp(0.0, MAX_LEAD_TIME_SECS);

    let speed_f64 = f64::from(proj_speed);
    let a = f64::from(dot_product(&target_vel, &target_vel)) - speed_f64 * speed_f64;
    let b = 2.0_f64 * f64::from(dot_product(&rel_pos, &target_vel));
    let c = f64::from(dot_product(&rel_pos, &rel_pos));

    if a.abs() < 1.0e-6_f64 {
        if b < -1.0e-6_f64 {
            return f64_to_f32((-c / b).clamp(0.0_f64, f64::from(MAX_LEAD_TIME_SECS)));
        }
        return linear_t;
    }

    let discriminant = b * b - 4.0_f64 * a * c;
    if discriminant < 0.0_f64 {
        return linear_t;
    }

    let sqrt_disc = discriminant.sqrt();
    let t1 = (-b - sqrt_disc) / (2.0_f64 * a);
    let t2 = (-b + sqrt_disc) / (2.0_f64 * a);

    let best = match (t1 > 0.0_f64, t2 > 0.0_f64) {
        (true, true) => t1.min(t2),
        (true, false) => t1,
        (false, true) => t2,
        (false, false) => return linear_t,
    };

    f64_to_f32(best.clamp(0.0_f64, f64::from(MAX_LEAD_TIME_SECS)))
}

/// Computes ballistic elevation aim direction for a gravity-affected grenade
/// launched at `speed` under [`DEFAULT_GRAVITY`] toward `delta`.
fn grenade_arc_direction(delta: [f32; 3], speed: f32) -> [f32; 3] {
    let horiz = delta[0].hypot(delta[1]);
    if horiz <= 1.0e-3_f32 {
        return delta;
    }

    let v = f64::from(speed);
    let v2 = v * v;
    let v4 = v2 * v2;
    let g = f64::from(DEFAULT_GRAVITY);
    let r = f64::from(horiz);
    let dz = f64::from(delta[2]);

    let disc = v4 - g * (g * r * r + 2.0_f64 * dz * v2);
    let aim_z = if disc >= 0.0_f64 {
        // Low-arc exact ballistic elevation: tan(theta) = (v^2 - sqrt(disc)) / (g * r).
        let tan_theta = (v2 - disc.sqrt()) / (g * r);
        f64_to_f32(r * tan_theta)
    } else {
        // Target beyond direct ballistic range: lob at 45 degrees upward.
        horiz
    };

    [delta[0], delta[1], aim_z]
}

/// Computes ideal `[pitch, yaw, roll]` aim angles in degrees from `shooter_eye`
/// to a target at `target_pos` moving at `target_vel` (`BotAimAtEnemy` in `ai_dmq3.c`).
///
/// - Projectile weapons apply analytical intercept lead scaled linearly by `skill`
///   in `1.0..=5.0` (`skill = 1.0` produces zero velocity lead; `skill = 5.0`
///   produces exact analytical intercept):
///   - [`WP_ROCKET_LAUNCHER`]: `900 u/s`
///   - [`WP_PLASMAGUN`]: `2000 u/s`
///   - [`WP_BFG`]: `2000 u/s`
///   - [`WP_GRENADE_LAUNCHER`]: `700 u/s` plus parabolic gravity pitch arc
///     ([`DEFAULT_GRAVITY`] = `800 u/s^2`, negative pitch aims upward in Q3A).
/// - Instant hitscan and melee weapons ([`WP_RAILGUN`], [`WP_MACHINEGUN`],
///   [`WP_SHOTGUN`], [`WP_LIGHTNING`], [`WP_GAUNTLET`]) aim directly at `target_pos`.
#[must_use]
pub fn compute_lead_aim_angles(
    shooter_eye: [f32; 3],
    target_pos: [f32; 3],
    target_vel: [f32; 3],
    weapon: usize,
    skill: f32,
) -> [f32; 3] {
    let clamped_skill = if skill.is_finite() {
        skill.clamp(MIN_BOT_SKILL, MAX_BOT_SKILL)
    } else {
        DEFAULT_BOT_SKILL
    };
    let lead_scale = (clamped_skill - MIN_BOT_SKILL) / (MAX_BOT_SKILL - MIN_BOT_SKILL);

    let rel_pos = vector_subtract(&target_pos, &shooter_eye);
    let proj_speed = weapon_projectile_speed(weapon);

    let predicted_pos = if proj_speed > 0.0 && lead_scale > 0.0 {
        let flight_time = analytical_intercept_time(rel_pos, target_vel, proj_speed);
        vector_ma(&target_pos, flight_time * lead_scale, &target_vel)
    } else {
        target_pos
    };

    let aim_delta = vector_subtract(&predicted_pos, &shooter_eye);
    let final_dir = if weapon == WP_GRENADE_LAUNCHER {
        grenade_arc_direction(aim_delta, proj_speed)
    } else {
        aim_delta
    };

    direction_to_view_angles(final_dir)
}

// ---------------------------------------------------------------------------
// Section 2: DM Node State Machine (`ai_dmnet.c`)
// ---------------------------------------------------------------------------

/// High-level deathmatch bot AI finite-state machine node (`code/game/ai_dmnet.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DmAiNode {
    /// Post-match scoreboard intermission (`AINode_Intermission`).
    Intermission,
    /// Spectator / observer mode (`AINode_Observer`).
    Observer,
    /// Navigating toward a long-term goal or contested timed item (`AINode_Seek_LTG`).
    #[default]
    SeekLtg,
    /// Detouring to a nearby opportunistic item out of combat (`AINode_Seek_NBG`).
    SeekNbg,
    /// Actively engaging a visible opponent (`AINode_Battle_Fight`).
    BattleFight,
    /// Pursuing an opponent's last known position after losing sight (`AINode_Battle_Chase`).
    BattleChase,
    /// Disengaging toward supplies or cover while low on health (`AINode_Battle_Retreat`).
    BattleRetreat,
    /// Detouring to an opportunistic nearby item during combat (`AINode_Battle_NBG`).
    BattleNbg,
}

impl DmAiNode {
    /// Returns `true` when this node is one of the four active battle states.
    #[must_use]
    pub const fn is_battle(self) -> bool {
        matches!(
            self,
            Self::BattleFight | Self::BattleChase | Self::BattleRetreat | Self::BattleNbg
        )
    }
}

/// Respawn timer entry tracked by a deathmatch bot for contesting major map items
/// (Mega Health 35s, Red Armor 25s, Quad Damage 120s).
#[derive(Clone, Debug, PartialEq)]
pub struct BotItemTimer {
    /// Canonical item display name (e.g. `"Mega Health"`, `"Red Armor"`, `"Quad Damage"`).
    pub item_name: String,
    /// World-space origin of the item spawn point.
    pub origin: [f32; 3],
    /// Server match timestamp in milliseconds when the item next respawns.
    pub respawn_at_ms: i32,
    /// Relative tactical contesting priority (higher values take precedence).
    pub priority: f32,
}

impl BotItemTimer {
    /// Creates a Mega Health item timer (`35_000 ms` respawn delay from `picked_up_at_ms`).
    #[must_use]
    pub fn mega_health(origin: [f32; 3], picked_up_at_ms: i32) -> Self {
        Self {
            item_name: "Mega Health".to_owned(),
            origin,
            respawn_at_ms: picked_up_at_ms.saturating_add(MEGA_HEALTH_RESPAWN_MS),
            priority: 90.0,
        }
    }

    /// Creates a Red / Heavy Armor item timer (`25_000 ms` respawn delay from `picked_up_at_ms`).
    #[must_use]
    pub fn red_armor(origin: [f32; 3], picked_up_at_ms: i32) -> Self {
        Self {
            item_name: "Red Armor".to_owned(),
            origin,
            respawn_at_ms: picked_up_at_ms.saturating_add(RED_ARMOR_RESPAWN_MS),
            priority: 85.0,
        }
    }

    /// Creates a Quad Damage item timer (`120_000 ms` respawn delay from `picked_up_at_ms`).
    #[must_use]
    pub fn quad_damage(origin: [f32; 3], picked_up_at_ms: i32) -> Self {
        Self {
            item_name: "Quad Damage".to_owned(),
            origin,
            respawn_at_ms: picked_up_at_ms.saturating_add(QUAD_DAMAGE_RESPAWN_MS),
            priority: 100.0,
        }
    }

    /// Returns the authentic Q3A respawn delay in milliseconds for known major item names.
    #[must_use]
    pub fn standard_respawn_ms(item_name: &str) -> Option<i32> {
        let lower = item_name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "mega health" | "megahealth" | "item_health_mega" => Some(MEGA_HEALTH_RESPAWN_MS),
            "red armor" | "heavy armor" | "yellow armor" | "armor combat" | "item_armor_body"
            | "item_armor_combat" => Some(RED_ARMOR_RESPAWN_MS),
            "quad damage" | "quad" | "item_quad" | "battle suit" | "regeneration" | "haste"
            | "invisibility" | "flight" => Some(QUAD_DAMAGE_RESPAWN_MS),
            _ => None,
        }
    }

    /// Returns milliseconds remaining until this item respawns (clamped at `0`).
    #[must_use]
    pub const fn ms_until_respawn(&self, now_ms: i32) -> i32 {
        let remaining = self.respawn_at_ms.saturating_sub(now_ms);
        if remaining > 0 { remaining } else { 0 }
    }

    /// Returns `true` when `now_ms` is within `lead_window_ms` of this item's respawn
    /// (or the item is already up and ready to collect).
    #[must_use]
    pub const fn is_ready_to_contest(&self, now_ms: i32, lead_window_ms: i32) -> bool {
        let window = if lead_window_ms > 0 {
            lead_window_ms
        } else {
            0
        };
        now_ms >= self.respawn_at_ms.saturating_sub(window)
    }

    /// Advances `respawn_at_ms` after the item is picked up at `picked_up_at_ms`.
    pub const fn record_pickup(&mut self, picked_up_at_ms: i32, respawn_delay_ms: i32) {
        let delay = if respawn_delay_ms > 0 {
            respawn_delay_ms
        } else {
            0
        };
        self.respawn_at_ms = picked_up_at_ms.saturating_add(delay);
    }
}

/// High-level match participation state perceived by the deathmatch AI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MatchPlayState {
    /// Active live deathmatch play.
    #[default]
    Active,
    /// Bot is spectating / observing (`BotIsObserver`).
    Observer,
    /// Server is in post-match intermission (`BotIntermission`).
    Intermission,
}

/// Snapshot of the bot's primary enemy target for [`DmNetState::step_dm_node`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DmEnemySnapshot {
    /// Server entity number of the enemy player.
    pub entity_num: i32,
    /// Current world-space origin of the enemy.
    pub origin: [f32; 3],
    /// Current linear velocity of the enemy in units per second.
    pub velocity: [f32; 3],
    /// Whether the bot currently has unobstructed line of sight to this enemy.
    pub visible: bool,
    /// Whether this enemy is currently alive.
    pub alive: bool,
}

impl Default for DmEnemySnapshot {
    fn default() -> Self {
        Self {
            entity_num: -1,
            origin: [0.0; 3],
            velocity: [0.0; 3],
            visible: false,
            alive: true,
        }
    }
}

/// Navigation goal item perceived by the deathmatch AI (`bot_goal_t` subset).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DmGoalItem {
    /// Display name of the goal item or waypoint.
    pub name: String,
    /// World-space origin of the goal.
    pub origin: [f32; 3],
    /// Priority score of this goal.
    pub priority: f32,
}

/// Sensory snapshot passed to [`DmNetState::step_dm_node`].
#[derive(Clone, Debug, PartialEq)]
pub struct DmPerception {
    /// Current match play mode (active, observer, or intermission).
    pub play_state: MatchPlayState,
    /// Bot's current world origin.
    pub origin: [f32; 3],
    /// Bot's current health points.
    pub health: i32,
    /// Bot's current armor points.
    pub armor: i32,
    /// Bitmask of owned weapons (`1 << WP_*`).
    pub owned_weapons_mask: i32,
    /// Ammunition counts indexed by `WP_*` (`-1` denotes infinite ammo).
    pub ammo: [i32; 16],
    /// Whether the bot currently holds Quad Damage.
    pub has_quad: bool,
    /// Whether the bot is currently submerged underwater.
    pub underwater: bool,
    /// Current primary enemy snapshot, if any.
    pub enemy: Option<DmEnemySnapshot>,
    /// Current long-term navigation goal (`LTG`), if any.
    pub ltg_goal: Option<DmGoalItem>,
    /// Current nearby opportunistic navigation goal (`NBG`), if any.
    pub nbg_goal: Option<DmGoalItem>,
}

impl Default for DmPerception {
    fn default() -> Self {
        let mut ammo = [0_i32; 16];
        ammo[WP_GAUNTLET] = -1;
        ammo[WP_MACHINEGUN] = 100;
        Self {
            play_state: MatchPlayState::Active,
            origin: [0.0; 3],
            health: 100,
            armor: 0,
            owned_weapons_mask: weapon_bit(WP_GAUNTLET) | weapon_bit(WP_MACHINEGUN),
            ammo,
            has_quad: false,
            underwater: false,
            enemy: None,
            ltg_goal: None,
            nbg_goal: None,
        }
    }
}

/// Action output emitted by [`DmNetState::step_dm_node`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DmNodeAction {
    /// Resulting AI state machine node after this step.
    pub node: DmAiNode,
    /// World-space destination origin the bot should navigate toward, if any.
    pub goal_origin: Option<[f32; 3]>,
    /// Label of the active goal (e.g. `"Quad Damage"`, `"Mega Health"`, or enemy chase).
    pub goal_label: Option<String>,
    /// Best `WP_*` weapon index chosen for the current combat context.
    pub selected_weapon: usize,
    /// Whether the bot should engage / fire at its visible opponent.
    pub should_fire: bool,
    /// Whether the bot should execute a rocket jump to reach `goal_origin`.
    pub should_rocket_jump: bool,
}

/// Parameters evaluated by [`should_rocket_jump`] (`BotCanAndWantsToRocketJump`
/// plus vertical target reachability).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RocketJumpContext {
    /// Bot's current world origin.
    pub my_origin: [f32; 3],
    /// Destination ledge or item world origin.
    pub target_origin: [f32; 3],
    /// Bot's current health points (must be `> 60`).
    pub health: i32,
    /// Bitmask of owned weapons (`1 << WP_*`).
    pub owned_weapons_mask: i32,
    /// Current rocket launcher ammunition (`> 0` or `-1` for infinite).
    pub rocket_ammo: i32,
    /// Whether the bot holds Quad Damage (disables rocket jumping to prevent suicide).
    pub has_quad: bool,
    /// Whether the bot is submerged underwater.
    pub underwater: bool,
}

/// Evaluates whether the bot can and should perform a rocket jump to reach
/// `ctx.target_origin` (`BotCanAndWantsToRocketJump` in `code/game/ai_dmq3.c`).
///
/// Requires:
/// - `ctx.health > 60`,
/// - no Quad Damage and not underwater,
/// - [`WP_ROCKET_LAUNCHER`] owned with available ammo (`> 0` or `-1`),
/// - target elevation in `[64.0, 320.0]` world units above the bot and within
///   `400.0` units horizontally.
#[must_use]
pub fn should_rocket_jump(ctx: &RocketJumpContext) -> bool {
    if ctx.health <= ROCKET_JUMP_MIN_HEALTH || ctx.has_quad || ctx.underwater {
        return false;
    }
    if (ctx.owned_weapons_mask & weapon_bit(WP_ROCKET_LAUNCHER)) == 0 {
        return false;
    }
    if !(ctx.rocket_ammo > 0 || ctx.rocket_ammo == -1) {
        return false;
    }

    let dz = ctx.target_origin[2] - ctx.my_origin[2];
    if !dz.is_finite() || !(ROCKET_JUMP_MIN_HEIGHT..=ROCKET_JUMP_MAX_HEIGHT).contains(&dz) {
        return false;
    }

    let dx = ctx.target_origin[0] - ctx.my_origin[0];
    let dy = ctx.target_origin[1] - ctx.my_origin[1];
    let horiz = dx.hypot(dy);
    horiz.is_finite() && horiz <= ROCKET_JUMP_MAX_HORIZ_DIST
}

/// Stateful deathmatch AI node controller (`code/game/ai_dmnet.c`).
///
/// Tracks node transitions, timed item respawns, enemy lost-sight memory,
/// chase expiration, nearby-goal timeouts, and weapon preferences.
#[derive(Clone, Debug, PartialEq)]
pub struct DmNetState {
    /// Current active deathmatch AI node.
    pub node: DmAiNode,
    /// Per-weapon preference weights consulted during combat weapon selection.
    pub weapon_prefs: BotWeaponPrefs,
    /// Tracked timers for high-value respawning items (Mega Health, Red Armor, Quad).
    pub item_timers: Vec<BotItemTimer>,
    /// Health threshold below which the bot retreats when lacking strong armor.
    pub retreat_health_threshold: i32,
    /// Maximum chase duration in milliseconds after losing enemy sight (`10_000 ms`).
    pub chase_timeout_ms: i32,
    /// Lost-sight memory duration in milliseconds during `BattleRetreat` (`4_000 ms`).
    pub retreat_lost_sight_ms: i32,
    /// Lead window in milliseconds before respawn to begin contesting a timed item.
    pub item_contest_window_ms: i32,
    /// Maximum distance in world units for taking an opportunistic `NBG` detour.
    pub nbg_range: f32,
    /// Last observed world origin of the current enemy.
    pub last_enemy_origin: Option<[f32; 3]>,
    /// Match timestamp in milliseconds when the enemy was last visible.
    pub last_enemy_seen_ms: Option<i32>,
    /// Match timestamp in milliseconds when `BattleChase` began.
    pub chase_started_ms: Option<i32>,
    /// Match timestamp in milliseconds when the active `NBG` detour expires.
    pub nbg_expires_at_ms: Option<i32>,
    /// Server entity number of the currently tracked enemy, if any.
    pub active_enemy: Option<i32>,
}

impl Default for DmNetState {
    fn default() -> Self {
        Self::new()
    }
}

impl DmNetState {
    /// Creates a fresh [`DmNetState`] starting in [`DmAiNode::SeekLtg`] with
    /// authentic Quake III Arena defaults.
    #[must_use]
    pub fn new() -> Self {
        Self {
            node: DmAiNode::SeekLtg,
            weapon_prefs: BotWeaponPrefs::default(),
            item_timers: Vec::new(),
            retreat_health_threshold: DEFAULT_RETREAT_HEALTH,
            chase_timeout_ms: DEFAULT_CHASE_TIMEOUT_MS,
            retreat_lost_sight_ms: DEFAULT_RETREAT_LOST_SIGHT_MS,
            item_contest_window_ms: DEFAULT_ITEM_CONTEST_WINDOW_MS,
            nbg_range: DEFAULT_NBG_RANGE,
            last_enemy_origin: None,
            last_enemy_seen_ms: None,
            chase_started_ms: None,
            nbg_expires_at_ms: None,
            active_enemy: None,
        }
    }

    /// Registers or updates a tracked [`BotItemTimer`].
    ///
    /// If an entry with the same item name (case-insensitive) already exists
    /// within `32.0` units of `timer.origin`, it is updated in place.
    pub fn register_item_timer(&mut self, timer: BotItemTimer) {
        if let Some(existing) = self.item_timers.iter_mut().find(|entry| {
            entry.item_name.eq_ignore_ascii_case(&timer.item_name)
                && distance_3d(entry.origin, timer.origin) <= 32.0
        }) {
            *existing = timer;
        } else {
            self.item_timers.push(timer);
        }
    }

    /// Returns the highest-priority tracked [`BotItemTimer`] ready to contest at
    /// `now_ms` (within [`Self::item_contest_window_ms`] of respawning or already up).
    #[must_use]
    pub fn next_contested_item(&self, now_ms: i32) -> Option<&BotItemTimer> {
        let mut best: Option<&BotItemTimer> = None;
        for timer in &self.item_timers {
            if !timer.is_ready_to_contest(now_ms, self.item_contest_window_ms) {
                continue;
            }
            let is_better = match best {
                None => true,
                Some(current) => {
                    timer.priority > current.priority
                        || ((timer.priority - current.priority).abs() <= f32::EPSILON
                            && timer.respawn_at_ms < current.respawn_at_ms)
                }
            };
            if is_better {
                best = Some(timer);
            }
        }
        best
    }

    /// Evaluates whether the bot wants to disengage from combat (`BotWantsToRetreat`).
    #[must_use]
    pub fn wants_to_retreat(&self, perception: &DmPerception) -> bool {
        if perception.has_quad {
            return perception.health <= 20;
        }
        let effective_hp = perception.health.saturating_add(perception.armor / 2);
        if perception.health <= self.retreat_health_threshold && effective_hp < 50 {
            return true;
        }

        // Retreat if out of ranged ammo against a distant opponent.
        let has_ranged_ammo = (WP_MACHINEGUN..BOT_WEAPON_WEIGHT_COUNT).any(|wp| {
            (perception.owned_weapons_mask & weapon_bit(wp)) != 0
                && weapon_has_ammo(wp, &perception.ammo)
        });
        if !has_ranged_ammo
            && let Some(enemy) = perception.enemy
            && enemy.alive
            && distance_3d(perception.origin, enemy.origin) > 120.0
        {
            return true;
        }

        false
    }

    /// Evaluates rocket-jump eligibility for reaching `target_origin` from `perception`.
    #[must_use]
    pub fn should_rocket_jump(&self, perception: &DmPerception, target_origin: [f32; 3]) -> bool {
        let ctx = RocketJumpContext {
            my_origin: perception.origin,
            target_origin,
            health: perception.health,
            owned_weapons_mask: perception.owned_weapons_mask,
            rocket_ammo: perception.ammo[WP_ROCKET_LAUNCHER],
            has_quad: perception.has_quad,
            underwater: perception.underwater,
        };
        should_rocket_jump(&ctx)
    }

    /// Clears transient enemy-tracking and chase timers.
    fn clear_enemy_tracking(&mut self) {
        self.active_enemy = None;
        self.last_enemy_origin = None;
        self.last_enemy_seen_ms = None;
        self.chase_started_ms = None;
    }

    /// Returns `true` if `perception.nbg_goal` is an unreached item within [`Self::nbg_range`].
    fn has_reachable_nbg(&self, perception: &DmPerception) -> bool {
        let Some(nbg) = perception.nbg_goal.as_ref() else {
            return false;
        };
        let dist = distance_3d(perception.origin, nbg.origin);
        dist > NBG_ARRIVAL_RADIUS && dist <= self.nbg_range
    }

    /// Returns `true` if the active `NBG` detour has completed, vanished, or timed out.
    fn nbg_finished(&self, perception: &DmPerception, now_ms: i32) -> bool {
        let Some(nbg) = perception.nbg_goal.as_ref() else {
            return true;
        };
        if distance_3d(perception.origin, nbg.origin) <= NBG_ARRIVAL_RADIUS {
            return true;
        }
        self.nbg_expires_at_ms
            .is_some_and(|expires_at| now_ms >= expires_at)
    }

    /// Selects the highest-priority long-term destination (contested timed item or `ltg_goal`).
    fn resolve_ltg_destination(
        &self,
        perception: &DmPerception,
        now_ms: i32,
    ) -> (Option<[f32; 3]>, Option<String>) {
        let contested = self.next_contested_item(now_ms);
        match (contested, perception.ltg_goal.as_ref()) {
            (Some(timer), Some(ltg)) => {
                if timer.priority >= ltg.priority {
                    (Some(timer.origin), Some(timer.item_name.clone()))
                } else {
                    (Some(ltg.origin), Some(ltg.name.clone()))
                }
            }
            (Some(timer), None) => (Some(timer.origin), Some(timer.item_name.clone())),
            (None, Some(ltg)) => (Some(ltg.origin), Some(ltg.name.clone())),
            (None, None) => (None, None),
        }
    }

    /// Advances `self.node` for a live match tick based on enemy visibility and combat posture.
    fn transition_active_node(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        match self.node {
            DmAiNode::Intermission | DmAiNode::Observer => {
                self.node = DmAiNode::SeekLtg;
            }
            DmAiNode::SeekLtg => self.transition_from_seek_ltg(perception, now_ms, sight, posture),
            DmAiNode::SeekNbg => self.transition_from_seek_nbg(perception, now_ms, sight, posture),
            DmAiNode::BattleFight => self.transition_from_battle_fight(now_ms, sight, posture),
            DmAiNode::BattleChase => {
                self.transition_from_battle_chase(perception, now_ms, sight, posture);
            }
            DmAiNode::BattleRetreat => {
                self.transition_from_battle_retreat(perception, now_ms, sight, posture);
            }
            DmAiNode::BattleNbg => {
                self.transition_from_battle_nbg(perception, now_ms, sight, posture);
            }
        }
    }

    fn transition_from_seek_ltg(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        if sight == EnemySightState::Visible {
            self.node = posture.engage_node();
        } else if self.has_reachable_nbg(perception) {
            self.nbg_expires_at_ms = Some(now_ms.saturating_add(DEFAULT_NBG_DURATION_MS));
            self.node = DmAiNode::SeekNbg;
        }
    }

    fn transition_from_seek_nbg(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        if sight == EnemySightState::Visible {
            match posture {
                CombatPosture::Retreat => {
                    self.node = if self.nbg_finished(perception, now_ms) {
                        self.nbg_expires_at_ms = None;
                        DmAiNode::BattleRetreat
                    } else {
                        DmAiNode::BattleNbg
                    };
                }
                CombatPosture::Fight => {
                    self.nbg_expires_at_ms = None;
                    self.node = DmAiNode::BattleFight;
                }
            }
        } else if self.nbg_finished(perception, now_ms) {
            self.nbg_expires_at_ms = None;
            self.node = DmAiNode::SeekLtg;
        }
    }

    fn transition_from_battle_fight(
        &mut self,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        match sight {
            EnemySightState::Absent => {
                self.clear_enemy_tracking();
                self.node = DmAiNode::SeekLtg;
            }
            EnemySightState::Hidden => match posture {
                CombatPosture::Retreat => self.node = DmAiNode::BattleRetreat,
                CombatPosture::Fight => {
                    self.chase_started_ms = Some(now_ms);
                    self.node = DmAiNode::BattleChase;
                }
            },
            EnemySightState::Visible => {
                if posture == CombatPosture::Retreat {
                    self.node = DmAiNode::BattleRetreat;
                }
            }
        }
    }

    fn transition_from_battle_chase(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        match sight {
            EnemySightState::Absent => {
                self.clear_enemy_tracking();
                self.node = DmAiNode::SeekLtg;
            }
            EnemySightState::Visible => {
                self.chase_started_ms = None;
                self.node = posture.engage_node();
            }
            EnemySightState::Hidden => {
                if posture == CombatPosture::Retreat {
                    self.chase_started_ms = None;
                    self.node = DmAiNode::BattleRetreat;
                    return;
                }
                let chase_start = self.chase_started_ms.unwrap_or(now_ms);
                let chase_timed_out = now_ms.saturating_sub(chase_start) >= self.chase_timeout_ms;
                let reached_last_pos = self.last_enemy_origin.is_none_or(|last_pos| {
                    distance_3d(perception.origin, last_pos) <= CHASE_ARRIVAL_RADIUS
                });
                if chase_timed_out || reached_last_pos {
                    self.clear_enemy_tracking();
                    self.node = DmAiNode::SeekLtg;
                } else if self.has_reachable_nbg(perception) {
                    self.nbg_expires_at_ms = Some(now_ms.saturating_add(DEFAULT_NBG_DURATION_MS));
                    self.node = DmAiNode::BattleNbg;
                }
            }
        }
    }

    fn transition_from_battle_retreat(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        if sight == EnemySightState::Absent {
            self.clear_enemy_tracking();
            self.node = DmAiNode::SeekLtg;
            return;
        }
        if posture == CombatPosture::Fight {
            if sight == EnemySightState::Visible {
                self.node = DmAiNode::BattleFight;
            } else {
                self.chase_started_ms = Some(now_ms);
                self.node = DmAiNode::BattleChase;
            }
            return;
        }
        let lost_sight_elapsed = self
            .last_enemy_seen_ms
            .map_or(self.retreat_lost_sight_ms, |seen| {
                now_ms.saturating_sub(seen)
            });
        if sight == EnemySightState::Hidden && lost_sight_elapsed >= self.retreat_lost_sight_ms {
            self.clear_enemy_tracking();
            self.node = DmAiNode::SeekLtg;
        } else if self.has_reachable_nbg(perception) {
            self.nbg_expires_at_ms = Some(now_ms.saturating_add(DEFAULT_NBG_DURATION_MS));
            self.node = DmAiNode::BattleNbg;
        }
    }

    fn transition_from_battle_nbg(
        &mut self,
        perception: &DmPerception,
        now_ms: i32,
        sight: EnemySightState,
        posture: CombatPosture,
    ) {
        if sight == EnemySightState::Absent {
            self.clear_enemy_tracking();
            if self.nbg_finished(perception, now_ms) {
                self.nbg_expires_at_ms = None;
                self.node = DmAiNode::SeekLtg;
            } else {
                self.node = DmAiNode::SeekNbg;
            }
        } else if self.nbg_finished(perception, now_ms) {
            self.nbg_expires_at_ms = None;
            if posture == CombatPosture::Retreat {
                self.node = DmAiNode::BattleRetreat;
            } else if sight == EnemySightState::Visible {
                self.node = DmAiNode::BattleFight;
            } else {
                self.chase_started_ms = Some(now_ms);
                self.node = DmAiNode::BattleChase;
            }
        }
    }

    /// Synthesizes the [`DmNodeAction`] corresponding to the post-transition `self.node`.
    fn build_node_action(
        &self,
        perception: &DmPerception,
        now_ms: i32,
        live_enemy: Option<DmEnemySnapshot>,
    ) -> DmNodeAction {
        let (goal_origin, goal_label) = match self.node {
            DmAiNode::Intermission | DmAiNode::Observer => (None, None),
            DmAiNode::SeekLtg | DmAiNode::BattleRetreat => {
                self.resolve_ltg_destination(perception, now_ms)
            }
            DmAiNode::SeekNbg | DmAiNode::BattleNbg => {
                perception.nbg_goal.as_ref().map_or((None, None), |nbg| {
                    (Some(nbg.origin), Some(nbg.name.clone()))
                })
            }
            DmAiNode::BattleFight => live_enemy.map_or((self.last_enemy_origin, None), |enemy| {
                (Some(enemy.origin), Some("enemy".to_owned()))
            }),
            DmAiNode::BattleChase => (
                self.last_enemy_origin,
                self.last_enemy_origin.map(|_| "chase_enemy".to_owned()),
            ),
        };

        let combat_ctx = match live_enemy {
            Some(enemy) => BotCombatContext {
                enemy_dist: distance_3d(perception.origin, enemy.origin),
                enemy_vel: enemy.velocity,
                my_origin: perception.origin,
                enemy_origin: enemy.origin,
                owned_weapons_mask: perception.owned_weapons_mask,
                ammo: perception.ammo,
                has_quad: perception.has_quad,
                underwater: perception.underwater,
            },
            None => BotCombatContext {
                enemy_dist: 400.0,
                enemy_vel: [0.0; 3],
                my_origin: perception.origin,
                enemy_origin: goal_origin.unwrap_or(perception.origin),
                owned_weapons_mask: perception.owned_weapons_mask,
                ammo: perception.ammo,
                has_quad: perception.has_quad,
                underwater: perception.underwater,
            },
        };

        let selected_weapon = choose_best_weapon(&combat_ctx, &self.weapon_prefs);
        let should_fire = live_enemy.is_some_and(|enemy| enemy.visible)
            && matches!(
                self.node,
                DmAiNode::BattleFight | DmAiNode::BattleRetreat | DmAiNode::BattleNbg
            );
        let rocket_jump =
            goal_origin.is_some_and(|target| self.should_rocket_jump(perception, target));

        DmNodeAction {
            node: self.node,
            goal_origin,
            goal_label,
            selected_weapon,
            should_fire,
            should_rocket_jump: rocket_jump,
        }
    }

    /// Advances the deathmatch AI node state machine by one think tick at `now_ms`
    /// and returns the resulting [`DmNodeAction`].
    pub fn step_dm_node(&mut self, perception: &DmPerception, now_ms: i32) -> DmNodeAction {
        match perception.play_state {
            MatchPlayState::Observer => {
                self.node = DmAiNode::Observer;
                self.clear_enemy_tracking();
                self.nbg_expires_at_ms = None;
                return DmNodeAction {
                    node: DmAiNode::Observer,
                    selected_weapon: WP_NONE,
                    ..DmNodeAction::default()
                };
            }
            MatchPlayState::Intermission => {
                self.node = DmAiNode::Intermission;
                self.clear_enemy_tracking();
                self.nbg_expires_at_ms = None;
                return DmNodeAction {
                    node: DmAiNode::Intermission,
                    selected_weapon: WP_NONE,
                    ..DmNodeAction::default()
                };
            }
            MatchPlayState::Active => {
                if matches!(self.node, DmAiNode::Observer | DmAiNode::Intermission) {
                    self.node = DmAiNode::SeekLtg;
                }
            }
        }

        let live_enemy = perception.enemy.filter(|enemy| enemy.alive);
        let sight = match live_enemy {
            Some(enemy) if enemy.visible => {
                self.active_enemy = Some(enemy.entity_num);
                self.last_enemy_origin = Some(enemy.origin);
                self.last_enemy_seen_ms = Some(now_ms);
                EnemySightState::Visible
            }
            Some(_) => EnemySightState::Hidden,
            None => EnemySightState::Absent,
        };
        let posture = if self.wants_to_retreat(perception) {
            CombatPosture::Retreat
        } else {
            CombatPosture::Fight
        };

        self.transition_active_node(perception, now_ms, sight, posture);
        self.build_node_action(perception, now_ms, live_enemy)
    }
}

/// Internal enemy visibility classification for node transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnemySightState {
    Absent,
    Hidden,
    Visible,
}

/// Internal combat posture classification for node transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CombatPosture {
    Fight,
    Retreat,
}

impl CombatPosture {
    const fn engage_node(self) -> DmAiNode {
        match self {
            Self::Fight => DmAiNode::BattleFight,
            Self::Retreat => DmAiNode::BattleRetreat,
        }
    }
}

// ---------------------------------------------------------------------------
// Section 3: Bot Chat Triggers (`ai_chat.c`)
// ---------------------------------------------------------------------------

/// High-level bot chat trigger category ported from `code/game/ai_chat.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotChatEvent {
    /// Bot entered the arena (`BotChat_EnterGame` -> `"game_enter"`).
    EnterGame,
    /// Bot is leaving the arena (`BotChat_ExitGame` -> `"game_exit"`).
    ExitGame,
    /// Match level started (`BotChat_StartLevel` -> `"level_start"`).
    StartLevel,
    /// Match level ended (`BotChat_EndLevel` -> `"level_end_win"`, `"level_end_lose"`, `"level_end"`).
    EndLevel,
    /// Bot was hit without dying (`BotChat_HitNoDeath` / `BotChat_HitTalking`).
    HitNoDeath,
    /// Bot damaged an enemy without killing them (`BotChat_HitNoKill` -> `"hit_nokill"`).
    HitNoKill,
    /// Bot killed an opponent (`BotChat_Kill` -> `"kill_rail"`, `"kill_gauntlet"`, etc.).
    Kill,
    /// Bot was killed or died to a hazard (`BotChat_Death` -> `"death_lava"`, `"death_rail"`, etc.).
    Death,
    /// Periodic idle banter (`BotChat_Random` -> `"random_misc"` or `"random_insult"`).
    Random,
    /// Explicit sportsmanship praise (`"kill_praise"`).
    Praise,
    /// Explicit competitive taunt/insult (`"kill_insult"`).
    Insult,
}

/// Specific kill, death, or match-outcome style passed to
/// [`BotChatGate::evaluate_chat_trigger`] (replaces raw boolean flags with
/// type-safe Quake III Arena chat specializations).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KillStyle {
    /// Generic kill/death/end-level context (uses default or RNG insult/praise split).
    #[default]
    Standard,
    /// Explicit insulting taunt style (`"kill_insult"` / `"death_insult"` / `"random_insult"`).
    Insult,
    /// Explicit praise style (`"kill_praise"` / `"death_praise"`).
    Praise,
    /// Railgun frag or death (`"kill_rail"` / `"death_rail"`).
    Rail,
    /// Gauntlet humiliation frag or death (`"kill_gauntlet"` / `"death_gauntlet"`).
    Gauntlet,
    /// Telefrag kill or death (`"kill_telefrag"` / `"death_telefrag"`).
    Telefrag,
    /// BFG10K death (`"death_bfg"`).
    Bfg,
    /// Lava hazard death (`"death_lava"`).
    Lava,
    /// Slime hazard death (`"death_slime"`).
    Slime,
    /// Drowning death (`"death_drown"`).
    Drown,
    /// Falling impact death (`"death_cratered"`).
    Falling,
    /// Self-inflicted suicide (`"death_suicide"`).
    Suicide,
    /// Opponent committed suicide (`"enemy_suicide"`).
    EnemySuicide,
    /// Bot was struck while chatting (`"hit_talking"`).
    HitTalking,
    /// Bot finished first in rankings (`"level_end_win"`).
    Victory,
    /// Bot finished last in rankings (`"level_end_lose"`).
    Defeat,
}

impl KillStyle {
    /// Maps a Quake III Arena `MOD_*` means-of-death code to a [`KillStyle`].
    #[must_use]
    pub const fn from_mod(mod_code: i32) -> Self {
        match mod_code {
            MOD_RAILGUN => Self::Rail,
            MOD_GAUNTLET => Self::Gauntlet,
            MOD_TELEFRAG => Self::Telefrag,
            MOD_BFG | MOD_BFG_SPLASH => Self::Bfg,
            MOD_LAVA => Self::Lava,
            MOD_SLIME => Self::Slime,
            MOD_WATER => Self::Drown,
            MOD_FALLING => Self::Falling,
            MOD_SUICIDE | MOD_CRUSH | MOD_TARGET_LASER | MOD_TRIGGER_HURT => Self::Suicide,
            _ => Self::Standard,
        }
    }
}

/// Rate-limited, deterministic chat trigger gate (`code/game/ai_chat.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotChatGate {
    /// Probability in `[0.0, 1.0]` that an eligible chat trigger emits a chat key.
    pub chat_frequency: f32,
    /// Match timestamp in milliseconds when the bot last spoke.
    pub last_chat_ms: i32,
    /// Minimum cooldown interval in milliseconds between chat emissions (`25_000 ms`).
    pub min_interval_ms: i32,
    /// Deterministic PRNG state advanced via `q_random`.
    pub rng_seed: i32,
}

impl Default for BotChatGate {
    fn default() -> Self {
        Self {
            chat_frequency: 0.5,
            last_chat_ms: -DEFAULT_CHAT_INTERVAL_MS,
            min_interval_ms: DEFAULT_CHAT_INTERVAL_MS,
            rng_seed: DEFAULT_CHAT_RNG_SEED,
        }
    }
}

impl BotChatGate {
    /// Constructs a [`BotChatGate`] ready to trigger immediately at `now_ms = 0`
    /// with the supplied frequency, cooldown interval, and RNG seed.
    #[must_use]
    pub const fn new(chat_frequency: f32, min_interval_ms: i32, rng_seed: i32) -> Self {
        let interval = if min_interval_ms > 0 {
            min_interval_ms
        } else {
            0
        };
        Self {
            chat_frequency,
            last_chat_ms: -interval,
            min_interval_ms: interval,
            rng_seed,
        }
    }

    /// Evaluates whether `event` should trigger a Quake III Arena bot chat key
    /// at `now_ms` under the cooldown and frequency gate.
    ///
    /// Returns `Some(chat_type_key)` (updating [`Self::last_chat_ms`]) when the
    /// cooldown has elapsed and the frequency check passes, or `None` when
    /// suppressed.
    pub fn evaluate_chat_trigger(
        &mut self,
        event: BotChatEvent,
        now_ms: i32,
        kill_style: KillStyle,
    ) -> Option<&'static str> {
        if !self.chat_frequency.is_finite() || self.chat_frequency <= 0.0 {
            return None;
        }
        let min_interval = self.min_interval_ms.max(0);
        if now_ms.saturating_sub(self.last_chat_ms) < min_interval {
            return None;
        }

        let freq = self.chat_frequency.clamp(0.0, 1.0);
        if freq < 1.0 && q_random(&mut self.rng_seed) >= freq {
            return None;
        }

        let key = match event {
            BotChatEvent::EnterGame => "game_enter",
            BotChatEvent::ExitGame => "game_exit",
            BotChatEvent::StartLevel => "level_start",
            BotChatEvent::EndLevel => match kill_style {
                KillStyle::Victory => "level_end_win",
                KillStyle::Defeat => "level_end_lose",
                _ => "level_end",
            },
            BotChatEvent::HitNoDeath => match kill_style {
                KillStyle::HitTalking => "hit_talking",
                _ => "hit_nodeath",
            },
            BotChatEvent::HitNoKill => "hit_nokill",
            BotChatEvent::Kill => match kill_style {
                KillStyle::Rail => "kill_rail",
                KillStyle::Gauntlet => "kill_gauntlet",
                KillStyle::Telefrag => "kill_telefrag",
                KillStyle::EnemySuicide => "enemy_suicide",
                KillStyle::Insult => "kill_insult",
                KillStyle::Praise => "kill_praise",
                _ => {
                    if q_random(&mut self.rng_seed) < 0.5 {
                        "kill_insult"
                    } else {
                        "kill_praise"
                    }
                }
            },
            BotChatEvent::Death => match kill_style {
                KillStyle::Lava => "death_lava",
                KillStyle::Slime => "death_slime",
                KillStyle::Drown => "death_drown",
                KillStyle::Falling => "death_cratered",
                KillStyle::Suicide => "death_suicide",
                KillStyle::Telefrag => "death_telefrag",
                KillStyle::Rail => "death_rail",
                KillStyle::Gauntlet => "death_gauntlet",
                KillStyle::Bfg => "death_bfg",
                KillStyle::Insult => "death_insult",
                KillStyle::Praise => "death_praise",
                _ => {
                    if q_random(&mut self.rng_seed) < 0.5 {
                        "death_insult"
                    } else {
                        "death_praise"
                    }
                }
            },
            BotChatEvent::Random => match kill_style {
                KillStyle::Insult => "random_insult",
                _ => {
                    if q_random(&mut self.rng_seed) < 0.5 {
                        "random_misc"
                    } else {
                        "random_insult"
                    }
                }
            },
            BotChatEvent::Praise => "kill_praise",
            BotChatEvent::Insult => "kill_insult",
        };

        self.last_chat_ms = now_ms;
        Some(key)
    }
}

// ---------------------------------------------------------------------------
// Section 4: Team Chat Command Parser (`ai_cmd.c`)
// ---------------------------------------------------------------------------

/// High-level bot tactical order parsed from Quake III Arena team chat
/// (`BotMatchMessage` in `code/game/ai_cmd.c`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ParsedBotOrder {
    /// Capture or retrieve the opposing team's flag (`MSG_GETFLAG`).
    GetFlag,
    /// Guard the friendly base or flag (`MSG_DEFENDKEYAREA`).
    DefendBase,
    /// Accompany or help the sender (`MSG_ACCOMPANY` / `MSG_HELP`).
    FollowMe,
    /// Patrol waypoints or roam the arena (`MSG_PATROL`).
    Patrol,
    /// Hold / camp at the sender's position (`MSG_CAMP`).
    CampHere,
    /// Recover the friendly dropped or stolen flag (`MSG_RETURNFLAG`).
    ReturnFlag,
    /// Query asking who the current team leader is (`MSG_WHOISTEAMLAEDER`).
    WhoIsTeamLeader,
    /// Register a named map checkpoint (`MSG_CHECKPOINT`).
    Checkpoint(String),
    /// Ask the bot to report its current task or location (`MSG_WHATAREYOUDOING` / `MSG_WHEREAREYOU`).
    ReportStatus,
    /// Dismiss the bot from its currently ordered team task (`MSG_DISMISS`).
    Dismiss,
}

/// Internal classification for phrase matching before building [`ParsedBotOrder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandKind {
    GetFlag,
    DefendBase,
    FollowMe,
    Patrol,
    CampHere,
    ReturnFlag,
    WhoIsTeamLeader,
    Checkpoint,
    ReportStatus,
    Dismiss,
}

/// Ordered table of `(phrase_tokens, CommandKind)` recognized by [`parse_team_chat_command`].
const DM_CHAT_COMMAND_PATTERNS: &[(&[&str], CommandKind)] = &[
    // Checkpoints (`BotMatch_CheckPoint`)
    (&["set", "checkpoint"], CommandKind::Checkpoint),
    (&["create", "checkpoint"], CommandKind::Checkpoint),
    (&["add", "checkpoint"], CommandKind::Checkpoint),
    (&["checkpoint"], CommandKind::Checkpoint),
    // Team leader queries (`BotMatch_WhoIsTeamLeader`)
    (
        &["who", "is", "the", "team", "leader"],
        CommandKind::WhoIsTeamLeader,
    ),
    (
        &["who's", "the", "team", "leader"],
        CommandKind::WhoIsTeamLeader,
    ),
    (
        &["whos", "the", "team", "leader"],
        CommandKind::WhoIsTeamLeader,
    ),
    (
        &["who", "is", "team", "leader"],
        CommandKind::WhoIsTeamLeader,
    ),
    (&["who's", "team", "leader"], CommandKind::WhoIsTeamLeader),
    (&["whos", "team", "leader"], CommandKind::WhoIsTeamLeader),
    (
        &["who", "is", "the", "leader"],
        CommandKind::WhoIsTeamLeader,
    ),
    (&["who's", "the", "leader"], CommandKind::WhoIsTeamLeader),
    (&["whos", "the", "leader"], CommandKind::WhoIsTeamLeader),
    (&["who", "is", "leader"], CommandKind::WhoIsTeamLeader),
    (&["who's", "leader"], CommandKind::WhoIsTeamLeader),
    (&["whos", "leader"], CommandKind::WhoIsTeamLeader),
    // Status / location queries (`BotMatch_WhatAreYouDoing`, `BotMatch_WhereAreYou`)
    (&["what", "are", "you", "doing"], CommandKind::ReportStatus),
    (&["where", "are", "you"], CommandKind::ReportStatus),
    (&["report", "status"], CommandKind::ReportStatus),
    (&["status", "report"], CommandKind::ReportStatus),
    (&["report", "in"], CommandKind::ReportStatus),
    (&["status"], CommandKind::ReportStatus),
    // Return flag (`BotMatch_ReturnFlag`)
    (&["go", "return", "the", "flag"], CommandKind::ReturnFlag),
    (&["go", "return", "our", "flag"], CommandKind::ReturnFlag),
    (&["go", "return", "flag"], CommandKind::ReturnFlag),
    (&["get", "the", "flag", "back"], CommandKind::ReturnFlag),
    (&["get", "our", "flag", "back"], CommandKind::ReturnFlag),
    (&["return", "the", "flag"], CommandKind::ReturnFlag),
    (&["return", "our", "flag"], CommandKind::ReturnFlag),
    (&["return", "red", "flag"], CommandKind::ReturnFlag),
    (&["return", "blue", "flag"], CommandKind::ReturnFlag),
    (&["return", "flag"], CommandKind::ReturnFlag),
    (&["recover", "the", "flag"], CommandKind::ReturnFlag),
    (&["recover", "our", "flag"], CommandKind::ReturnFlag),
    (&["recover", "flag"], CommandKind::ReturnFlag),
    (&["retrieve", "the", "flag"], CommandKind::ReturnFlag),
    (&["retrieve", "our", "flag"], CommandKind::ReturnFlag),
    (&["retrieve", "flag"], CommandKind::ReturnFlag),
    // Get enemy flag (`BotMatch_GetFlag`)
    (&["go", "get", "the", "enemy", "flag"], CommandKind::GetFlag),
    (&["go", "get", "the", "flag"], CommandKind::GetFlag),
    (&["go", "get", "flag"], CommandKind::GetFlag),
    (&["go", "for", "the", "flag"], CommandKind::GetFlag),
    (&["go", "for", "flag"], CommandKind::GetFlag),
    (&["get", "the", "enemy", "flag"], CommandKind::GetFlag),
    (&["get", "enemy", "flag"], CommandKind::GetFlag),
    (&["get", "their", "flag"], CommandKind::GetFlag),
    (&["get", "the", "flag"], CommandKind::GetFlag),
    (&["get", "red", "flag"], CommandKind::GetFlag),
    (&["get", "blue", "flag"], CommandKind::GetFlag),
    (&["get", "flag"], CommandKind::GetFlag),
    (&["capture", "the", "flag"], CommandKind::GetFlag),
    (&["capture", "flag"], CommandKind::GetFlag),
    (&["cap", "the", "flag"], CommandKind::GetFlag),
    (&["cap", "flag"], CommandKind::GetFlag),
    (&["grab", "the", "flag"], CommandKind::GetFlag),
    (&["grab", "flag"], CommandKind::GetFlag),
    (&["take", "the", "flag"], CommandKind::GetFlag),
    (&["take", "flag"], CommandKind::GetFlag),
    (&["attack", "the", "enemy", "base"], CommandKind::GetFlag),
    (&["attack", "enemy", "base"], CommandKind::GetFlag),
    (&["attack", "base"], CommandKind::GetFlag),
    // Defend base (`BotMatch_DefendKeyArea`)
    (&["go", "defend", "the", "base"], CommandKind::DefendBase),
    (&["go", "defend", "our", "base"], CommandKind::DefendBase),
    (&["go", "defend", "base"], CommandKind::DefendBase),
    (&["defend", "the", "base"], CommandKind::DefendBase),
    (&["defend", "our", "base"], CommandKind::DefendBase),
    (&["defend", "base"], CommandKind::DefendBase),
    (&["defend", "the", "flag"], CommandKind::DefendBase),
    (&["defend", "our", "flag"], CommandKind::DefendBase),
    (&["defend", "flag"], CommandKind::DefendBase),
    (&["guard", "the", "base"], CommandKind::DefendBase),
    (&["guard", "our", "base"], CommandKind::DefendBase),
    (&["guard", "base"], CommandKind::DefendBase),
    (&["guard", "the", "flag"], CommandKind::DefendBase),
    (&["guard", "flag"], CommandKind::DefendBase),
    (&["protect", "the", "base"], CommandKind::DefendBase),
    (&["protect", "base"], CommandKind::DefendBase),
    (&["protect", "the", "flag"], CommandKind::DefendBase),
    (&["protect", "flag"], CommandKind::DefendBase),
    (&["stay", "at", "the", "base"], CommandKind::DefendBase),
    (&["stay", "at", "base"], CommandKind::DefendBase),
    (&["hold", "the", "base"], CommandKind::DefendBase),
    (&["hold", "base"], CommandKind::DefendBase),
    (&["defend"], CommandKind::DefendBase),
    // Accompany / follow (`BotMatch_HelpAccompany`)
    (&["accompany", "me"], CommandKind::FollowMe),
    (&["follow", "me"], CommandKind::FollowMe),
    (&["cover", "me"], CommandKind::FollowMe),
    (&["escort", "me"], CommandKind::FollowMe),
    (&["protect", "me"], CommandKind::FollowMe),
    (&["guard", "me"], CommandKind::FollowMe),
    (&["stick", "with", "me"], CommandKind::FollowMe),
    (&["stay", "with", "me"], CommandKind::FollowMe),
    (&["come", "with", "me"], CommandKind::FollowMe),
    (&["i", "need", "help"], CommandKind::FollowMe),
    (&["need", "help"], CommandKind::FollowMe),
    (&["help", "me"], CommandKind::FollowMe),
    (&["accompany"], CommandKind::FollowMe),
    (&["follow"], CommandKind::FollowMe),
    // Camp (`BotMatch_Camp`)
    (&["camp", "here"], CommandKind::CampHere),
    (&["camp", "there"], CommandKind::CampHere),
    (&["camp", "at", "base"], CommandKind::CampHere),
    (&["stay", "here"], CommandKind::CampHere),
    (&["hold", "here"], CommandKind::CampHere),
    (&["hold", "this", "position"], CommandKind::CampHere),
    (&["wait", "here"], CommandKind::CampHere),
    (&["camp"], CommandKind::CampHere),
    // Patrol (`BotMatch_Patrol`)
    (&["go", "patrol"], CommandKind::Patrol),
    (&["patrol", "the", "area"], CommandKind::Patrol),
    (&["patrol", "the", "base"], CommandKind::Patrol),
    (&["patrol"], CommandKind::Patrol),
    // Dismiss (`BotMatch_Dismiss`)
    (&["you", "are", "dismissed"], CommandKind::Dismiss),
    (&["you're", "dismissed"], CommandKind::Dismiss),
    (&["youre", "dismissed"], CommandKind::Dismiss),
    (&["cancel", "orders"], CommandKind::Dismiss),
    (&["cancel", "order"], CommandKind::Dismiss),
    (&["free", "to", "roam"], CommandKind::Dismiss),
    (&["stand", "down"], CommandKind::Dismiss),
    (&["at", "ease"], CommandKind::Dismiss),
    (&["as", "you", "were"], CommandKind::Dismiss),
    (&["never", "mind"], CommandKind::Dismiss),
    (&["nevermind"], CommandKind::Dismiss),
    (&["dismissed"], CommandKind::Dismiss),
    (&["dismiss"], CommandKind::Dismiss),
];

/// Strips outer punctuation characters from a whitespace-delimited token.
fn trim_token_punctuation(raw: &str) -> &str {
    raw.trim_matches(|c: char| {
        matches!(
            c,
            ',' | ':' | ';' | '!' | '?' | '.' | '"' | '(' | ')' | '[' | ']' | '-'
        )
    })
}

/// Returns `true` for broadcast pronouns or courtesy fillers (`MSG_EVERYONE`).
fn is_broadcast_or_filler(token: &str) -> bool {
    matches!(
        token,
        "everyone"
            | "everybody"
            | "all"
            | "team"
            | "guys"
            | "folks"
            | "hey"
            | "yo"
            | "hi"
            | "please"
            | "plz"
            | "pls"
            | "ok"
            | "okay"
    )
}

/// Returns `true` when `prefix` (the lowercased tokens preceding a command)
/// addresses `bot_name_lower` (`BotAddressedToBot` in `code/game/ai_cmd.c`).
fn prefix_addresses_bot(prefix: &[String], bot_name_lower: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }

    let mut start = 0;
    let mut end = prefix.len();
    while start < end && is_broadcast_or_filler(&prefix[start]) {
        start += 1;
    }
    while end > start && is_broadcast_or_filler(&prefix[end - 1]) {
        end -= 1;
    }

    // Pure broadcast / greeting prefix (e.g. "everyone", "all", "hey team").
    if start >= end {
        return true;
    }

    // Check individual names separated by "and" / "&" (MSG_MULTIPLENAMES) as well
    // as the combined phrase (for multi-word bot names).
    let named_slice = &prefix[start..end];
    let joined = named_slice.join(" ");
    if name_matches_bot(&joined, bot_name_lower) {
        return true;
    }

    for group in named_slice.split(|tok| tok == "and" || tok == "&") {
        if group.is_empty() {
            continue;
        }
        let candidate = group.join(" ");
        if name_matches_bot(&candidate, bot_name_lower) {
            return true;
        }
    }

    false
}

/// Case-insensitive name matching mirroring `stristr(botname, name)` in `ai_cmd.c`.
fn name_matches_bot(target: &str, bot_name_lower: &str) -> bool {
    if target.is_empty() || bot_name_lower.is_empty() {
        return false;
    }
    bot_name_lower == target
        || bot_name_lower.split_whitespace().any(|word| word == target)
        || (target.len() >= 3 && bot_name_lower.contains(target))
}

/// Parses a Quake III Arena team chat message from `sender` addressed to `bot_name`
/// (or broadcast to `"everyone"` / `"all"` / `"team"` / unaddressed) into a
/// [`ParsedBotOrder`] (`BotMatchMessage` in `code/game/ai_cmd.c`).
///
/// Strips Quake III Arena `^0`..`^7` color escapes from `sender`, `message`, and
/// `bot_name`. Returns `None` when:
/// - `sender` matches `bot_name` (bots ignore their own chat messages),
/// - the message does not contain a recognized team command,
/// - the message is addressed to a different teammate, or
/// - a `"checkpoint"` command has no checkpoint name following it.
#[must_use]
pub fn parse_team_chat_command(
    sender: &str,
    message: &str,
    bot_name: &str,
) -> Option<ParsedBotOrder> {
    let cleaned_bot = strip_color_codes(bot_name).trim().to_ascii_lowercase();
    if cleaned_bot.is_empty() {
        return None;
    }

    let cleaned_sender = strip_color_codes(sender).trim().to_ascii_lowercase();
    if !cleaned_sender.is_empty() && cleaned_sender == cleaned_bot {
        return None;
    }

    let cleaned_msg = strip_color_codes(message);
    let raw_tokens: Vec<&str> = cleaned_msg
        .split_whitespace()
        .map(trim_token_punctuation)
        .filter(|tok| !tok.is_empty())
        .collect();
    if raw_tokens.is_empty() {
        return None;
    }

    let lower_tokens: Vec<String> = raw_tokens
        .iter()
        .map(|tok| tok.to_ascii_lowercase())
        .collect();

    let mut best_match: Option<(usize, usize, CommandKind)> = None;
    for &(phrase, kind) in DM_CHAT_COMMAND_PATTERNS {
        let phrase_len = phrase.len();
        if phrase_len > lower_tokens.len() {
            continue;
        }
        for start in 0..=(lower_tokens.len() - phrase_len) {
            let matches_here = lower_tokens[start..start + phrase_len]
                .iter()
                .zip(phrase.iter())
                .all(|(tok, pat)| tok == pat);
            if matches_here {
                let is_better = match best_match {
                    None => true,
                    Some((best_start, best_len, _)) => {
                        start < best_start || (start == best_start && phrase_len > best_len)
                    }
                };
                if is_better {
                    best_match = Some((start, phrase_len, kind));
                }
                break;
            }
        }
    }

    let (match_start, match_len, kind) = best_match?;
    if !prefix_addresses_bot(&lower_tokens[..match_start], &cleaned_bot) {
        return None;
    }

    match kind {
        CommandKind::GetFlag => Some(ParsedBotOrder::GetFlag),
        CommandKind::DefendBase => Some(ParsedBotOrder::DefendBase),
        CommandKind::FollowMe => Some(ParsedBotOrder::FollowMe),
        CommandKind::Patrol => Some(ParsedBotOrder::Patrol),
        CommandKind::CampHere => Some(ParsedBotOrder::CampHere),
        CommandKind::ReturnFlag => Some(ParsedBotOrder::ReturnFlag),
        CommandKind::WhoIsTeamLeader => Some(ParsedBotOrder::WhoIsTeamLeader),
        CommandKind::ReportStatus => Some(ParsedBotOrder::ReportStatus),
        CommandKind::Dismiss => Some(ParsedBotOrder::Dismiss),
        CommandKind::Checkpoint => {
            let name_tokens = &raw_tokens[match_start + match_len..];
            if name_tokens.is_empty() {
                return None;
            }
            Some(ParsedBotOrder::Checkpoint(name_tokens.join(" ")))
        }
    }
}
