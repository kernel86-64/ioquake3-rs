//! Shared game item/trajectory/player-state helpers ported from
//! `code/game/bg_misc.c`.
//!
//! This follows the baseq3 (non-`MISSIONPACK`) build of `bg_misc.c`, matching
//! the constant layout in [`crate::bg_public`]: the item table excludes the
//! Mission Pack-only weapons and persistent powerup items. Debug-only event
//! logging and patch drawing are omitted; error paths that call `Com_Error`
//! return [`BgError`] or `false`/`None` as appropriate.

use std::fmt;
use std::sync::OnceLock;

use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{angle_normalize_180, vectoangles};

use crate::bg_public::{
    DEFAULT_GRAVITY, EF_DEAD, ET_INVISIBLE, ET_PLAYER, EV_JUMP_PAD, GIB_HEALTH, GItem, GT_1FCTF,
    GT_CTF, GT_HARVESTER, HI_MEDKIT, HI_TELEPORTER, IT_AMMO, IT_ARMOR, IT_HEALTH, IT_HOLDABLE,
    IT_PERSISTANT_POWERUP, IT_POWERUP, IT_TEAM, IT_WEAPON, MAX_POWERUPS, MAX_PS_EVENTS, PERS_TEAM,
    PM_INTERMISSION, PM_NORMAL, PM_SPECTATOR, PW_BATTLESUIT, PW_BLUEFLAG, PW_FLIGHT, PW_HASTE,
    PW_INVIS, PW_NEUTRALFLAG, PW_QUAD, PW_REDFLAG, PW_REGEN, STAT_ARMOR, STAT_HEALTH,
    STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, TEAM_BLUE, TEAM_RED, WP_BFG, WP_GAUNTLET,
    WP_GRAPPLING_HOOK, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN, WP_RAILGUN,
    WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};

/// `TR_STATIONARY` (trajectory type 0).
pub const TR_STATIONARY: i32 = 0;
/// `TR_INTERPOLATE` (trajectory type 1).
pub const TR_INTERPOLATE: i32 = 1;
/// `TR_LINEAR` (trajectory type 2).
pub const TR_LINEAR: i32 = 2;
/// `TR_LINEAR_STOP` (trajectory type 3).
pub const TR_LINEAR_STOP: i32 = 3;
/// `TR_SINE` (trajectory type 4).
pub const TR_SINE: i32 = 4;
/// `TR_GRAVITY` (trajectory type 5).
pub const TR_GRAVITY: i32 = 5;

/// Number of entries considered valid by C `bg_numItems` (includes the dummy
/// entry at index 0 and excludes the trailing sentinel).
pub const BG_NUM_ITEMS: usize = 36;

const PITCH: usize = 0;
const YAW: usize = 1;

/// Background/game helper error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgError(pub String);

impl fmt::Display for BgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BgError {}

/// `eventnames[]` table, indexed by `EV_*`.
pub const EVENTNAMES: &[&str] = &[
    "EV_NONE",
    "EV_FOOTSTEP",
    "EV_FOOTSTEP_METAL",
    "EV_FOOTSPLASH",
    "EV_FOOTWADE",
    "EV_SWIM",
    "EV_STEP_4",
    "EV_STEP_8",
    "EV_STEP_12",
    "EV_STEP_16",
    "EV_FALL_SHORT",
    "EV_FALL_MEDIUM",
    "EV_FALL_FAR",
    "EV_JUMP_PAD",
    "EV_JUMP",
    "EV_WATER_TOUCH",
    "EV_WATER_LEAVE",
    "EV_WATER_UNDER",
    "EV_WATER_CLEAR",
    "EV_ITEM_PICKUP",
    "EV_GLOBAL_ITEM_PICKUP",
    "EV_NOAMMO",
    "EV_CHANGE_WEAPON",
    "EV_FIRE_WEAPON",
    "EV_USE_ITEM0",
    "EV_USE_ITEM1",
    "EV_USE_ITEM2",
    "EV_USE_ITEM3",
    "EV_USE_ITEM4",
    "EV_USE_ITEM5",
    "EV_USE_ITEM6",
    "EV_USE_ITEM7",
    "EV_USE_ITEM8",
    "EV_USE_ITEM9",
    "EV_USE_ITEM10",
    "EV_USE_ITEM11",
    "EV_USE_ITEM12",
    "EV_USE_ITEM13",
    "EV_USE_ITEM14",
    "EV_USE_ITEM15",
    "EV_ITEM_RESPAWN",
    "EV_ITEM_POP",
    "EV_PLAYER_TELEPORT_IN",
    "EV_PLAYER_TELEPORT_OUT",
    "EV_GRENADE_BOUNCE",
    "EV_GENERAL_SOUND",
    "EV_GLOBAL_SOUND",
    "EV_GLOBAL_TEAM_SOUND",
    "EV_BULLET_HIT_FLESH",
    "EV_BULLET_HIT_WALL",
    "EV_MISSILE_HIT",
    "EV_MISSILE_MISS",
    "EV_MISSILE_MISS_METAL",
    "EV_RAILTRAIL",
    "EV_SHOTGUN",
    "EV_BULLET",
    "EV_PAIN",
    "EV_DEATH1",
    "EV_DEATH2",
    "EV_DEATH3",
    "EV_OBITUARY",
    "EV_POWERUP_QUAD",
    "EV_POWERUP_BATTLESUIT",
    "EV_POWERUP_REGEN",
    "EV_GIB_PLAYER",
    "EV_SCOREPLUM",
    "EV_PROXIMITY_MINE_STICK",
    "EV_PROXIMITY_MINE_TRIGGER",
    "EV_KAMIKAZE",
    "EV_OBELISKEXPLODE",
    "EV_OBELISKPAIN",
    "EV_INVUL_IMPACT",
    "EV_JUICED",
    "EV_LIGHTNINGBOLT",
    "EV_DEBUG_LINE",
    "EV_STOPLOOPINGSOUND",
    "EV_TAUNT",
    "EV_TAUNT_YES",
    "EV_TAUNT_NO",
    "EV_TAUNT_FOLLOWME",
    "EV_TAUNT_GETFLAG",
    "EV_TAUNT_GUARDBASE",
    "EV_TAUNT_PATROL",
];

/// The C `eventnames` table.
#[must_use]
pub fn eventnames() -> &'static [&'static str] {
    EVENTNAMES
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the gitem_t initializer fields"
)]
fn make_item(
    classname: &str,
    pickup_sound: &str,
    world_models: &[&str],
    icon: &str,
    pickup_name: &str,
    quantity: i32,
    gi_type: i32,
    gi_tag: i32,
    sounds: &str,
) -> GItem {
    GItem {
        classname: classname.to_owned(),
        pickup_sound: pickup_sound.to_owned(),
        world_model: world_models
            .iter()
            .map(|model| (*model).to_owned())
            .collect(),
        icon: icon.to_owned(),
        pickup_name: pickup_name.to_owned(),
        quantity,
        gi_type,
        gi_tag,
        precaches: String::new(),
        sounds: sounds.to_owned(),
    }
}

fn item_tag(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(0)
}

#[expect(
    clippy::too_many_lines,
    reason = "faithfully transcribes the C bg_itemlist initializer table"
)]
fn build_itemlist() -> Vec<GItem> {
    vec![
        // Leave index 0 alone.
        GItem::default(),
        //
        // ARMOR
        //
        make_item(
            "item_armor_shard",
            "sound/misc/ar1_pkup.wav",
            &[
                "models/powerups/armor/shard.md3",
                "models/powerups/armor/shard_sphere.md3",
            ],
            "icons/iconr_shard",
            "Armor Shard",
            5,
            IT_ARMOR,
            0,
            "",
        ),
        make_item(
            "item_armor_combat",
            "sound/misc/ar2_pkup.wav",
            &["models/powerups/armor/armor_yel.md3"],
            "icons/iconr_yellow",
            "Armor",
            50,
            IT_ARMOR,
            0,
            "",
        ),
        make_item(
            "item_armor_body",
            "sound/misc/ar2_pkup.wav",
            &["models/powerups/armor/armor_red.md3"],
            "icons/iconr_red",
            "Heavy Armor",
            100,
            IT_ARMOR,
            0,
            "",
        ),
        //
        // HEALTH
        //
        make_item(
            "item_health_small",
            "sound/items/s_health.wav",
            &[
                "models/powerups/health/small_cross.md3",
                "models/powerups/health/small_sphere.md3",
            ],
            "icons/iconh_green",
            "5 Health",
            5,
            IT_HEALTH,
            0,
            "",
        ),
        make_item(
            "item_health",
            "sound/items/n_health.wav",
            &[
                "models/powerups/health/medium_cross.md3",
                "models/powerups/health/medium_sphere.md3",
            ],
            "icons/iconh_yellow",
            "25 Health",
            25,
            IT_HEALTH,
            0,
            "",
        ),
        make_item(
            "item_health_large",
            "sound/items/l_health.wav",
            &[
                "models/powerups/health/large_cross.md3",
                "models/powerups/health/large_sphere.md3",
            ],
            "icons/iconh_red",
            "50 Health",
            50,
            IT_HEALTH,
            0,
            "",
        ),
        make_item(
            "item_health_mega",
            "sound/items/m_health.wav",
            &[
                "models/powerups/health/mega_cross.md3",
                "models/powerups/health/mega_sphere.md3",
            ],
            "icons/iconh_mega",
            "Mega Health",
            100,
            IT_HEALTH,
            0,
            "",
        ),
        //
        // WEAPONS
        //
        make_item(
            "weapon_gauntlet",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/gauntlet/gauntlet.md3"],
            "icons/iconw_gauntlet",
            "Gauntlet",
            0,
            IT_WEAPON,
            item_tag(WP_GAUNTLET),
            "",
        ),
        make_item(
            "weapon_shotgun",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/shotgun/shotgun.md3"],
            "icons/iconw_shotgun",
            "Shotgun",
            10,
            IT_WEAPON,
            item_tag(WP_SHOTGUN),
            "",
        ),
        make_item(
            "weapon_machinegun",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/machinegun/machinegun.md3"],
            "icons/iconw_machinegun",
            "Machinegun",
            40,
            IT_WEAPON,
            item_tag(WP_MACHINEGUN),
            "",
        ),
        make_item(
            "weapon_grenadelauncher",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/grenadel/grenadel.md3"],
            "icons/iconw_grenade",
            "Grenade Launcher",
            10,
            IT_WEAPON,
            item_tag(WP_GRENADE_LAUNCHER),
            "sound/weapons/grenade/hgrenb1a.wav sound/weapons/grenade/hgrenb2a.wav",
        ),
        make_item(
            "weapon_rocketlauncher",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/rocketl/rocketl.md3"],
            "icons/iconw_rocket",
            "Rocket Launcher",
            10,
            IT_WEAPON,
            item_tag(WP_ROCKET_LAUNCHER),
            "",
        ),
        make_item(
            "weapon_lightning",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/lightning/lightning.md3"],
            "icons/iconw_lightning",
            "Lightning Gun",
            100,
            IT_WEAPON,
            item_tag(WP_LIGHTNING),
            "",
        ),
        make_item(
            "weapon_railgun",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/railgun/railgun.md3"],
            "icons/iconw_railgun",
            "Railgun",
            10,
            IT_WEAPON,
            item_tag(WP_RAILGUN),
            "",
        ),
        make_item(
            "weapon_plasmagun",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/plasma/plasma.md3"],
            "icons/iconw_plasma",
            "Plasma Gun",
            50,
            IT_WEAPON,
            item_tag(WP_PLASMAGUN),
            "",
        ),
        make_item(
            "weapon_bfg",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/bfg/bfg.md3"],
            "icons/iconw_bfg",
            "BFG10K",
            20,
            IT_WEAPON,
            item_tag(WP_BFG),
            "",
        ),
        make_item(
            "weapon_grapplinghook",
            "sound/misc/w_pkup.wav",
            &["models/weapons2/grapple/grapple.md3"],
            "icons/iconw_grapple",
            "Grappling Hook",
            0,
            IT_WEAPON,
            item_tag(WP_GRAPPLING_HOOK),
            "",
        ),
        //
        // AMMO ITEMS
        //
        make_item(
            "ammo_shells",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/shotgunam.md3"],
            "icons/icona_shotgun",
            "Shells",
            10,
            IT_AMMO,
            item_tag(WP_SHOTGUN),
            "",
        ),
        make_item(
            "ammo_bullets",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/machinegunam.md3"],
            "icons/icona_machinegun",
            "Bullets",
            50,
            IT_AMMO,
            item_tag(WP_MACHINEGUN),
            "",
        ),
        make_item(
            "ammo_grenades",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/grenadeam.md3"],
            "icons/icona_grenade",
            "Grenades",
            5,
            IT_AMMO,
            item_tag(WP_GRENADE_LAUNCHER),
            "",
        ),
        make_item(
            "ammo_cells",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/plasmaam.md3"],
            "icons/icona_plasma",
            "Cells",
            30,
            IT_AMMO,
            item_tag(WP_PLASMAGUN),
            "",
        ),
        make_item(
            "ammo_lightning",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/lightningam.md3"],
            "icons/icona_lightning",
            "Lightning",
            60,
            IT_AMMO,
            item_tag(WP_LIGHTNING),
            "",
        ),
        make_item(
            "ammo_rockets",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/rocketam.md3"],
            "icons/icona_rocket",
            "Rockets",
            5,
            IT_AMMO,
            item_tag(WP_ROCKET_LAUNCHER),
            "",
        ),
        make_item(
            "ammo_slugs",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/railgunam.md3"],
            "icons/icona_railgun",
            "Slugs",
            10,
            IT_AMMO,
            item_tag(WP_RAILGUN),
            "",
        ),
        make_item(
            "ammo_bfg",
            "sound/misc/am_pkup.wav",
            &["models/powerups/ammo/bfgam.md3"],
            "icons/icona_bfg",
            "Bfg Ammo",
            15,
            IT_AMMO,
            item_tag(WP_BFG),
            "",
        ),
        //
        // HOLDABLE ITEMS
        //
        make_item(
            "holdable_teleporter",
            "sound/items/holdable.wav",
            &["models/powerups/holdable/teleporter.md3"],
            "icons/teleporter",
            "Personal Teleporter",
            60,
            IT_HOLDABLE,
            item_tag(HI_TELEPORTER),
            "",
        ),
        make_item(
            "holdable_medkit",
            "sound/items/holdable.wav",
            &[
                "models/powerups/holdable/medkit.md3",
                "models/powerups/holdable/medkit_sphere.md3",
            ],
            "icons/medkit",
            "Medkit",
            60,
            IT_HOLDABLE,
            item_tag(HI_MEDKIT),
            "sound/items/use_medkit.wav",
        ),
        //
        // POWERUP ITEMS
        //
        make_item(
            "item_quad",
            "sound/items/quaddamage.wav",
            &[
                "models/powerups/instant/quad.md3",
                "models/powerups/instant/quad_ring.md3",
            ],
            "icons/quad",
            "Quad Damage",
            30,
            IT_POWERUP,
            item_tag(PW_QUAD),
            "sound/items/damage2.wav sound/items/damage3.wav",
        ),
        make_item(
            "item_enviro",
            "sound/items/protect.wav",
            &[
                "models/powerups/instant/enviro.md3",
                "models/powerups/instant/enviro_ring.md3",
            ],
            "icons/envirosuit",
            "Battle Suit",
            30,
            IT_POWERUP,
            item_tag(PW_BATTLESUIT),
            "sound/items/airout.wav sound/items/protect3.wav",
        ),
        make_item(
            "item_haste",
            "sound/items/haste.wav",
            &[
                "models/powerups/instant/haste.md3",
                "models/powerups/instant/haste_ring.md3",
            ],
            "icons/haste",
            "Speed",
            30,
            IT_POWERUP,
            item_tag(PW_HASTE),
            "",
        ),
        make_item(
            "item_invis",
            "sound/items/invisibility.wav",
            &[
                "models/powerups/instant/invis.md3",
                "models/powerups/instant/invis_ring.md3",
            ],
            "icons/invis",
            "Invisibility",
            30,
            IT_POWERUP,
            item_tag(PW_INVIS),
            "",
        ),
        make_item(
            "item_regen",
            "sound/items/regeneration.wav",
            &[
                "models/powerups/instant/regen.md3",
                "models/powerups/instant/regen_ring.md3",
            ],
            "icons/regen",
            "Regeneration",
            30,
            IT_POWERUP,
            item_tag(PW_REGEN),
            "sound/items/regen.wav",
        ),
        make_item(
            "item_flight",
            "sound/items/flight.wav",
            &[
                "models/powerups/instant/flight.md3",
                "models/powerups/instant/flight_ring.md3",
            ],
            "icons/flight",
            "Flight",
            60,
            IT_POWERUP,
            item_tag(PW_FLIGHT),
            "sound/items/flight.wav",
        ),
        //
        // TEAM ITEMS
        //
        make_item(
            "team_CTF_redflag",
            "",
            &["models/flags/r_flag.md3"],
            "icons/iconf_red1",
            "Red Flag",
            0,
            IT_TEAM,
            item_tag(PW_REDFLAG),
            "",
        ),
        make_item(
            "team_CTF_blueflag",
            "",
            &["models/flags/b_flag.md3"],
            "icons/iconf_blu1",
            "Blue Flag",
            0,
            IT_TEAM,
            item_tag(PW_BLUEFLAG),
            "",
        ),
        // End-of-list marker from C.
        GItem::default(),
    ]
}

static ITEMLIST: OnceLock<Vec<GItem>> = OnceLock::new();

/// C `bg_itemlist[]` including the dummy entry at index 0 and trailing sentinel.
#[must_use]
pub fn bg_itemlist() -> &'static [GItem] {
    ITEMLIST.get_or_init(build_itemlist).as_slice()
}

/// C `bg_numItems` (does not include the trailing sentinel).
#[must_use]
pub fn bg_num_items() -> usize {
    BG_NUM_ITEMS
}

/// Equivalent of the C `ITEM_INDEX(item)` pointer-difference macro.
#[must_use]
pub fn item_index(item: &GItem) -> Option<usize> {
    let list = bg_itemlist();
    list.iter()
        .position(|entry| std::ptr::eq(entry, item))
        .or_else(|| list.iter().position(|entry| entry == item))
}

fn valid_items() -> impl Iterator<Item = &'static GItem> {
    bg_itemlist().iter().skip(1).take(BG_NUM_ITEMS - 1)
}

/// `BG_FindItemForPowerup`.
#[must_use]
pub fn bg_find_item_for_powerup(pw: usize) -> Option<&'static GItem> {
    let tag = item_tag(pw);
    valid_items().find(|item| {
        (item.gi_type == IT_POWERUP
            || item.gi_type == IT_TEAM
            || item.gi_type == IT_PERSISTANT_POWERUP)
            && item.gi_tag == tag
    })
}

/// `BG_FindItemForHoldable`.
#[must_use]
pub fn bg_find_item_for_holdable(hi: usize) -> Option<&'static GItem> {
    let tag = item_tag(hi);
    valid_items().find(|item| item.gi_type == IT_HOLDABLE && item.gi_tag == tag)
}

/// `BG_FindItemForWeapon`.
#[must_use]
pub fn bg_find_item_for_weapon(weapon: usize) -> Option<&'static GItem> {
    let tag = item_tag(weapon);
    valid_items().find(|item| item.gi_type == IT_WEAPON && item.gi_tag == tag)
}

/// `BG_FindItem` (case-insensitive pickup-name lookup).
#[must_use]
pub fn bg_find_item(pickup_name: &str) -> Option<&'static GItem> {
    valid_items().find(|item| item.pickup_name.eq_ignore_ascii_case(pickup_name))
}

/// `BG_PlayerTouchesItem`.
#[must_use]
pub fn bg_player_touches_item(ps: &PlayerState, item: &EntityState, at_time: i32) -> bool {
    let Ok(origin) = bg_evaluate_trajectory(&item.pos, at_time) else {
        return false;
    };
    !(ps.origin[0] - origin[0] > 44.0
        || ps.origin[0] - origin[0] < -50.0
        || ps.origin[1] - origin[1] > 36.0
        || ps.origin[1] - origin[1] < -36.0
        || ps.origin[2] - origin[2] > 36.0
        || ps.origin[2] - origin[2] < -36.0)
}

/// `BG_CanItemBeGrabbed`.
#[must_use]
pub fn bg_can_item_be_grabbed(gametype: i32, ent: &EntityState, ps: &PlayerState) -> bool {
    if ent.modelindex < 1 || usize::try_from(ent.modelindex).is_err() {
        return false;
    }
    let Ok(model_index) = usize::try_from(ent.modelindex) else {
        return false;
    };
    if model_index >= BG_NUM_ITEMS {
        return false;
    }
    let Some(item) = bg_itemlist().get(model_index) else {
        return false;
    };

    match item.gi_type {
        IT_WEAPON | IT_POWERUP => true,
        IT_AMMO => {
            let index = usize::try_from(item.gi_tag).unwrap_or(usize::MAX);
            let ammo = ps.ammo.get(index).copied().unwrap_or(0);
            ammo < 200
        }
        IT_ARMOR => {
            let armor = ps.stats.get(STAT_ARMOR).copied().unwrap_or(0);
            let max_health = ps.stats.get(STAT_MAX_HEALTH).copied().unwrap_or(0);
            armor < max_health * 2
        }
        IT_HEALTH => {
            let health = ps.stats.get(STAT_HEALTH).copied().unwrap_or(0);
            let max_health = ps.stats.get(STAT_MAX_HEALTH).copied().unwrap_or(0);
            if item.quantity == 5 || item.quantity == 100 {
                if health >= max_health * 2 {
                    return false;
                }
                return true;
            }
            health < max_health
        }
        IT_TEAM => {
            let team = ps.persistant.get(PERS_TEAM).copied().unwrap_or(0);
            let tag = item.gi_tag;
            if gametype == GT_1FCTF {
                if tag == item_tag(PW_NEUTRALFLAG) {
                    return true;
                }
                if team == TEAM_RED
                    && tag == item_tag(PW_BLUEFLAG)
                    && ps.powerups.get(PW_NEUTRALFLAG).copied().unwrap_or(0) != 0
                {
                    return true;
                }
                if team == TEAM_BLUE
                    && tag == item_tag(PW_REDFLAG)
                    && ps.powerups.get(PW_NEUTRALFLAG).copied().unwrap_or(0) != 0
                {
                    return true;
                }
            }
            if gametype == GT_CTF {
                if team == TEAM_RED {
                    let enemy_flag = tag == item_tag(PW_BLUEFLAG);
                    let own_dropped = tag == item_tag(PW_REDFLAG) && ent.modelindex2 != 0;
                    let own_carrier_has_enemy = tag == item_tag(PW_REDFLAG)
                        && ps.powerups.get(PW_BLUEFLAG).copied().unwrap_or(0) != 0;
                    if enemy_flag || own_dropped || own_carrier_has_enemy {
                        return true;
                    }
                } else if team == TEAM_BLUE {
                    let enemy_flag = tag == item_tag(PW_REDFLAG);
                    let own_dropped = tag == item_tag(PW_BLUEFLAG) && ent.modelindex2 != 0;
                    let own_carrier_has_enemy = tag == item_tag(PW_BLUEFLAG)
                        && ps.powerups.get(PW_REDFLAG).copied().unwrap_or(0) != 0;
                    if enemy_flag || own_dropped || own_carrier_has_enemy {
                        return true;
                    }
                }
            }
            gametype == GT_HARVESTER
        }
        IT_HOLDABLE => {
            let holdable = ps.stats.get(STAT_HOLDABLE_ITEM).copied().unwrap_or(0);
            holdable == 0
        }
        // IT_PERSISTANT_POWERUP, IT_BAD, and unknown values.
        _ => false,
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts trajectory times, durations, and angles2 values from int to float"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

fn vec_ma(base: [f32; 3], scale: f32, delta: [f32; 3]) -> [f32; 3] {
    [
        base[0] + delta[0] * scale,
        base[1] + delta[1] * scale,
        base[2] + delta[2] * scale,
    ]
}

fn vec_scale(v: [f32; 3], scale: f32) -> [f32; 3] {
    [v[0] * scale, v[1] * scale, v[2] * scale]
}

/// `BG_EvaluateTrajectory`.
///
/// # Errors
///
/// Returns [`BgError`] for an unknown `tr_type`.
pub fn bg_evaluate_trajectory(tr: &Trajectory, at_time: i32) -> Result<[f32; 3], BgError> {
    match tr.tr_type {
        TR_STATIONARY | TR_INTERPOLATE => Ok(tr.tr_base),
        TR_LINEAR => {
            let delta_time = int_to_float(at_time.wrapping_sub(tr.tr_time)) * 0.001;
            Ok(vec_ma(tr.tr_base, delta_time, tr.tr_delta))
        }
        TR_SINE => {
            let delta_time =
                int_to_float(at_time.wrapping_sub(tr.tr_time)) / int_to_float(tr.tr_duration);
            let phase = (delta_time * std::f32::consts::PI * 2.0).sin();
            Ok(vec_ma(tr.tr_base, phase, tr.tr_delta))
        }
        TR_LINEAR_STOP => {
            let mut time = at_time;
            let stop_time = tr.tr_time.wrapping_add(tr.tr_duration);
            if time > stop_time {
                time = stop_time;
            }
            let mut delta_time = int_to_float(time.wrapping_sub(tr.tr_time)) * 0.001;
            if delta_time < 0.0 {
                delta_time = 0.0;
            }
            Ok(vec_ma(tr.tr_base, delta_time, tr.tr_delta))
        }
        TR_GRAVITY => {
            let delta_time = int_to_float(at_time.wrapping_sub(tr.tr_time)) * 0.001;
            let mut result = vec_ma(tr.tr_base, delta_time, tr.tr_delta);
            result[2] -= 0.5 * DEFAULT_GRAVITY * delta_time * delta_time;
            Ok(result)
        }
        _ => {
            let tr_type = tr.tr_type;
            Err(BgError(format!(
                "BG_EvaluateTrajectory: unknown trType: {tr_type}"
            )))
        }
    }
}

/// Infallible trajectory evaluation wrapper; unknown trajectory types return
/// the base position.
#[must_use]
pub fn eval(tr: &Trajectory, at_time: i32) -> [f32; 3] {
    bg_evaluate_trajectory(tr, at_time).unwrap_or(tr.tr_base)
}

/// Infallible trajectory delta wrapper; unknown trajectory types return zero.
#[must_use]
pub fn delta(tr: &Trajectory, at_time: i32) -> [f32; 3] {
    bg_evaluate_trajectory_delta(tr, at_time).unwrap_or([0.0; 3])
}

/// `BG_EvaluateTrajectoryDelta`.
///
/// # Errors
///
/// Returns [`BgError`] for an unknown `tr_type`.
pub fn bg_evaluate_trajectory_delta(tr: &Trajectory, at_time: i32) -> Result<[f32; 3], BgError> {
    match tr.tr_type {
        TR_STATIONARY | TR_INTERPOLATE => Ok([0.0; 3]),
        TR_LINEAR => Ok(tr.tr_delta),
        TR_SINE => {
            let delta_time =
                int_to_float(at_time.wrapping_sub(tr.tr_time)) / int_to_float(tr.tr_duration);
            let mut phase = (delta_time * std::f32::consts::PI * 2.0).cos();
            phase *= 0.5;
            Ok(vec_scale(tr.tr_delta, phase))
        }
        TR_LINEAR_STOP => {
            let stop_time = tr.tr_time.wrapping_add(tr.tr_duration);
            if at_time > stop_time {
                return Ok([0.0; 3]);
            }
            Ok(tr.tr_delta)
        }
        TR_GRAVITY => {
            let delta_time = int_to_float(at_time.wrapping_sub(tr.tr_time)) * 0.001;
            let mut result = tr.tr_delta;
            result[2] -= DEFAULT_GRAVITY * delta_time;
            Ok(result)
        }
        _ => {
            let tr_type = tr.tr_type;
            Err(BgError(format!(
                "BG_EvaluateTrajectoryDelta: unknown trType: {tr_type}"
            )))
        }
    }
}

/// `BG_AddPredictableEventToPlayerstate`.
pub fn bg_add_predictable_event_to_playerstate(
    new_event: i32,
    event_parm: i32,
    ps: &mut PlayerState,
) {
    let index_mask = MAX_PS_EVENTS - 1;
    let sequence = ps.event_sequence & index_mask;
    let index = usize::try_from(sequence).unwrap_or(0);
    if let Some(slot) = ps.events.get_mut(index) {
        *slot = new_event;
    }
    if let Some(slot) = ps.event_parms.get_mut(index) {
        *slot = event_parm;
    }
    ps.event_sequence = ps.event_sequence.wrapping_add(1);
}

/// `BG_TouchJumpPad`.
pub fn bg_touch_jump_pad(ps: &mut PlayerState, jumppad: &EntityState) {
    if ps.pm_type != PM_NORMAL {
        return;
    }
    if ps.powerups.get(PW_FLIGHT).copied().unwrap_or(0) != 0 {
        return;
    }
    if ps.jumppad_ent != jumppad.number {
        let angles = vectoangles(&jumppad.origin2);
        let p = angle_normalize_180(angles[PITCH]).abs();
        let effect_num = i32::from(p >= 45.0);
        bg_add_predictable_event_to_playerstate(EV_JUMP_PAD, effect_num, ps);
    }
    ps.jumppad_ent = jumppad.number;
    ps.jumppad_frame = ps.pmove_framecount;
    ps.velocity = jumppad.origin2;
}

/// C `SnapVector` macro: truncates each component toward zero.
fn snap_vector(vector: &mut [f32; 3]) {
    for component in vector {
        *component = component.trunc();
    }
}

fn write_common_player_fields(ps: &mut PlayerState, s: &mut EntityState) {
    if ps.pm_type == PM_INTERMISSION
        || ps.pm_type == PM_SPECTATOR
        || ps.stats.get(STAT_HEALTH).copied().unwrap_or(0) <= GIB_HEALTH
    {
        s.e_type = ET_INVISIBLE;
    } else {
        s.e_type = ET_PLAYER;
    }

    s.number = ps.client_num;
    s.angles2[YAW] = int_to_float(ps.movement_dir);
    s.legs_anim = ps.legs_anim;
    s.torso_anim = ps.torso_anim;
    s.client_num = ps.client_num;
    s.e_flags = ps.e_flags;
    if ps.stats.get(STAT_HEALTH).copied().unwrap_or(0) <= 0 {
        s.e_flags |= EF_DEAD;
    } else {
        s.e_flags &= !EF_DEAD;
    }

    if ps.external_event != 0 {
        s.event = ps.external_event;
        s.event_parm = ps.external_event_parm;
    } else if ps.entity_event_sequence < ps.event_sequence {
        let threshold = ps.event_sequence.wrapping_sub(MAX_PS_EVENTS);
        if ps.entity_event_sequence < threshold {
            ps.entity_event_sequence = threshold;
        }
        let sequence = ps.entity_event_sequence & (MAX_PS_EVENTS - 1);
        let index = usize::try_from(sequence).unwrap_or(0);
        let stored_event = ps.events.get(index).copied().unwrap_or(0);
        let stored_parm = ps.event_parms.get(index).copied().unwrap_or(0);
        s.event = stored_event | ((ps.entity_event_sequence & 3) << 8);
        s.event_parm = stored_parm;
        ps.entity_event_sequence = ps.entity_event_sequence.wrapping_add(1);
    }

    s.weapon = ps.weapon;
    s.ground_entity_num = ps.ground_entity_num;

    s.powerups = 0;
    for i in 0..MAX_POWERUPS {
        if ps.powerups.get(i).copied().unwrap_or(0) != 0 {
            s.powerups |= 1_i32 << i;
        }
    }

    s.loop_sound = ps.loop_sound;
    s.generic1 = ps.generic1;
}

/// `BG_PlayerStateToEntityState`.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors C BG_PlayerStateToEntityState snap flag"
)]
pub fn bg_player_state_to_entity_state(ps: &mut PlayerState, s: &mut EntityState, snap: bool) {
    s.pos.tr_type = TR_INTERPOLATE;
    s.pos.tr_base = ps.origin;
    if snap {
        snap_vector(&mut s.pos.tr_base);
    }
    s.pos.tr_delta = ps.velocity;

    s.apos.tr_type = TR_INTERPOLATE;
    s.apos.tr_base = ps.viewangles;
    if snap {
        snap_vector(&mut s.apos.tr_base);
    }

    write_common_player_fields(ps, s);
}

/// `BG_PlayerStateToEntityStateExtraPolate`.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors C BG_PlayerStateToEntityStateExtraPolate snap flag"
)]
pub fn bg_player_state_to_entity_state_extrapolate(
    ps: &mut PlayerState,
    s: &mut EntityState,
    time: i32,
    snap: bool,
) {
    s.pos.tr_type = TR_LINEAR_STOP;
    s.pos.tr_base = ps.origin;
    if snap {
        snap_vector(&mut s.pos.tr_base);
    }
    s.pos.tr_delta = ps.velocity;
    s.pos.tr_time = time;
    s.pos.tr_duration = 50;

    s.apos.tr_type = TR_INTERPOLATE;
    s.apos.tr_base = ps.viewangles;
    if snap {
        snap_vector(&mut s.apos.tr_base);
    }

    write_common_player_fields(ps, s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bg_public::{
        EV_JUMP_PAD, GT_FFA, PERS_TEAM, PW_BLUEFLAG, PW_FLIGHT, PW_QUAD, PW_REDFLAG, STAT_ARMOR,
        STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, TEAM_BLUE, TEAM_RED,
    };

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-3, "{a} != {b}");
    }

    fn approx_vec(actual: [f32; 3], expected: [f32; 3]) {
        for axis in 0..3 {
            approx(actual[axis], expected[axis]);
        }
    }

    fn trajectory(tr_type: i32) -> Trajectory {
        Trajectory {
            tr_type,
            tr_time: 1000,
            tr_duration: 1000,
            tr_base: [10.0, 20.0, 30.0],
            tr_delta: [100.0, -50.0, 200.0],
        }
    }

    #[test]
    fn item_table_and_lookups() {
        let list = bg_itemlist();
        assert_eq!(list.len(), 37, "dummy + 35 items + sentinel");
        assert_eq!(bg_num_items(), 36, "bg_numItems matches C");
        assert_eq!(list[0].classname, "", "index 0 dummy");
        assert_eq!(list[35].classname, "team_CTF_blueflag", "last real item");
        assert_eq!(list[36].classname, "", "trailing sentinel");
        assert_eq!(item_index(&list[1]), Some(1), "item index dummy armor");
        assert_eq!(item_index(&list[36]), Some(36), "item index sentinel");

        let shard = bg_find_item("Armor Shard").expect("armor shard item");
        assert_eq!(shard.classname, "item_armor_shard", "shard classname");
        assert_eq!(shard.quantity, 5, "shard quantity");
        assert_eq!(shard.gi_type, IT_ARMOR, "shard type");
        assert_eq!(shard.world_model.len(), 2, "shard models");

        let rocket = bg_find_item_for_weapon(WP_ROCKET_LAUNCHER).expect("rocket item");
        assert_eq!(
            rocket.classname, "weapon_rocketlauncher",
            "rocket classname"
        );
        assert_eq!(rocket.gi_type, IT_WEAPON, "rocket type");
        assert_eq!(rocket.gi_tag, item_tag(WP_ROCKET_LAUNCHER), "rocket tag");
        assert_eq!(rocket.pickup_name, "Rocket Launcher", "rocket pickup");
        assert_eq!(
            bg_itemlist()[item_index(rocket).expect("rocket index")],
            *rocket,
            "lookup item index points at item"
        );

        let teleporter = bg_find_item_for_holdable(HI_TELEPORTER).expect("teleporter item");
        assert_eq!(teleporter.classname, "holdable_teleporter", "teleporter");
        let quad = bg_find_item_for_powerup(PW_QUAD).expect("quad item");
        assert_eq!(quad.classname, "item_quad", "quad classname");
        assert_eq!(
            quad.sounds,
            "sound/items/damage2.wav sound/items/damage3.wav"
        );
        let red_flag = bg_find_item_for_powerup(PW_REDFLAG).expect("red flag item");
        assert_eq!(red_flag.classname, "team_CTF_redflag", "red flag");
        assert!(bg_find_item("does not exist").is_none(), "missing item");
        assert!(bg_find_item("").is_none(), "dummy item not returned");
        assert_eq!(
            bg_find_item("machinegun")
                .expect("case-insensitive")
                .classname,
            "weapon_machinegun"
        );
    }

    #[test]
    fn trajectory_evaluation_all_types() {
        let tr = trajectory(TR_STATIONARY);
        approx_vec(
            bg_evaluate_trajectory(&tr, 2000).expect("stationary"),
            [10.0, 20.0, 30.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 2000).expect("stationary delta"),
            [0.0; 3],
        );

        let tr = trajectory(TR_INTERPOLATE);
        approx_vec(
            bg_evaluate_trajectory(&tr, 2000).expect("interpolate"),
            [10.0, 20.0, 30.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 2000).expect("interpolate delta"),
            [0.0; 3],
        );

        let tr = trajectory(TR_LINEAR);
        approx_vec(
            bg_evaluate_trajectory(&tr, 3000).expect("linear"),
            [210.0, -80.0, 430.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 3000).expect("linear delta"),
            [100.0, -50.0, 200.0],
        );

        let tr = trajectory(TR_SINE);
        approx_vec(
            bg_evaluate_trajectory(&tr, 1250).expect("sine quarter"),
            [110.0, -30.0, 230.0],
        );
        approx_vec(
            bg_evaluate_trajectory(&tr, 1750).expect("sine three-quarter"),
            [-90.0, 70.0, -170.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 1000).expect("sine delta start"),
            [50.0, -25.0, 100.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 1250).expect("sine delta quarter"),
            [0.0; 3],
        );

        let tr = trajectory(TR_LINEAR_STOP);
        approx_vec(
            bg_evaluate_trajectory(&tr, 500).expect("linear stop before start"),
            [10.0, 20.0, 30.0],
        );
        approx_vec(
            bg_evaluate_trajectory(&tr, 1500).expect("linear stop half"),
            [60.0, -5.0, 130.0],
        );
        approx_vec(
            bg_evaluate_trajectory(&tr, 5000).expect("linear stop clamped"),
            [110.0, -30.0, 230.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 1500).expect("linear stop delta"),
            [100.0, -50.0, 200.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 5000).expect("linear stop delta end"),
            [0.0; 3],
        );

        let tr = trajectory(TR_GRAVITY);
        approx_vec(
            bg_evaluate_trajectory(&tr, 2000).expect("gravity"),
            [110.0, -30.0, 230.0 - 400.0],
        );
        approx_vec(
            bg_evaluate_trajectory_delta(&tr, 2000).expect("gravity delta"),
            [100.0, -50.0, 200.0 - 800.0],
        );

        let mut unknown = trajectory(99);
        assert!(
            bg_evaluate_trajectory(&unknown, 0).is_err(),
            "unknown eval error"
        );
        assert!(
            bg_evaluate_trajectory_delta(&unknown, 0).is_err(),
            "unknown delta error"
        );
        unknown.tr_type = -1;
        assert!(
            bg_evaluate_trajectory(&unknown, 0).is_err(),
            "negative trType"
        );
    }

    #[test]
    fn event_ring_and_jump_pad() {
        let mut ps = PlayerState::default();
        bg_add_predictable_event_to_playerstate(10, 1, &mut ps);
        bg_add_predictable_event_to_playerstate(20, 2, &mut ps);
        assert_eq!(ps.event_sequence, 2, "two events");
        assert_eq!(ps.events, [10, 20], "event ring filled");
        assert_eq!(ps.event_parms, [1, 2], "event parms filled");
        bg_add_predictable_event_to_playerstate(30, 3, &mut ps);
        assert_eq!(ps.event_sequence, 3, "three events");
        assert_eq!(ps.events, [30, 20], "event ring wrapped");
        assert_eq!(ps.event_parms, [3, 2], "event parms wrapped");

        let mut jumppad = EntityState {
            number: 5,
            origin2: [100.0, 0.0, 0.0],
            ..EntityState::default()
        };
        let mut player = PlayerState {
            pm_type: PM_NORMAL,
            pmove_framecount: 17,
            jumppad_ent: 0,
            ..PlayerState::default()
        };
        bg_touch_jump_pad(&mut player, &jumppad);
        assert_eq!(player.jumppad_ent, 5, "jumppad ent remembered");
        assert_eq!(player.jumppad_frame, 17, "jumppad frame remembered");
        assert_eq!(player.velocity, [100.0, 0.0, 0.0], "jumppad velocity");
        assert_eq!(player.event_sequence, 1, "jump pad event added");
        assert_eq!(player.events, [EV_JUMP_PAD, 0], "jump pad event");
        assert_eq!(player.event_parms, [0, 0], "jump pad effect zero");

        // Same pad on the following frame does not emit another sound event.
        bg_touch_jump_pad(&mut player, &jumppad);
        assert_eq!(player.event_sequence, 1, "same pad no second event");

        jumppad.number = 6;
        jumppad.origin2 = [0.0, 0.0, 100.0];
        bg_touch_jump_pad(&mut player, &jumppad);
        assert_eq!(player.event_sequence, 2, "new pad event added");
        assert_eq!(player.events[1], EV_JUMP_PAD, "new jump pad event");
        assert_eq!(player.event_parms[1], 1, "steep jump pad effect one");

        player.powerups[PW_FLIGHT] = 1;
        jumppad.number = 7;
        bg_touch_jump_pad(&mut player, &jumppad);
        assert_eq!(player.event_sequence, 2, "flight ignores jump pad");
        assert_eq!(player.jumppad_ent, 6, "flight leaves jumppad ent");

        player.powerups[PW_FLIGHT] = 0;
        player.pm_type = PM_SPECTATOR;
        bg_touch_jump_pad(&mut player, &jumppad);
        assert_eq!(player.event_sequence, 2, "spectator ignores jump pad");
    }

    fn sample_player() -> PlayerState {
        let mut ps = PlayerState {
            origin: [1.2, -2.7, 3.9],
            velocity: [50.0, 60.0, 70.0],
            viewangles: [10.2, 20.8, 30.1],
            movement_dir: 8,
            legs_anim: 4,
            torso_anim: 5,
            client_num: 3,
            e_flags: crate::bg_public::EF_FIRING,
            weapon: 2,
            ground_entity_num: 42,
            loop_sound: 9,
            generic1: 12,
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_MAX_HEALTH] = 100;
        ps.powerups[PW_QUAD] = 5000;
        ps.powerups[PW_FLIGHT] = 1;
        ps
    }

    #[test]
    fn player_state_to_entity_state_fields_and_snap() {
        let mut ps = sample_player();
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.e_type, ET_PLAYER, "normal player type");
        assert_eq!(s.number, 3, "number");
        assert_eq!(s.pos.tr_type, TR_INTERPOLATE, "pos tr type");
        assert_eq!(s.pos.tr_base, [1.2, -2.7, 3.9], "pos base");
        assert_eq!(s.pos.tr_delta, [50.0, 60.0, 70.0], "pos delta");
        assert_eq!(s.apos.tr_type, TR_INTERPOLATE, "apos tr type");
        assert_eq!(s.apos.tr_base, [10.2, 20.8, 30.1], "apos base");
        approx(s.angles2[1], 8.0);
        approx(s.angles2[0], 0.0);
        assert_eq!(s.legs_anim, 4, "legs anim");
        assert_eq!(s.torso_anim, 5, "torso anim");
        assert_eq!(s.client_num, 3, "client num");
        assert_eq!(s.e_flags, crate::bg_public::EF_FIRING, "flags without dead");
        assert_eq!(s.weapon, 2, "weapon");
        assert_eq!(s.ground_entity_num, 42, "ground entity");
        assert_eq!(
            s.powerups,
            (1 << PW_QUAD) | (1 << PW_FLIGHT),
            "powerup bits"
        );
        assert_eq!(s.loop_sound, 9, "loop sound");
        assert_eq!(s.generic1, 12, "generic1");

        let mut ps = sample_player();
        let mut snapped = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut snapped, true);
        assert_eq!(snapped.pos.tr_base, [1.0, -2.0, 3.0], "snap truncates pos");
        assert_eq!(
            snapped.apos.tr_base,
            [10.0, 20.0, 30.0],
            "snap truncates angles"
        );

        let mut ps = sample_player();
        let mut extrapolated = EntityState::default();
        bg_player_state_to_entity_state_extrapolate(&mut ps, &mut extrapolated, 1234, false);
        assert_eq!(extrapolated.pos.tr_type, TR_LINEAR_STOP, "extrapolate type");
        assert_eq!(extrapolated.pos.tr_time, 1234, "extrapolate time");
        assert_eq!(extrapolated.pos.tr_duration, 50, "extrapolate duration");
        assert_eq!(
            extrapolated.pos.tr_base,
            [1.2, -2.7, 3.9],
            "extrapolate base"
        );
    }

    #[test]
    fn player_state_to_entity_state_dead_spectator_events() {
        let mut ps = sample_player();
        ps.stats[STAT_HEALTH] = 0;
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.e_type, ET_PLAYER, "zero health still visible");
        assert_ne!(s.e_flags & EF_DEAD, 0, "dead flag set at zero health");

        ps.stats[STAT_HEALTH] = GIB_HEALTH;
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.e_type, ET_INVISIBLE, "gibbed player invisible");
        assert_ne!(s.e_flags & EF_DEAD, 0, "gibbed dead flag");

        let mut ps = sample_player();
        ps.pm_type = PM_SPECTATOR;
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.e_type, ET_INVISIBLE, "spectator invisible");
        assert_eq!(s.e_flags & EF_DEAD, 0, "live spectator not dead");

        let mut ps = sample_player();
        ps.pm_type = PM_INTERMISSION;
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.e_type, ET_INVISIBLE, "intermission invisible");

        let mut ps = sample_player();
        ps.external_event = 44;
        ps.external_event_parm = 7;
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.event, 44, "external event copied");
        assert_eq!(s.event_parm, 7, "external event parm copied");

        let mut ps = sample_player();
        bg_add_predictable_event_to_playerstate(60, 1, &mut ps);
        bg_add_predictable_event_to_playerstate(61, 2, &mut ps);
        let mut s = EntityState::default();
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.event, 60, "first queued event");
        assert_eq!(s.event_parm, 1, "first queued parm");
        assert_eq!(ps.entity_event_sequence, 1, "sequence advanced");
        bg_player_state_to_entity_state(&mut ps, &mut s, false);
        assert_eq!(s.event, 0x3d | (1 << 8), "second event with toggle bits");
        assert_eq!(s.event_parm, 2, "second queued parm");
        assert_eq!(ps.entity_event_sequence, 2, "sequence advanced again");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers all item type branches of BG_CanItemBeGrabbed"
    )]
    fn can_item_be_grabbed_cases() {
        let list = bg_itemlist();
        let index_of = |classname: &str| -> i32 {
            let found = list
                .iter()
                .position(|item| item.classname == classname)
                .expect("item classname");
            i32::try_from(found).expect("small item index")
        };

        let mut ent = EntityState::default();
        let mut ps = sample_player();

        ent.modelindex = index_of("weapon_rocketlauncher");
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "weapons always picked up"
        );

        ent.modelindex = index_of("ammo_shells");
        ps.ammo[WP_SHOTGUN] = 199;
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "ammo pickup below cap"
        );
        ps.ammo[WP_SHOTGUN] = 200;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "ammo capped at 200"
        );

        ent.modelindex = index_of("item_armor_combat");
        ps = sample_player();
        ps.stats[STAT_ARMOR] = 199;
        assert!(bg_can_item_be_grabbed(GT_FFA, &ent, &ps), "armor below cap");
        ps.stats[STAT_ARMOR] = 200;
        assert!(!bg_can_item_be_grabbed(GT_FFA, &ent, &ps), "armor capped");

        ent.modelindex = index_of("item_health_small");
        ps = sample_player();
        ps.stats[STAT_HEALTH] = 199;
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "small health below 2x"
        );
        ps.stats[STAT_HEALTH] = 200;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "small health capped 2x"
        );

        ent.modelindex = index_of("item_health");
        ps = sample_player();
        ps.stats[STAT_HEALTH] = 100;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "normal health capped"
        );
        ps.stats[STAT_HEALTH] = 99;
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "normal health pickup"
        );

        ent.modelindex = index_of("item_quad");
        ps = sample_player();
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "powerups always picked"
        );

        ent.modelindex = index_of("holdable_teleporter");
        ps = sample_player();
        ps.stats[STAT_HOLDABLE_ITEM] = 0;
        assert!(
            bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "empty holdable slot"
        );
        ps.stats[STAT_HOLDABLE_ITEM] = 1;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "full holdable slot"
        );

        ent.modelindex = index_of("team_CTF_redflag");
        ent.modelindex2 = 0;
        let mut ps = sample_player();
        ps.persistant[PERS_TEAM] = TEAM_RED;
        assert!(
            !bg_can_item_be_grabbed(GT_CTF, &ent, &ps),
            "own flag at base"
        );
        ent.modelindex2 = 1;
        assert!(
            bg_can_item_be_grabbed(GT_CTF, &ent, &ps),
            "dropped own flag"
        );
        ent.modelindex2 = 0;
        ps.powerups[PW_BLUEFLAG] = 1000;
        assert!(
            bg_can_item_be_grabbed(GT_CTF, &ent, &ps),
            "return own flag while carrying"
        );
        ps.persistant[PERS_TEAM] = TEAM_BLUE;
        assert!(
            bg_can_item_be_grabbed(GT_CTF, &ent, &ps),
            "enemy flag pickup"
        );
        ent.modelindex = index_of("team_CTF_blueflag");
        ps = sample_player();
        ps.persistant[PERS_TEAM] = TEAM_RED;
        assert!(
            bg_can_item_be_grabbed(GT_CTF, &ent, &ps),
            "red can take blue flag"
        );

        ent.modelindex = 0;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "invalid model index"
        );
        ent.modelindex = 36;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "sentinel model index"
        );
        ent.modelindex = 999;
        assert!(
            !bg_can_item_be_grabbed(GT_FFA, &ent, &ps),
            "out of range model index"
        );
    }

    #[test]
    fn player_touches_item_and_eventnames() {
        assert_eq!(eventnames().len(), 83, "eventnames length");
        assert_eq!(eventnames()[0], "EV_NONE", "EV_NONE name");
        assert_eq!(eventnames()[13], "EV_JUMP_PAD", "EV_JUMP_PAD name");
        assert_eq!(eventnames()[82], "EV_TAUNT_PATROL", "last event name");

        let ps = PlayerState {
            origin: [100.0, 100.0, 100.0],
            ..PlayerState::default()
        };
        let mut item = EntityState {
            pos: Trajectory {
                tr_type: TR_STATIONARY,
                tr_base: [144.0, 100.0, 100.0],
                ..Trajectory::default()
            },
            ..EntityState::default()
        };
        assert!(
            bg_player_touches_item(&ps, &item, 0),
            "front x tolerance inclusive"
        );
        item.pos.tr_base = [150.0, 100.0, 100.0];
        assert!(
            bg_player_touches_item(&ps, &item, 0),
            "back x tolerance inclusive"
        );
        item.pos.tr_base = [151.0, 100.0, 100.0];
        assert!(!bg_player_touches_item(&ps, &item, 0), "x too far");
        item.pos.tr_type = TR_LINEAR;
        item.pos.tr_time = 0;
        item.pos.tr_base = [100.0, 100.0, 100.0];
        item.pos.tr_delta = [1000.0, 0.0, 0.0];
        assert!(
            bg_player_touches_item(&ps, &item, 50),
            "linear item in range"
        );
        assert!(
            !bg_player_touches_item(&ps, &item, 100),
            "linear item out of range"
        );
    }
}
