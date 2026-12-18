//! Native cgame visual effects spawner, playerstate feedback/announcer rewards,
//! and level loading information screen (`code/cgame/cg_effects.c`,
//! `code/cgame/cg_playerstate.c`, `code/cgame/cg_info.c`).
//!
//! This module is intentionally self-contained on top of `ioq3-qcommon` and
//! `ioq3-renderer`:
//! - Visual effects helpers produce value-oriented [`SpawnedEffect`] blueprints
//!   preserving authentic Quake III Arena trajectories, lifetimes, and asset
//!   hints.
//! - [`PlayerFeedbackState`] diffs consecutive [`PlayerState`] snapshots to
//!   emit directional [`DamageKick`]s, low/empty ammo warnings, announcer
//!   rewards, lead-change announcements, pain sounds, and de-duplicated
//!   predictable/external playerstate events.
//! - [`LoadingScreenInfo`] and [`draw_loading_screen`] parse server/system
//!   infostrings and render the classic Quake III Arena level loading screen
//!   through [`RefExport`].

use std::collections::VecDeque;

use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, angles_to_axis, dot_product, q_crandom, q_rand, q_random, vector_add,
    vector_length, vector_ma, vector_normalize, vector_scale, vector_subtract,
};
use ioq3_qcommon::q_shared::{info_value_for_key, q_clean_str, q_is_color_string};
use ioq3_renderer::types::{QHandle, RefExport};

// ---------------------------------------------------------------------------
// Constants (`cg_effects.c`, `cg_playerstate.c`, `cg_info.c`, `bg_public.h`)
// ---------------------------------------------------------------------------

/// Default spacing in world units between bubbles along a bullet underwater trail (`CG_BubbleTrail`).
pub const BUBBLE_TRAIL_SPACING: f32 = 32.0;

/// Sprite radius for underwater bubbles (`CG_BubbleTrail`).
pub const BUBBLE_RADIUS: f32 = 3.0;

/// Base lifetime in milliseconds for underwater bubbles (`CG_BubbleTrail`).
pub const BUBBLE_BASE_DURATION_MS: i32 = 1_000;

/// Maximum random extra lifetime in milliseconds for underwater bubbles (`CG_BubbleTrail`).
pub const BUBBLE_EXTRA_DURATION_MS: i32 = 250;

/// Lifetime in milliseconds for a player teleport shell effect (`CG_SpawnEffect`).
pub const TELEPORT_EFFECT_DURATION_MS: i32 = 500;

/// Vertical origin offset applied to base Q3A teleport shells (`re->origin[2] -= 24`).
pub const TELEPORT_Z_OFFSET: f32 = -24.0;

/// Lifetime in milliseconds for a floating score plum (`CG_ScorePlum`).
pub const SCORE_PLUM_DURATION_MS: i32 = 4_000;

/// Sprite radius for a floating score plum (`CG_ScorePlum`).
pub const SCORE_PLUM_RADIUS: f32 = 16.0;

/// Lifetime in milliseconds for a blood impact spurt (`CG_Bleed`).
pub const BLEED_DURATION_MS: i32 = 500;

/// Sprite radius for a blood impact spurt (`CG_Bleed`).
pub const BLEED_RADIUS: f32 = 24.0;

/// Random horizontal/vertical velocity spread for player gibs (`GIB_VELOCITY` in `cg_effects.c`).
pub const GIB_VELOCITY: f32 = 250.0;

/// Upward launch impulse added to every player gib (`GIB_JUMP` in `cg_effects.c`).
pub const GIB_JUMP: f32 = 250.0;

/// Base lifetime in milliseconds for launched gibs (`CG_LaunchGib`).
pub const GIB_BASE_DURATION_MS: i32 = 5_000;

/// Maximum random extra lifetime in milliseconds for launched gibs (`CG_LaunchGib`).
pub const GIB_EXTRA_DURATION_MS: i32 = 3_000;

/// Bounce restitution factor for gibs (`CG_LaunchGib`).
pub const GIB_BOUNCE_FACTOR: f32 = 0.6;

/// Random velocity spread for `CG_BigExplode` debris (`EXP_VELOCITY`).
pub const EXP_VELOCITY: f32 = 100.0;

/// Upward launch impulse for `CG_BigExplode` debris (`EXP_JUMP`).
pub const EXP_JUMP: f32 = 150.0;

/// Base lifetime in milliseconds for `CG_BigExplode` debris (`CG_LaunchExplode`).
pub const BIG_EXPLODE_BASE_DURATION_MS: i32 = 10_000;

/// Maximum random extra lifetime in milliseconds for `CG_BigExplode` debris (`CG_LaunchExplode`).
pub const BIG_EXPLODE_EXTRA_DURATION_MS: i32 = 6_000;

/// Authentic 10 Quake III Arena player gib MD3 model paths (`CG_RegisterGraphics` in `cg_main.c`).
pub const GIB_MODEL_PATHS: [&str; 10] = [
    "models/gibs/skull.md3",
    "models/gibs/abdomen.md3",
    "models/gibs/arm.md3",
    "models/gibs/brain.md3",
    "models/gibs/chest.md3",
    "models/gibs/fist.md3",
    "models/gibs/foot.md3",
    "models/gibs/forearm.md3",
    "models/gibs/intestine.md3",
    "models/gibs/leg.md3",
];

/// Health stat index (`STAT_HEALTH`).
pub const STAT_HEALTH: usize = 0;

/// Owned weapons bitmask stat index (`STAT_WEAPONS`).
pub const STAT_WEAPONS: usize = 2;

/// Armor stat index (`STAT_ARMOR`).
pub const STAT_ARMOR: usize = 3;

/// Player score index in `PlayerState::persistant` (`PERS_SCORE`).
pub const PERS_SCORE: usize = 0;

/// Cumulative damage hits index in `PlayerState::persistant` (`PERS_HITS`).
pub const PERS_HITS: usize = 1;

/// Zero-based rank (with optional [`RANK_TIED_FLAG`]) in `PlayerState::persistant` (`PERS_RANK`).
pub const PERS_RANK: usize = 2;

/// Player team index in `PlayerState::persistant` (`PERS_TEAM`).
pub const PERS_TEAM: usize = 3;

/// Respawn counter index in `PlayerState::persistant` (`PERS_SPAWN_COUNT`).
pub const PERS_SPAWN_COUNT: usize = 4;

/// Toggled player event bits index in `PlayerState::persistant` (`PERS_PLAYEREVENTS`).
pub const PERS_PLAYEREVENTS: usize = 5;

/// Last attacker client number index in `PlayerState::persistant` (`PERS_ATTACKER`).
pub const PERS_ATTACKER: usize = 6;

/// Railgun Impressive award counter index (`PERS_IMPRESSIVE_COUNT`).
pub const PERS_IMPRESSIVE_COUNT: usize = 9;

/// Multi-frag Excellent award counter index (`PERS_EXCELLENT_COUNT`).
pub const PERS_EXCELLENT_COUNT: usize = 10;

/// Flag/base Defend award counter index (`PERS_DEFEND_COUNT`).
pub const PERS_DEFEND_COUNT: usize = 11;

/// Flag Assist award counter index (`PERS_ASSIST_COUNT`).
pub const PERS_ASSIST_COUNT: usize = 12;

/// Gauntlet Humiliation award counter index (`PERS_GAUNTLET_FRAG_COUNT`).
pub const PERS_GAUNTLET_FRAG_COUNT: usize = 13;

/// Flag Captures award counter index (`PERS_CAPTURES`).
pub const PERS_CAPTURES: usize = 14;

/// Bit flag combined with `PERS_RANK` when tied with another player (`RANK_TIED_FLAG`).
pub const RANK_TIED_FLAG: i32 = 0x4000;

/// Toggled bit in `PERS_PLAYEREVENTS` for a "Denied" reward (`PLAYEREVENT_DENIEDREWARD`).
pub const PLAYEREVENT_DENIEDREWARD: i32 = 0x0001;

/// Toggled bit in `PERS_PLAYEREVENTS` for a gauntlet humiliation reward (`PLAYEREVENT_GAUNTLETREWARD`).
pub const PLAYEREVENT_GAUNTLETREWARD: i32 = 0x0002;

/// Toggled bit in `PERS_PLAYEREVENTS` for a "Holy Shit" reward (`PLAYEREVENT_HOLYSHIT`).
pub const PLAYEREVENT_HOLYSHIT: i32 = 0x0004;

/// Team ID for spectators (`TEAM_SPECTATOR`).
pub const TEAM_SPECTATOR: i32 = 3;

/// Intermission player movement mode (`PM_INTERMISSION`).
pub const PM_INTERMISSION: i32 = 5;

/// Single-player intermission movement mode (`PM_SPINTERMISSION`).
pub const PM_SPINTERMISSION: i32 = 6;

/// Red flag powerup slot (`PW_REDFLAG`).
pub const PW_REDFLAG: usize = 7;

/// Blue flag powerup slot (`PW_BLUEFLAG`).
pub const PW_BLUEFLAG: usize = 8;

/// Neutral flag powerup slot (`PW_NEUTRALFLAG`).
pub const PW_NEUTRALFLAG: usize = 9;

/// No weapon slot (`WP_NONE`).
pub const WP_NONE: usize = 0;

/// Melee gauntlet weapon index (`WP_GAUNTLET`).
pub const WP_GAUNTLET: usize = 1;

/// First ammo-consuming weapon index checked by [`check_ammo`] (`WP_MACHINEGUN`).
pub const WP_MACHINEGUN: usize = 2;

/// Shotgun weapon index (`WP_SHOTGUN`).
pub const WP_SHOTGUN: usize = 3;

/// Grenade launcher weapon index (`WP_GRENADE_LAUNCHER`).
pub const WP_GRENADE_LAUNCHER: usize = 4;

/// Rocket launcher weapon index (`WP_ROCKET_LAUNCHER`).
pub const WP_ROCKET_LAUNCHER: usize = 5;

/// Lightning gun weapon index (`WP_LIGHTNING`).
pub const WP_LIGHTNING: usize = 6;

/// Railgun weapon index (`WP_RAILGUN`).
pub const WP_RAILGUN: usize = 7;

/// Plasma gun weapon index (`WP_PLASMAGUN`).
pub const WP_PLASMAGUN: usize = 8;

/// BFG10K weapon index (`WP_BFG`).
pub const WP_BFG: usize = 9;

/// Grappling hook weapon index (`WP_GRAPPLING_HOOK`).
pub const WP_GRAPPLING_HOOK: usize = 10;

/// Total base Quake III Arena weapon slots (`WP_NUM_WEAPONS`).
pub const WP_NUM_WEAPONS: usize = 11;

/// Weighted milliseconds of ammo required to suppress low-ammo warnings (`CG_CheckAmmo`).
pub const LOW_AMMO_THRESHOLD: i32 = 5_000;

/// Weighted milliseconds per shot for heavy single-shot weapons (`CG_CheckAmmo`).
pub const HEAVY_WEAPON_AMMO_WEIGHT: i32 = 1_000;

/// Weighted milliseconds per shot for rapid-fire weapons (`CG_CheckAmmo`).
pub const LIGHT_WEAPON_AMMO_WEIGHT: i32 = 200;

/// Ring buffer length for predictable playerstate events (`MAX_PS_EVENTS`).
pub const MAX_PS_EVENTS: usize = 2;

/// Ring buffer length for remembered predicted events (`MAX_PREDICTED_EVENTS`).
pub const MAX_PREDICTED_EVENTS: usize = 16;

/// Maximum number of queued announcer rewards (`MAX_REWARDSTACK`).
pub const MAX_REWARD_QUEUE: usize = 10;

/// Event sequence toggle bits masked out to recover the base event ID (`EV_EVENT_BITS`).
pub const EV_EVENT_BITS: i32 = 0x0300;

/// Minimum interval in milliseconds between consecutive player pain sounds (`CG_PainEvent`).
pub const PAIN_COOLDOWN_MS: i32 = 500;

/// Free For All gametype ID (`GT_FFA`).
pub const GT_FFA: i32 = 0;

/// 1v1 Tournament gametype ID (`GT_TOURNAMENT`).
pub const GT_TOURNAMENT: i32 = 1;

/// Single Player Arena gametype ID (`GT_SINGLE_PLAYER`).
pub const GT_SINGLE_PLAYER: i32 = 2;

/// Team Deathmatch gametype ID (`GT_TEAM`).
pub const GT_TEAM: i32 = 3;

/// Capture The Flag gametype ID (`GT_CTF`).
pub const GT_CTF: i32 = 4;

/// One Flag CTF gametype ID (`GT_1FCTF`).
pub const GT_1FCTF: i32 = 5;

/// Overload gametype ID (`GT_OBELISK`).
pub const GT_OBELISK: i32 = 6;

/// Harvester gametype ID (`GT_HARVESTER`).
pub const GT_HARVESTER: i32 = 7;

/// Virtual 640x480 screen width used by `CG_DrawInformation` (`SCREEN_WIDTH`).
pub const LOADING_SCREEN_WIDTH: f32 = 640.0;

/// Virtual 640x480 screen height used by `CG_DrawInformation` (`SCREEN_HEIGHT`).
pub const LOADING_SCREEN_HEIGHT: f32 = 480.0;

/// Vertical line pitch between info rows on the loading screen (`PROP_HEIGHT`).
pub const PROP_HEIGHT: i32 = 27;

/// Standard bitmap glyph width in virtual coordinates (`BIGCHAR_WIDTH`).
const BIGCHAR_WIDTH: i32 = 16;

/// Standard bitmap glyph height in virtual coordinates (`BIGCHAR_HEIGHT`).
const BIGCHAR_HEIGHT: i32 = 16;

/// UV size of one cell in the 16x16 `gfx/2d/bigchars` glyph atlas (`1.0 / 16.0`).
const GLYPH_CELL_UV: f32 = 0.0625;

/// Classic Quake III 8-entry color escape table (`g_color_table`).
const Q3_COLOR_TABLE: [[f32; 4]; 8] = [
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
    [0.0, 1.0, 1.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
];

// ---------------------------------------------------------------------------
// Focused numeric conversion helpers (explicit C-parity float/int conversions)
// ---------------------------------------------------------------------------

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C promotes integer timestamps, dimensions, and byte angles to float directly"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates positive float durations and spacing counts to int"
)]
const fn f32_to_i32_trunc(value: f32) -> i32 {
    value as i32
}

// ---------------------------------------------------------------------------
// 1. Visual Effects Blueprints (`code/cgame/cg_effects.c`)
// ---------------------------------------------------------------------------

/// Visual effect category spawned by `code/cgame/cg_effects.c`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SpawnedEffectKind {
    /// Moving, scaling, fading smoke or blood trail sprite (`CG_SmokePuff`).
    SmokePuff,
    /// Rising underwater bullet trail bubble (`CG_BubbleTrail`).
    Bubble,
    /// Player teleport-in / teleport-out glowing shell (`CG_SpawnEffect`).
    TeleportEffect,
    /// Floating multi-digit score indicator (`CG_ScorePlum`).
    ScorePlum,
    /// Model or billboard sprite explosion (`CG_MakeExplosion`).
    Explosion,
    /// Character impact blood spurt sprite (`CG_Bleed`).
    BloodSpurt,
    /// Gravity-driven bouncing body gib fragment (`CG_GibPlayer`).
    Gib,
    /// Heavy debris cluster fragment (`CG_BigExplode`).
    BigExplode,
}

/// Visual representation style for [`make_explosion`] (`CG_MakeExplosion`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ExplosionPresentation {
    /// 3D flash mesh explosion (`LE_EXPLOSION`).
    #[default]
    Model,
    /// Billboard sprite explosion offset 16 units along impact normal (`LE_SPRITE_EXPLOSION`).
    Sprite,
}

/// Self-contained blueprint describing one spawned client-side visual effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnedEffect {
    /// Effect behavior category.
    pub kind: SpawnedEffectKind,
    /// Initial world-space origin `[x, y, z]`.
    pub origin: [f32; 3],
    /// Initial linear or ballistic velocity `[vx, vy, vz]` in units per second.
    pub velocity: [f32; 3],
    /// Sprite radius in world units (`0.0` for mesh-based effects).
    pub radius: f32,
    /// Base RGBA color tint in `[0.0, 1.0]`.
    pub color: [f32; 4],
    /// Spawn timestamp in milliseconds (`cg.time`).
    pub start_time_ms: i32,
    /// Effect lifetime in milliseconds (`endTime - startTime`).
    pub duration_ms: i32,
    /// Optional Quake III MD3 model asset path hint (e.g., `"models/gibs/skull.md3"`).
    pub model_hint: Option<&'static str>,
    /// Optional Quake III shader asset path hint (e.g., `"waterBubble"`).
    pub shader_hint: Option<&'static str>,
    /// Signed score value carried by [`SpawnedEffectKind::ScorePlum`].
    pub score_value: Option<i32>,
}

/// Spawns underwater bullet-trail bubbles spaced by [`BUBBLE_TRAIL_SPACING`] (32 units)
/// from `start` to `end` (`CG_BubbleTrail`).
pub fn bubble_trail(
    start: [f32; 3],
    end: [f32; 3],
    now_ms: i32,
    rng_seed: &mut i32,
) -> Vec<SpawnedEffect> {
    bubble_trail_with_spacing(start, end, BUBBLE_TRAIL_SPACING, now_ms, rng_seed)
}

/// Spawns underwater bubbles along `start -> end` at a caller-specified `spacing` (`CG_BubbleTrail`).
///
/// Returns an empty vector when `spacing` is non-positive/non-finite or when `start == end`.
pub fn bubble_trail_with_spacing(
    start: [f32; 3],
    end: [f32; 3],
    spacing: f32,
    now_ms: i32,
    rng_seed: &mut i32,
) -> Vec<SpawnedEffect> {
    if !spacing.is_finite() || spacing <= 0.0 {
        return Vec::new();
    }
    let mut dir = vector_subtract(&end, &start);
    let len = vector_normalize(&mut dir);
    if len <= 0.0 || !len.is_finite() {
        return Vec::new();
    }

    let spacing_int = f32_to_i32_trunc(spacing).max(1);
    let initial_offset = i32_to_f32((q_rand(rng_seed) & 0x7fff) % spacing_int);
    let mut dist = initial_offset;
    let mut pos = vector_ma(&start, dist, &dir);
    let step = vector_scale(&dir, spacing);

    let approx_count =
        usize::try_from(f32_to_i32_trunc(len / spacing).saturating_add(1)).unwrap_or(0);
    let mut effects = Vec::with_capacity(approx_count);

    while dist < len {
        let extra_ms = f32_to_i32_trunc(q_random(rng_seed) * i32_to_f32(BUBBLE_EXTRA_DURATION_MS));
        let velocity = [
            q_crandom(rng_seed) * 5.0,
            q_crandom(rng_seed) * 5.0,
            q_crandom(rng_seed) * 5.0 + 6.0,
        ];
        effects.push(SpawnedEffect {
            kind: SpawnedEffectKind::Bubble,
            origin: pos,
            velocity,
            radius: BUBBLE_RADIUS,
            color: [1.0, 1.0, 1.0, 1.0],
            start_time_ms: now_ms,
            duration_ms: BUBBLE_BASE_DURATION_MS.saturating_add(extra_ms),
            model_hint: None,
            shader_hint: Some("waterBubble"),
            score_value: None,
        });
        pos = vector_add(&pos, &step);
        dist += spacing;
    }

    effects
}

/// Builds a drifting, expanding, fading smoke puff blueprint (`CG_SmokePuff`).
pub fn smoke_puff(
    origin: [f32; 3],
    vel: [f32; 3],
    radius: f32,
    color: [f32; 4],
    duration_ms: i32,
    now_ms: i32,
) -> SpawnedEffect {
    SpawnedEffect {
        kind: SpawnedEffectKind::SmokePuff,
        origin,
        velocity: vel,
        radius,
        color,
        start_time_ms: now_ms,
        duration_ms: duration_ms.max(1),
        model_hint: None,
        shader_hint: Some("smokePuff"),
        score_value: None,
    }
}

/// Builds a base Quake III Arena player teleportation shell effect (`CG_SpawnEffect`).
///
/// Shifts `origin[2]` downward by [`TELEPORT_Z_OFFSET`] (`-24.0`) to align the
/// cylindrical `models/misc/telep.md3` mesh with the player's feet.
pub fn spawn_teleport_effect(origin: [f32; 3], now_ms: i32) -> SpawnedEffect {
    SpawnedEffect {
        kind: SpawnedEffectKind::TeleportEffect,
        origin: [origin[0], origin[1], origin[2] + TELEPORT_Z_OFFSET],
        velocity: [0.0; 3],
        radius: 0.0,
        color: [1.0, 1.0, 1.0, 1.0],
        start_time_ms: now_ms,
        duration_ms: TELEPORT_EFFECT_DURATION_MS,
        model_hint: Some("models/misc/telep.md3"),
        shader_hint: Some("teleportEffect"),
        score_value: None,
    }
}

/// Builds a floating score plum blueprint displaying `score` for 4 seconds (`CG_ScorePlum`).
pub fn score_plum(origin: [f32; 3], score: i32, now_ms: i32) -> SpawnedEffect {
    SpawnedEffect {
        kind: SpawnedEffectKind::ScorePlum,
        origin,
        velocity: [0.0; 3],
        radius: SCORE_PLUM_RADIUS,
        color: [1.0, 1.0, 1.0, 1.0],
        start_time_ms: now_ms,
        duration_ms: SCORE_PLUM_DURATION_MS,
        model_hint: None,
        shader_hint: None,
        score_value: Some(score),
    }
}

/// Spawns all 10 distinct Quake III Arena player gibs (`skull`, `abdomen`, `arm`,
/// `brain`, `chest`, `fist`, `foot`, `forearm`, `intestine`, `leg`) with authentic
/// [`GIB_VELOCITY`] (`250.0`) spread and upward [`GIB_JUMP`] (`250.0`) impulse (`CG_GibPlayer`).
pub fn gib_player(origin: [f32; 3], now_ms: i32, rng_seed: &mut i32) -> Vec<SpawnedEffect> {
    GIB_MODEL_PATHS
        .iter()
        .map(|&model_path| {
            let velocity = [
                q_crandom(rng_seed) * GIB_VELOCITY,
                q_crandom(rng_seed) * GIB_VELOCITY,
                GIB_JUMP + q_crandom(rng_seed) * GIB_VELOCITY,
            ];
            let extra_ms = f32_to_i32_trunc(q_random(rng_seed) * i32_to_f32(GIB_EXTRA_DURATION_MS));
            SpawnedEffect {
                kind: SpawnedEffectKind::Gib,
                origin,
                velocity,
                radius: 0.0,
                color: [1.0, 1.0, 1.0, 1.0],
                start_time_ms: now_ms,
                duration_ms: GIB_BASE_DURATION_MS.saturating_add(extra_ms),
                model_hint: Some(model_path),
                shader_hint: None,
                score_value: None,
            }
        })
        .collect()
}

/// Builds a character impact blood spurt sprite (`CG_Bleed`).
pub fn bleed(origin: [f32; 3], now_ms: i32) -> SpawnedEffect {
    SpawnedEffect {
        kind: SpawnedEffectKind::BloodSpurt,
        origin,
        velocity: [0.0; 3],
        radius: BLEED_RADIUS,
        color: [1.0, 1.0, 1.0, 1.0],
        start_time_ms: now_ms,
        duration_ms: BLEED_DURATION_MS,
        model_hint: None,
        shader_hint: Some("bloodExplosion"),
        score_value: None,
    }
}

/// Builds an explosion blueprint with a small random start-time jitter (`CG_MakeExplosion`).
pub fn make_explosion(
    origin: [f32; 3],
    dir: [f32; 3],
    duration_ms: i32,
    presentation: ExplosionPresentation,
    now_ms: i32,
    rng_seed: &mut i32,
) -> SpawnedEffect {
    let time_skew = q_rand(rng_seed) & 63;
    let (resolved_origin, model_hint) = match presentation {
        ExplosionPresentation::Sprite => (vector_ma(&origin, 16.0, &dir), None),
        ExplosionPresentation::Model => (origin, Some("models/weaphits/boom01.md3")),
    };

    SpawnedEffect {
        kind: SpawnedEffectKind::Explosion,
        origin: resolved_origin,
        velocity: [0.0; 3],
        radius: 0.0,
        color: [1.0, 1.0, 1.0, 1.0],
        start_time_ms: now_ms.saturating_sub(time_skew),
        duration_ms: duration_ms.max(1),
        model_hint,
        shader_hint: Some("rocketExplosion"),
        score_value: None,
    }
}

/// Spawns 5 expanding debris fragments matching `CG_BigExplode`.
pub fn big_explode(origin: [f32; 3], now_ms: i32, rng_seed: &mut i32) -> Vec<SpawnedEffect> {
    const HORIZONTAL_SCALES: [f32; 5] = [1.0, 1.0, 1.5, 2.0, 2.5];

    HORIZONTAL_SCALES
        .iter()
        .map(|&scale| {
            let velocity = [
                q_crandom(rng_seed) * EXP_VELOCITY * scale,
                q_crandom(rng_seed) * EXP_VELOCITY * scale,
                EXP_JUMP + q_crandom(rng_seed) * EXP_VELOCITY,
            ];
            let extra_ms =
                f32_to_i32_trunc(q_random(rng_seed) * i32_to_f32(BIG_EXPLODE_EXTRA_DURATION_MS));
            SpawnedEffect {
                kind: SpawnedEffectKind::BigExplode,
                origin,
                velocity,
                radius: 0.0,
                color: [1.0, 1.0, 1.0, 1.0],
                start_time_ms: now_ms,
                duration_ms: BIG_EXPLODE_BASE_DURATION_MS.saturating_add(extra_ms),
                model_hint: Some("models/weapons2/shells/s_shell.md3"),
                shader_hint: None,
                score_value: None,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 2. PlayerState Feedback & Announcer Rewards (`code/cgame/cg_playerstate.c`)
// ---------------------------------------------------------------------------

/// Local sound and announcer voice cue emitted during playerstate transitions (`cg_playerstate.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FeedbackSound {
    /// Ammo reserves dropped below 5 seconds of fire (`cg.lowAmmoWarning == 1`).
    LowAmmo,
    /// All ammo-consuming weapons are completely empty (`cg.lowAmmoWarning == 2`).
    NoAmmo,
    /// Enemy hit confirmation beep (`PERS_HITS` increased).
    HitBeep,
    /// Teammate hit warning beep (`PERS_HITS` decreased).
    HitTeam,
    /// Two consecutive railgun hits award ("Impressive").
    Impressive,
    /// Two rapid frags award ("Excellent").
    Excellent,
    /// Gauntlet kill award ("Humiliation").
    Humiliation,
    /// Powerup/item denial award ("Denied").
    Denied,
    /// First frag of the match announcement ("First Blood").
    FirstBlood,
    /// Local player took sole 1st place ("You have taken the lead").
    TakenLead,
    /// Local player tied for 1st place ("You are tied for the lead").
    TiedLead,
    /// Local player dropped out of 1st place ("You have lost the lead").
    LostLead,
    /// Warmup end preparation voice ("Prepare to fight").
    PrepareToFight,
    /// Match countdown "3".
    Count3,
    /// Match countdown "2".
    Count2,
    /// Match countdown "1".
    Count1,
    /// Match start voice ("Fight!").
    Fight,
    /// Severe pain vocalization (`health < 25`).
    Pain25,
    /// Heavy pain vocalization (`25 <= health < 50`).
    Pain50,
    /// Moderate pain vocalization (`50 <= health < 75`).
    Pain75,
    /// Light pain vocalization (`health >= 75`).
    Pain100,
    /// Player respawn audio cue (`PERS_SPAWN_COUNT` changed).
    Respawn,
    /// Flag capture award ("Capture").
    Capture,
    /// Base/carrier defense award ("Defense").
    Defend,
    /// Flag capture assist award ("Assist").
    Assist,
    /// Exceptional mid-air/CTF play award (`PLAYEREVENT_HOLYSHIT`).
    HolyShit,
    /// Player picked up an enemy/neutral flag ("You have the flag").
    YouHaveFlag,
    /// Five minutes remaining in match.
    FiveMinuteWarning,
    /// One minute remaining in match.
    OneMinuteWarning,
    /// Match entered sudden death overtime.
    SuddenDeath,
}

impl FeedbackSound {
    /// Returns the classic Quake III Arena sound asset path associated with this cue.
    pub const fn sound_path(self) -> &'static str {
        match self {
            Self::LowAmmo | Self::NoAmmo => "sound/weapons/noammo.wav",
            Self::HitBeep => "sound/feedback/hit.wav",
            Self::HitTeam => "sound/feedback/hit_teammate.wav",
            Self::Impressive => "sound/feedback/impressive.wav",
            Self::Excellent => "sound/feedback/excellent.wav",
            Self::Humiliation => "sound/feedback/humiliation.wav",
            Self::Denied => "sound/feedback/denied.wav",
            Self::FirstBlood => "sound/feedback/first_blood.wav",
            Self::TakenLead => "sound/feedback/takenlead.wav",
            Self::TiedLead => "sound/feedback/tiedlead.wav",
            Self::LostLead => "sound/feedback/lostlead.wav",
            Self::PrepareToFight => "sound/feedback/prepare.wav",
            Self::Count3 => "sound/feedback/three.wav",
            Self::Count2 => "sound/feedback/two.wav",
            Self::Count1 => "sound/feedback/one.wav",
            Self::Fight => "sound/feedback/fight.wav",
            Self::Pain25 => "*pain25_1.wav",
            Self::Pain50 => "*pain50_1.wav",
            Self::Pain75 => "*pain75_1.wav",
            Self::Pain100 => "*pain100_1.wav",
            Self::Respawn => "sound/items/respawn1.wav",
            Self::Capture => "sound/teamplay/flagcapture_yourteam.wav",
            Self::Defend => "sound/feedback/defense.wav",
            Self::Assist => "sound/feedback/assist.wav",
            Self::HolyShit => "sound/feedback/voc_holyshit.wav",
            Self::YouHaveFlag => "sound/teamplay/voc_you_flag.wav",
            Self::FiveMinuteWarning => "sound/feedback/5_minute.wav",
            Self::OneMinuteWarning => "sound/feedback/1_minute.wav",
            Self::SuddenDeath => "sound/feedback/sudden_death.wav",
        }
    }
}

/// Low-ammo warning hysteresis state (`cg.lowAmmoWarning` in `cg_playerstate.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum AmmoWarningLevel {
    /// At least 5 weighted seconds of ammo remain (`0`).
    #[default]
    Sufficient = 0,
    /// Between 1 and 4999 weighted milliseconds of ammo remain (`1`).
    Low = 1,
    /// Zero ammo across all owned ammo-consuming weapons (`2`).
    Empty = 2,
}

/// Match phase controlling which announcer voices are permitted (`cg.warmup` / `cg.intermissionStarted`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MatchPhase {
    /// Active match: rewards and lead changes are enabled.
    #[default]
    Active,
    /// Warmup countdown: lead changes are suppressed.
    Warmup,
    /// Post-match intermission: rewards and lead changes are suppressed.
    Intermission,
}

/// Directional view and HUD damage-blend kick produced by [`damage_feedback`] (`CG_DamageFeedback`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DamageKick {
    /// Horizontal HUD damage indicator offset clamped to `-1.0..=1.0` (negative = left, positive = right).
    pub damage_x: f32,
    /// Vertical HUD damage indicator offset clamped to `-1.0..=1.0` (positive = above, negative = below).
    pub damage_y: f32,
    /// Clamped kick magnitude in `5.0..=10.0` (`cg.damageValue`).
    pub damage_value: f32,
    /// Timestamp in milliseconds when the damage event was processed (`cg.damageTime`).
    pub damage_time_ms: i32,
    /// View pitch deflection (`-kick * front`; negative kicks nose up on front hit, positive kicks down on rear hit).
    pub v_dmg_pitch: f32,
    /// View roll deflection (`kick * left`; positive on left hit, negative on right hit).
    pub v_dmg_roll: f32,
}

/// Snapshot of cumulative award counters tracked in `PlayerState::persistant`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct RewardCounts {
    /// Cumulative `PERS_IMPRESSIVE_COUNT`.
    pub impressive: i32,
    /// Cumulative `PERS_EXCELLENT_COUNT`.
    pub excellent: i32,
    /// Cumulative `PERS_GAUNTLET_FRAG_COUNT`.
    pub gauntlet: i32,
    /// Cumulative `PERS_DEFEND_COUNT`.
    pub defend: i32,
    /// Cumulative `PERS_ASSIST_COUNT`.
    pub assist: i32,
    /// Cumulative `PERS_CAPTURES`.
    pub captures: i32,
}

impl RewardCounts {
    /// Captures all six persistent reward counters from `ps`.
    pub const fn from_player_state(ps: &PlayerState) -> Self {
        Self {
            impressive: ps.persistant[PERS_IMPRESSIVE_COUNT],
            excellent: ps.persistant[PERS_EXCELLENT_COUNT],
            gauntlet: ps.persistant[PERS_GAUNTLET_FRAG_COUNT],
            defend: ps.persistant[PERS_DEFEND_COUNT],
            assist: ps.persistant[PERS_ASSIST_COUNT],
            captures: ps.persistant[PERS_CAPTURES],
        }
    }
}

/// Source channel of a dispatched [`PlayerStateEvent`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PlayerEventSource {
    /// One of the predictable events in `ps.events[0..2]` tagged with its sequence number.
    Predictable {
        /// Monotonic sequence index within `ps.event_sequence`.
        sequence: i32,
    },
    /// Server-injected non-predictable event (`ps.external_event`).
    External,
}

/// A single de-duplicated playerstate event ready for `CG_EntityEvent` dispatch.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PlayerStateEvent {
    /// Base `entity_event_t` code with [`EV_EVENT_BITS`] masked off.
    pub event: i32,
    /// Raw event value including toggle bits (`EV_EVENT_BITS`).
    pub raw_event: i32,
    /// Auxiliary event parameter (`event_parms` or `external_event_parm`).
    pub parm: i32,
    /// Whether this event originated from the predictable ring buffer or `external_event`.
    pub source: PlayerEventSource,
}

/// Aggregated feedback, audio cues, view kicks, and events from [`PlayerFeedbackState::transition_player_state`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerTransitionEvents {
    /// All local feedback and announcer sounds triggered during this transition.
    pub sounds: Vec<FeedbackSound>,
    /// Directional damage kick if a new damage event occurred.
    pub damage_kick: Option<DamageKick>,
    /// De-duplicated predictable and external playerstate events to dispatch.
    pub events: Vec<PlayerStateEvent>,
    /// Newly entered low/empty ammo warning sound, if ammo warning state changed.
    pub ammo_warning: Option<FeedbackSound>,
    /// Signed crouch viewheight delta (`new_ps.viewheight - old_ps.viewheight`), if changed.
    pub duck_change: Option<i32>,
    /// Newly selected weapon on respawn, if `PERS_SPAWN_COUNT` changed.
    pub selected_weapon: Option<i32>,
    /// True when `PERS_SPAWN_COUNT` changed on this transition.
    pub respawned: bool,
    /// True when the player teleported or switched follow target (`cg.thisFrameTeleport`).
    pub teleported: bool,
}

/// Persistent client-side state tracking playerstate transitions, event de-duplication,
/// ammo warnings, pain cooldowns, timelimit warnings, and the announcer reward queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlayerFeedbackState {
    /// Highest `PlayerState::event_sequence` already processed.
    pub last_event_sequence: i32,
    /// Most recent `PlayerState::damage_event` counter observed.
    pub last_damage_event: i32,
    /// Current low/no ammo warning state (`cg.lowAmmoWarning`).
    pub last_ammo_warning: AmmoWarningLevel,
    /// Timestamp in milliseconds when the player was last damaged (`cg.attackerTime`).
    pub last_attacker_time: i32,
    /// Most recently observed persistent reward counters.
    pub last_reward_counts: RewardCounts,
    /// Most recently observed `PERS_RANK`.
    pub last_rank: i32,
    /// Most recently observed `PERS_SCORE`.
    pub last_score: i32,
    /// Bitmask of emitted timelimit warnings (`1` = 5 min, `2` = 1 min, `4` = sudden death).
    pub last_timelimit_warning: i32,
    /// FIFO queue of pending announcer reward cues (capped at [`MAX_REWARD_QUEUE`]).
    pub reward_queue: VecDeque<FeedbackSound>,
    last_external_event: i32,
    last_pain_time_ms: Option<i32>,
    predictable_events: [i32; MAX_PREDICTED_EVENTS],
    gametype: i32,
    match_phase: MatchPhase,
}

impl Default for PlayerFeedbackState {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerFeedbackState {
    /// Creates a freshly initialized [`PlayerFeedbackState`] configured for active FFA play.
    pub fn new() -> Self {
        Self {
            last_event_sequence: 0,
            last_damage_event: 0,
            last_ammo_warning: AmmoWarningLevel::Sufficient,
            last_attacker_time: 0,
            last_reward_counts: RewardCounts::default(),
            last_rank: 0,
            last_score: 0,
            last_timelimit_warning: 0,
            reward_queue: VecDeque::with_capacity(MAX_REWARD_QUEUE),
            last_external_event: 0,
            last_pain_time_ms: None,
            predictable_events: [0; MAX_PREDICTED_EVENTS],
            gametype: GT_FFA,
            match_phase: MatchPhase::Active,
        }
    }

    /// Configures the active match gametype (`GT_FFA`, `GT_TEAM`, `GT_CTF`, etc.).
    #[must_use]
    pub const fn with_gametype(mut self, gametype: i32) -> Self {
        self.gametype = gametype;
        self
    }

    /// Configures the current [`MatchPhase`] (active, warmup, or intermission).
    #[must_use]
    pub const fn with_match_phase(mut self, phase: MatchPhase) -> Self {
        self.match_phase = phase;
        self
    }

    /// Updates the active match gametype.
    pub const fn set_gametype(&mut self, gametype: i32) {
        self.gametype = gametype;
    }

    /// Updates the active [`MatchPhase`].
    pub const fn set_match_phase(&mut self, phase: MatchPhase) {
        self.match_phase = phase;
    }

    /// Pops the next queued announcer reward cue, if any.
    pub fn pop_reward(&mut self) -> Option<FeedbackSound> {
        self.reward_queue.pop_front()
    }

    /// Appends a reward sound to [`Self::reward_queue`] while respecting [`MAX_REWARD_QUEUE`].
    pub fn push_reward(&mut self, sound: FeedbackSound) {
        if self.reward_queue.len() < MAX_REWARD_QUEUE {
            self.reward_queue.push_back(sound);
        }
    }

    /// Evaluates match timelimit announcements (`CG_CheckLocalSounds` lines 450-466).
    ///
    /// Returns [`FeedbackSound::FiveMinuteWarning`], [`FeedbackSound::OneMinuteWarning`],
    /// or [`FeedbackSound::SuddenDeath`] on the first transition across each threshold,
    /// updating [`Self::last_timelimit_warning`].
    pub fn check_timelimit_warning(
        &mut self,
        elapsed_ms: i32,
        timelimit_minutes: i32,
    ) -> Option<FeedbackSound> {
        if timelimit_minutes <= 0 {
            return None;
        }
        let overtime_ms = timelimit_minutes
            .saturating_mul(60)
            .saturating_add(2)
            .saturating_mul(1_000);
        let one_min_ms = timelimit_minutes
            .saturating_sub(1)
            .saturating_mul(60)
            .saturating_mul(1_000);
        let five_min_ms = timelimit_minutes
            .saturating_sub(5)
            .saturating_mul(60)
            .saturating_mul(1_000);

        if (self.last_timelimit_warning & 4) == 0 && elapsed_ms > overtime_ms {
            self.last_timelimit_warning |= 1 | 2 | 4;
            Some(FeedbackSound::SuddenDeath)
        } else if (self.last_timelimit_warning & 2) == 0 && elapsed_ms > one_min_ms {
            self.last_timelimit_warning |= 1 | 2;
            Some(FeedbackSound::OneMinuteWarning)
        } else if timelimit_minutes > 5
            && (self.last_timelimit_warning & 1) == 0
            && elapsed_ms > five_min_ms
        {
            self.last_timelimit_warning |= 1;
            Some(FeedbackSound::FiveMinuteWarning)
        } else {
            None
        }
    }

    /// Maps remaining warmup countdown seconds (`3`, `2`, `1`, `0`) to the announcer sound.
    pub const fn warmup_countdown_sound(remaining_seconds: i32) -> Option<FeedbackSound> {
        match remaining_seconds {
            3 => Some(FeedbackSound::Count3),
            2 => Some(FeedbackSound::Count2),
            1 => Some(FeedbackSound::Count1),
            0 => Some(FeedbackSound::Fight),
            _ => None,
        }
    }

    /// Transitions from `old_ps` to `new_ps` at `now_ms`, porting
    /// `CG_TransitionPlayerState`, `CG_CheckLocalSounds`, `CG_CheckAmmo`, and
    /// `CG_CheckPlayerstateEvents`.
    pub fn transition_player_state(
        &mut self,
        old_ps: &PlayerState,
        new_ps: &PlayerState,
        now_ms: i32,
    ) -> PlayerTransitionEvents {
        let mut out = PlayerTransitionEvents::default();

        // Check for changing follow target (`ps->clientNum != ops->clientNum`).
        let effective_old = if new_ps.client_num == old_ps.client_num {
            *old_ps
        } else {
            out.teleported = true;
            self.last_event_sequence = new_ps.event_sequence;
            self.last_damage_event = new_ps.damage_event;
            self.last_external_event = new_ps.external_event;
            self.predictable_events = [0; MAX_PREDICTED_EVENTS];
            *new_ps
        };

        // Damage feedback (`ps->damageEvent != ops->damageEvent && ps->damageCount`).
        if new_ps.damage_event != effective_old.damage_event && new_ps.damage_count > 0 {
            self.last_damage_event = new_ps.damage_event;
            self.last_attacker_time = now_ms;
            out.damage_kick = Some(damage_feedback_with_health(
                new_ps.damage_yaw,
                new_ps.damage_pitch,
                new_ps.damage_count,
                new_ps.stats[STAT_HEALTH],
                new_ps.viewangles,
                now_ms,
            ));
        }

        // Respawn detection (`PERS_SPAWN_COUNT` changed).
        if new_ps.persistant[PERS_SPAWN_COUNT] != effective_old.persistant[PERS_SPAWN_COUNT] {
            out.respawned = true;
            out.teleported = true;
            out.selected_weapon = Some(new_ps.weapon);
            out.sounds.push(FeedbackSound::Respawn);
        }

        // Local sounds, pain, awards, and lead announcements.
        if new_ps.pm_type != PM_INTERMISSION
            && new_ps.pm_type != PM_SPINTERMISSION
            && new_ps.persistant[PERS_TEAM] != TEAM_SPECTATOR
        {
            self.check_local_sounds(&effective_old, new_ps, now_ms, &mut out);
        }

        // Low/no ammo transition check (`CG_CheckAmmo`).
        self.update_ammo_warning(new_ps, &mut out);

        // Predictable and external playerstate events (`CG_CheckPlayerstateEvents`).
        self.check_playerstate_events(&effective_old, new_ps, &mut out);

        // Smooth ducking viewheight transition.
        if new_ps.viewheight != effective_old.viewheight {
            out.duck_change = Some(new_ps.viewheight.saturating_sub(effective_old.viewheight));
        }

        self.last_reward_counts = RewardCounts::from_player_state(new_ps);
        self.last_rank = new_ps.persistant[PERS_RANK];
        self.last_score = new_ps.persistant[PERS_SCORE];

        out
    }

    fn check_local_sounds(
        &mut self,
        ops: &PlayerState,
        ps: &PlayerState,
        now_ms: i32,
        out: &mut PlayerTransitionEvents,
    ) {
        // Don't play local sounds if the player just changed teams.
        if ps.persistant[PERS_TEAM] != ops.persistant[PERS_TEAM] {
            return;
        }

        // Hit confirmation beeps (`PERS_HITS`).
        if ps.persistant[PERS_HITS] > ops.persistant[PERS_HITS] {
            out.sounds.push(FeedbackSound::HitBeep);
        } else if ps.persistant[PERS_HITS] < ops.persistant[PERS_HITS] {
            out.sounds.push(FeedbackSound::HitTeam);
        }

        // Pain vocalization when health dropped by more than 1 point while still alive.
        let new_health = ps.stats[STAT_HEALTH];
        let old_health = ops.stats[STAT_HEALTH];
        if new_health < old_health.saturating_sub(1) && new_health > 0 {
            let cooldown_elapsed = self
                .last_pain_time_ms
                .is_none_or(|prev| now_ms.saturating_sub(prev) >= PAIN_COOLDOWN_MS);
            if cooldown_elapsed {
                self.last_pain_time_ms = Some(now_ms);
                out.sounds.push(pain_sound_for_health(new_health));
            }
        }

        // Suppress announcer voices once intermission has started.
        if self.match_phase == MatchPhase::Intermission {
            return;
        }

        // Reward medal sounds.
        let mut reward_triggered = false;
        let reward_checks = [
            (PERS_CAPTURES, FeedbackSound::Capture),
            (PERS_IMPRESSIVE_COUNT, FeedbackSound::Impressive),
            (PERS_EXCELLENT_COUNT, FeedbackSound::Excellent),
            (PERS_GAUNTLET_FRAG_COUNT, FeedbackSound::Humiliation),
            (PERS_DEFEND_COUNT, FeedbackSound::Defend),
            (PERS_ASSIST_COUNT, FeedbackSound::Assist),
        ];
        for (pers_idx, sound) in reward_checks {
            if ps.persistant[pers_idx] != ops.persistant[pers_idx] {
                self.push_reward(sound);
                out.sounds.push(sound);
                reward_triggered = true;
            }
        }

        // Toggled `PERS_PLAYEREVENTS` bits (`Denied`, `Humiliation`, `HolyShit`).
        let new_pe = ps.persistant[PERS_PLAYEREVENTS];
        let old_pe = ops.persistant[PERS_PLAYEREVENTS];
        if new_pe != old_pe {
            if (new_pe & PLAYEREVENT_DENIEDREWARD) != (old_pe & PLAYEREVENT_DENIEDREWARD) {
                self.push_reward(FeedbackSound::Denied);
                out.sounds.push(FeedbackSound::Denied);
            } else if (new_pe & PLAYEREVENT_GAUNTLETREWARD) != (old_pe & PLAYEREVENT_GAUNTLETREWARD)
            {
                self.push_reward(FeedbackSound::Humiliation);
                out.sounds.push(FeedbackSound::Humiliation);
            } else if (new_pe & PLAYEREVENT_HOLYSHIT) != (old_pe & PLAYEREVENT_HOLYSHIT) {
                self.push_reward(FeedbackSound::HolyShit);
                out.sounds.push(FeedbackSound::HolyShit);
            }
            reward_triggered = true;
        }

        // Flag pickup announcement in CTF/team flag modes (`gametype > GT_TEAM`).
        if self.gametype > GT_TEAM {
            let picked_up_flag = [PW_REDFLAG, PW_BLUEFLAG, PW_NEUTRALFLAG]
                .iter()
                .any(|&slot| ps.powerups[slot] != ops.powerups[slot] && ps.powerups[slot] != 0);
            if picked_up_flag {
                out.sounds.push(FeedbackSound::YouHaveFlag);
            }
        }

        // Lead changes (suppressed when a reward fired this frame or during warmup).
        if !reward_triggered && self.match_phase != MatchPhase::Warmup {
            let new_rank = ps.persistant[PERS_RANK];
            let old_rank = ops.persistant[PERS_RANK];
            if new_rank != old_rank && self.gametype < GT_TEAM {
                if new_rank == 0 {
                    out.sounds.push(FeedbackSound::TakenLead);
                } else if new_rank == RANK_TIED_FLAG {
                    out.sounds.push(FeedbackSound::TiedLead);
                } else if (old_rank & !RANK_TIED_FLAG) == 0 {
                    out.sounds.push(FeedbackSound::LostLead);
                }
            }
        }
    }

    fn update_ammo_warning(&mut self, ps: &PlayerState, out: &mut PlayerTransitionEvents) {
        let current = check_ammo(ps);
        let new_level = match current {
            None => AmmoWarningLevel::Sufficient,
            Some(FeedbackSound::LowAmmo) => AmmoWarningLevel::Low,
            Some(_) => AmmoWarningLevel::Empty,
        };
        let previous = self.last_ammo_warning;
        self.last_ammo_warning = new_level;

        if new_level != previous
            && let Some(sound) = current
        {
            out.ammo_warning = Some(sound);
            out.sounds.push(sound);
        }
    }

    fn check_playerstate_events(
        &mut self,
        ops: &PlayerState,
        ps: &PlayerState,
        out: &mut PlayerTransitionEvents,
    ) {
        // Non-predictable external event.
        if ps.external_event != 0
            && ps.external_event != ops.external_event
            && ps.external_event != self.last_external_event
        {
            self.last_external_event = ps.external_event;
            let base_event = ps.external_event & !EV_EVENT_BITS;
            if base_event != 0 {
                out.events.push(PlayerStateEvent {
                    event: base_event,
                    raw_event: ps.external_event,
                    parm: ps.external_event_parm,
                    source: PlayerEventSource::External,
                });
            }
        }

        // Predictable event ring buffer (`ps.events[0..2]`).
        let max_ps_events_i32 = i32::try_from(MAX_PS_EVENTS).unwrap_or(2);
        let prev_seq = ops.event_sequence.max(self.last_event_sequence);
        let window_start = ps.event_sequence.saturating_sub(max_ps_events_i32);

        for seq in window_start..ps.event_sequence {
            if seq < 0 {
                continue;
            }
            let ps_slot = usize::try_from(seq & (max_ps_events_i32 - 1)).unwrap_or(0);
            let pred_mask = i32::try_from(MAX_PREDICTED_EVENTS - 1).unwrap_or(15);
            let pred_slot = usize::try_from(seq & pred_mask).unwrap_or(0);
            let raw_event = ps.events[ps_slot];

            let is_new_seq = seq >= prev_seq;
            let is_changed_predicted = seq > prev_seq.saturating_sub(max_ps_events_i32)
                && raw_event != self.predictable_events[pred_slot]
                && raw_event != ops.events[ps_slot];

            if is_new_seq || is_changed_predicted {
                self.predictable_events[pred_slot] = raw_event;
                let base_event = raw_event & !EV_EVENT_BITS;
                if base_event != 0 {
                    out.events.push(PlayerStateEvent {
                        event: base_event,
                        raw_event,
                        parm: ps.event_parms[ps_slot],
                        source: PlayerEventSource::Predictable { sequence: seq },
                    });
                }
            }
        }

        if ps.event_sequence > self.last_event_sequence {
            self.last_event_sequence = ps.event_sequence;
        }
    }
}

/// Computes the pain vocalization tier for a living player's post-damage health (`CG_PainEvent`).
pub const fn pain_sound_for_health(health: i32) -> FeedbackSound {
    if health < 25 {
        FeedbackSound::Pain25
    } else if health < 50 {
        FeedbackSound::Pain50
    } else if health < 75 {
        FeedbackSound::Pain75
    } else {
        FeedbackSound::Pain100
    }
}

/// Evaluates weighted remaining ammo across owned weapons (`CG_CheckAmmo`).
///
/// Heavy single-shot weapons (Shotgun, Grenade Launcher, Rocket Launcher, Railgun)
/// count for [`HEAVY_WEAPON_AMMO_WEIGHT`] (1000 ms) per round; all other ammo-using
/// weapons count for [`LIGHT_WEAPON_AMMO_WEIGHT`] (200 ms) per round.
///
/// - Returns `None` when total weighted ammo is at least [`LOW_AMMO_THRESHOLD`] (5000 ms).
/// - Returns `Some(FeedbackSound::NoAmmo)` when total is `0`.
/// - Returns `Some(FeedbackSound::LowAmmo)` when `0 < total < 5000`.
pub fn check_ammo(ps: &PlayerState) -> Option<FeedbackSound> {
    let weapons = ps.stats[STAT_WEAPONS];
    let mut total = 0_i32;

    for (weapon_idx, &ammo) in ps
        .ammo
        .iter()
        .enumerate()
        .take(WP_NUM_WEAPONS)
        .skip(WP_MACHINEGUN)
    {
        let bit = 1_i32
            .checked_shl(u32::try_from(weapon_idx).unwrap_or(0))
            .unwrap_or(0);
        if (weapons & bit) == 0 {
            continue;
        }
        if ammo < 0 {
            continue;
        }
        let weight = match weapon_idx {
            WP_ROCKET_LAUNCHER | WP_GRENADE_LAUNCHER | WP_RAILGUN | WP_SHOTGUN => {
                HEAVY_WEAPON_AMMO_WEIGHT
            }
            _ => LIGHT_WEAPON_AMMO_WEIGHT,
        };
        total = total.saturating_add(ammo.saturating_mul(weight));
        if total >= LOW_AMMO_THRESHOLD {
            return None;
        }
    }

    if total == 0 {
        Some(FeedbackSound::NoAmmo)
    } else {
        Some(FeedbackSound::LowAmmo)
    }
}

/// Projects incoming directional damage onto the player's view basis (`CG_DamageFeedback`).
///
/// Uses unit health scaling (`scale = 1.0`, equivalent to `health <= 40` in C).
/// Call [`damage_feedback_with_health`] when the player's current health is known.
pub fn damage_feedback(
    yaw_byte: i32,
    pitch_byte: i32,
    damage: i32,
    viewangles: [f32; 3],
    now_ms: i32,
) -> DamageKick {
    damage_feedback_with_health(yaw_byte, pitch_byte, damage, 40, viewangles, now_ms)
}

/// Projects incoming directional damage onto the player's view basis using `health`-based
/// kick scaling (`CG_DamageFeedback` in `code/cgame/cg_playerstate.c`).
///
/// When `yaw_byte == 255 && pitch_byte == 255`, damage is treated as centered world damage
/// (falling, lava, slime) with zero horizontal/vertical screen offset and `-kick` pitch kick.
pub fn damage_feedback_with_health(
    yaw_byte: i32,
    pitch_byte: i32,
    damage: i32,
    health: i32,
    viewangles: [f32; 3],
    now_ms: i32,
) -> DamageKick {
    let scale = if health < 40 {
        1.0_f32
    } else {
        40.0_f32 / i32_to_f32(health)
    };
    let kick = (i32_to_f32(damage) * scale).clamp(5.0, 10.0);

    if yaw_byte == 255 && pitch_byte == 255 {
        return DamageKick {
            damage_x: 0.0,
            damage_y: 0.0,
            damage_value: kick,
            damage_time_ms: now_ms,
            v_dmg_pitch: -kick,
            v_dmg_roll: 0.0,
        };
    }

    let pitch = i32_to_f32(pitch_byte) / 255.0_f32 * 360.0_f32;
    let yaw = i32_to_f32(yaw_byte) / 255.0_f32 * 360.0_f32;
    let (raw_dir, _, _) = angle_vectors(&[pitch, yaw, 0.0]);
    let dir = [-raw_dir[0], -raw_dir[1], -raw_dir[2]];

    let viewaxis = angles_to_axis(&viewangles);
    let front = dot_product(&dir, &viewaxis[0]);
    let left = dot_product(&dir, &viewaxis[1]);
    let up = dot_product(&dir, &viewaxis[2]);

    let horiz_dist = vector_length(&[front, left, 0.0]).max(0.1_f32);
    let v_dmg_roll = kick * left;
    let v_dmg_pitch = -kick * front;

    let front_denom = front.max(0.1_f32);
    let damage_x = (-left / front_denom).clamp(-1.0, 1.0);
    let damage_y = (up / horiz_dist).clamp(-1.0, 1.0);

    DamageKick {
        damage_x,
        damage_y,
        damage_value: kick,
        damage_time_ms: now_ms,
        v_dmg_pitch,
        v_dmg_roll,
    }
}

// ---------------------------------------------------------------------------
// 3. Level Loading Information Screen (`code/cgame/cg_info.c`)
// ---------------------------------------------------------------------------

/// Parsed server and map metadata rendered on the level loading screen (`code/cgame/cg_info.c`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LoadingScreenInfo {
    /// Short map identifier from `mapname` (e.g., `"q3dm17"`).
    pub map_name: String,
    /// Human-readable map title (`CS_MESSAGE` / `"message"`).
    pub long_name: String,
    /// Numeric gametype (`g_gametype`, e.g., `0` = FFA, `4` = CTF).
    pub gametype: i32,
    /// Match frag limit (`fraglimit`; `0` means no limit).
    pub frag_limit: i32,
    /// Match capture limit (`capturelimit`; `0` means no limit).
    pub capture_limit: i32,
    /// Match time limit in minutes (`timelimit`; `0` means no limit).
    pub time_limit: i32,
    /// Server message of the day (`CS_MOTD` / `"g_motd"`).
    pub motd: String,
    /// True when `sv_pure` is active on the server.
    pub pure_server: bool,
    /// Cleaned server hostname (`sv_hostname` with color escapes stripped).
    pub hostname: String,
    /// Shader path for the map levelshot (`"levelshots/<mapname>.tga"` or `"menu/art/unknownmap"`).
    pub levelshot_shader: String,
}

impl LoadingScreenInfo {
    /// Parses `CS_SERVERINFO` and `CS_SYSTEMINFO` infostrings into a [`LoadingScreenInfo`]
    /// using [`info_value_for_key`].
    pub fn from_serverinfo(serverinfo: &str, systeminfo: &str) -> Self {
        let map_name = info_string_value(serverinfo, "mapname");
        let long_name = info_string_value(serverinfo, "message");
        let gametype = parse_info_i32(serverinfo, "g_gametype");
        let frag_limit = parse_info_i32(serverinfo, "fraglimit");
        let capture_limit = parse_info_i32(serverinfo, "capturelimit");
        let time_limit = parse_info_i32(serverinfo, "timelimit");

        let motd_raw = info_string_value(serverinfo, "g_motd");
        let motd = if motd_raw.is_empty() {
            info_string_value(serverinfo, "motd")
        } else {
            motd_raw
        };

        let pure_raw = info_string_value(systeminfo, "sv_pure");
        let pure_server = pure_raw.starts_with('1');

        let hostname = clean_q3_string(&info_string_value(serverinfo, "sv_hostname"));
        let levelshot_shader = if map_name.is_empty() {
            "menu/art/unknownmap".to_owned()
        } else {
            format!("levelshots/{map_name}.tga")
        };

        Self {
            map_name,
            long_name,
            gametype,
            frag_limit,
            capture_limit,
            time_limit,
            motd,
            pure_server,
            hostname,
            levelshot_shader,
        }
    }

    /// Returns the classic Quake III Arena display label for [`Self::gametype`].
    pub const fn gametype_name(&self) -> &'static str {
        gametype_display_name(self.gametype)
    }
}

/// Maps a numeric `gametype_t` value to its classic Quake III Arena loading-screen title.
pub const fn gametype_display_name(gametype: i32) -> &'static str {
    match gametype {
        GT_FFA => "Free For All",
        GT_TOURNAMENT => "Tournament",
        GT_SINGLE_PLAYER => "Single Player",
        GT_TEAM => "Team Deathmatch",
        GT_CTF => "Capture The Flag",
        GT_1FCTF => "One Flag CTF",
        GT_OBELISK => "Overload",
        GT_HARVESTER => "Harvester",
        _ => "Unknown Gametype",
    }
}

fn info_string_value(info: &str, key: &str) -> String {
    info_value_for_key(info.as_bytes(), key.as_bytes())
        .ok()
        .map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_info_i32(info: &str, key: &str) -> i32 {
    let raw = info_string_value(info, key);
    raw.trim().parse::<i32>().unwrap_or(0)
}

fn clean_q3_string(raw: &str) -> String {
    let mut bytes = raw.as_bytes().to_vec();
    let cleaned_len = q_clean_str(&mut bytes);
    bytes.truncate(cleaned_len);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Renders the Quake III Arena level loading screen onto `renderer` (`CG_DrawInformation`).
///
/// Draws the full-screen `levelshot` (falling back to a solid black `white` backdrop if
/// `levelshot` is invalid), overlays the tiled `detail` texture (`s2 = 2.5, t2 = 2.0`),
/// draws a subtle translucent info backdrop with `white`, and centers all map/server/rule
/// strings using the 16x16 `bigchars` glyph atlas with drop shadows.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors CG_DrawInformation with explicit shader handles, viewport dimensions, and renderer"
)]
pub fn draw_loading_screen(
    info: &LoadingScreenInfo,
    levelshot: QHandle,
    detail: QHandle,
    bigchars: QHandle,
    white: QHandle,
    width: i32,
    height: i32,
    renderer: &mut impl RefExport,
) {
    if width <= 0 || height <= 0 {
        return;
    }

    let width_f = i32_to_f32(width);
    let height_f = i32_to_f32(height);
    let x_scale = width_f / LOADING_SCREEN_WIDTH;
    let y_scale = height_f / LOADING_SCREEN_HEIGHT;

    // Full-screen levelshot (or black fallback via `white`).
    renderer.set_color(None);
    if levelshot.is_valid() {
        renderer.draw_stretch_pic(0.0, 0.0, width_f, height_f, 0.0, 0.0, 1.0, 1.0, levelshot);
    } else if white.is_valid() {
        renderer.set_color(Some([0.0, 0.0, 0.0, 1.0]));
        renderer.draw_stretch_pic(0.0, 0.0, width_f, height_f, 0.0, 0.0, 0.0, 0.0, white);
        renderer.set_color(None);
    }

    // Tiled detail overlay (`trap_R_DrawStretchPic(0, 0, vidWidth, vidHeight, 0, 0, 2.5, 2, detail)`).
    if detail.is_valid() {
        renderer.draw_stretch_pic(0.0, 0.0, width_f, height_f, 0.0, 0.0, 2.5, 2.0, detail);
    }

    // Subtle translucent backdrop strip behind the centered info block.
    if white.is_valid() {
        renderer.set_color(Some([0.0, 0.0, 0.0, 0.35]));
        renderer.draw_stretch_pic(
            64.0 * x_scale,
            80.0 * y_scale,
            512.0 * x_scale,
            296.0 * y_scale,
            0.0,
            0.0,
            0.0,
            0.0,
            white,
        );
        renderer.set_color(None);
    }

    if !bigchars.is_valid() {
        return;
    }

    // Status header at virtual y = 128 - 32 = 96.
    let status_line = if info.map_name.is_empty() {
        "Awaiting snapshot...".to_owned()
    } else {
        format!("Loading... {}", info.map_name)
    };
    draw_centered_string(&status_line, 128 - 32, x_scale, y_scale, bigchars, renderer);

    // Server and map info block starting at virtual y = 180 - 32 = 148.
    let mut y = 180 - 32;
    let mut drew_server_block = false;

    if !info.hostname.is_empty() {
        draw_centered_string(&info.hostname, y, x_scale, y_scale, bigchars, renderer);
        y += PROP_HEIGHT;
        drew_server_block = true;
    }
    if info.pure_server {
        draw_centered_string("Pure Server", y, x_scale, y_scale, bigchars, renderer);
        y += PROP_HEIGHT;
        drew_server_block = true;
    }
    if !info.motd.is_empty() {
        draw_centered_string(&info.motd, y, x_scale, y_scale, bigchars, renderer);
        y += PROP_HEIGHT;
        drew_server_block = true;
    }
    if drew_server_block {
        y += 10;
    }

    if !info.long_name.is_empty() {
        draw_centered_string(&info.long_name, y, x_scale, y_scale, bigchars, renderer);
        y += PROP_HEIGHT;
    }

    draw_centered_string(
        info.gametype_name(),
        y,
        x_scale,
        y_scale,
        bigchars,
        renderer,
    );
    y += PROP_HEIGHT;

    if info.time_limit > 0 {
        let line = format!("timelimit {}", info.time_limit);
        draw_centered_string(&line, y, x_scale, y_scale, bigchars, renderer);
        y += PROP_HEIGHT;
    }

    if info.gametype < GT_CTF && info.frag_limit > 0 {
        let line = format!("fraglimit {}", info.frag_limit);
        draw_centered_string(&line, y, x_scale, y_scale, bigchars, renderer);
    } else if info.gametype >= GT_CTF && info.capture_limit > 0 {
        let line = format!("capturelimit {}", info.capture_limit);
        draw_centered_string(&line, y, x_scale, y_scale, bigchars, renderer);
    }

    renderer.set_color(None);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum GlyphPass {
    Shadow,
    Foreground,
}

fn draw_centered_string(
    text: &str,
    y: i32,
    x_scale: f32,
    y_scale: f32,
    bigchars: QHandle,
    renderer: &mut impl RefExport,
) {
    let visible_len = visible_char_count(text.as_bytes());
    if visible_len == 0 {
        return;
    }
    let text_width = i32_to_f32(visible_len.saturating_mul(BIGCHAR_WIDTH));
    let start_x = (LOADING_SCREEN_WIDTH - text_width) * 0.5;
    let start_y = i32_to_f32(y);

    draw_bitmap_string_pass(
        text.as_bytes(),
        start_x + 2.0,
        start_y + 2.0,
        x_scale,
        y_scale,
        bigchars,
        GlyphPass::Shadow,
        renderer,
    );
    draw_bitmap_string_pass(
        text.as_bytes(),
        start_x,
        start_y,
        x_scale,
        y_scale,
        bigchars,
        GlyphPass::Foreground,
        renderer,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper carries layout coordinates, scale factors, pass mode, and renderer"
)]
fn draw_bitmap_string_pass(
    bytes: &[u8],
    start_x: f32,
    y: f32,
    x_scale: f32,
    y_scale: f32,
    bigchars: QHandle,
    pass: GlyphPass,
    renderer: &mut impl RefExport,
) {
    let base_color = match pass {
        GlyphPass::Shadow => [0.0, 0.0, 0.0, 1.0],
        GlyphPass::Foreground => [1.0, 1.0, 1.0, 1.0],
    };
    renderer.set_color(Some(base_color));

    let char_w = i32_to_f32(BIGCHAR_WIDTH);
    let char_h = i32_to_f32(BIGCHAR_HEIGHT);
    let mut cursor_x = start_x;
    let mut idx = 0_usize;

    while idx < bytes.len() {
        let rest = &bytes[idx..];
        if q_is_color_string(Some(rest)) {
            if pass == GlyphPass::Foreground {
                let code = rest[1].wrapping_sub(b'0') & 0x07;
                renderer.set_color(Some(Q3_COLOR_TABLE[usize::from(code)]));
            }
            idx += 2;
            continue;
        }
        let ch = bytes[idx];
        if ch != b' ' {
            let row = f32::from(ch >> 4);
            let col = f32::from(ch & 15);
            let s1 = col * GLYPH_CELL_UV;
            let t1 = row * GLYPH_CELL_UV;
            renderer.draw_stretch_pic(
                cursor_x * x_scale,
                y * y_scale,
                char_w * x_scale,
                char_h * y_scale,
                s1,
                t1,
                s1 + GLYPH_CELL_UV,
                t1 + GLYPH_CELL_UV,
                bigchars,
            );
        }
        cursor_x += char_w;
        idx += 1;
    }
}

fn visible_char_count(bytes: &[u8]) -> i32 {
    let mut count = 0_i32;
    let mut idx = 0_usize;
    while idx < bytes.len() {
        if q_is_color_string(Some(&bytes[idx..])) {
            idx += 2;
        } else {
            count = count.saturating_add(1);
            idx += 1;
        }
    }
    count
}
