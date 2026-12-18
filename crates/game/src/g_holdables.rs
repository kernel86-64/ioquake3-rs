//! Holdable items (`HI_TELEPORTER`, `HI_MEDKIT`) and timed powerup lifecycle
//! (`PW_QUAD`..`PW_FLIGHT`) ported from `code/game/g_items.c`,
//! `code/game/g_active.c`, `code/game/g_combat.c`, `code/game/g_misc.c`, and
//! `code/game/bg_pmove.c`.
//!
//! # Examples
//!
//! ```
//! use ioq3_game::bg_public::{STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH};
//! use ioq3_game::g_holdables::{
//!     DEFAULT_QUAD_FACTOR, DamageGeometry, HoldableItem, HoldableUseOutcome, PowerupKind,
//!     battlesuit_damage_scale, grant_powerup, haste_fire_interval_ms, quad_damage_multiplier,
//!     step_client_timers, use_holdable_item,
//! };
//! use ioq3_qcommon::player_state::PlayerState;
//!
//! let mut ps = PlayerState::default();
//! ps.stats[STAT_MAX_HEALTH] = 100;
//! ps.stats[STAT_HEALTH] = 40;
//! ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Medkit.to_stat_holdable();
//!
//! let mut seed = 1;
//! let outcome = use_holdable_item(&mut ps, &[], &mut seed);
//! assert!(matches!(
//!     outcome,
//!     HoldableUseOutcome::UsedMedkit {
//!         old_health: 40,
//!         new_health: 125,
//!         ..
//!     }
//! ));
//! assert_eq!(ps.stats[STAT_HOLDABLE_ITEM], 0);
//!
//! grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 1_000);
//! assert!((quad_damage_multiplier(&ps, 5_000, DEFAULT_QUAD_FACTOR) - 3.0).abs() < f32::EPSILON);
//! assert!((battlesuit_damage_scale(&ps, 5_000, DamageGeometry::Splash) - 1.0).abs() < f32::EPSILON);
//! assert_eq!(haste_fire_interval_ms(800, &ps, 5_000), 800);
//! let _events = step_client_timers(&mut ps, 2_000, 1_000, DEFAULT_QUAD_FACTOR);
//! ```

use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{angle_vectors, q_random, vector_length, vector_scale, vector_subtract};

use crate::bg_misc::{bg_find_item_for_holdable, bg_itemlist, item_index};
use crate::bg_public::{
    EF_TELEPORT_BIT, EV_EVENT_BIT1, EV_EVENT_BITS, EV_POWERUP_REGEN, HI_MEDKIT, HI_NONE,
    HI_TELEPORTER, IT_HOLDABLE, PM_DEAD, PMF_TIME_KNOCKBACK, PW_BATTLESUIT, PW_BLUEFLAG, PW_FLIGHT,
    PW_HASTE, PW_INVIS, PW_NEUTRALFLAG, PW_QUAD, PW_REDFLAG, PW_REGEN, STAT_ARMOR, STAT_HEALTH,
    STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH,
};
use crate::g_client::{MAX_SPAWN_POINTS, set_client_view_angle};
use crate::g_combat::f64_to_i32_trunc;

/// Default maximum health when `STAT_MAX_HEALTH` has not been initialized (`100`).
pub const DEFAULT_MAX_HEALTH: i32 = 100;
/// Bonus health granted above `STAT_MAX_HEALTH` when activating a Medkit (`+25`).
pub const MEDKIT_HEALTH_BONUS: i32 = 25;

/// Vertical lift applied to a teleport destination origin (`TeleportPlayer` adds `+1` to Z).
pub const TELEPORT_ORIGIN_Z_OFFSET: f32 = 1.0;
/// Forward exit speed imparted by `TeleportPlayer` (`400` u/s).
pub const TELEPORT_PUSH_SPEED: f32 = 400.0;
/// Knockback movement hold time applied by `TeleportPlayer` (`160` ms).
pub const TELEPORT_HOLD_TIME_MS: i32 = 160;

/// Sound asset played when a player activates a Medkit (`code/cgame/cg_main.c`).
pub const MEDKIT_USE_SOUND: &str = "sound/items/use_medkit.wav";
/// Sound asset played at the departure point of a Personal Teleporter (`code/cgame/cg_main.c`).
pub const TELEPORT_OUT_SOUND: &str = "sound/world/teleout.wav";
/// Sound asset played at the arrival point of a Personal Teleporter (`code/cgame/cg_main.c`).
pub const TELEPORT_IN_SOUND: &str = "sound/world/telein.wav";
/// Sound asset played when a timed powerup crosses a wear-off threshold (`code/cgame/cg_main.c`).
pub const POWERUP_WEAROFF_SOUND: &str = "sound/items/wearoff.wav";

/// Remaining-time thresholds (in milliseconds) that trigger powerup wear-off warnings.
pub const POWERUP_WEAROFF_THRESHOLDS_MS: [i32; 3] = [3_000, 2_000, 1_000];
/// Interval between once-per-second `ClientTimerActions` ticks in milliseconds (`1000` ms).
pub const TIMER_TICK_MS: i32 = 1_000;

/// Default duration for Quad, Battle Suit, Haste, Invisibility, and Regeneration (`30` seconds).
pub const DEFAULT_POWERUP_DURATION_MS: i32 = 30_000;
/// Default duration for Flight (`60` seconds in `bg_itemlist`).
pub const FLIGHT_POWERUP_DURATION_MS: i32 = 60_000;

/// Health gained per second from `PW_REGEN` while below `STAT_MAX_HEALTH`.
pub const REGEN_LOW_HEAL_PER_SEC: i32 = 15;
/// Health gained per second from `PW_REGEN` while between `STAT_MAX_HEALTH` and `2 * STAT_MAX_HEALTH`.
pub const REGEN_HIGH_HEAL_PER_SEC: i32 = 5;
/// Soft cap multiplier applied to the `+15` `PW_REGEN` burst (`max_health * 1.1` in `g_active.c`).
pub const REGEN_SOFT_CAP_FACTOR: f64 = 1.1;

/// Default Quad Damage multiplier (`g_quadfactor = 3.0`).
pub const DEFAULT_QUAD_FACTOR: f32 = 3.0;
/// Direct-hit damage multiplier while `PW_BATTLESUIT` is active (`0.5` in `g_combat.c`).
pub const BATTLESUIT_DIRECT_SCALE: f32 = 0.5;
/// Splash/radius damage multiplier while `PW_BATTLESUIT` is active (`0.0` in `g_combat.c`).
pub const BATTLESUIT_SPLASH_SCALE: f32 = 0.0;
/// Weapon-fire divisor and movement-speed multiplier while `PW_HASTE` is active (`1.3`).
pub const HASTE_SPEED_FACTOR: f64 = 1.3;

/// Base Quake III Arena holdable inventory items (`HI_NONE`, `HI_TELEPORTER`, `HI_MEDKIT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HoldableItem {
    /// No holdable item currently carried (`HI_NONE = 0`).
    #[default]
    None,
    /// Personal Teleporter (`HI_TELEPORTER = 1`).
    Teleporter,
    /// Medkit (`HI_MEDKIT = 2`).
    Medkit,
}

impl HoldableItem {
    /// Decodes a `STAT_HOLDABLE_ITEM` value into a [`HoldableItem`].
    ///
    /// Matches Quake III Arena's `Pickup_Holdable` / `bg_pmove` representation
    /// (an index into `bg_itemlist`, e.g. `26` for Teleporter and `27` for
    /// Medkit) and also accepts bare `HI_*` tags (`0`, `1`, `2`). Any other
    /// value decodes to [`HoldableItem::None`].
    #[must_use]
    pub fn from_stat_holdable(stat_value: i32) -> Self {
        let Ok(raw) = usize::try_from(stat_value) else {
            return Self::None;
        };
        if raw == HI_NONE {
            return Self::None;
        }
        if let Some(item) = bg_itemlist().get(raw)
            && item.gi_type == IT_HOLDABLE
            && let Ok(tag) = usize::try_from(item.gi_tag)
        {
            return Self::from_hi_tag(tag);
        }
        Self::from_hi_tag(raw)
    }

    /// Encodes this holdable item for storage in `ps.stats[STAT_HOLDABLE_ITEM]`.
    ///
    /// Returns `0` for [`HoldableItem::None`], or the corresponding
    /// `bg_itemlist` item index matching `Pickup_Holdable` in
    /// `code/game/g_items.c` and `PM_Weapon` in `code/game/bg_pmove.c`.
    #[must_use]
    pub fn to_stat_holdable(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Teleporter => holdable_item_stat_index(HI_TELEPORTER),
            Self::Medkit => holdable_item_stat_index(HI_MEDKIT),
        }
    }

    /// Converts a `bg_public::HI_*` tag (`0`, `1`, `2`) into a [`HoldableItem`].
    #[must_use]
    pub const fn from_hi_tag(tag: usize) -> Self {
        match tag {
            HI_TELEPORTER => Self::Teleporter,
            HI_MEDKIT => Self::Medkit,
            _ => Self::None,
        }
    }

    /// Returns the `bg_public::HI_*` tag index for this holdable item.
    #[must_use]
    pub const fn hi_tag(self) -> usize {
        match self {
            Self::None => HI_NONE,
            Self::Teleporter => HI_TELEPORTER,
            Self::Medkit => HI_MEDKIT,
        }
    }
}

fn holdable_item_stat_index(hi_tag: usize) -> i32 {
    bg_find_item_for_holdable(hi_tag)
        .and_then(item_index)
        .and_then(|idx| i32::try_from(idx).ok())
        .unwrap_or_else(|| i32::try_from(hi_tag).unwrap_or(0))
}

/// Outcome of invoking [`use_holdable_item`] on a player's state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HoldableUseOutcome {
    /// The player's `STAT_HOLDABLE_ITEM` slot is empty or unrecognized.
    NotHeld,
    /// Dead players (`PM_DEAD` or `STAT_HEALTH <= 0`) cannot activate holdables.
    DeadCannotUse,
    /// Medkit activation was refused because health is already at or above `max_health + 25`.
    AlreadyAtMaxHealth,
    /// Medkit was consumed and restored player health to `max_health + 25`.
    UsedMedkit {
        /// Health prior to medkit activation.
        old_health: i32,
        /// Health after medkit activation (`max_health + 25`).
        new_health: i32,
        /// Activation sound asset (`sound/items/use_medkit.wav`).
        sound: &'static str,
    },
    /// Personal Teleporter was consumed and relocated the player to a spawn point.
    UsedTeleporter {
        /// Final destination origin after applying `TeleportPlayer`'s `+1` Z lift.
        dest_origin: [f32; 3],
        /// Destination facing yaw in degrees.
        dest_yaw: f32,
        /// Departure sound asset (`sound/world/teleout.wav`).
        sound_out: &'static str,
        /// Arrival sound asset (`sound/world/telein.wav`).
        sound_in: &'static str,
    },
    /// Personal Teleporter could not activate because `spawn_candidates` was empty.
    NoSpawnPointAvailable,
}

/// Timed Quake III Arena powerups (`PW_QUAD`..`PW_FLIGHT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerupKind {
    /// Quad Damage (`PW_QUAD = 1`).
    Quad,
    /// Battle Suit (`PW_BATTLESUIT = 2`).
    Battlesuit,
    /// Haste (`PW_HASTE = 3`).
    Haste,
    /// Invisibility (`PW_INVIS = 4`).
    Invis,
    /// Regeneration (`PW_REGEN = 5`).
    Regen,
    /// Flight (`PW_FLIGHT = 6`).
    Flight,
}

impl PowerupKind {
    /// All six timed baseq3 powerups in ascending `PW_*` index order.
    pub const ALL: [Self; 6] = [
        Self::Quad,
        Self::Battlesuit,
        Self::Haste,
        Self::Invis,
        Self::Regen,
        Self::Flight,
    ];

    /// Returns the exact `bg_public::PW_*` slot index in `PlayerState::powerups`.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Quad => PW_QUAD,
            Self::Battlesuit => PW_BATTLESUIT,
            Self::Haste => PW_HASTE,
            Self::Invis => PW_INVIS,
            Self::Regen => PW_REGEN,
            Self::Flight => PW_FLIGHT,
        }
    }

    /// Maps a `bg_public::PW_*` slot index to its [`PowerupKind`], if timed.
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            PW_QUAD => Some(Self::Quad),
            PW_BATTLESUIT => Some(Self::Battlesuit),
            PW_HASTE => Some(Self::Haste),
            PW_INVIS => Some(Self::Invis),
            PW_REGEN => Some(Self::Regen),
            PW_FLIGHT => Some(Self::Flight),
            _ => None,
        }
    }

    /// Returns the standard Quake III Arena pickup duration in milliseconds.
    #[must_use]
    pub const fn default_duration_ms(self) -> i32 {
        match self {
            Self::Flight => FLIGHT_POWERUP_DURATION_MS,
            Self::Quad | Self::Battlesuit | Self::Haste | Self::Invis | Self::Regen => {
                DEFAULT_POWERUP_DURATION_MS
            }
        }
    }

    /// Returns `true` when this powerup has not yet expired (`expiry > now_ms`).
    #[must_use]
    pub const fn is_active(self, ps: &PlayerState, now_ms: i32) -> bool {
        ps.powerups[self.index()] > now_ms
    }

    /// Returns remaining active milliseconds for this powerup, or `0` if expired.
    #[must_use]
    pub const fn remaining_ms(self, ps: &PlayerState, now_ms: i32) -> i32 {
        let expiry = ps.powerups[self.index()];
        if expiry > now_ms {
            expiry.saturating_sub(now_ms)
        } else {
            0
        }
    }
}

/// Summary of powerup expirations, wear-off warnings, regeneration, and
/// over-max health/armor decay produced by [`step_client_timers`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerupStepEvents {
    /// Timed powerups cleared to `0` because `now_ms >= expiry`.
    pub expired: Vec<PowerupKind>,
    /// Active timed powerups whose remaining time crossed `3000`, `2000`, or `1000` ms.
    pub wearoff_warning: Vec<PowerupKind>,
    /// Total health points restored by `PW_REGEN` across all ticks in this step.
    pub regen_healed: i32,
    /// Total over-max health points lost to decay across all ticks in this step.
    pub decay_lost_health: i32,
    /// Total over-max armor points lost to decay across all ticks in this step.
    pub decay_lost_armor: i32,
}

impl PowerupStepEvents {
    /// Returns [`POWERUP_WEAROFF_SOUND`] when at least one powerup triggered a
    /// wear-off warning during this step.
    #[must_use]
    pub fn wearoff_sound(&self) -> Option<&'static str> {
        (!self.wearoff_warning.is_empty()).then_some(POWERUP_WEAROFF_SOUND)
    }
}

/// Geometry of an incoming damage instance for [`battlesuit_damage_scale`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DamageGeometry {
    /// Direct hit (Battle Suit reduces damage by 50%).
    Direct,
    /// Indirect radius/splash damage (`DAMAGE_RADIUS`; Battle Suit blocks 100%).
    Splash,
}

const fn effective_max_health(ps: &PlayerState) -> i32 {
    let max_hp = ps.stats[STAT_MAX_HEALTH];
    if max_hp > 0 {
        max_hp
    } else {
        DEFAULT_MAX_HEALTH
    }
}

fn add_external_event(ps: &mut PlayerState, event: i32, event_parm: i32, now_ms: i32) {
    let bits = (ps.external_event & EV_EVENT_BITS).wrapping_add(EV_EVENT_BIT1) & EV_EVENT_BITS;
    ps.external_event = event | bits;
    ps.external_event_parm = event_parm;
    ps.external_event_time = now_ms;
}

fn select_furthest_spawn_candidate(
    current_origin: [f32; 3],
    spawn_candidates: &[([f32; 3], f32)],
    prng_seed: &mut i32,
) -> Option<([f32; 3], f32)> {
    if spawn_candidates.is_empty() {
        return None;
    }

    let mut ranked: Vec<(f32, [f32; 3], f32)> = spawn_candidates
        .iter()
        .map(|&(origin, yaw)| {
            let delta = vector_subtract(&origin, &current_origin);
            let dist = vector_length(&delta);
            (dist, origin, yaw)
        })
        .collect();

    // Stable descending sort matches C `SelectRandomFurthestSpawnPoint` order on ties.
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.truncate(MAX_SPAWN_POINTS);

    let top_half = ranked.len() / 2;
    let chosen_idx = if top_half == 0 {
        0
    } else {
        let top_half_i32 = i32::try_from(top_half).unwrap_or(1);
        let scaled = f64::from(q_random(prng_seed)) * f64::from(top_half_i32);
        let raw = f64_to_i32_trunc(scaled);
        usize::try_from(raw).unwrap_or(0).min(top_half - 1)
    };

    ranked
        .get(chosen_idx)
        .map(|&(_, origin, yaw)| (origin, yaw))
}

/// Activates the player's currently held item (`STAT_HOLDABLE_ITEM`).
///
/// Mirrors Quake III Arena's `PM_Weapon` holdable checks, `ClientEvents`
/// (`EV_USE_ITEM1` / `EV_USE_ITEM2`), and `TeleportPlayer`:
/// - Dead players (`pm_type == PM_DEAD` or `STAT_HEALTH <= 0`) are refused
///   with [`HoldableUseOutcome::DeadCannotUse`] without consuming the slot.
/// - [`HoldableItem::Medkit`]: refuses activation if health is already
///   `>= max_health + 25`; otherwise sets `STAT_HEALTH = max_health + 25`,
///   clears `STAT_HOLDABLE_ITEM`, and returns [`MEDKIT_USE_SOUND`].
/// - [`HoldableItem::Teleporter`]: picks from the furthest half of
///   `spawn_candidates` (seeded by `prng_seed`), drops carried CTF flags,
///   moves `ps.origin` to `[x, y, z + 1]`, replaces velocity with a `400` u/s
///   forward push along `dest_yaw`, applies `160` ms `PMF_TIME_KNOCKBACK`,
///   updates view/delta angles, toggles `EF_TELEPORT_BIT`, clears
///   `STAT_HOLDABLE_ITEM`, and returns [`TELEPORT_OUT_SOUND`] and
///   [`TELEPORT_IN_SOUND`].
pub fn use_holdable_item(
    ps: &mut PlayerState,
    spawn_candidates: &[([f32; 3], f32)],
    prng_seed: &mut i32,
) -> HoldableUseOutcome {
    if ps.pm_type == PM_DEAD || ps.stats[STAT_HEALTH] <= 0 {
        return HoldableUseOutcome::DeadCannotUse;
    }

    match HoldableItem::from_stat_holdable(ps.stats[STAT_HOLDABLE_ITEM]) {
        HoldableItem::None => HoldableUseOutcome::NotHeld,
        HoldableItem::Medkit => {
            let max_health = effective_max_health(ps);
            let target_health = max_health.saturating_add(MEDKIT_HEALTH_BONUS);
            let old_health = ps.stats[STAT_HEALTH];
            if old_health >= target_health {
                return HoldableUseOutcome::AlreadyAtMaxHealth;
            }
            ps.stats[STAT_HEALTH] = target_health;
            ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::None.to_stat_holdable();
            HoldableUseOutcome::UsedMedkit {
                old_health,
                new_health: target_health,
                sound: MEDKIT_USE_SOUND,
            }
        }
        HoldableItem::Teleporter => {
            let Some((chosen_origin, chosen_yaw)) =
                select_furthest_spawn_candidate(ps.origin, spawn_candidates, prng_seed)
            else {
                return HoldableUseOutcome::NoSpawnPointAvailable;
            };

            // Personal teleporter drops any carried CTF flags (`g_active.c:EV_USE_ITEM1`).
            ps.powerups[PW_REDFLAG] = 0;
            ps.powerups[PW_BLUEFLAG] = 0;
            ps.powerups[PW_NEUTRALFLAG] = 0;

            let dest_origin = [
                chosen_origin[0],
                chosen_origin[1],
                chosen_origin[2] + TELEPORT_ORIGIN_Z_OFFSET,
            ];
            let dest_angles = [0.0, chosen_yaw, 0.0];
            let (forward, _, _) = angle_vectors(&dest_angles);

            ps.origin = dest_origin;
            ps.velocity = vector_scale(&forward, TELEPORT_PUSH_SPEED);
            ps.pm_time = TELEPORT_HOLD_TIME_MS;
            ps.pm_flags |= PMF_TIME_KNOCKBACK;
            set_client_view_angle(ps, [0; 3], dest_angles);
            ps.e_flags ^= EF_TELEPORT_BIT;
            ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::None.to_stat_holdable();

            HoldableUseOutcome::UsedTeleporter {
                dest_origin,
                dest_yaw: chosen_yaw,
                sound_out: TELEPORT_OUT_SOUND,
                sound_in: TELEPORT_IN_SOUND,
            }
        }
    }
}

/// Grants or extends a timed powerup on `ps`, matching `Pickup_Powerup` in
/// `code/game/g_items.c`.
///
/// - If `duration_ms <= 0`, `ps` is left unchanged.
/// - If `kind` is already active (`ps.powerups[idx] > now_ms`), `duration_ms`
///   is added directly onto the existing expiry timestamp.
/// - Otherwise, the timer starts from `now_ms` aligned to a whole second
///   boundary (`now_ms - now_ms.rem_euclid(1000)`) plus `duration_ms` so
///   multiple powerups tick in sync (falling back to `now_ms + duration_ms`
///   only if `duration_ms` is shorter than the sub-second remainder).
pub fn grant_powerup(ps: &mut PlayerState, kind: PowerupKind, duration_ms: i32, now_ms: i32) {
    if duration_ms <= 0 {
        return;
    }
    let slot = &mut ps.powerups[kind.index()];
    if *slot > now_ms {
        *slot = slot.saturating_add(duration_ms);
    } else {
        let aligned = now_ms.saturating_sub(now_ms.rem_euclid(TIMER_TICK_MS));
        let fresh_expiry = aligned.saturating_add(duration_ms);
        *slot = if fresh_expiry > now_ms {
            fresh_expiry
        } else {
            now_ms.saturating_add(duration_ms)
        };
    }
}

/// Steps 1-second `ClientTimerActions` ticks, powerup wear-off warnings, and
/// powerup expirations across the interval `(prev_timer_ms, now_ms]`.
///
/// Mirrors `ClientTimerActions` and `ClientEndFrame` (`code/game/g_active.c`)
/// together with wear-off countdown triggers (`code/cgame/cg_view.c`):
/// - For each crossed 1000 ms boundary while the player is alive:
///   - If `PW_REGEN` is active at that tick: restores `+15` HP while
///     `health < max_health` (soft-capped at `trunc(max_health * 1.1)`), or
///     `+5` HP while `health < 2 * max_health` (capped at `2 * max_health`),
///     emitting `EV_POWERUP_REGEN` and suppressing health decay.
///   - Otherwise, if `health > max_health`, decays health by `1`.
///   - Independently of `PW_REGEN`, if `armor > max_health`, decays armor by `1`.
/// - For every timed powerup in [`PowerupKind::ALL`]:
///   - If `expiry != 0 && now_ms >= expiry`: clears `ps.powerups[idx] = 0` and
///     records the powerup in [`PowerupStepEvents::expired`].
///   - Else if `expiry > now_ms` and remaining time crossed `3000`, `2000`, or
///     `1000` ms during `(prev_timer_ms, now_ms]`: records the powerup in
///     [`PowerupStepEvents::wearoff_warning`].
#[must_use]
pub fn step_client_timers(
    ps: &mut PlayerState,
    now_ms: i32,
    prev_timer_ms: i32,
    quad_factor: f32,
) -> PowerupStepEvents {
    let _ = quad_factor;
    let mut events = PowerupStepEvents::default();

    let is_alive = ps.pm_type != PM_DEAD && ps.stats[STAT_HEALTH] > 0;
    if is_alive && now_ms > prev_timer_ms {
        let prev_sec = prev_timer_ms.div_euclid(TIMER_TICK_MS);
        let now_sec = now_ms.div_euclid(TIMER_TICK_MS);
        let max_health = effective_max_health(ps);
        let max_regen_health = max_health.saturating_mul(2);
        let soft_cap_f64 = f64::from(max_health) * REGEN_SOFT_CAP_FACTOR;
        let soft_cap = f64_to_i32_trunc(soft_cap_f64);

        for tick_sec in prev_sec.saturating_add(1)..=now_sec {
            let tick_ms = tick_sec.saturating_mul(TIMER_TICK_MS);
            let regen_active = ps.powerups[PW_REGEN] > tick_ms;

            if !regen_active
                && ps.stats[STAT_HEALTH] <= max_health
                && ps.stats[STAT_ARMOR] <= max_health
            {
                break;
            }

            if regen_active {
                let health = ps.stats[STAT_HEALTH];
                let new_health = if health < max_health {
                    let healed = health.saturating_add(REGEN_LOW_HEAL_PER_SEC);
                    if f64::from(healed) > soft_cap_f64 {
                        soft_cap
                    } else {
                        healed
                    }
                } else if health < max_regen_health {
                    health
                        .saturating_add(REGEN_HIGH_HEAL_PER_SEC)
                        .min(max_regen_health)
                } else {
                    health
                };

                if new_health > health {
                    ps.stats[STAT_HEALTH] = new_health;
                    events.regen_healed = events
                        .regen_healed
                        .saturating_add(new_health.saturating_sub(health));
                    add_external_event(ps, EV_POWERUP_REGEN, 0, tick_ms);
                }
            } else if ps.stats[STAT_HEALTH] > max_health {
                ps.stats[STAT_HEALTH] -= 1;
                events.decay_lost_health = events.decay_lost_health.saturating_add(1);
            }

            if ps.stats[STAT_ARMOR] > max_health {
                ps.stats[STAT_ARMOR] -= 1;
                events.decay_lost_armor = events.decay_lost_armor.saturating_add(1);
            }
        }
    }

    for kind in PowerupKind::ALL {
        let slot_idx = kind.index();
        let expiry = ps.powerups[slot_idx];
        if expiry == 0 {
            continue;
        }
        if now_ms >= expiry {
            ps.powerups[slot_idx] = 0;
            events.expired.push(kind);
            continue;
        }
        if now_ms > prev_timer_ms {
            let prev_rem = expiry.saturating_sub(prev_timer_ms);
            let now_rem = expiry.saturating_sub(now_ms);
            let crossed_warning = POWERUP_WEAROFF_THRESHOLDS_MS
                .iter()
                .any(|&threshold| prev_rem > threshold && now_rem <= threshold);
            if crossed_warning {
                events.wearoff_warning.push(kind);
            }
        }
    }

    events
}

/// Returns the attacker's Quad Damage multiplier (`quad_factor` when `PW_QUAD`
/// is active at `now_ms`, or `1.0` otherwise).
///
/// Falls back to [`DEFAULT_QUAD_FACTOR`] (`3.0`) if `quad_factor` is
/// non-positive or non-finite.
#[must_use]
pub fn quad_damage_multiplier(ps: &PlayerState, now_ms: i32, quad_factor: f32) -> f32 {
    if !PowerupKind::Quad.is_active(ps, now_ms) {
        return 1.0;
    }
    if quad_factor.is_finite() && quad_factor > 0.0 {
        quad_factor
    } else {
        DEFAULT_QUAD_FACTOR
    }
}

/// Returns the incoming damage scale factor conferred by `PW_BATTLESUIT` at
/// `now_ms` (`code/game/g_combat.c`).
///
/// When `PW_BATTLESUIT` is active, returns `0.0` for [`DamageGeometry::Splash`]
/// and `0.5` for [`DamageGeometry::Direct`]; returns `1.0` when inactive.
#[must_use]
pub const fn battlesuit_damage_scale(
    ps: &PlayerState,
    now_ms: i32,
    geometry: DamageGeometry,
) -> f32 {
    if !PowerupKind::Battlesuit.is_active(ps, now_ms) {
        return 1.0;
    }
    match geometry {
        DamageGeometry::Direct => BATTLESUIT_DIRECT_SCALE,
        DamageGeometry::Splash => BATTLESUIT_SPLASH_SCALE,
    }
}

/// Computes the weapon fire interval in milliseconds adjusted for `PW_HASTE`
/// (`addTime /= 1.3` in `code/game/bg_pmove.c`).
///
/// Returns `base_ms` unchanged when `PW_HASTE` is inactive or expired, or `0`
/// if `base_ms <= 0` while `PW_HASTE` is active.
#[must_use]
pub fn haste_fire_interval_ms(base_ms: i32, ps: &PlayerState, now_ms: i32) -> i32 {
    if !PowerupKind::Haste.is_active(ps, now_ms) {
        return base_ms;
    }
    if base_ms <= 0 {
        return 0;
    }
    f64_to_i32_trunc(f64::from(base_ms) / HASTE_SPEED_FACTOR)
}

/// Computes the player movement speed adjusted for `PW_HASTE`
/// (`ps.speed *= 1.3` in `code/game/g_active.c`).
#[must_use]
pub fn haste_move_speed(base_speed: i32, ps: &PlayerState, now_ms: i32) -> i32 {
    if !PowerupKind::Haste.is_active(ps, now_ms) {
        return base_speed;
    }
    if base_speed <= 0 {
        return 0;
    }
    f64_to_i32_trunc(f64::from(base_speed) * HASTE_SPEED_FACTOR)
}
