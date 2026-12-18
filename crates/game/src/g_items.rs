//! Item pickup, respawn, drop, and floor-spawn logic ported from
//! `code/game/g_items.c`.

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, MAX_GENTITIES};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, dot_product, q_crandom, q_rand, vector_add, vector_ma, vector_normalize,
    vector_scale, vector_subtract,
};

use crate::bg_misc::{
    BG_NUM_ITEMS, TR_GRAVITY, TR_STATIONARY, bg_add_predictable_event_to_playerstate,
    bg_can_item_be_grabbed, bg_evaluate_trajectory_delta, bg_itemlist,
};
pub use crate::bg_public::ITEM_RADIUS;
use crate::bg_public::{
    EF_BOUNCE_HALF, EF_KAMIKAZE, EF_NODRAW, ET_ITEM, EV_EVENT_BIT1, EV_EVENT_BITS,
    EV_GENERAL_SOUND, EV_GLOBAL_ITEM_PICKUP, EV_GLOBAL_SOUND, EV_ITEM_PICKUP, EV_ITEM_RESPAWN,
    GItem, GT_FFA, GT_TEAM, HI_KAMIKAZE, IT_AMMO, IT_ARMOR, IT_HEALTH, IT_HOLDABLE, IT_POWERUP,
    IT_TEAM, IT_WEAPON, MASK_SOLID, PERS_PLAYEREVENTS, PLAYEREVENT_DENIEDREWARD, STAT_ARMOR,
    STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS, WP_GAUNTLET, WP_GRAPPLING_HOOK,
    WP_MACHINEGUN,
};
use crate::g_utils::{GEntity, set_origin};

/// Armor respawn delay in seconds (`RESPAWN_ARMOR`).
pub const RESPAWN_ARMOR: i32 = 25;
/// Standard health respawn delay in seconds (`RESPAWN_HEALTH`).
pub const RESPAWN_HEALTH: i32 = 35;
/// Ammo respawn delay in seconds (`RESPAWN_AMMO`).
pub const RESPAWN_AMMO: i32 = 40;
/// Holdable item respawn delay in seconds (`RESPAWN_HOLDABLE`).
pub const RESPAWN_HOLDABLE: i32 = 60;
/// Megahealth respawn delay in seconds (`RESPAWN_MEGAHEALTH`).
pub const RESPAWN_MEGAHEALTH: i32 = 35;
/// Powerup respawn delay in seconds (`RESPAWN_POWERUP`).
pub const RESPAWN_POWERUP: i32 = 120;

/// Default FFA/tourney weapon respawn delay in seconds (`g_weaponRespawn`).
pub const DEFAULT_WEAPON_RESPAWN: i32 = 5;
/// Default Team Deathmatch weapon respawn delay in seconds (`g_weaponTeamRespawn`).
pub const DEFAULT_WEAPON_TEAM_RESPAWN: i32 = 30;
/// Default Quad Damage multiplier (`g_quadfactor`).
pub const DEFAULT_QUAD_FACTOR: f32 = 3.0;

/// Maximum ammo count enforced by `Add_Ammo` (`200`).
pub const MAX_AMMO: i32 = 200;
/// Unlimited-ammo sentinel used by `WP_GAUNTLET` and `WP_GRAPPLING_HOOK` (`-1`).
pub const UNLIMITED_AMMO: i32 = -1;
/// Infinite-ammo/duration threshold (`INFINITE` in `g_items` / `g_local.h`).
pub const INFINITE: i32 = 1000;

/// Server game frame step in milliseconds (`FRAMETIME`).
pub const FRAMETIME: i32 = 100;
/// World entity index (`ENTITYNUM_WORLD = MAX_GENTITIES - 2`).
pub const ENTITYNUM_WORLD: i32 = MAX_GENTITIES - 2;

/// Entity flag: non-master member of an item respawn team (`FL_TEAMMEMBER`).
pub const FL_TEAMMEMBER: i32 = 0x0000_0400;
/// Entity flag: item dropped by a player (`FL_DROPPED_ITEM`).
pub const FL_DROPPED_ITEM: i32 = 0x0000_1000;
/// Spawnflag bit 0 on map items: keep suspended instead of dropping to floor.
pub const ITEM_SPAWNFLAG_SUSPENDED: i32 = 1;

/// Contents bit for touchable trigger/item volumes (`CONTENTS_TRIGGER`).
pub const CONTENTS_TRIGGER: i32 = 0x4000_0000;
/// Contents bit for no-drop volumes such as lava/void (`CONTENTS_NODROP`).
pub const CONTENTS_NODROP: i32 = i32::MIN;

/// Server flag: omit entity from client snapshots (`SVF_NOCLIENT`).
pub const SVF_NOCLIENT: i32 = 0x0000_0001;
/// Server flag: broadcast temp entity to all clients (`SVF_BROADCAST`).
pub const SVF_BROADCAST: i32 = 0x0000_0020;
/// Server flag: send temp entity only to one client (`SVF_SINGLECLIENT`).
pub const SVF_SINGLECLIENT: i32 = 0x0000_0100;

/// Dropped item auto-removal lifetime in milliseconds (`30000`).
pub const DROPPED_ITEM_LIFETIME_MS: i32 = 30_000;
/// Downward trace distance when planting map items on the floor (`4096`).
pub const ITEM_DROP_TRACE_DISTANCE: f32 = 4096.0;
/// Default item bounce elasticity (`ent->physicsBounce = 0.50`).
pub const ITEM_PHYSICS_BOUNCE: f32 = 0.50;
/// Maximum distance in units for the powerup "denied" anti-reward check (`192`).
pub const POWERUP_DENIED_RADIUS: f32 = 192.0;
/// Minimum facing dot product for the powerup "denied" anti-reward check (`0.4`).
pub const POWERUP_DENIED_MIN_DOT: f32 = 0.4;

/// Sound played when a powerup respawns (`RespawnItem`).
pub const POWERUP_RESPAWN_SOUND: &str = "sound/items/poweruprespawn.wav";
/// Sound played when a kamikaze holdable respawns (`RespawnItem`).
pub const KAMIKAZE_RESPAWN_SOUND: &str = "sound/items/kamikazerespawn.wav";

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C promotes int respawn/time values to float during arithmetic"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates float respawn/delay expressions when assigning to int"
)]
fn float_to_int(value: f32) -> i32 {
    value as i32
}

fn snap_vector(vector: &mut [f32; 3]) {
    for component in vector {
        *component = component.trunc();
    }
}

/// Game-rule settings (`g_gametype`, weapon respawn cvars, `dmflags`, `g_quadfactor`)
/// consulted by item pickup routines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRules {
    /// Active game type (`GT_*`, default `GT_FFA`).
    pub gametype: i32,
    /// `g_weaponRespawn` in seconds (default `5`).
    pub weapon_respawn: i32,
    /// `g_weaponTeamRespawn` in seconds (default `30`).
    pub weapon_team_respawn: i32,
    /// `dmflags` bitmask (`DF_*`, default `0`).
    pub dmflags: i32,
    /// `g_quadfactor` damage multiplier (default `3.0`).
    pub quad_factor: f32,
    /// Optional weapon-stay mode (when enabled, map weapons stay active on pickup).
    pub weapon_stay: WeaponStayMode,
}

impl Default for ItemRules {
    fn default() -> Self {
        Self {
            gametype: GT_FFA,
            weapon_respawn: DEFAULT_WEAPON_RESPAWN,
            weapon_team_respawn: DEFAULT_WEAPON_TEAM_RESPAWN,
            dmflags: 0,
            quad_factor: DEFAULT_QUAD_FACTOR,
            weapon_stay: WeaponStayMode::Standard,
        }
    }
}

/// Controls whether map weapons stay on the floor after pickup or follow
/// standard Quake 3 timed respawn rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeaponStayMode {
    /// Standard Quake 3 rules: weapons hide and respawn after `weapon_respawn`
    /// (or `weapon_team_respawn` in `GT_TEAM`).
    #[default]
    Standard,
    /// Weapons stay available immediately after pickup (returns respawn `0`
    /// while still granting ammo and emitting pickup feedback).
    Stay,
}

/// Whether the picking-up client predicts item pickups (`pers.predictItemPickup`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PickupPredictMode {
    /// Emit `EV_ITEM_PICKUP` via `BG_AddPredictableEventToPlayerstate`.
    #[default]
    Predictable,
    /// Emit `EV_ITEM_PICKUP` via `PlayerState::external_event` (`G_AddEvent`).
    NonPredictable,
}

/// Global sound/broadcast side effect emitted for powerup or team pickups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalPickupBroadcast {
    /// No global broadcast temp entity.
    None,
    /// Broadcast `EV_GLOBAL_ITEM_PICKUP` to all connected clients (`SVF_BROADCAST`).
    AllClients {
        /// Temp entity event (`EV_GLOBAL_ITEM_PICKUP`).
        event: i32,
        /// Event parameter (`ent.s.modelindex`).
        event_parm: i32,
        /// Server flags (`SVF_BROADCAST`).
        sv_flags: i32,
    },
    /// Send `EV_GLOBAL_ITEM_PICKUP` only to the picking-up client (`SVF_SINGLECLIENT`).
    SingleClient {
        /// Temp entity event (`EV_GLOBAL_ITEM_PICKUP`).
        event: i32,
        /// Event parameter (`ent.s.modelindex`).
        event_parm: i32,
        /// Server flags (`SVF_SINGLECLIENT`).
        sv_flags: i32,
        /// Target client number.
        client_num: i32,
    },
}

/// Post-pickup lifecycle transition for the touched item entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemPostPickup {
    /// Item was hidden and scheduled to call `RespawnItem` at `nextthink`.
    ScheduledRespawn,
    /// Item stays visible and touchable (`WeaponStayMode::Stay` or `respawn == 0`).
    StaysActive,
    /// Item has `wait == -1`: hidden permanently and unlinked after event.
    UnlinkAfterEvent,
    /// Dropped item: hidden and marked to free after event (`FL_DROPPED_ITEM`).
    FreeAfterEvent,
    /// Negative respawn delay: hidden without scheduling automatic respawn.
    HiddenNoRespawn,
}

/// Result returned by [`touch_item`] when a player successfully picks up an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemPickupOutcome {
    /// Index of the picked-up item in `bg_misc::bg_itemlist()`.
    pub item_index: usize,
    /// Item classname (for logging, matching `Item: %i %s`).
    pub classname: &'static str,
    /// Pickup sound path from `GItem::pickup_sound`.
    pub pickup_sound: &'static str,
    /// Primary player event emitted (`EV_ITEM_PICKUP`).
    pub event: i32,
    /// Event parameter (`ent.s.modelindex`).
    pub event_parm: i32,
    /// Whether the event was written to the predictable ring or `external_event`.
    pub predict_mode: PickupPredictMode,
    /// Effective respawn delay in seconds (`<= 0` means no scheduled respawn).
    pub respawn_seconds: i32,
    /// Scheduled `nextthink` timestamp in milliseconds (`0` if none).
    pub nextthink: i32,
    /// Post-pickup entity lifecycle transition.
    pub lifecycle: ItemPostPickup,
    /// Optional global pickup temp entity for powerups/team items.
    pub global_broadcast: GlobalPickupBroadcast,
    /// Target name to fire via `G_UseTargets`, if the item had a `target`.
    pub fire_target: Option<String>,
}

/// Sound broadcast emitted by [`respawn_item`] for powerups or kamikaze items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RespawnAnnouncement {
    /// Temp entity event (`EV_GLOBAL_SOUND` or `EV_GENERAL_SOUND`).
    pub event: i32,
    /// Sound asset path to broadcast.
    pub sound: &'static str,
    /// Server flags (`SVF_BROADCAST`).
    pub sv_flags: i32,
}

/// Result returned by [`respawn_item`] and [`respawn_teamed_item`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RespawnOutcome {
    /// Entity index that respawned (when called on an entity slice; `0` otherwise).
    pub entity_index: usize,
    /// Restored entity contents (`CONTENTS_TRIGGER`).
    pub contents: i32,
    /// Entity event added to `ent.s.event` (`EV_ITEM_RESPAWN`).
    pub event: i32,
    /// Optional powerup/kamikaze global respawn sound announcement.
    pub announcement: Option<RespawnAnnouncement>,
}

/// Result returned by [`finish_spawning_item`] and [`finish_spawning_item_with_trace`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FinishSpawnOutcome {
    /// Entity did not refer to a valid `bg_itemlist` entry.
    InvalidItem,
    /// Floor trace began inside solid geometry; entity was freed (`inuse = false`).
    StartSolidFreed,
    /// Team member or targeted item starts hidden (`EF_NODRAW`, contents `0`).
    HiddenUntilTriggered,
    /// Powerup starts hidden and will spawn at `spawn_time` (`45 +/- 15` seconds).
    DelayedPowerup {
        /// Scheduled `nextthink` timestamp in milliseconds.
        spawn_time: i32,
    },
    /// Item is immediately active and touchable (`CONTENTS_TRIGGER`).
    Active {
        /// Final resting origin.
        origin: [f32; 3],
        /// Ground entity number (`ENTITYNUM_WORLD` when resting on world floor).
        ground_entity_num: i32,
        /// Entity contents (`CONTENTS_TRIGGER`).
        contents: i32,
    },
}

/// Result of bouncing a dropped item against a collision surface (`G_BounceItem`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BounceOutcome {
    /// Item came to rest on a walkable surface (`TR_STATIONARY`).
    Stopped {
        /// Snapped resting origin.
        origin: [f32; 3],
        /// Ground entity number.
        ground_entity_num: i32,
    },
    /// Item rebounded and remains in `TR_GRAVITY` flight.
    Bounced {
        /// Nudged rebound origin.
        origin: [f32; 3],
        /// Reflected and damped velocity (`s.pos.tr_delta`).
        velocity: [f32; 3],
    },
}

/// Resolves an entity's item table index and [`GItem`] metadata from
/// `ent.item_index` or `ent.s.modelindex`.
#[must_use]
pub fn item_for_entity(ent: &GEntity) -> Option<(usize, &'static GItem)> {
    let idx = ent
        .item_index
        .or_else(|| usize::try_from(ent.s.modelindex).ok())?;
    if idx == 0 || idx >= BG_NUM_ITEMS {
        return None;
    }
    bg_itemlist().get(idx).map(|item| (idx, item))
}

/// `Add_Ammo`: adds `count` rounds to `ps.ammo[weapon]`, capping normal ammo at
/// [`MAX_AMMO`] (`200`) while preserving unlimited ammo ([`UNLIMITED_AMMO`] or
/// values `>= INFINITE`).
pub fn add_ammo(ps: &mut PlayerState, weapon: usize, count: i32) {
    let Some(slot) = ps.ammo.get_mut(weapon) else {
        return;
    };
    if *slot == UNLIMITED_AMMO || *slot >= INFINITE {
        return;
    }
    if count >= INFINITE {
        *slot = INFINITE;
        return;
    }
    *slot = slot.saturating_add(count).min(MAX_AMMO);
}

/// `Pickup_Powerup`: extends the powerup timer in `ps.powerups[item.gi_tag]`,
/// rounding newly started timers down to whole seconds so multiple powerup
/// countdowns tick in sync. Returns [`RESPAWN_POWERUP`].
pub fn pickup_powerup(ent: &GEntity, item: &GItem, ps: &mut PlayerState, level_time: i32) -> i32 {
    if let Ok(tag) = usize::try_from(item.gi_tag)
        && let Some(slot) = ps.powerups.get_mut(tag)
    {
        if *slot == 0 {
            *slot = level_time - (level_time % 1000);
        }
        let quantity = if ent.count != 0 {
            ent.count
        } else {
            item.quantity
        };
        *slot = slot.saturating_add(quantity.saturating_mul(1000));
    }
    RESPAWN_POWERUP
}

/// Checks whether a nearby opponent receives the `PLAYEREVENT_DENIEDREWARD`
/// anti-reward when another player grabs a powerup (`Pickup_Powerup` lines
/// 70-114). Returns `true` if `other_ps` was toggled.
pub fn check_powerup_denied_reward<F>(
    item_origin: [f32; 3],
    gametype: i32,
    picker_team: i32,
    other_team: i32,
    other_ps: &mut PlayerState,
    mut has_line_of_sight: F,
) -> bool
where
    F: FnMut([f32; 3], [f32; 3]) -> bool,
{
    if other_ps.stats.get(STAT_HEALTH).copied().unwrap_or(0) <= 0 {
        return false;
    }
    if gametype >= GT_TEAM && picker_team == other_team {
        return false;
    }
    let mut delta = vector_subtract(&item_origin, &other_ps.origin);
    let len = vector_normalize(&mut delta);
    if len > POWERUP_DENIED_RADIUS {
        return false;
    }
    let (forward, _, _) = angle_vectors(&other_ps.viewangles);
    if dot_product(&delta, &forward) < POWERUP_DENIED_MIN_DOT {
        return false;
    }
    if !has_line_of_sight(other_ps.origin, item_origin) {
        return false;
    }
    if let Some(events) = other_ps.persistant.get_mut(PERS_PLAYEREVENTS) {
        *events ^= PLAYEREVENT_DENIEDREWARD;
    }
    true
}

/// `Pickup_Holdable`: stores `item_index` in `STAT_HOLDABLE_ITEM` (and sets
/// `EF_KAMIKAZE` for kamikaze items). Returns [`RESPAWN_HOLDABLE`].
pub fn pickup_holdable(item_index: usize, item: &GItem, ps: &mut PlayerState) -> i32 {
    if let Some(slot) = ps.stats.get_mut(STAT_HOLDABLE_ITEM) {
        *slot = i32::try_from(item_index).unwrap_or(0);
    }
    if usize::try_from(item.gi_tag).ok() == Some(HI_KAMIKAZE) {
        ps.e_flags |= EF_KAMIKAZE;
    }
    RESPAWN_HOLDABLE
}

/// `Pickup_Ammo`: adds `ent.count` (or `item.quantity`) rounds for
/// `item.gi_tag` via [`add_ammo`]. Returns [`RESPAWN_AMMO`].
pub fn pickup_ammo(ent: &GEntity, item: &GItem, ps: &mut PlayerState) -> i32 {
    let quantity = if ent.count != 0 {
        ent.count
    } else {
        item.quantity
    };
    if let Ok(weapon) = usize::try_from(item.gi_tag) {
        add_ammo(ps, weapon, quantity);
    }
    RESPAWN_AMMO
}

/// `Pickup_Weapon`: grants the weapon bit in `STAT_WEAPONS`, adds ammo per
/// Quake 3 respawn/dropped/TDM rules, and returns the respawn delay in seconds.
pub fn pickup_weapon(ent: &GEntity, item: &GItem, ps: &mut PlayerState, rules: &ItemRules) -> i32 {
    let Ok(weapon) = usize::try_from(item.gi_tag) else {
        return 0;
    };

    let quantity = if ent.count < 0 {
        0
    } else {
        let base = if ent.count != 0 {
            ent.count
        } else {
            item.quantity
        };

        // Dropped items and teamplay weapons always grant full ammo.
        if (ent.flags & FL_DROPPED_ITEM) == 0 && rules.gametype != GT_TEAM {
            let current = ps.ammo.get(weapon).copied().unwrap_or(0);
            if current < base { base - current } else { 1 }
        } else {
            base
        }
    };

    if weapon < 31
        && let Some(weapons) = ps.stats.get_mut(STAT_WEAPONS)
    {
        *weapons |= 1_i32 << weapon;
    }

    add_ammo(ps, weapon, quantity);

    if weapon == WP_GRAPPLING_HOOK
        && let Some(slot) = ps.ammo.get_mut(weapon)
    {
        *slot = UNLIMITED_AMMO;
    }

    if rules.weapon_stay == WeaponStayMode::Stay && (ent.flags & FL_DROPPED_ITEM) == 0 {
        return 0;
    }

    if rules.gametype == GT_TEAM {
        rules.weapon_team_respawn
    } else {
        rules.weapon_respawn
    }
}

/// `Pickup_Health`: adds health capped at `STAT_MAX_HEALTH` for standard
/// (`25` / `50`) health pickups or `2 * STAT_MAX_HEALTH` (`200`) for small
/// (`5`) and megahealth (`100`) pickups. Returns [`RESPAWN_MEGAHEALTH`] or
/// [`RESPAWN_HEALTH`].
pub fn pickup_health(ent: &GEntity, item: &GItem, ps: &mut PlayerState) -> i32 {
    let max_health = ps.stats.get(STAT_MAX_HEALTH).copied().unwrap_or(100);
    let cap = if item.quantity != 5 && item.quantity != 100 {
        max_health
    } else {
        max_health.saturating_mul(2)
    };
    let quantity = if ent.count != 0 {
        ent.count
    } else {
        item.quantity
    };
    if let Some(health) = ps.stats.get_mut(STAT_HEALTH) {
        *health = health.saturating_add(quantity).min(cap);
    }
    if item.quantity == 100 {
        RESPAWN_MEGAHEALTH
    } else {
        RESPAWN_HEALTH
    }
}

/// `Pickup_Armor`: adds `item.quantity` armor capped at `2 * STAT_MAX_HEALTH`
/// (`200`). Returns [`RESPAWN_ARMOR`].
pub fn pickup_armor(item: &GItem, ps: &mut PlayerState) -> i32 {
    let max_armor = ps
        .stats
        .get(STAT_MAX_HEALTH)
        .copied()
        .unwrap_or(100)
        .saturating_mul(2);
    if let Some(armor) = ps.stats.get_mut(STAT_ARMOR) {
        *armor = armor.saturating_add(item.quantity).min(max_armor);
    }
    RESPAWN_ARMOR
}

fn add_external_player_event(ps: &mut PlayerState, event: i32, event_parm: i32, level_time: i32) {
    let bits = ps.external_event & EV_EVENT_BITS;
    let bits = (bits + EV_EVENT_BIT1) & EV_EVENT_BITS;
    ps.external_event = event | bits;
    ps.external_event_parm = event_parm;
    ps.external_event_time = level_time;
}

fn add_entity_event(ent: &mut GEntity, event: i32, event_parm: i32) {
    let bits = ent.s.event & EV_EVENT_BITS;
    let bits = (bits + EV_EVENT_BIT1) & EV_EVENT_BITS;
    ent.s.event = event | bits;
    ent.s.event_parm = event_parm;
}

fn emit_item_pickup_event(
    ps: &mut PlayerState,
    predict_mode: PickupPredictMode,
    modelindex: i32,
    level_time: i32,
) {
    match predict_mode {
        PickupPredictMode::Predictable => {
            bg_add_predictable_event_to_playerstate(EV_ITEM_PICKUP, modelindex, ps);
        }
        PickupPredictMode::NonPredictable => {
            add_external_player_event(ps, EV_ITEM_PICKUP, modelindex, level_time);
        }
    }
}

fn global_pickup_broadcast(
    ent: &GEntity,
    item: &GItem,
    modelindex: i32,
    client_num: i32,
) -> GlobalPickupBroadcast {
    if item.gi_type != IT_POWERUP && item.gi_type != IT_TEAM {
        return GlobalPickupBroadcast::None;
    }
    if ent.speed == 0.0 {
        GlobalPickupBroadcast::AllClients {
            event: EV_GLOBAL_ITEM_PICKUP,
            event_parm: modelindex,
            sv_flags: SVF_BROADCAST,
        }
    } else {
        GlobalPickupBroadcast::SingleClient {
            event: EV_GLOBAL_ITEM_PICKUP,
            event_parm: modelindex,
            sv_flags: SVF_SINGLECLIENT,
            client_num,
        }
    }
}

/// `Touch_Item`: checks pickup eligibility with [`bg_can_item_be_grabbed`],
/// updates `ps`, records pickup sound/events, hides the entity, and schedules
/// its respawn `nextthink`.
#[expect(
    clippy::float_cmp,
    reason = "matches C exact sentinel check ent->wait == -1"
)]
pub fn touch_item(
    ent: &mut GEntity,
    ps: &mut PlayerState,
    level_time: i32,
    rules: &ItemRules,
    predict_mode: PickupPredictMode,
    prng_seed: &mut i32,
) -> Option<ItemPickupOutcome> {
    if ps.stats.get(STAT_HEALTH).copied().unwrap_or(0) < 1 {
        return None;
    }
    if (ent.s.e_flags & EF_NODRAW) != 0 {
        return None;
    }

    let (idx, item) = item_for_entity(ent)?;
    let modelindex = i32::try_from(idx).unwrap_or(0);
    ent.s.modelindex = modelindex;

    if !bg_can_item_be_grabbed(rules.gametype, &ent.s, ps) {
        return None;
    }

    let mut effective_predict = predict_mode;
    let mut respawn = match item.gi_type {
        IT_WEAPON => pickup_weapon(ent, item, ps, rules),
        IT_AMMO => pickup_ammo(ent, item, ps),
        IT_ARMOR => pickup_armor(item, ps),
        IT_HEALTH => pickup_health(ent, item, ps),
        IT_POWERUP => {
            effective_predict = PickupPredictMode::NonPredictable;
            pickup_powerup(ent, item, ps, level_time)
        }
        IT_HOLDABLE => pickup_holdable(idx, item, ps),
        _ => return None,
    };

    let fire_target = (!ent.target.is_empty()).then(|| ent.target.clone());

    if respawn == 0 {
        if rules.weapon_stay == WeaponStayMode::Stay && item.gi_type == IT_WEAPON {
            emit_item_pickup_event(ps, effective_predict, modelindex, level_time);
            return Some(ItemPickupOutcome {
                item_index: idx,
                classname: item.classname.as_str(),
                pickup_sound: item.pickup_sound.as_str(),
                event: EV_ITEM_PICKUP,
                event_parm: modelindex,
                predict_mode: effective_predict,
                respawn_seconds: 0,
                nextthink: 0,
                lifecycle: ItemPostPickup::StaysActive,
                global_broadcast: GlobalPickupBroadcast::None,
                fire_target,
            });
        }
        return None;
    }

    emit_item_pickup_event(ps, effective_predict, modelindex, level_time);
    let global_broadcast = global_pickup_broadcast(ent, item, modelindex, ps.client_num);

    if ent.wait == -1.0 {
        ent.s.e_flags |= EF_NODRAW;
        ent.nextthink = 0;
        return Some(ItemPickupOutcome {
            item_index: idx,
            classname: item.classname.as_str(),
            pickup_sound: item.pickup_sound.as_str(),
            event: EV_ITEM_PICKUP,
            event_parm: modelindex,
            predict_mode: effective_predict,
            respawn_seconds: -1,
            nextthink: 0,
            lifecycle: ItemPostPickup::UnlinkAfterEvent,
            global_broadcast,
            fire_target,
        });
    }

    if ent.wait != 0.0 {
        respawn = float_to_int(ent.wait);
    }
    if ent.random != 0.0 {
        let varied = int_to_float(respawn) + q_crandom(prng_seed) * ent.random;
        respawn = float_to_int(varied).max(1);
    }

    let is_dropped = (ent.flags & FL_DROPPED_ITEM) != 0;
    ent.s.e_flags |= EF_NODRAW;

    let lifecycle = if is_dropped {
        ent.nextthink = 0;
        ItemPostPickup::FreeAfterEvent
    } else if respawn <= 0 {
        ent.nextthink = 0;
        ItemPostPickup::HiddenNoRespawn
    } else {
        ent.nextthink = level_time.wrapping_add(respawn.saturating_mul(1000));
        ItemPostPickup::ScheduledRespawn
    };

    Some(ItemPickupOutcome {
        item_index: idx,
        classname: item.classname.as_str(),
        pickup_sound: item.pickup_sound.as_str(),
        event: EV_ITEM_PICKUP,
        event_parm: modelindex,
        predict_mode: effective_predict,
        respawn_seconds: respawn,
        nextthink: ent.nextthink,
        lifecycle,
        global_broadcast,
        fire_target,
    })
}

/// `RespawnItem`: restores visibility (`EF_NODRAW` cleared), clears
/// `nextthink`, attaches `EV_ITEM_RESPAWN`, and returns any powerup/kamikaze
/// global sound announcement.
pub fn respawn_item(ent: &mut GEntity) -> RespawnOutcome {
    ent.s.e_flags &= !EF_NODRAW;
    ent.nextthink = 0;
    add_entity_event(ent, EV_ITEM_RESPAWN, 0);

    let announcement = item_for_entity(ent).and_then(|(_, item)| {
        let sound_event = if ent.speed == 0.0 {
            EV_GLOBAL_SOUND
        } else {
            EV_GENERAL_SOUND
        };
        if item.gi_type == IT_POWERUP {
            Some(RespawnAnnouncement {
                event: sound_event,
                sound: POWERUP_RESPAWN_SOUND,
                sv_flags: SVF_BROADCAST,
            })
        } else if item.gi_type == IT_HOLDABLE
            && usize::try_from(item.gi_tag).ok() == Some(HI_KAMIKAZE)
        {
            Some(RespawnAnnouncement {
                event: sound_event,
                sound: KAMIKAZE_RESPAWN_SOUND,
                sv_flags: SVF_BROADCAST,
            })
        } else {
            None
        }
    });

    RespawnOutcome {
        entity_index: 0,
        contents: CONTENTS_TRIGGER,
        event: EV_ITEM_RESPAWN,
        announcement,
    }
}

/// `RespawnItem` with team selection: when `entities[ent_index]` belongs to an
/// item `team`, chooses a random active member of that team to respawn;
/// otherwise respawns `entities[ent_index]` directly.
pub fn respawn_teamed_item(
    entities: &mut [GEntity],
    ent_index: usize,
    prng_seed: &mut i32,
) -> Option<RespawnOutcome> {
    let team = entities.get(ent_index)?.team.clone();
    let chosen_index = if team.is_empty() {
        ent_index
    } else {
        let members: Vec<usize> = entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.inuse && e.team == team)
            .map(|(i, _)| i)
            .collect();
        if members.is_empty() {
            return None;
        }
        let roll = usize::try_from(q_rand(prng_seed).unsigned_abs()).unwrap_or(0);
        members[roll % members.len()]
    };

    let ent = entities.get_mut(chosen_index)?;
    let mut outcome = respawn_item(ent);
    outcome.entity_index = chosen_index;
    Some(outcome)
}

/// `LaunchItem`: spawns a dropped item entity with `TR_GRAVITY` trajectory,
/// `EF_BOUNCE_HALF`, `FL_DROPPED_ITEM`, `modelindex2 = 1`, and a 30-second
/// auto-remove `nextthink`.
#[must_use]
pub fn launch_item(
    item_index: usize,
    origin: [f32; 3],
    velocity: [f32; 3],
    level_time: i32,
) -> Option<GEntity> {
    if item_index == 0 || item_index >= BG_NUM_ITEMS {
        return None;
    }
    let item = bg_itemlist().get(item_index)?;

    let mut dropped = GEntity {
        inuse: true,
        classname: item.classname.clone(),
        item_index: Some(item_index),
        mins: [-ITEM_RADIUS; 3],
        maxs: [ITEM_RADIUS; 3],
        flags: FL_DROPPED_ITEM,
        physics_bounce: ITEM_PHYSICS_BOUNCE,
        nextthink: level_time.wrapping_add(DROPPED_ITEM_LIFETIME_MS),
        ..GEntity::default()
    };

    dropped.s.e_type = ET_ITEM;
    dropped.s.modelindex = i32::try_from(item_index).unwrap_or(0);
    dropped.s.modelindex2 = 1;
    dropped.s.e_flags |= EF_BOUNCE_HALF;
    dropped.s.ground_entity_num = ENTITYNUM_NONE;

    set_origin(&mut dropped, origin);
    dropped.s.pos.tr_type = TR_GRAVITY;
    dropped.s.pos.tr_time = level_time;
    dropped.s.pos.tr_delta = velocity;

    Some(dropped)
}

/// `Drop_Item`: computes the forward + upward toss velocity from `dropper`'s
/// yaw plus `angle` (`150` forward, `200 + crandom() * 50` vertical) and spawns
/// the dropped item via [`launch_item`].
#[must_use]
pub fn drop_item(
    dropper: &GEntity,
    item_index: usize,
    angle: f32,
    level_time: i32,
    prng_seed: &mut i32,
) -> Option<GEntity> {
    let mut angles = dropper.s.apos.tr_base;
    angles[1] += angle;
    angles[0] = 0.0;

    let (forward, _, _) = angle_vectors(&angles);
    let mut velocity = vector_scale(&forward, 150.0);
    velocity[2] += 200.0 + q_crandom(prng_seed) * 50.0;

    launch_item(item_index, dropper.s.pos.tr_base, velocity, level_time)
}

/// `FinishSpawningItem` using a caller-provided floor trace callback.
///
/// Plants non-suspended map items onto the floor by tracing downward
/// [`ITEM_DROP_TRACE_DISTANCE`] units with `[-ITEM_RADIUS, ITEM_RADIUS]` bounds.
pub fn finish_spawning_item_with_trace<F>(
    ent: &mut GEntity,
    level_time: i32,
    prng_seed: &mut i32,
    mut trace_floor: F,
) -> FinishSpawnOutcome
where
    F: FnMut([f32; 3], [f32; 3], [f32; 3], [f32; 3]) -> TraceResult,
{
    let Some((idx, item)) = item_for_entity(ent) else {
        return FinishSpawnOutcome::InvalidItem;
    };

    ent.mins = [-ITEM_RADIUS; 3];
    ent.maxs = [ITEM_RADIUS; 3];
    ent.s.e_type = ET_ITEM;
    ent.s.modelindex = i32::try_from(idx).unwrap_or(0);
    ent.s.modelindex2 = 0;

    if (ent.spawnflags & ITEM_SPAWNFLAG_SUSPENDED) != 0 {
        set_origin(ent, ent.s.origin);
    } else {
        let dest = [
            ent.s.origin[0],
            ent.s.origin[1],
            ent.s.origin[2] - ITEM_DROP_TRACE_DISTANCE,
        ];
        let tr = trace_floor(ent.s.origin, dest, ent.mins, ent.maxs);
        if tr.startsolid {
            ent.inuse = false;
            return FinishSpawnOutcome::StartSolidFreed;
        }
        ent.s.ground_entity_num = if tr.fraction < 1.0 {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        set_origin(ent, tr.endpos);
    }

    if (ent.flags & FL_TEAMMEMBER) != 0 || !ent.targetname.is_empty() {
        ent.s.e_flags |= EF_NODRAW;
        return FinishSpawnOutcome::HiddenUntilTriggered;
    }

    if item.gi_type == IT_POWERUP {
        let respawn = 45.0 + q_crandom(prng_seed) * 15.0;
        ent.s.e_flags |= EF_NODRAW;
        ent.nextthink = level_time.wrapping_add(float_to_int(respawn * 1000.0));
        return FinishSpawnOutcome::DelayedPowerup {
            spawn_time: ent.nextthink,
        };
    }

    ent.s.e_flags &= !EF_NODRAW;
    FinishSpawnOutcome::Active {
        origin: ent.current_origin,
        ground_entity_num: ent.s.ground_entity_num,
        contents: CONTENTS_TRIGGER,
    }
}

/// `FinishSpawningItem`: traces against `clip_map` (when provided) to plant a
/// map item onto the floor unless `ITEM_SPAWNFLAG_SUSPENDED` (`spawnflags & 1`)
/// is set.
pub fn finish_spawning_item(
    ent: &mut GEntity,
    clip_map: Option<&ClipMap>,
    level_time: i32,
    prng_seed: &mut i32,
) -> FinishSpawnOutcome {
    finish_spawning_item_with_trace(ent, level_time, prng_seed, |start, end, mins, maxs| {
        if let Some(cm) = clip_map {
            box_trace(cm, start, end, mins, maxs, 0, MASK_SOLID, false)
        } else {
            TraceResult {
                fraction: 1.0,
                endpos: start,
                ..TraceResult::default()
            }
        }
    })
}

/// `G_BounceItem`: reflects a falling item's `TR_GRAVITY` velocity across the
/// hit plane normal scaled by `ent.physics_bounce`, stopping on walkable floors
/// when upward bounce speed drops below `40`.
pub fn bounce_item(
    ent: &mut GEntity,
    trace: &TraceResult,
    previous_time: i32,
    level_time: i32,
    hit_entity_num: i32,
) -> BounceOutcome {
    let hit_time = previous_time.wrapping_add(float_to_int(
        int_to_float(level_time.wrapping_sub(previous_time)) * trace.fraction,
    ));
    let velocity = bg_evaluate_trajectory_delta(&ent.s.pos, hit_time).unwrap_or(ent.s.pos.tr_delta);
    let dot = dot_product(&velocity, &trace.plane.normal);
    let reflected = vector_ma(&velocity, -2.0 * dot, &trace.plane.normal);
    ent.s.pos.tr_delta = vector_scale(&reflected, ent.physics_bounce);

    if trace.plane.normal[2] > 0.0 && ent.s.pos.tr_delta[2] < 40.0 {
        let mut rest = trace.endpos;
        rest[2] += 1.0;
        snap_vector(&mut rest);
        set_origin(ent, rest);
        ent.s.ground_entity_num = hit_entity_num;
        return BounceOutcome::Stopped {
            origin: rest,
            ground_entity_num: hit_entity_num,
        };
    }

    let nudged = vector_add(&ent.current_origin, &trace.plane.normal);
    ent.current_origin = nudged;
    ent.s.pos.tr_base = nudged;
    ent.s.pos.tr_time = level_time;
    if ent.s.pos.tr_type == TR_STATIONARY {
        ent.s.pos.tr_type = TR_GRAVITY;
    }

    BounceOutcome::Bounced {
        origin: nudged,
        velocity: ent.s.pos.tr_delta,
    }
}

/// Registered-item precache table (`ClearRegisteredItems` / `RegisterItem` /
/// `SaveRegisteredItems`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRegistry {
    registered: [bool; BG_NUM_ITEMS],
}

impl Default for ItemRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ItemRegistry {
    /// Creates a registry cleared to the base starting weapons (`WP_MACHINEGUN`
    /// and `WP_GAUNTLET`), matching `ClearRegisteredItems`.
    #[must_use]
    pub fn new() -> Self {
        let mut reg = Self {
            registered: [false; BG_NUM_ITEMS],
        };
        reg.clear();
        reg
    }

    /// `ClearRegisteredItems`: resets all flags and registers the base weapons.
    pub fn clear(&mut self) {
        self.registered.fill(false);
        for (idx, item) in bg_itemlist().iter().enumerate().take(BG_NUM_ITEMS).skip(1) {
            if item.gi_type == IT_WEAPON
                && matches!(
                    usize::try_from(item.gi_tag).ok(),
                    Some(WP_MACHINEGUN | WP_GAUNTLET)
                )
            {
                self.registered[idx] = true;
            }
        }
    }

    /// `RegisterItem`: marks `item_index` as required for `CS_ITEMS`.
    pub fn register(&mut self, item_index: usize) {
        if let Some(slot) = self.registered.get_mut(item_index)
            && item_index > 0
        {
            *slot = true;
        }
    }

    /// Returns whether `item_index` is registered.
    #[must_use]
    pub fn is_registered(&self, item_index: usize) -> bool {
        self.registered.get(item_index).copied().unwrap_or(false)
    }

    /// `SaveRegisteredItems`: encodes the `CS_ITEMS` `'0'`/`'1'` config string.
    #[must_use]
    pub fn to_config_string(&self) -> String {
        self.registered
            .iter()
            .map(|&flag| if flag { '1' } else { '0' })
            .collect()
    }
}
