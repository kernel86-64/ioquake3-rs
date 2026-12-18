//! Game-side high-level Quake III Arena bot AI decision engine and combat
//! finite-state machine (`code/game/ai_main.c`, `ai_dmq3.c`, `ai_dmnet.c`).
//!
//! Provides the stateless combat math primitives ([`bot_choose_best_weapon`],
//! [`bot_aim_at_enemy`], [`bot_wants_to_retreat`], [`bot_find_best_enemy`],
//! [`bot_change_view_angles`]) alongside the stateful per-bot finite-state
//! controller [`BotBrain`], which evaluates [`BotWorldPerception`] snapshots
//! against an optional BSP [`ClipMap`] and emits [`BotDecisionOutput`]
//! containing a ready-to-execute [`UserCmd`].

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::q_math::{
    angle_vectors, clamp_char, cross_product, dot_product, q_crandom, q_random, vectoangles,
    vector_add, vector_length, vector_ma, vector_normalize, vector_normalize2, vector_scale,
    vector_subtract,
};

use crate::bg_pmove::BUTTON_ATTACK;
use crate::bg_public::{
    CONTENTS_SOLID, DEFAULT_GRAVITY, DEFAULT_VIEWHEIGHT, LIGHTNING_RANGE, MINS_Z, WP_BFG,
    WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use crate::g_bot::{DEFAULT_BOT_SKILL, MAX_BOT_SKILL, MIN_BOT_SKILL};
use crate::g_combat::f64_to_i32_trunc;
use crate::g_missile::MissileSpec;
use crate::g_weapon::i32_to_f32;

/// Number of indexed Quake III Arena combat weapons (`WP_NONE..=WP_BFG`).
pub const BOT_WEAPON_WEIGHT_COUNT: usize = 10;

/// Maximum AI node transitions permitted within a single think frame
/// (`MAX_NODESWITCHES` bounded for finite convergence).
const MAX_NODE_SWITCHES: usize = 8;

/// Standard full-speed bot movement scale (`BotInputToUserCommand` range `[0, 400]`).
const BOT_RUN_SPEED: f32 = 400.0;

/// Ideal combat spacing in world units (`IDEAL_ATTACKDIST` in `ai_dmq3.c`).
const IDEAL_ATTACK_DIST: f32 = 140.0;

/// Preferred standoff distance when wielding radial-splash weapons.
const SPLASH_ATTACK_DIST: f32 = 240.0;

/// Tolerance band around the ideal attack distance (`attack_range` in `BotAttackMove`).
const ATTACK_DIST_RANGE: f32 = 40.0;

/// Melee reach used by `BotCheckAttack` for `WP_GAUNTLET`.
const GAUNTLET_ATTACK_RANGE: f32 = 60.0;

/// Maximum duration in milliseconds a bot will chase an unseen enemy (`ai_dmnet.c`).
const MAX_CHASE_DURATION_MS: i32 = 10_000;

/// Duration in milliseconds a retreating bot remembers an unseen enemy (`ai_dmnet.c`).
const RETREAT_MEMORY_MS: i32 = 4_000;

/// Delay in milliseconds before pulsing respawn after death (`AIEnter_Respawn`).
const RESPAWN_DELAY_MS: i32 = 1_000;

/// Default stand pause in milliseconds after leaving intermission or observer mode.
const DEFAULT_STAND_DURATION_MS: i32 = 500;

/// Default think delta in milliseconds for a bot's first think tick (20 Hz).
const DEFAULT_THINK_DT_MS: i32 = 50;

/// Maximum clamped think delta in milliseconds (`bot_thinktime` cap in `ai_main.c`).
const MAX_THINK_DT_MS: i32 = 200;

/// Maximum lead prediction horizon in seconds to keep ballistic aims bounded.
const MAX_LEAD_TIME_SECS: f32 = 2.5;

/// Proximity threshold in world units for arriving at an `LTG` goal.
const LTG_ARRIVAL_RADIUS: f32 = 24.0;

/// Proximity threshold in world units for arriving at an `NBG` goal.
const NBG_ARRIVAL_RADIUS: f32 = 32.0;

/// Proximity threshold in world units for reaching a chase destination.
const CHASE_ARRIVAL_RADIUS: f32 = 48.0;

/// Maximum distance in world units to detour for an opportunistic combat `NBG` (`ai_dmnet.c`).
const BATTLE_NBG_RANGE: f32 = 150.0;

/// Default deterministic RNG seed for [`BotBrain`].
const DEFAULT_BOT_RNG_SEED: i32 = 1_369_914_397;

/// Balanced default weapon weights indexed by `WP_*` (`WP_NONE..=WP_BFG`),
/// derived from Quake III Arena's base character weight tables.
pub const DEFAULT_WEAPON_WEIGHTS: [f32; BOT_WEAPON_WEIGHT_COUNT] = [
    0.0,   // WP_NONE
    10.0,  // WP_GAUNTLET
    30.0,  // WP_MACHINEGUN
    60.0,  // WP_SHOTGUN
    45.0,  // WP_GRENADE_LAUNCHER
    100.0, // WP_ROCKET_LAUNCHER
    85.0,  // WP_LIGHTNING
    90.0,  // WP_RAILGUN
    75.0,  // WP_PLASMAGUN
    95.0,  // WP_BFG
];

/// High-level node in the Quake III Arena bot AI finite-state machine
/// (`code/game/ai_dmnet.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BotAiNode {
    /// Post-match scoreboard pause (`AINode_Intermission`).
    Intermission,
    /// Spectator / observer mode (`AINode_Observer`).
    Observer,
    /// Standing idle briefly on level start or chat (`AINode_Stand`).
    Stand,
    /// Dead and waiting to press attack to respawn (`AINode_Respawn`).
    Respawn,
    /// Navigating toward the current long-term goal (`AINode_Seek_LTG`).
    #[default]
    SeekLtG,
    /// Detouring to an opportunistic nearby goal while out of combat (`AINode_Seek_NBG`).
    SeekNbG,
    /// Actively fighting a visible opponent (`AINode_Battle_Fight`).
    BattleFight,
    /// Pursuing an opponent's last known position after losing sight (`AINode_Battle_Chase`).
    BattleChase,
    /// Disengaging toward cover or supplies while low on health/armor (`AINode_Battle_Retreat`).
    BattleRetreat,
    /// Detouring to a nearby item while engaged in combat (`AINode_Battle_NBG`).
    BattleNbG,
}

impl BotAiNode {
    /// Returns `true` if this node is one of the four active combat states.
    #[must_use]
    pub const fn is_battle(self) -> bool {
        matches!(
            self,
            Self::BattleFight | Self::BattleChase | Self::BattleRetreat | Self::BattleNbG
        )
    }
}

/// Tactical posture bias that adjusts a bot's retreat thresholds and engagement
/// willingness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BotCombatStyle {
    /// Pushes fights longer and retreats only at critically low health.
    Aggressive,
    /// Baseline Quake III Arena engagement and retreat thresholds.
    #[default]
    Balanced,
    /// Disengages earlier to recover health and armor.
    Defensive,
}

/// Character skill and personality profile (`code/game/chars.h`, `bots/default_c.c`).
///
/// Skill levels span `1.0..=5.0` ("I Can Win" through "Nightmare!").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotSkillProfile {
    /// Clamped Quake III bot skill tier in `1.0..=5.0`.
    pub skill: f32,
    /// Tactical aggression/retreat posture bias.
    pub combat_style: BotCombatStyle,
    /// Ballistic prediction and splash-aiming skill in `[0.0, 1.0]` (`CHARACTERISTIC_AIM_SKILL`).
    pub aim_skill: f32,
    /// Precision factor in `[0.0, 1.0]` (`CHARACTERISTIC_AIM_ACCURACY`; `1.0` = zero jitter).
    pub aim_accuracy: f32,
    /// Delay in milliseconds between sighting a new enemy and opening fire (`CHARACTERISTIC_REACTIONTIME`).
    pub reaction_time_ms: i32,
    /// Firing duty cycle in `[0.0, 1.0]` (`CHARACTERISTIC_FIRETHROTTLE`).
    pub fire_throttle: f32,
    /// Combat aggression in `[0.0, 1.0]` (`CHARACTERISTIC_AGGRESSION`).
    pub aggression: f32,
    /// Tendency to jump during combat movement in `[0.0, 1.0]` (`CHARACTERISTIC_JUMPER`).
    pub jumper: f32,
    /// Tendency to crouch during combat movement in `[0.0, 1.0]` (`CHARACTERISTIC_CROUCHER`).
    pub croucher: f32,
    /// Circle-strafing and attack-movement proficiency in `[0.0, 1.0]` (`CHARACTERISTIC_ATTACK_SKILL`).
    pub strafe_tendency: f32,
    /// Per-weapon preference weights indexed by `WP_*` (`0..10`).
    pub weapon_weights: [f32; BOT_WEAPON_WEIGHT_COUNT],
}

impl Default for BotSkillProfile {
    fn default() -> Self {
        Self::for_skill(DEFAULT_BOT_SKILL)
    }
}

impl BotSkillProfile {
    /// Constructs a balanced Quake III Arena skill profile for `skill` clamped
    /// to `1.0..=5.0`.
    #[must_use]
    pub fn for_skill(skill: f32) -> Self {
        Self::for_skill_and_style(skill, BotCombatStyle::Balanced)
    }

    /// Constructs a Quake III Arena skill profile for `skill` (`1.0..=5.0`)
    /// paired with a [`BotCombatStyle`].
    #[must_use]
    pub fn for_skill_and_style(skill: f32, combat_style: BotCombatStyle) -> Self {
        let clamped_skill = if skill.is_finite() {
            skill.clamp(MIN_BOT_SKILL, MAX_BOT_SKILL)
        } else {
            DEFAULT_BOT_SKILL
        };
        let t = (clamped_skill - MIN_BOT_SKILL) / (MAX_BOT_SKILL - MIN_BOT_SKILL);

        let reaction_time_ms = f64_to_i32_trunc((900.0_f64 * (1.0_f64 - f64::from(t))).round());
        let croucher = 0.15_f32 * (1.0_f32 - (2.0_f32 * t - 1.0_f32).abs());

        let base_aggression = 0.25_f32 + 0.75_f32 * t;
        let aggression = match combat_style {
            BotCombatStyle::Aggressive => (base_aggression + 0.15_f32).min(1.0_f32),
            BotCombatStyle::Balanced => base_aggression,
            BotCombatStyle::Defensive => (base_aggression - 0.15_f32).max(0.05_f32),
        };

        Self {
            skill: clamped_skill,
            combat_style,
            aim_skill: 0.25_f32 + 0.75_f32 * t,
            aim_accuracy: 0.25_f32 + 0.75_f32 * t,
            reaction_time_ms,
            fire_throttle: 0.30_f32 + 0.70_f32 * t,
            aggression,
            jumper: t,
            croucher,
            strafe_tendency: 0.20_f32 + 0.80_f32 * t,
            weapon_weights: DEFAULT_WEAPON_WEIGHTS,
        }
    }

    /// Maximum view-angle turn rate in degrees per second (`CHARACTERISTIC_VIEW_MAXCHANGE`).
    #[must_use]
    fn max_turn_rate_deg_per_sec(&self) -> f32 {
        let t = (self.skill.clamp(MIN_BOT_SKILL, MAX_BOT_SKILL) - MIN_BOT_SKILL)
            / (MAX_BOT_SKILL - MIN_BOT_SKILL);
        240.0_f32 + 480.0_f32 * t
    }
}

/// Perception snapshot of a single enemy entity (`aas_entityinfo_t` subset).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotEnemyObservation {
    /// Server entity number of the enemy player.
    pub entity_num: i32,
    /// World origin of the enemy.
    pub origin: [f32; 3],
    /// Estimated enemy linear velocity in units per second.
    pub velocity: [f32; 3],
    /// Whether perception currently reports this enemy in view.
    pub visible: bool,
    /// Estimated enemy health (`<= 0` indicates a dead target).
    pub health_estimate: i32,
    /// Distance from the bot to this enemy in world units.
    pub distance: f32,
    /// Match timestamp in milliseconds when this enemy was last seen.
    pub last_seen_ms: i32,
}

impl Default for BotEnemyObservation {
    fn default() -> Self {
        Self {
            entity_num: -1,
            origin: [0.0; 3],
            velocity: [0.0; 3],
            visible: false,
            health_estimate: 100,
            distance: 0.0,
            last_seen_ms: 0,
        }
    }
}

/// Long-term (`LTG`) or nearby (`NBG`) navigation goal (`bot_goal_t` subset).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotGoalTarget {
    /// World origin of the item or waypoint target.
    pub origin: [f32; 3],
    /// Relative importance score of the goal item.
    pub item_importance: f32,
    /// Whether this goal represents a short opportunistic nearby detour.
    pub is_nearby: bool,
}

/// Per-frame sensory input fed into [`BotBrain::think`].
#[derive(Clone, Debug, PartialEq)]
pub struct BotWorldPerception {
    /// Bot's current world origin (`cur_ps.origin`).
    pub origin: [f32; 3],
    /// Bot's current velocity in units per second (`cur_ps.velocity`).
    pub velocity: [f32; 3],
    /// Bot's current view angles `[pitch, yaw, roll]` in degrees.
    pub viewangles: [f32; 3],
    /// Bot's current health (`<= 0` triggers [`BotAiNode::Respawn`]).
    pub health: i32,
    /// Bot's current armor value.
    pub armor: i32,
    /// Currently equipped `WP_*` weapon index.
    pub weapon: usize,
    /// Bitmask of owned weapons (`1 << WP_*`).
    pub weapons_mask: i32,
    /// Ammunition counts indexed by `WP_*` (`-1` denotes infinite ammo).
    pub ammo: [i32; 16],
    /// Current match timestamp in milliseconds.
    pub now_ms: i32,
    /// Enemy observations visible or remembered this frame.
    pub enemies: Vec<BotEnemyObservation>,
    /// Active long-term navigation goal (`LTG`), if any.
    pub ltg_goal: Option<BotGoalTarget>,
    /// Active nearby opportunistic goal (`NBG`), if any.
    pub nbg_goal: Option<BotGoalTarget>,
    /// Whether the server is currently in intermission.
    pub in_intermission: bool,
}

impl Default for BotWorldPerception {
    fn default() -> Self {
        let mut ammo = [0_i32; 16];
        ammo[WP_GAUNTLET] = -1;
        ammo[WP_MACHINEGUN] = 100;
        Self {
            origin: [0.0; 3],
            velocity: [0.0; 3],
            viewangles: [0.0; 3],
            health: 100,
            armor: 0,
            weapon: WP_MACHINEGUN,
            weapons_mask: weapon_bit(WP_GAUNTLET) | weapon_bit(WP_MACHINEGUN),
            ammo,
            now_ms: 0,
            enemies: Vec::new(),
            ltg_goal: None,
            nbg_goal: None,
            in_intermission: false,
        }
    }
}

/// Decision and synthesized input emitted by [`BotBrain::think`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotDecisionOutput {
    /// Active AI state machine node after this think frame.
    pub next_node: BotAiNode,
    /// Ideal target view angles `[pitch, yaw, roll]` in degrees.
    pub ideal_viewangles: [f32; 3],
    /// Selected `WP_*` weapon index.
    pub selected_weapon: usize,
    /// Desired world-space movement unit direction (`[0.0; 3]` when stationary).
    pub move_dir: [f32; 3],
    /// Desired movement speed in `[0.0, 400.0]`.
    pub move_speed: f32,
    /// Whether the bot intends to fire its weapon this frame.
    pub fire: bool,
    /// Whether the bot requests a jump this frame.
    pub jump: bool,
    /// Whether the bot requests crouching this frame.
    pub crouch: bool,
    /// Synthesized Quake III [`UserCmd`] ready for server `ClientThink`.
    pub usercmd: UserCmd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrafeSide {
    Left,
    Right,
}

impl StrafeSide {
    const fn flip(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RespawnPhase {
    WaitingDelay,
    PulsingAttack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FireThrottlePhase {
    Shooting,
    CoolingDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeadMode {
    None,
    Linear,
    Exact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttackIntent {
    Hold,
    Fire,
    RespawnPulse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostureIntent {
    Stand,
    Jump,
    Crouch,
}

#[derive(Clone, Copy, Debug)]
struct FrameDecision {
    ideal_viewangles: [f32; 3],
    selected_weapon: usize,
    move_dir: [f32; 3],
    move_speed: f32,
    attack: AttackIntent,
    posture: PostureIntent,
}

#[derive(Clone, Copy, Debug)]
struct AttackCheck {
    now_ms: i32,
    eye: [f32; 3],
    current_angles: [f32; 3],
    target_angles: [f32; 3],
    enemy_dist: f32,
    weapon: usize,
}

#[derive(Clone, Copy, Debug)]
struct MoveAimContext {
    eye: [f32; 3],
    move_dir: [f32; 3],
    move_speed: f32,
    threat_dist: f32,
    selected_weapon: usize,
    max_turn_deg: f32,
}

#[derive(Clone, Copy, Debug)]
enum NodeStep {
    Done(FrameDecision),
    Switch(BotAiNode),
}

/// Bitmask bit for `weapon` (`1 << weapon`), or `0` if out of range.
const fn weapon_bit(weapon: usize) -> i32 {
    if weapon >= 31 {
        return 0;
    }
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

/// Converts a degree angle to Q3A's 16-bit wire short representation (`ANGLE2SHORT`).
fn angle_to_short(angle: f32) -> i32 {
    let wrapped = wrap_angle_180(angle);
    f64_to_i32_trunc(f64::from(wrapped) * (65536.0_f64 / 360.0_f64)) & 0xffff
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

/// Returns `true` when `target_angles` pitch and yaw lie within `fov_deg` total cone
/// of `view_angles` (`InFieldOfVision` in `code/game/ai_dmq3.c`).
fn in_field_of_vision(view_angles: [f32; 3], fov_deg: f32, target_angles: [f32; 3]) -> bool {
    let half_fov = fov_deg.max(0.0_f32) * 0.5_f32;
    let pitch_diff = wrap_angle_180(target_angles[0] - view_angles[0]).abs();
    let yaw_diff = wrap_angle_180(target_angles[1] - view_angles[1]).abs();
    pitch_diff <= half_fov && yaw_diff <= half_fov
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

/// Returns the splash danger radius for explosive weapons, or `0.0` for non-splash weapons.
const fn weapon_splash_radius(weapon: usize) -> f32 {
    match weapon {
        WP_GRENADE_LAUNCHER => 150.0,
        WP_ROCKET_LAUNCHER | WP_BFG => 120.0,
        _ => 0.0,
    }
}

/// Weapon-specific angular spread factor used to scale skill-based aim jitter.
const fn weapon_aim_spread_scale(weapon: usize) -> f32 {
    match weapon {
        WP_SHOTGUN => 1.5,
        WP_MACHINEGUN => 1.2,
        WP_RAILGUN => 0.75,
        _ => 1.0,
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

/// Distance and splash-safety score multiplier for a single weapon.
fn weapon_range_multiplier(weapon: usize, enemy_dist: f32) -> f32 {
    let dist = enemy_dist.max(0.0_f32);
    match weapon {
        WP_GAUNTLET => {
            if dist <= 64.0_f32 {
                1.5_f32
            } else {
                0.1_f32
            }
        }
        WP_MACHINEGUN => {
            if dist > LIGHTNING_RANGE {
                1.25_f32
            } else {
                1.0_f32
            }
        }
        WP_SHOTGUN => {
            if dist <= 220.0_f32 {
                1.6_f32
            } else if dist <= 512.0_f32 {
                1.0_f32
            } else {
                0.35_f32
            }
        }
        WP_GRENADE_LAUNCHER => {
            if dist < 160.0_f32 {
                0.1_f32
            } else if dist <= 500.0_f32 {
                1.0_f32
            } else {
                0.25_f32
            }
        }
        WP_ROCKET_LAUNCHER => {
            if dist < 140.0_f32 {
                0.15_f32
            } else if dist <= LIGHTNING_RANGE {
                1.15_f32
            } else if dist <= 900.0_f32 {
                0.5_f32
            } else {
                0.25_f32
            }
        }
        WP_LIGHTNING => {
            if dist <= 250.0_f32 {
                1.35_f32
            } else if dist <= LIGHTNING_RANGE {
                1.0_f32
            } else {
                0.05_f32
            }
        }
        WP_RAILGUN => {
            if dist < 200.0_f32 {
                0.65_f32
            } else if dist <= LIGHTNING_RANGE {
                1.0_f32
            } else {
                1.5_f32
            }
        }
        WP_PLASMAGUN => {
            if dist < 48.0_f32 {
                0.7_f32
            } else if dist <= LIGHTNING_RANGE {
                1.05_f32
            } else {
                0.45_f32
            }
        }
        WP_BFG => {
            if dist < 150.0_f32 {
                0.15_f32
            } else if dist <= 900.0_f32 {
                1.25_f32
            } else {
                0.75_f32
            }
        }
        _ => 0.0_f32,
    }
}

/// Scores owned weapons and chooses the best combat weapon for `enemy_dist`
/// (`BotChooseWeapon` / `fw_weap.c`).
///
/// Accounts for weapon ownership (`weapons_mask`), available ammunition
/// (`ammo[wp] > 0` or `-1` infinite, with `WP_GAUNTLET` requiring no ammo),
/// close-range self-splash penalties for Rocket Launcher, Grenade Launcher, and
/// BFG10K, reach limits for Gauntlet and Lightning Gun (`LIGHTNING_RANGE`), and
/// character preferences in `profile.weapon_weights`.
///
/// Falls back to [`WP_GAUNTLET`] when owned weapons are out of ammo, or
/// [`WP_NONE`] if `weapons_mask` has no owned weapons at all.
#[must_use]
pub fn bot_choose_best_weapon(
    weapons_mask: i32,
    ammo: &[i32; 16],
    enemy_dist: f32,
    profile: &BotSkillProfile,
) -> usize {
    let mut best_weapon = WP_NONE;
    let mut best_score = 0.0_f32;

    for (weapon, &raw_weight) in profile.weapon_weights.iter().enumerate().skip(WP_GAUNTLET) {
        if (weapons_mask & weapon_bit(weapon)) == 0 {
            continue;
        }
        if !weapon_has_ammo(weapon, ammo) {
            continue;
        }
        let base_weight = raw_weight.max(0.0_f32);
        let score = base_weight * weapon_range_multiplier(weapon, enemy_dist);
        if score > best_score {
            best_score = score;
            best_weapon = weapon;
        }
    }

    if best_weapon != WP_NONE {
        return best_weapon;
    }

    if weapons_mask == 0 {
        WP_NONE
    } else {
        WP_GAUNTLET
    }
}

/// Computes projectile intercept flight time in seconds for `lead_mode`.
fn compute_intercept_time(
    rel_pos: [f32; 3],
    enemy_velocity: [f32; 3],
    proj_speed: f32,
    lead_mode: LeadMode,
) -> f32 {
    if proj_speed <= 0.0_f32 {
        return 0.0_f32;
    }
    let dist = vector_length(&rel_pos);
    let linear_t = (dist / proj_speed).clamp(0.0_f32, MAX_LEAD_TIME_SECS);
    match lead_mode {
        LeadMode::None => 0.0_f32,
        LeadMode::Linear => linear_t,
        LeadMode::Exact => {
            // Solve |rel_pos + v*t|^2 = (proj_speed * t)^2 for smallest positive root t.
            let a = f64::from(dot_product(&enemy_velocity, &enemy_velocity))
                - f64::from(proj_speed) * f64::from(proj_speed);
            let b = 2.0_f64 * f64::from(dot_product(&rel_pos, &enemy_velocity));
            let c = f64::from(dot_product(&rel_pos, &rel_pos));

            if a.abs() < 1.0e-6_f64 {
                if b < -1.0e-6_f64 {
                    let root = (-c / b).clamp(0.0_f64, f64::from(MAX_LEAD_TIME_SECS));
                    return f32::from_bits(f64_to_f32_bits(root));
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
            let clamped = best.clamp(0.0_f64, f64::from(MAX_LEAD_TIME_SECS));
            f32::from_bits(f64_to_f32_bits(clamped))
        }
    }
}

/// Converts a finite non-negative `f64` value in `[0.0, 1e6]` to nearest `f32`
/// bit pattern without `as` casts.
fn f64_to_f32_bits(value: f64) -> u32 {
    if !value.is_finite() || value == 0.0_f64 {
        return 0;
    }
    let bits = value.to_bits();
    let sign = u32::try_from((bits >> 63) & 1).unwrap_or(0) << 31;
    let exp64 = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0) - 1023;
    let mant64 = bits & 0x000f_ffff_ffff_ffff;

    let exp32 = exp64 + 127;
    if exp32 <= 0 {
        return sign;
    }
    if exp32 >= 255 {
        return sign | 0x7f80_0000;
    }

    let mant32 = u32::try_from(mant64 >> 29).unwrap_or(0);
    let round_bit = (mant64 >> 28) & 1;
    let sticky = (mant64 & 0x0fff_ffff) != 0;
    let round_up = u32::from(round_bit != 0 && (sticky || (mant32 & 1) != 0));
    let exp_u32 = u32::try_from(exp32).unwrap_or(0);
    sign | ((exp_u32 << 23) + mant32 + round_up)
}

/// Computes ideal `[pitch, yaw, roll]` aim angles in degrees toward an enemy
/// (`BotAimAtEnemy` in `code/game/ai_dmq3.c`).
///
/// Applies projectile lead prediction (`900 u/s` Rocket, `2000 u/s` Plasma and
/// BFG, `700 u/s` Grenade with `DEFAULT_GRAVITY` drop compensation) scaled by
/// `profile.aim_skill`, lowers Rocket aim toward the enemy's feet for splash
/// damage when `aim_skill > 0.6` and the enemy is not elevated above the bot,
/// and applies deterministic skill-scaled jitter driven by `profile.aim_accuracy`
/// and `rng_seed` (`Q_crandom`).
#[must_use]
pub fn bot_aim_at_enemy(
    eye: [f32; 3],
    enemy_origin: [f32; 3],
    enemy_velocity: [f32; 3],
    weapon: usize,
    profile: &BotSkillProfile,
    rng_seed: &mut i32,
) -> [f32; 3] {
    let aim_skill = profile.aim_skill.clamp(0.0_f32, 1.0_f32);
    let aim_accuracy = profile.aim_accuracy.clamp(0.0_f32, 1.0_f32);
    let inaccuracy = 1.0_f32 - aim_accuracy;

    let rel_pos = vector_subtract(&enemy_origin, &eye);
    let dist = vector_length(&rel_pos);
    let proj_speed = weapon_projectile_speed(weapon);

    let lead_mode = if aim_skill > 0.8_f32 {
        LeadMode::Exact
    } else if aim_skill > 0.4_f32 {
        LeadMode::Linear
    } else {
        LeadMode::None
    };

    let flight_time = compute_intercept_time(rel_pos, enemy_velocity, proj_speed, lead_mode);
    let mut best_origin = if flight_time > 0.0_f32 {
        vector_ma(&enemy_origin, flight_time, &enemy_velocity)
    } else {
        enemy_origin
    };

    // Ballistic arc compensation for gravity-driven Grenade Launcher (700 u/s, g=800).
    if weapon == WP_GRENADE_LAUNCHER && proj_speed > 0.0_f32 {
        let arc_time = if flight_time > 0.0_f32 {
            flight_time
        } else {
            (dist / proj_speed).clamp(0.0_f32, MAX_LEAD_TIME_SECS)
        };
        best_origin[2] += 0.5_f32 * DEFAULT_GRAVITY * arc_time * arc_time;
    }

    // Rocket splash-at-feet adjustment when skilled enough and enemy is not above us.
    if weapon == WP_ROCKET_LAUNCHER
        && aim_skill > 0.6_f32
        && dist > 100.0_f32
        && enemy_origin[2] < eye[2] + 16.0_f32
    {
        best_origin[2] += MINS_Z;
    }

    // Skill-scaled positional target noise (`BotAimAtEnemy`: +/-20 XY, +/-10 Z).
    let jitter_x = q_crandom(rng_seed);
    let jitter_y = q_crandom(rng_seed);
    let jitter_z = q_crandom(rng_seed);
    best_origin[0] += 20.0_f32 * jitter_x * inaccuracy;
    best_origin[1] += 20.0_f32 * jitter_y * inaccuracy;
    best_origin[2] += 10.0_f32 * jitter_z * inaccuracy;

    let mut dir = vector_subtract(&best_origin, &eye);
    if aim_accuracy < 0.8_f32 {
        let _ = vector_normalize(&mut dir);
        for component in &mut dir {
            *component += 0.3_f32 * q_crandom(rng_seed) * inaccuracy;
        }
    }

    let mut angles = direction_to_view_angles(dir);
    let spread = weapon_aim_spread_scale(weapon);
    let pitch_noise = 6.0_f32 * spread * q_crandom(rng_seed) * inaccuracy;
    let yaw_noise = 6.0_f32 * spread * q_crandom(rng_seed) * inaccuracy;
    angles[0] = wrap_angle_180(angles[0] + pitch_noise).clamp(-90.0_f32, 90.0_f32);
    angles[1] = wrap_angle_180(angles[1] + yaw_noise);
    angles[2] = 0.0_f32;
    angles
}

/// Evaluates whether the bot should disengage from combat (`BotWantsToRetreat` /
/// `BotAggression` in `code/game/ai_dmq3.c`).
///
/// Combines Q3's critical health and low-health-without-armor checks with the
/// bot's `profile.combat_style`, `profile.aggression`, and proximity to the
/// threat (`enemy_dist`).
#[must_use]
pub fn bot_wants_to_retreat(
    health: i32,
    armor: i32,
    enemy_dist: f32,
    profile: &BotSkillProfile,
) -> bool {
    let style_bias = match profile.combat_style {
        BotCombatStyle::Aggressive => -12.0_f32,
        BotCombatStyle::Balanced => 0.0_f32,
        BotCombatStyle::Defensive => 15.0_f32,
    };
    let aggression = profile.aggression.clamp(0.0_f32, 1.0_f32);
    let aggro_bias = (0.5_f32 - aggression) * 20.0_f32;
    let dist_bias = if enemy_dist < 250.0_f32 {
        8.0_f32
    } else if enemy_dist > 900.0_f32 {
        -8.0_f32
    } else {
        0.0_f32
    };

    let hp = i32_to_f32(health);
    let critical_hp = (42.0_f32 + style_bias + aggro_bias).clamp(25.0_f32, 65.0_f32);
    if hp < critical_hp {
        return true;
    }

    let low_hp = (70.0_f32 + style_bias + aggro_bias + dist_bias).clamp(40.0_f32, 95.0_f32);
    hp < low_hp && armor < 40
}

/// Traces solid world line-of-sight from `eye` to `target_origin` (and head height)
/// against `clip` via [`box_trace`].
fn has_bsp_line_of_sight(eye: [f32; 3], target_origin: [f32; 3], clip: &ClipMap) -> bool {
    let torso = box_trace(
        clip,
        eye,
        target_origin,
        [0.0; 3],
        [0.0; 3],
        0,
        CONTENTS_SOLID,
        false,
    );
    if !torso.startsolid && !torso.allsolid && torso.fraction >= 1.0_f32 {
        return true;
    }

    let head_point = [
        target_origin[0],
        target_origin[1],
        target_origin[2] + 16.0_f32,
    ];
    let head = box_trace(
        clip,
        eye,
        head_point,
        [0.0; 3],
        [0.0; 3],
        0,
        CONTENTS_SOLID,
        false,
    );
    !head.startsolid && !head.allsolid && head.fraction >= 1.0_f32
}

/// Selects the highest-priority visible enemy from `enemies`, returning its slice
/// index (`BotFindEnemy` / `BotEntityVisible` in `code/game/ai_dmq3.c`).
///
/// Rejects enemies marked not visible, enemies with `health_estimate <= 0`, and
/// (when `clip` is `Some`) enemies occluded behind solid BSP geometry via
/// [`box_trace`]. Scores surviving candidates by inverse distance, alignment
/// with `view_forward` (FOV weighting), and a hysteresis bonus for
/// `current_enemy` to avoid rapid target thrashing.
#[must_use]
pub fn bot_find_best_enemy(
    eye: [f32; 3],
    view_forward: [f32; 3],
    enemies: &[BotEnemyObservation],
    current_enemy: Option<i32>,
    clip: Option<&ClipMap>,
) -> Option<usize> {
    let (fwd_len, unit_forward) = vector_normalize2(&view_forward);
    let mut best_index: Option<usize> = None;
    let mut best_score = -1.0_f32;

    for (idx, enemy) in enemies.iter().enumerate() {
        if !enemy.visible || enemy.health_estimate <= 0 {
            continue;
        }
        if let Some(cm) = clip
            && !has_bsp_line_of_sight(eye, enemy.origin, cm)
        {
            continue;
        }

        let to_enemy = vector_subtract(&enemy.origin, &eye);
        let (geom_dist, unit_dir) = vector_normalize2(&to_enemy);
        let dist = if geom_dist > 0.0_f32 {
            geom_dist
        } else {
            enemy.distance.max(0.0_f32)
        };

        let cos_angle = if fwd_len > 0.0_f32 && geom_dist > 0.0_f32 {
            dot_product(&unit_forward, &unit_dir).clamp(-1.0_f32, 1.0_f32)
        } else {
            1.0_f32
        };

        let distance_score = 1000.0_f32 / (dist.max(1.0_f32) + 150.0_f32);
        let fov_weight = 0.35_f32 + 0.65_f32 * f32::midpoint(cos_angle, 1.0_f32);
        let hysteresis = if current_enemy == Some(enemy.entity_num) {
            1.35_f32
        } else {
            1.0_f32
        };
        let score = distance_score * fov_weight * hysteresis;

        if score > best_score {
            best_score = score;
            best_index = Some(idx);
        }
    }

    best_index
}

/// Smoothly interpolates `current` view angles `[pitch, yaw, roll]` toward
/// `ideal` by at most `max_turn_deg` degrees per axis, wrapping across
/// `-180.0..=180.0` (`BotChangeViewAngle` / `BotChangeViewAngles` in
/// `code/game/ai_main.c`).
#[must_use]
pub fn bot_change_view_angles(current: [f32; 3], ideal: [f32; 3], max_turn_deg: f32) -> [f32; 3] {
    let max_step = if max_turn_deg.is_finite() {
        max_turn_deg.max(0.0_f32)
    } else {
        0.0_f32
    };

    let mut out = [0.0_f32; 3];
    for axis in 0..3 {
        let cur = wrap_angle_180(current[axis]);
        let tgt = wrap_angle_180(ideal[axis]);
        let delta = wrap_angle_180(tgt - cur);
        let step = delta.clamp(-max_step, max_step);
        out[axis] = wrap_angle_180(cur + step);
    }
    out[0] = out[0].clamp(-90.0_f32, 90.0_f32);
    out
}

/// Computes a horizontal unit direction and run speed toward `target`, stopping
/// inside `stop_radius`.
fn move_toward_point(origin: [f32; 3], target: [f32; 3], stop_radius: f32) -> ([f32; 3], f32) {
    let mut delta = vector_subtract(&target, &origin);
    delta[2] = 0.0_f32;
    let dist = vector_normalize(&mut delta);
    if dist <= stop_radius {
        ([0.0; 3], 0.0_f32)
    } else {
        (delta, BOT_RUN_SPEED)
    }
}

/// Computes the Euclidean distance between two 3D points.
fn distance_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let delta = vector_subtract(&b, &a);
    vector_length(&delta)
}

/// Converts a frame's high-level movement/aim/action decision into a Quake III
/// [`UserCmd`] (`BotInputToUserCommand` in `code/game/ai_main.c`).
fn build_user_cmd(now_ms: i32, next_viewangles: [f32; 3], decision: FrameDecision) -> UserCmd {
    let buttons = match decision.attack {
        AttackIntent::Hold => 0,
        AttackIntent::Fire | AttackIntent::RespawnPulse => BUTTON_ATTACK,
    };

    let weapon = u8::try_from(decision.selected_weapon).unwrap_or(0);
    let angles = [
        angle_to_short(next_viewangles[0]),
        angle_to_short(next_viewangles[1]),
        angle_to_short(next_viewangles[2]),
    ];

    let move_pitch = if decision.move_dir[2] == 0.0_f32 {
        0.0_f32
    } else {
        next_viewangles[0]
    };
    let (forward, right, _) = angle_vectors(&[move_pitch, next_viewangles[1], 0.0_f32]);
    let speed_cmd = decision.move_speed.clamp(0.0_f32, BOT_RUN_SPEED) * (127.0_f32 / BOT_RUN_SPEED);

    let mut f = dot_product(&forward, &decision.move_dir);
    let mut r = dot_product(&right, &decision.move_dir);
    let mut u = forward[2].abs() * decision.move_dir[2];
    let m = f.abs().max(r.abs()).max(u.abs());
    if m > 1.0e-5_f32 {
        let scale = speed_cmd / m;
        f *= scale;
        r *= scale;
        u *= scale;
    }

    let forward_move = clamp_char(f64_to_i32_trunc(f64::from(f).round()));
    let right_move = clamp_char(f64_to_i32_trunc(f64::from(r).round()));
    let mut up_move = clamp_char(f64_to_i32_trunc(f64::from(u).round()));

    match decision.posture {
        PostureIntent::Stand => {}
        PostureIntent::Jump => up_move = 127,
        PostureIntent::Crouch => up_move = -127,
    }

    UserCmd {
        server_time: now_ms,
        angles,
        buttons,
        weapon,
        forward_move,
        right_move,
        up_move,
    }
}

/// Stateful per-bot Quake III Arena AI controller (`bot_state_t` decision core).
///
/// Tracks the active [`BotAiNode`], enemy memory, reaction and fire-throttle
/// timers, combat strafing direction, and respawn pulse state across calls to
/// [`BotBrain::think`].
#[derive(Clone, Debug)]
pub struct BotBrain {
    node: BotAiNode,
    profile: BotSkillProfile,
    current_enemy: Option<i32>,
    last_enemy_origin: Option<[f32; 3]>,
    last_enemy_velocity: [f32; 3],
    enemy_sight_ms: i32,
    enemy_visible_ms: i32,
    chase_start_ms: i32,
    stand_until_ms: i32,
    respawn_ready_ms: i32,
    respawn_phase: RespawnPhase,
    last_think_ms: Option<i32>,
    strafe_side: StrafeSide,
    strafe_elapsed_ms: i32,
    jump_cooldown_until_ms: i32,
    crouch_until_ms: i32,
    fire_throttle_until_ms: i32,
    fire_throttle_phase: FireThrottlePhase,
    last_buttons: i32,
    rng_seed: i32,
}

impl Default for BotBrain {
    fn default() -> Self {
        Self::new(BotSkillProfile::default())
    }
}

impl BotBrain {
    /// Creates a new bot controller starting in [`BotAiNode::SeekLtG`] with a
    /// deterministic default RNG seed.
    #[must_use]
    pub const fn new(profile: BotSkillProfile) -> Self {
        Self::with_seed(profile, DEFAULT_BOT_RNG_SEED)
    }

    /// Creates a new bot controller with an explicit deterministic `rng_seed`.
    #[must_use]
    pub const fn with_seed(profile: BotSkillProfile, rng_seed: i32) -> Self {
        Self {
            node: BotAiNode::SeekLtG,
            profile,
            current_enemy: None,
            last_enemy_origin: None,
            last_enemy_velocity: [0.0; 3],
            enemy_sight_ms: 0,
            enemy_visible_ms: 0,
            chase_start_ms: 0,
            stand_until_ms: 0,
            respawn_ready_ms: 0,
            respawn_phase: RespawnPhase::WaitingDelay,
            last_think_ms: None,
            strafe_side: StrafeSide::Right,
            strafe_elapsed_ms: 0,
            jump_cooldown_until_ms: 0,
            crouch_until_ms: 0,
            fire_throttle_until_ms: 0,
            fire_throttle_phase: FireThrottlePhase::Shooting,
            last_buttons: 0,
            rng_seed,
        }
    }

    /// Convenience constructor building a [`BotSkillProfile::for_skill`] profile.
    #[must_use]
    pub fn for_skill(skill: f32) -> Self {
        Self::new(BotSkillProfile::for_skill(skill))
    }

    /// Returns the bot's active AI state machine node.
    #[must_use]
    pub const fn current_node(&self) -> BotAiNode {
        self.node
    }

    /// Returns the entity number of the currently tracked enemy, if any.
    #[must_use]
    pub const fn current_enemy(&self) -> Option<i32> {
        self.current_enemy
    }

    /// Returns the last observed world position of the tracked enemy, if any.
    #[must_use]
    pub const fn last_enemy_origin(&self) -> Option<[f32; 3]> {
        self.last_enemy_origin
    }

    /// Returns a reference to the bot's active skill profile.
    #[must_use]
    pub const fn profile(&self) -> &BotSkillProfile {
        &self.profile
    }

    /// Replaces the bot's skill profile at runtime.
    pub fn set_profile(&mut self, profile: BotSkillProfile) {
        self.profile = profile;
    }

    /// Sets the active AI state machine node explicitly.
    pub fn set_node(&mut self, node: BotAiNode) {
        self.node = node;
    }

    /// Transitions the bot into [`BotAiNode::Observer`] and clears transient combat state.
    pub fn enter_observer(&mut self) {
        self.clear_combat_memory();
        self.node = BotAiNode::Observer;
    }

    /// Leaves [`BotAiNode::Observer`] into [`BotAiNode::Stand`] (`AINode_Observer`).
    pub fn leave_observer(&mut self) {
        if self.node == BotAiNode::Observer {
            self.node = BotAiNode::Stand;
            self.stand_until_ms = self.last_think_ms.unwrap_or(0);
        }
    }

    /// Clears transient enemy memory, timers, and returns the bot to
    /// [`BotAiNode::SeekLtG`] (`BotResetState`).
    pub fn reset(&mut self) {
        self.clear_combat_memory();
        self.node = BotAiNode::SeekLtG;
        self.stand_until_ms = 0;
        self.respawn_ready_ms = 0;
        self.respawn_phase = RespawnPhase::WaitingDelay;
        self.last_think_ms = None;
        self.last_buttons = 0;
    }

    fn clear_combat_memory(&mut self) {
        self.current_enemy = None;
        self.last_enemy_origin = None;
        self.last_enemy_velocity = [0.0; 3];
        self.enemy_sight_ms = 0;
        self.enemy_visible_ms = 0;
        self.chase_start_ms = 0;
        self.strafe_elapsed_ms = 0;
        self.jump_cooldown_until_ms = 0;
        self.crouch_until_ms = 0;
        self.fire_throttle_until_ms = 0;
        self.fire_throttle_phase = FireThrottlePhase::Shooting;
    }

    /// Advances the bot's AI finite-state machine by one think frame and emits
    /// movement, aim, weapon selection, firing intent, and a ready-to-execute
    /// [`UserCmd`].
    #[must_use]
    pub fn think(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
    ) -> BotDecisionOutput {
        let dt_ms = self.last_think_ms.map_or(DEFAULT_THINK_DT_MS, |prev| {
            perception
                .now_ms
                .saturating_sub(prev)
                .clamp(1, MAX_THINK_DT_MS)
        });
        self.last_think_ms = Some(perception.now_ms);

        let eye = [
            perception.origin[0],
            perception.origin[1],
            perception.origin[2] + DEFAULT_VIEWHEIGHT,
        ];
        let (view_forward, _, _) = angle_vectors(&perception.viewangles);
        let max_turn_deg = self.profile.max_turn_rate_deg_per_sec() * (i32_to_f32(dt_ms) * 0.001);

        let decision =
            self.run_state_machine(perception, clip, eye, view_forward, dt_ms, max_turn_deg);
        let next_viewangles = bot_change_view_angles(
            perception.viewangles,
            decision.ideal_viewangles,
            max_turn_deg,
        );
        let usercmd = build_user_cmd(perception.now_ms, next_viewangles, decision);
        self.last_buttons = usercmd.buttons;

        BotDecisionOutput {
            next_node: self.node,
            ideal_viewangles: decision.ideal_viewangles,
            selected_weapon: decision.selected_weapon,
            move_dir: decision.move_dir,
            move_speed: decision.move_speed,
            fire: matches!(decision.attack, AttackIntent::Fire),
            jump: matches!(decision.posture, PostureIntent::Jump),
            crouch: matches!(decision.posture, PostureIntent::Crouch),
            usercmd,
        }
    }

    fn run_state_machine(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
        dt_ms: i32,
        max_turn_deg: f32,
    ) -> FrameDecision {
        // Global priority overrides matching every active AINode_* entry check.
        if perception.in_intermission {
            if self.node != BotAiNode::Intermission {
                self.clear_combat_memory();
                self.node = BotAiNode::Intermission;
            }
            return Self::idle_frame(perception);
        }

        if self.node == BotAiNode::Observer {
            return Self::idle_frame(perception);
        }

        if perception.health <= 0 {
            return self.step_respawn(perception);
        }

        for _ in 0..MAX_NODE_SWITCHES {
            let step = match self.node {
                BotAiNode::Intermission => {
                    self.stand_until_ms =
                        perception.now_ms.saturating_add(DEFAULT_STAND_DURATION_MS);
                    NodeStep::Switch(BotAiNode::Stand)
                }
                BotAiNode::Observer => NodeStep::Done(Self::idle_frame(perception)),
                BotAiNode::Respawn => {
                    self.respawn_phase = RespawnPhase::WaitingDelay;
                    NodeStep::Switch(BotAiNode::SeekLtG)
                }
                BotAiNode::Stand => self.step_stand(perception, clip, eye, view_forward),
                BotAiNode::SeekLtG => self.step_seek_ltg(perception, clip, eye, view_forward),
                BotAiNode::SeekNbG => self.step_seek_nbg(perception, clip, eye, view_forward),
                BotAiNode::BattleFight => {
                    self.step_battle_fight(perception, clip, eye, view_forward, dt_ms, max_turn_deg)
                }
                BotAiNode::BattleChase => {
                    self.step_battle_chase(perception, clip, eye, view_forward)
                }
                BotAiNode::BattleRetreat => {
                    self.step_battle_retreat(perception, clip, eye, view_forward, max_turn_deg)
                }
                BotAiNode::BattleNbG => {
                    self.step_battle_nbg(perception, clip, eye, view_forward, max_turn_deg)
                }
            };

            match step {
                NodeStep::Done(frame) => return frame,
                NodeStep::Switch(next) => self.node = next,
            }
        }

        Self::idle_frame(perception)
    }

    fn idle_frame(perception: &BotWorldPerception) -> FrameDecision {
        FrameDecision {
            ideal_viewangles: perception.viewangles,
            selected_weapon: perception.weapon,
            move_dir: [0.0; 3],
            move_speed: 0.0_f32,
            attack: AttackIntent::Hold,
            posture: PostureIntent::Stand,
        }
    }

    fn step_respawn(&mut self, perception: &BotWorldPerception) -> FrameDecision {
        if self.node != BotAiNode::Respawn {
            self.clear_combat_memory();
            self.node = BotAiNode::Respawn;
            self.respawn_ready_ms = perception.now_ms.saturating_add(RESPAWN_DELAY_MS);
            self.respawn_phase = RespawnPhase::WaitingDelay;
        }

        let attack = if perception.now_ms >= self.respawn_ready_ms {
            self.respawn_phase = RespawnPhase::PulsingAttack;
            // Toggle attack button on alternating respawn frames (`BotUpdateInput` hack).
            if (self.last_buttons & BUTTON_ATTACK) == 0 {
                AttackIntent::RespawnPulse
            } else {
                AttackIntent::Hold
            }
        } else {
            AttackIntent::Hold
        };

        FrameDecision {
            ideal_viewangles: perception.viewangles,
            selected_weapon: perception.weapon,
            move_dir: [0.0; 3],
            move_speed: 0.0_f32,
            attack,
            posture: PostureIntent::Stand,
        }
    }

    fn step_stand(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
    ) -> NodeStep {
        if let Some(enemy_idx) =
            bot_find_best_enemy(eye, view_forward, &perception.enemies, None, clip)
        {
            let enemy = perception.enemies[enemy_idx];
            self.acquire_enemy(enemy, perception.now_ms);
            let dist = distance_3d(perception.origin, enemy.origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }
            return NodeStep::Switch(BotAiNode::BattleFight);
        }

        if perception.now_ms >= self.stand_until_ms {
            return NodeStep::Switch(BotAiNode::SeekLtG);
        }

        NodeStep::Done(Self::idle_frame(perception))
    }

    fn step_seek_ltg(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
    ) -> NodeStep {
        if let Some(enemy_idx) =
            bot_find_best_enemy(eye, view_forward, &perception.enemies, None, clip)
        {
            let enemy = perception.enemies[enemy_idx];
            self.acquire_enemy(enemy, perception.now_ms);
            let dist = distance_3d(perception.origin, enemy.origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }
            return NodeStep::Switch(BotAiNode::BattleFight);
        }

        self.current_enemy = None;

        if let Some(nbg) = perception.nbg_goal
            && nbg.is_nearby
            && distance_3d(perception.origin, nbg.origin) > NBG_ARRIVAL_RADIUS
        {
            return NodeStep::Switch(BotAiNode::SeekNbG);
        }

        let (move_dir, move_speed, ideal_viewangles) = if let Some(ltg) = perception.ltg_goal {
            let (dir, speed) = move_toward_point(perception.origin, ltg.origin, LTG_ARRIVAL_RADIUS);
            let angles = if speed > 0.0_f32 {
                direction_to_view_angles(dir)
            } else {
                perception.viewangles
            };
            (dir, speed, angles)
        } else {
            ([0.0; 3], 0.0_f32, perception.viewangles)
        };

        let selected_weapon = bot_choose_best_weapon(
            perception.weapons_mask,
            &perception.ammo,
            350.0_f32,
            &self.profile,
        );

        NodeStep::Done(FrameDecision {
            ideal_viewangles,
            selected_weapon,
            move_dir,
            move_speed,
            attack: AttackIntent::Hold,
            posture: PostureIntent::Stand,
        })
    }

    fn step_seek_nbg(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
    ) -> NodeStep {
        if let Some(enemy_idx) =
            bot_find_best_enemy(eye, view_forward, &perception.enemies, None, clip)
        {
            let enemy = perception.enemies[enemy_idx];
            self.acquire_enemy(enemy, perception.now_ms);
            let dist = distance_3d(perception.origin, enemy.origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleNbG);
            }
            return NodeStep::Switch(BotAiNode::BattleFight);
        }

        let Some(nbg) = perception.nbg_goal else {
            return NodeStep::Switch(BotAiNode::SeekLtG);
        };
        if !nbg.is_nearby || distance_3d(perception.origin, nbg.origin) <= NBG_ARRIVAL_RADIUS {
            return NodeStep::Switch(BotAiNode::SeekLtG);
        }

        let (move_dir, move_speed) =
            move_toward_point(perception.origin, nbg.origin, NBG_ARRIVAL_RADIUS);
        let ideal_viewangles = if move_speed > 0.0_f32 {
            direction_to_view_angles(move_dir)
        } else {
            perception.viewangles
        };
        let selected_weapon = bot_choose_best_weapon(
            perception.weapons_mask,
            &perception.ammo,
            350.0_f32,
            &self.profile,
        );

        NodeStep::Done(FrameDecision {
            ideal_viewangles,
            selected_weapon,
            move_dir,
            move_speed,
            attack: AttackIntent::Hold,
            posture: PostureIntent::Stand,
        })
    }

    fn step_battle_fight(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
        dt_ms: i32,
        max_turn_deg: f32,
    ) -> NodeStep {
        if let Some(enemy_idx) = bot_find_best_enemy(
            eye,
            view_forward,
            &perception.enemies,
            self.current_enemy,
            clip,
        ) {
            let enemy = perception.enemies[enemy_idx];
            self.track_visible_enemy(enemy, perception.now_ms);

            let dist = distance_3d(perception.origin, enemy.origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }

            let selected_weapon = bot_choose_best_weapon(
                perception.weapons_mask,
                &perception.ammo,
                dist,
                &self.profile,
            );
            let ideal_viewangles = bot_aim_at_enemy(
                eye,
                enemy.origin,
                enemy.velocity,
                selected_weapon,
                &self.profile,
                &mut self.rng_seed,
            );
            let (move_dir, move_speed, posture) =
                self.compute_attack_move(perception, enemy.origin, dist, selected_weapon, dt_ms);
            let next_viewangles =
                bot_change_view_angles(perception.viewangles, ideal_viewangles, max_turn_deg);
            let attack = self.evaluate_attack(
                AttackCheck {
                    now_ms: perception.now_ms,
                    eye,
                    current_angles: next_viewangles,
                    target_angles: ideal_viewangles,
                    enemy_dist: dist,
                    weapon: selected_weapon,
                },
                clip,
            );

            return NodeStep::Done(FrameDecision {
                ideal_viewangles,
                selected_weapon,
                move_dir,
                move_speed,
                attack,
                posture,
            });
        }

        // No visible enemy: check if our current target died.
        if self.is_current_enemy_dead(&perception.enemies) {
            self.clear_combat_memory();
            return NodeStep::Switch(BotAiNode::SeekLtG);
        }

        // Refresh last known origin if perception still reports an occluded entry for current_enemy.
        if let Some(tracked) = self.find_tracked_observation(&perception.enemies) {
            self.last_enemy_origin = Some(tracked.origin);
            self.last_enemy_velocity = tracked.velocity;
        }

        if let Some(last_origin) = self.last_enemy_origin {
            let dist = distance_3d(perception.origin, last_origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                self.enemy_visible_ms = perception.now_ms;
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }
            self.chase_start_ms = perception.now_ms;
            return NodeStep::Switch(BotAiNode::BattleChase);
        }

        self.clear_combat_memory();
        NodeStep::Switch(BotAiNode::SeekLtG)
    }

    fn step_battle_chase(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
    ) -> NodeStep {
        if let Some(enemy_idx) = bot_find_best_enemy(
            eye,
            view_forward,
            &perception.enemies,
            self.current_enemy,
            clip,
        ) {
            let enemy = perception.enemies[enemy_idx];
            self.track_visible_enemy(enemy, perception.now_ms);
            let dist = distance_3d(perception.origin, enemy.origin);
            if bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }
            return NodeStep::Switch(BotAiNode::BattleFight);
        }

        if self.is_current_enemy_dead(&perception.enemies) {
            self.clear_combat_memory();
            return NodeStep::Switch(BotAiNode::SeekLtG);
        }

        let Some(last_origin) = self.last_enemy_origin else {
            self.clear_combat_memory();
            return NodeStep::Switch(BotAiNode::SeekLtG);
        };

        let dist_to_last = distance_3d(perception.origin, last_origin);
        if bot_wants_to_retreat(
            perception.health,
            perception.armor,
            dist_to_last,
            &self.profile,
        ) {
            self.enemy_visible_ms = perception.now_ms;
            return NodeStep::Switch(BotAiNode::BattleRetreat);
        }

        let chase_elapsed = perception.now_ms.saturating_sub(self.chase_start_ms);
        if dist_to_last <= CHASE_ARRIVAL_RADIUS || chase_elapsed >= MAX_CHASE_DURATION_MS {
            self.clear_combat_memory();
            return NodeStep::Switch(BotAiNode::SeekLtG);
        }

        if let Some(nbg) = perception.nbg_goal
            && nbg.is_nearby
        {
            let nbg_dist = distance_3d(perception.origin, nbg.origin);
            if nbg_dist > NBG_ARRIVAL_RADIUS && nbg_dist <= BATTLE_NBG_RANGE {
                return NodeStep::Switch(BotAiNode::BattleNbG);
            }
        }

        let (move_dir, move_speed) =
            move_toward_point(perception.origin, last_origin, CHASE_ARRIVAL_RADIUS);
        let look_vec = vector_subtract(&last_origin, &eye);
        let ideal_viewangles = direction_to_view_angles(look_vec);
        let selected_weapon = bot_choose_best_weapon(
            perception.weapons_mask,
            &perception.ammo,
            dist_to_last,
            &self.profile,
        );

        NodeStep::Done(FrameDecision {
            ideal_viewangles,
            selected_weapon,
            move_dir,
            move_speed,
            attack: AttackIntent::Hold,
            posture: PostureIntent::Stand,
        })
    }

    fn step_battle_retreat(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
        max_turn_deg: f32,
    ) -> NodeStep {
        let visible_enemy = bot_find_best_enemy(
            eye,
            view_forward,
            &perception.enemies,
            self.current_enemy,
            clip,
        )
        .map(|idx| perception.enemies[idx]);

        if let Some(enemy) = visible_enemy {
            self.track_visible_enemy(enemy, perception.now_ms);
            let dist = distance_3d(perception.origin, enemy.origin);
            if !bot_wants_to_retreat(perception.health, perception.armor, dist, &self.profile) {
                return NodeStep::Switch(BotAiNode::BattleFight);
            }
        } else {
            if self.is_current_enemy_dead(&perception.enemies) {
                self.clear_combat_memory();
                return NodeStep::Switch(BotAiNode::SeekLtG);
            }
            if perception.now_ms.saturating_sub(self.enemy_visible_ms) >= RETREAT_MEMORY_MS {
                self.clear_combat_memory();
                return NodeStep::Switch(BotAiNode::SeekLtG);
            }
            let threat_dist = self
                .last_enemy_origin
                .map_or(500.0_f32, |pos| distance_3d(perception.origin, pos));
            if !bot_wants_to_retreat(
                perception.health,
                perception.armor,
                threat_dist,
                &self.profile,
            ) {
                if self.last_enemy_origin.is_some() {
                    self.chase_start_ms = perception.now_ms;
                    return NodeStep::Switch(BotAiNode::BattleChase);
                }
                self.clear_combat_memory();
                return NodeStep::Switch(BotAiNode::SeekLtG);
            }
        }

        if let Some(nbg) = perception.nbg_goal
            && nbg.is_nearby
        {
            let nbg_dist = distance_3d(perception.origin, nbg.origin);
            if nbg_dist > NBG_ARRIVAL_RADIUS && nbg_dist <= BATTLE_NBG_RANGE {
                return NodeStep::Switch(BotAiNode::BattleNbG);
            }
        }

        // Retreat toward LTG supplies if available, else directly away from threat.
        let (move_dir, move_speed) = self.retreat_movement(perception);
        let threat_dist = self.threat_distance(perception.origin, visible_enemy, 400.0_f32);
        let selected_weapon = bot_choose_best_weapon(
            perception.weapons_mask,
            &perception.ammo,
            threat_dist,
            &self.profile,
        );

        let (ideal_viewangles, attack) = self.aim_while_moving(
            perception,
            visible_enemy,
            MoveAimContext {
                eye,
                move_dir,
                move_speed,
                threat_dist,
                selected_weapon,
                max_turn_deg,
            },
            clip,
        );

        NodeStep::Done(FrameDecision {
            ideal_viewangles,
            selected_weapon,
            move_dir,
            move_speed,
            attack,
            posture: PostureIntent::Stand,
        })
    }

    fn retreat_movement(&self, perception: &BotWorldPerception) -> ([f32; 3], f32) {
        if let Some(ltg) = perception.ltg_goal {
            return move_toward_point(perception.origin, ltg.origin, LTG_ARRIVAL_RADIUS);
        }
        if let Some(threat_origin) = self.last_enemy_origin {
            let mut away = vector_subtract(&perception.origin, &threat_origin);
            away[2] = 0.0_f32;
            if vector_normalize(&mut away) > 0.0_f32 {
                return (away, BOT_RUN_SPEED);
            }
        }
        ([0.0; 3], 0.0_f32)
    }

    fn threat_distance(
        &self,
        origin: [f32; 3],
        visible_enemy: Option<BotEnemyObservation>,
        fallback: f32,
    ) -> f32 {
        visible_enemy
            .map(|e| distance_3d(origin, e.origin))
            .or_else(|| self.last_enemy_origin.map(|p| distance_3d(origin, p)))
            .unwrap_or(fallback)
    }

    fn aim_while_moving(
        &mut self,
        perception: &BotWorldPerception,
        visible_enemy: Option<BotEnemyObservation>,
        ctx: MoveAimContext,
        clip: Option<&ClipMap>,
    ) -> ([f32; 3], AttackIntent) {
        if let Some(enemy) = visible_enemy
            && self.profile.strafe_tendency > 0.3_f32
        {
            let aim = bot_aim_at_enemy(
                ctx.eye,
                enemy.origin,
                enemy.velocity,
                ctx.selected_weapon,
                &self.profile,
                &mut self.rng_seed,
            );
            let next_angles = bot_change_view_angles(perception.viewangles, aim, ctx.max_turn_deg);
            let intent = self.evaluate_attack(
                AttackCheck {
                    now_ms: perception.now_ms,
                    eye: ctx.eye,
                    current_angles: next_angles,
                    target_angles: aim,
                    enemy_dist: ctx.threat_dist,
                    weapon: ctx.selected_weapon,
                },
                clip,
            );
            (aim, intent)
        } else {
            let look = if ctx.move_speed > 0.0_f32 {
                direction_to_view_angles(ctx.move_dir)
            } else {
                perception.viewangles
            };
            (look, AttackIntent::Hold)
        }
    }

    fn step_battle_nbg(
        &mut self,
        perception: &BotWorldPerception,
        clip: Option<&ClipMap>,
        eye: [f32; 3],
        view_forward: [f32; 3],
        max_turn_deg: f32,
    ) -> NodeStep {
        let visible_enemy = bot_find_best_enemy(
            eye,
            view_forward,
            &perception.enemies,
            self.current_enemy,
            clip,
        )
        .map(|idx| perception.enemies[idx]);

        if let Some(enemy) = visible_enemy {
            self.track_visible_enemy(enemy, perception.now_ms);
        } else if self.is_current_enemy_dead(&perception.enemies)
            || perception.now_ms.saturating_sub(self.enemy_visible_ms) >= RETREAT_MEMORY_MS
        {
            self.clear_combat_memory();
            return NodeStep::Switch(BotAiNode::SeekNbG);
        }

        let nbg_active = perception.nbg_goal.filter(|g| {
            g.is_nearby && distance_3d(perception.origin, g.origin) > NBG_ARRIVAL_RADIUS
        });
        let Some(nbg) = nbg_active else {
            let threat_dist = self.threat_distance(perception.origin, visible_enemy, 400.0_f32);
            if bot_wants_to_retreat(
                perception.health,
                perception.armor,
                threat_dist,
                &self.profile,
            ) {
                return NodeStep::Switch(BotAiNode::BattleRetreat);
            }
            if visible_enemy.is_some() {
                return NodeStep::Switch(BotAiNode::BattleFight);
            }
            if self.last_enemy_origin.is_some() {
                self.chase_start_ms = perception.now_ms;
                return NodeStep::Switch(BotAiNode::BattleChase);
            }
            return NodeStep::Switch(BotAiNode::SeekLtG);
        };

        let (move_dir, move_speed) =
            move_toward_point(perception.origin, nbg.origin, NBG_ARRIVAL_RADIUS);
        let threat_dist =
            visible_enemy.map_or(350.0_f32, |e| distance_3d(perception.origin, e.origin));
        let selected_weapon = bot_choose_best_weapon(
            perception.weapons_mask,
            &perception.ammo,
            threat_dist,
            &self.profile,
        );

        let (ideal_viewangles, attack) = self.aim_while_moving(
            perception,
            visible_enemy,
            MoveAimContext {
                eye,
                move_dir,
                move_speed,
                threat_dist,
                selected_weapon,
                max_turn_deg,
            },
            clip,
        );

        NodeStep::Done(FrameDecision {
            ideal_viewangles,
            selected_weapon,
            move_dir,
            move_speed,
            attack,
            posture: PostureIntent::Stand,
        })
    }

    fn acquire_enemy(&mut self, enemy: BotEnemyObservation, now_ms: i32) {
        self.current_enemy = Some(enemy.entity_num);
        self.last_enemy_origin = Some(enemy.origin);
        self.last_enemy_velocity = enemy.velocity;
        self.enemy_sight_ms = now_ms;
        self.enemy_visible_ms = now_ms;
    }

    fn track_visible_enemy(&mut self, enemy: BotEnemyObservation, now_ms: i32) {
        if self.current_enemy != Some(enemy.entity_num) {
            self.enemy_sight_ms = now_ms;
        }
        self.current_enemy = Some(enemy.entity_num);
        self.last_enemy_origin = Some(enemy.origin);
        self.last_enemy_velocity = enemy.velocity;
        self.enemy_visible_ms = now_ms;
    }

    fn find_tracked_observation<'a>(
        &self,
        enemies: &'a [BotEnemyObservation],
    ) -> Option<&'a BotEnemyObservation> {
        let target_id = self.current_enemy?;
        enemies.iter().find(|e| e.entity_num == target_id)
    }

    fn is_current_enemy_dead(&self, enemies: &[BotEnemyObservation]) -> bool {
        self.find_tracked_observation(enemies)
            .is_some_and(|e| e.health_estimate <= 0)
    }

    /// Combat movement generator (`BotAttackMove` in `code/game/ai_dmq3.c`).
    fn compute_attack_move(
        &mut self,
        perception: &BotWorldPerception,
        enemy_origin: [f32; 3],
        dist: f32,
        weapon: usize,
        dt_ms: i32,
    ) -> ([f32; 3], f32, PostureIntent) {
        let attack_skill = self.profile.strafe_tendency.clamp(0.0_f32, 1.0_f32);
        if attack_skill < 0.2_f32 {
            return ([0.0; 3], 0.0_f32, PostureIntent::Stand);
        }

        let mut forward = vector_subtract(&enemy_origin, &perception.origin);
        forward[2] = 0.0_f32;
        if vector_normalize(&mut forward) == 0.0_f32 {
            forward = [1.0_f32, 0.0_f32, 0.0_f32];
        }
        let backward = vector_scale(&forward, -1.0_f32);

        let posture = self.choose_combat_posture(perception.now_ms);

        let (attack_dist, attack_range) = if weapon == WP_GAUNTLET {
            (0.0_f32, 0.0_f32)
        } else if weapon_splash_radius(weapon) > 0.0_f32 {
            (SPLASH_ATTACK_DIST, ATTACK_DIST_RANGE)
        } else {
            (IDEAL_ATTACK_DIST, ATTACK_DIST_RANGE)
        };

        // Low-skill bots only advance or backpedal without circle-strafing.
        if attack_skill <= 0.4_f32 {
            if dist > attack_dist + attack_range {
                return (forward, BOT_RUN_SPEED, posture);
            }
            if dist < attack_dist - attack_range {
                return (backward, BOT_RUN_SPEED, posture);
            }
            return ([0.0; 3], 0.0_f32, posture);
        }

        // Circle-strafing with skill-scaled direction reversals (`BotAttackMove`).
        self.strafe_elapsed_ms = self.strafe_elapsed_ms.saturating_add(dt_ms);
        let mut strafe_change_ms = 400.0_f32 + (1.0_f32 - attack_skill) * 200.0_f32;
        if attack_skill > 0.7_f32 {
            strafe_change_ms += q_crandom(&mut self.rng_seed) * 200.0_f32;
        }
        let threshold_ms = f64_to_i32_trunc(f64::from(strafe_change_ms.max(150.0_f32)));
        if self.strafe_elapsed_ms > threshold_ms && q_random(&mut self.rng_seed) > 0.65_f32 {
            self.strafe_side = self.strafe_side.flip();
            self.strafe_elapsed_ms = 0;
        }

        let up = [0.0_f32, 0.0_f32, 1.0_f32];
        let mut sideward = cross_product(&forward, &up);
        if self.strafe_side == StrafeSide::Left {
            sideward = vector_scale(&sideward, -1.0_f32);
        }

        let mut combined = sideward;
        if dist > attack_dist + attack_range {
            combined = vector_add(&combined, &forward);
        } else if dist < attack_dist - attack_range {
            combined = vector_add(&combined, &backward);
        }
        let _ = vector_normalize(&mut combined);

        (combined, BOT_RUN_SPEED, posture)
    }

    fn choose_combat_posture(&mut self, now_ms: i32) -> PostureIntent {
        let jumper = self.profile.jumper.clamp(0.0_f32, 1.0_f32);
        let croucher = self.profile.croucher.clamp(0.0_f32, 1.0_f32);

        if now_ms < self.crouch_until_ms {
            return PostureIntent::Crouch;
        }

        // Mirrors `BotAttackMove` (`ai_dmq3.c` lines 2676-2695): test jumper directly
        // with a 1-second jump cooldown, then croucher when not recently crouched.
        if now_ms >= self.crouch_until_ms.saturating_add(1000) {
            if q_random(&mut self.rng_seed) < jumper {
                if now_ms >= self.jump_cooldown_until_ms {
                    self.jump_cooldown_until_ms = now_ms.saturating_add(1000);
                    return PostureIntent::Jump;
                }
                return PostureIntent::Stand;
            }
            if q_random(&mut self.rng_seed) < croucher {
                let dur_ms = f64_to_i32_trunc(f64::from(croucher) * 5000.0_f64).max(300);
                self.crouch_until_ms = now_ms.saturating_add(dur_ms);
                return PostureIntent::Crouch;
            }
        }

        PostureIntent::Stand
    }

    /// Evaluates reaction time, fire throttle, aim cone, gauntlet reach, and
    /// splash wall clearance (`BotCheckAttack` in `code/game/ai_dmq3.c`).
    fn evaluate_attack(&mut self, check: AttackCheck, clip: Option<&ClipMap>) -> AttackIntent {
        if check.weapon == WP_NONE {
            return AttackIntent::Hold;
        }

        // Reaction delay since sighting this opponent.
        if check.now_ms.saturating_sub(self.enemy_sight_ms) < self.profile.reaction_time_ms {
            return AttackIntent::Hold;
        }

        // Fire throttle duty cycle (`BotCheckAttack` lines 3597-3608).
        let fire_throttle = self.profile.fire_throttle.clamp(0.0_f32, 1.0_f32);
        if self.fire_throttle_phase == FireThrottlePhase::CoolingDown
            && check.now_ms < self.fire_throttle_until_ms
        {
            return AttackIntent::Hold;
        }
        if fire_throttle < 0.99_f32 && check.now_ms >= self.fire_throttle_until_ms {
            if q_random(&mut self.rng_seed) > fire_throttle {
                let wait_ms = f64_to_i32_trunc(f64::from(fire_throttle) * 1000.0_f64).max(50);
                self.fire_throttle_phase = FireThrottlePhase::CoolingDown;
                self.fire_throttle_until_ms = check.now_ms.saturating_add(wait_ms);
            } else {
                let shoot_ms =
                    f64_to_i32_trunc((1.0_f64 - f64::from(fire_throttle)) * 1000.0_f64).max(100);
                self.fire_throttle_phase = FireThrottlePhase::Shooting;
                self.fire_throttle_until_ms = check.now_ms.saturating_add(shoot_ms);
            }
        }

        // Gauntlet requires melee range.
        if check.weapon == WP_GAUNTLET && check.enemy_dist > GAUNTLET_ATTACK_RANGE {
            return AttackIntent::Hold;
        }

        // Weapon aim cone check (`InFieldOfVision`: 120 deg close, 50 deg standard, 30 deg rail).
        let cone_fov = if check.enemy_dist < 100.0_f32 {
            120.0_f32
        } else if check.weapon == WP_RAILGUN {
            30.0_f32
        } else {
            50.0_f32
        };
        if !in_field_of_vision(check.current_angles, cone_fov, check.target_angles) {
            return AttackIntent::Hold;
        }

        // Self-splash wall clearance check (`BotCheckAttack` lines 3655-3661).
        let splash_radius = weapon_splash_radius(check.weapon);
        if splash_radius > 0.0_f32
            && let Some(cm) = clip
        {
            let (aim_fwd, _, _) = angle_vectors(&check.current_angles);
            let check_end = vector_ma(&check.eye, splash_radius, &aim_fwd);
            let tr = box_trace(
                cm,
                check.eye,
                check_end,
                [-4.0; 3],
                [4.0; 3],
                0,
                CONTENTS_SOLID,
                false,
            );
            if tr.fraction < 1.0_f32 && tr.fraction * splash_radius < check.enemy_dist {
                return AttackIntent::Hold;
            }
        }

        AttackIntent::Fire
    }
}
