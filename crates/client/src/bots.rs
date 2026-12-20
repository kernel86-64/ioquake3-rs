//! Client 3D AI arena bots with articulated `lower`/`upper`/`head` MD3 models,
//! `bg_pmove` collision movement, `BotBrain` decision making, hitscan/splash combat,
//! and deathmatch respawning.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::collections::HashMap;
use std::sync::Arc;

use ioq3_cgame::cg_shadows::{
    PlayerShadowInput, PlayerShadowResult, SHADOW_SHADER_NAME, ShadowMode, player_shadow,
};
use ioq3_cgame::cg_weapons::{PlayerAnim, PlayerAnimationConfig, parse_animation_cfg};
use ioq3_game::ai_main::{
    BotAiNode, BotBrain, BotCombatStyle, BotEnemyObservation, BotGoalTarget, BotSkillProfile,
    BotWorldPerception,
};
use ioq3_game::bg_pmove::{ENTITYNUM_NONE, pmove};
use ioq3_game::bg_public::{
    ANIM_TOGGLEBIT, CONTENTS_PLAYERCLIP, CONTENTS_SOLID, DEFAULT_HEIGHT, DEFAULT_VIEWHEIGHT,
    GT_FFA, MINS_Z, MOD_BFG, MOD_GAUNTLET, MOD_GRENADE, MOD_LIGHTNING, MOD_MACHINEGUN, MOD_PLASMA,
    MOD_RAILGUN, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_SHOTGUN, MOD_SUICIDE, PLAYER_WIDTH, PM_DEAD,
    PM_NORMAL, PW_BATTLESUIT, PW_INVIS, PW_QUAD, Pmove, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH,
    STAT_WEAPONS, WEAPON_READY, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_bot::{BotInfo, BotRoster};
use ioq3_game::g_combat::{
    DAMAGE_RADIUS, DEFAULT_PLAYER_MASS, can_damage, compute_damage, radius_damage_points,
};
use ioq3_game::g_spawn::{
    parse_entity_lump, should_spawn_entity_for_gametype, spawn_float, spawn_vector,
};
use ioq3_game::g_weapon::{
    ClipMapHost, DEFAULT_SHOTGUN_DAMAGE, GAUNTLET_DAMAGE, LIGHTNING_DAMAGE, MACHINEGUN_DAMAGE,
    MUZZLE_FORWARD_OFFSET, SURF_NOIMPACT,
};
use ioq3_qcommon::cm_load::{CONTENTS_FOG, ClipMap};
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, angles_to_axis, cross_product, matrix_multiply, perpendicular_vector, q_crandom,
    q_random, vector_add, vector_length, vector_length_squared, vector_ma, vector_normalize2,
    vector_subtract,
};
use ioq3_renderer::{Orientation, QHandle, RF_MINLIGHT, RefEntity, RefEntityType, RefExport};
use ioq3_server::sv_bot_chat::{ActiveChatParticipant, OutboundBotChat, ServerBotChat};
pub(crate) use ioq3_server::sv_bot_chat::{BotChatPace, BotChatPolicy};
use ioq3_server::sv_ccmds::MAX_CLIENTS;

use crate::view_bob::{
    PowerupShaders, add_ref_entity_with_powerups, add_weapon_with_powerups,
    powerups_bitmask_from_ps, submit_player_powerup_dlight,
};
use crate::weapons::ProjectileTargetBox;
use crate::world_sim::expire_player_powerups;

/// Standing bot collision bounding box minimum (`[-15, -15, -24]`).
pub(crate) const BOT_MINS: [f32; 3] = [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z];
/// Standing bot collision bounding box maximum (`[15, 15, 32]`).
pub(crate) const BOT_MAXS: [f32; 3] = [PLAYER_WIDTH, PLAYER_WIDTH, DEFAULT_HEIGHT];
/// Delay in milliseconds before a fragged bot respawns (3 seconds).
pub(crate) const BOT_RESPAWN_DELAY_MS: i32 = 3_000;
/// Duration in milliseconds of the red pain tint flash after taking damage.
pub(crate) const BOT_PAIN_FLASH_MS: i32 = 180;
/// Starting health for spawned arena bots.
pub(crate) const BOT_SPAWN_HEALTH: i32 = 100;

const BOT_MOVE_SPEED: i32 = 320;
const BOT_GRAVITY: i32 = 800;
const BOT_PMOVE_MASK: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP;
const HUMAN_PLAYER_ENTITY_NUM: i32 = 0;
const MAX_BOT_SIGHT_RANGE: f32 = 4_096.0;
const PATROL_ARRIVAL_RADIUS: f32 = 64.0;
const PATROL_RETARGET_INTERVAL_MS: i32 = 6_000;
const SPAWN_FIRE_GRACE_MS: i32 = 350;
const BOT_MUZZLE_FLASH_WINDOW_MS: i32 = 220;
const BASE_BOT_RNG_SEED: i32 = 0x51a7_0001;
const BOT_RNG_STRIDE: i32 = 7_919;

const ANIM_TORSO_ATTACK: i32 = 7;
const ANIM_TORSO_ATTACK2: i32 = 8;
const ANIM_LEGS_RUN: i32 = 15;
const ANIM_LEGS_BACK: i32 = 16;
const ANIM_LEGS_JUMP: i32 = 18;
const ANIM_LEGS_JUMPB: i32 = 20;

const BOT_OWNED_WEAPONS_MASK: i32 =
    (1 << WP_GAUNTLET) | (1 << WP_MACHINEGUN) | (1 << WP_ROCKET_LAUNCHER) | (1 << WP_RAILGUN);

/// Classic Quake III Arena bot identity entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BotRosterEntry {
    pub(crate) name: &'static str,
    pub(crate) model_name: &'static str,
    pub(crate) combat_style: BotCombatStyle,
}

/// Classic Quake III Arena bots (`Sarge`, `Visor`, `Anarki`, `Major`, `Crash`).
pub(crate) const CLASSIC_BOT_ROSTER: [BotRosterEntry; 5] = [
    BotRosterEntry {
        name: "Sarge",
        model_name: "sarge",
        combat_style: BotCombatStyle::Aggressive,
    },
    BotRosterEntry {
        name: "Visor",
        model_name: "visor",
        combat_style: BotCombatStyle::Balanced,
    },
    BotRosterEntry {
        name: "Anarki",
        model_name: "anarki",
        combat_style: BotCombatStyle::Aggressive,
    },
    BotRosterEntry {
        name: "Major",
        model_name: "major",
        combat_style: BotCombatStyle::Balanced,
    },
    BotRosterEntry {
        name: "Crash",
        model_name: "crash",
        combat_style: BotCombatStyle::Defensive,
    },
];

/// Default Q3A fallback model directory (`DEFAULT_MODEL` in `cg_players.c`).
pub(crate) const DEFAULT_BOT_MODEL: &str = "sarge";
/// Default Q3A fallback skin name.
pub(crate) const DEFAULT_BOT_SKIN: &str = "default";

/// Splits a Quake III `model[/skin]` specifier (e.g. `"orbb"` or `"biker/hossman"`)
/// into lowercase `(model_name, skin_name)`, defaulting empty model to `"sarge"` and
/// empty skin to `"default"` (`CG_NewClientInfo` / `CG_LoadClientInfo`).
pub(crate) fn split_model_and_skin(spec: &str) -> (String, String) {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return (DEFAULT_BOT_MODEL.to_owned(), DEFAULT_BOT_SKIN.to_owned());
    }
    let (raw_model, raw_skin) = trimmed
        .split_once('/')
        .map_or((trimmed, ""), |(m, s)| (m, s));
    let model = raw_model.trim().to_ascii_lowercase();
    let skin = raw_skin.trim().to_ascii_lowercase();
    (
        if model.is_empty() {
            DEFAULT_BOT_MODEL.to_owned()
        } else {
            model
        },
        if skin.is_empty() {
            DEFAULT_BOT_SKIN.to_owned()
        } else {
            skin
        },
    )
}

/// Strips Quake III `^X` color escape sequences from a name for case-insensitive matching.
pub(crate) fn strip_q3_color_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '^' && chars.peek().is_some_and(|&next| next != '^') {
            let _ = chars.next();
            continue;
        }
        out.push(ch);
    }
    out
}

/// Parsed `addbot <botname> [skill 1-5] [team] [msec delay] [altname]` arguments
/// matching `Svcmd_AddBot_f` in `code/game/g_bot.c`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AddBotCommand {
    pub(crate) name: String,
    pub(crate) skill: Option<f32>,
    pub(crate) team: Option<String>,
    pub(crate) delay_ms: i32,
    pub(crate) altname: Option<String>,
}

/// Tokenizes a Q3A console argument string respecting double-quoted tokens (`"Tank Jr"`).
fn tokenize_q3_args(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        if bytes.get(idx) == Some(&b'/') && bytes.get(idx + 1) == Some(&b'/') {
            break;
        }
        if bytes.get(idx) == Some(&b'"') {
            idx += 1;
            let start = idx;
            while bytes.get(idx).is_some_and(|&b| b != b'"') {
                idx += 1;
            }
            if let Some(tok) = input.get(start..idx) {
                tokens.push(tok.to_owned());
            }
            if bytes.get(idx) == Some(&b'"') {
                idx += 1;
            }
        } else {
            let start = idx;
            while bytes.get(idx).is_some_and(|b| !b.is_ascii_whitespace()) {
                idx += 1;
            }
            if let Some(tok) = input.get(start..idx) {
                tokens.push(tok.to_owned());
            }
        }
    }
    tokens
}

/// Parses arguments after `addbot`: `<botname> [skill 1-5] [team] [msec delay] [altname]`.
pub(crate) fn parse_addbot_args(rest: &str) -> Option<AddBotCommand> {
    let tokens = tokenize_q3_args(rest);
    let name = tokens.first()?.trim();
    if name.is_empty() {
        return None;
    }
    let skill = tokens
        .get(1)
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|s| s.is_finite());
    let team = tokens
        .get(2)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let delay_ms = tokens
        .get(3)
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(0)
        .max(0);
    let altname = tokens
        .get(4)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(AddBotCommand {
        name: name.to_owned(),
        skill,
        team,
        delay_ms,
        altname,
    })
}

/// Parses the target name argument after `kick` (supporting quoted names such as `"Tank Jr"`).
pub(crate) fn parse_kick_arg(rest: &str) -> Option<String> {
    let tokens = tokenize_q3_args(rest);
    if tokens.is_empty() {
        return None;
    }
    let joined = if tokens.len() == 1 {
        tokens[0].clone()
    } else {
        tokens.join(" ")
    };
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Error returned when a requested bot cannot be added to the arena.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AddBotError {
    /// Map has no deathmatch or player spawn points.
    NoSpawnPoints,
    /// Requested bot name was not found in the loaded `scripts/bots.txt` roster.
    BotNotDefined(String),
}

/// Summary of a newly spawned bot returned by [`BotArena::add_bot_spec`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AddedBotInfo {
    pub(crate) name: String,
    pub(crate) model_name: String,
    pub(crate) skin_name: String,
    pub(crate) skill: f32,
}

impl AddedBotInfo {
    /// Returns the normalized `"<model>/<skin>"` specifier for this bot.
    pub(crate) fn model_spec(&self) -> String {
        format!("{}/{}", self.model_name, self.skin_name)
    }
}

/// Registered articulated 3-part MD3 model and skin handles for a single Q3A player model.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct BotPartHandles {
    pub(crate) lower_model: QHandle,
    pub(crate) upper_model: QHandle,
    pub(crate) head_model: QHandle,
    pub(crate) lower_skin: QHandle,
    pub(crate) upper_skin: QHandle,
    pub(crate) head_skin: QHandle,
}

impl BotPartHandles {
    /// Returns `true` when all three MD3 meshes and skins loaded with valid handles.
    pub(crate) const fn is_complete(self) -> bool {
        self.lower_model.is_valid()
            && self.upper_model.is_valid()
            && self.head_model.is_valid()
            && self.lower_skin.is_valid()
            && self.upper_skin.is_valid()
            && self.head_skin.is_valid()
    }
}

/// Registered articulated MD3 meshes, skin handles, and parsed `animation.cfg` frame table
/// for a single Quake III Arena character `model/skin` combination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CharacterModelRig {
    pub(crate) parts: BotPartHandles,
    pub(crate) anim: ModelAnimFrames,
}

/// Dynamically cached MD3 models, skins, and `animation.cfg` rigs for Q3A arena bots
/// and their held weapons.
#[derive(Clone, Debug, Default)]
pub(crate) struct BotModelAssets {
    /// Cached character rigs keyed by normalized `"<model>/<skin>"` (e.g. `"orbb/default"`, `"biker/hossman"`).
    pub(crate) rigs: HashMap<String, CharacterModelRig>,
    paks: Option<Arc<PakSet>>,
    pub(crate) machinegun_model: QHandle,
    pub(crate) machinegun_barrel_model: QHandle,
    pub(crate) rocketl_model: QHandle,
    pub(crate) railgun_model: QHandle,
    pub(crate) powerup_shaders: PowerupShaders,
    pub(crate) shadow_shader: QHandle,
}

impl BotModelAssets {
    /// Registers held weapon models (`machinegun`, `rocketl`, `railgun`) and pre-warms
    /// the 5 classic Q3A models (`sarge`, `visor`, `anarki`, `major`, `crash`). Additional
    /// character models and skins are dynamically registered and cached on demand via
    /// [`Self::ensure_rig`].
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let mut assets = Self::register_weapons(renderer, None);
        for entry in CLASSIC_BOT_ROSTER {
            let _ = assets.ensure_rig(renderer, entry.model_name);
        }
        assets
    }

    /// Registers held weapon models and the default `"sarge/default"` fallback rig backed by
    /// `paks` so any requested bot model/skin (`orbb/default`, `biker/hossman`, `xaero/default`,
    /// `uriel/default`, `bones/default`, ...) is dynamically loaded with its real
    /// `animation.cfg` and cached on demand via [`Self::ensure_rig`].
    pub(crate) fn register_with_paks<R: RefExport>(renderer: &mut R, paks: Arc<PakSet>) -> Self {
        let mut assets = Self::register_weapons(renderer, Some(paks));
        let _ = assets.ensure_rig(renderer, DEFAULT_BOT_MODEL);
        assets
    }

    fn register_weapons<R: RefExport>(renderer: &mut R, paks: Option<Arc<PakSet>>) -> Self {
        Self {
            rigs: HashMap::new(),
            paks,
            machinegun_model: renderer.register_model("models/weapons2/machinegun/machinegun.md3"),
            machinegun_barrel_model: renderer
                .register_model("models/weapons2/machinegun/machinegun_barrel.md3"),
            rocketl_model: renderer.register_model("models/weapons2/rocketl/rocketl.md3"),
            railgun_model: renderer.register_model("models/weapons2/railgun/railgun.md3"),
            powerup_shaders: PowerupShaders::register(renderer),
            shadow_shader: renderer.register_shader(SHADOW_SHADER_NAME),
        }
    }

    /// Dynamically registers (if not yet cached) and returns the [`CharacterModelRig`] for
    /// `model_spec` (`"<model>"` or `"<model>/<skin>"`), falling back to the `"default"` skin
    /// for missing skins and to `"sarge/default"` if any MD3 mesh for `model` is missing.
    pub(crate) fn ensure_rig<R: RefExport>(
        &mut self,
        renderer: &mut R,
        model_spec: &str,
    ) -> Option<CharacterModelRig> {
        let (model, skin) = split_model_and_skin(model_spec);
        let cache_key = format!("{model}/{skin}");
        if let Some(&cached) = self.rigs.get(&cache_key) {
            return Some(cached);
        }

        let rig =
            load_character_rig(renderer, self.paks.as_deref(), &model, &skin).or_else(|| {
                let fallback_key = format!("{DEFAULT_BOT_MODEL}/{DEFAULT_BOT_SKIN}");
                if cache_key == fallback_key {
                    None
                } else if let Some(&fallback) = self.rigs.get(&fallback_key) {
                    Some(fallback)
                } else {
                    let loaded = load_character_rig(
                        renderer,
                        self.paks.as_deref(),
                        DEFAULT_BOT_MODEL,
                        DEFAULT_BOT_SKIN,
                    )?;
                    self.rigs.insert(fallback_key, loaded);
                    Some(loaded)
                }
            })?;

        self.rigs.insert(cache_key, rig);
        Some(rig)
    }

    /// Resolves cached [`CharacterModelRig`] for `model_spec`, falling back to
    /// `"<model>/default"` and then `"sarge/default"`.
    pub(crate) fn rig_for(&self, model_spec: &str) -> Option<CharacterModelRig> {
        let (model, skin) = split_model_and_skin(model_spec);
        let exact_key = format!("{model}/{skin}");
        let default_skin_key = format!("{model}/{DEFAULT_BOT_SKIN}");
        let fallback_key = format!("{DEFAULT_BOT_MODEL}/{DEFAULT_BOT_SKIN}");
        self.rigs
            .get(&exact_key)
            .copied()
            .or_else(|| self.rigs.get(&default_skin_key).copied())
            .or_else(|| self.rigs.get(&fallback_key).copied())
    }

    /// Resolves cached 3-part handles for `model_spec`, falling back to `"sarge/default"`.
    pub(crate) fn parts_for(&self, model_spec: &str) -> Option<BotPartHandles> {
        self.rig_for(model_spec).map(|rig| rig.parts)
    }

    /// Resolves the held 3rd-person weapon MD3 handle for a `bg_public::WP_*` weapon id.
    pub(crate) const fn weapon_model_for(&self, wp_id: usize) -> QHandle {
        match wp_id {
            WP_ROCKET_LAUNCHER => {
                if self.rocketl_model.is_valid() {
                    self.rocketl_model
                } else {
                    self.machinegun_model
                }
            }
            WP_RAILGUN => {
                if self.railgun_model.is_valid() {
                    self.railgun_model
                } else {
                    self.machinegun_model
                }
            }
            _ => self.machinegun_model,
        }
    }
}

fn register_player_part_model<R: RefExport>(renderer: &mut R, model: &str, part: &str) -> QHandle {
    let primary = renderer.register_model(&format!("models/players/{model}/{part}.md3"));
    if primary.is_valid() {
        return primary;
    }
    renderer.register_model(&format!("models/players/characters/{model}/{part}.md3"))
}

fn register_player_part_skin<R: RefExport>(
    renderer: &mut R,
    model: &str,
    part: &str,
    skin: &str,
) -> QHandle {
    let primary = renderer.register_skin(&format!("models/players/{model}/{part}_{skin}.skin"));
    if primary.is_valid() {
        return primary;
    }
    if skin != DEFAULT_BOT_SKIN {
        let default_skin = renderer.register_skin(&format!(
            "models/players/{model}/{part}_{DEFAULT_BOT_SKIN}.skin"
        ));
        if default_skin.is_valid() {
            return default_skin;
        }
    }
    let char_primary = renderer.register_skin(&format!(
        "models/players/characters/{model}/{part}_{skin}.skin"
    ));
    if char_primary.is_valid() {
        return char_primary;
    }
    if skin != DEFAULT_BOT_SKIN {
        return renderer.register_skin(&format!(
            "models/players/characters/{model}/{part}_{DEFAULT_BOT_SKIN}.skin"
        ));
    }
    QHandle::INVALID
}

fn load_character_rig<R: RefExport>(
    renderer: &mut R,
    paks: Option<&PakSet>,
    model: &str,
    skin: &str,
) -> Option<CharacterModelRig> {
    let lower_model = register_player_part_model(renderer, model, "lower");
    let upper_model = register_player_part_model(renderer, model, "upper");
    let head_model = register_player_part_model(renderer, model, "head");
    if !lower_model.is_valid() || !upper_model.is_valid() || !head_model.is_valid() {
        return None;
    }
    let lower_skin = register_player_part_skin(renderer, model, "lower", skin);
    let upper_skin = register_player_part_skin(renderer, model, "upper", skin);
    let head_skin = register_player_part_skin(renderer, model, "head", skin);
    let anim =
        load_anim_frames_from_paks(paks, model).unwrap_or_else(|| anim_frames_for_model(model));
    Some(CharacterModelRig {
        parts: BotPartHandles {
            lower_model,
            upper_model,
            head_model,
            lower_skin,
            upper_skin,
            head_skin,
        },
        anim,
    })
}

fn load_anim_frames_from_paks(paks: Option<&PakSet>, model: &str) -> Option<ModelAnimFrames> {
    let paks = paks?;
    let paths = [
        format!("models/players/{model}/animation.cfg"),
        format!("models/players/characters/{model}/animation.cfg"),
    ];
    for path in paths {
        if let Ok(Some(bytes)) = paks.read_file(&path) {
            let text = String::from_utf8_lossy(&bytes);
            if let Ok(cfg) = parse_animation_cfg(&text) {
                return Some(anim_frames_from_config(&cfg));
            }
        }
    }
    None
}

fn anim_frames_from_config(cfg: &PlayerAnimationConfig) -> ModelAnimFrames {
    let torso_stand = cfg.animation(PlayerAnim::TorsoStand).first_frame;
    let torso_attack = cfg.animation(PlayerAnim::TorsoAttack);
    let legs_idle = cfg.animation(PlayerAnim::LegsIdle);
    let legs_run = cfg.animation(PlayerAnim::LegsRun);
    let legs_jump = cfg.animation(PlayerAnim::LegsJump);
    ModelAnimFrames {
        torso_stand,
        torso_attack_start: torso_attack.first_frame,
        torso_attack_len: torso_attack.num_frames.max(1),
        legs_idle_start: legs_idle.first_frame,
        legs_idle_len: legs_idle.num_frames.max(1),
        legs_run_start: legs_run.first_frame,
        legs_run_len: legs_run.num_frames.max(1),
        legs_jump_start: legs_jump.first_frame,
    }
}

/// Extracted `info_player_deathmatch` (or `info_player_start`) spawn point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpawnPoint {
    pub(crate) origin: [f32; 3],
    pub(crate) yaw: f32,
}

/// Visual and audio event emitted when an arena bot fires its weapon.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BotShotVisual {
    pub(crate) bot_id: usize,
    pub(crate) muzzle: [f32; 3],
    pub(crate) target: [f32; 3],
    pub(crate) hit_wall_normal: Option<[f32; 3]>,
    pub(crate) weapon_id: usize,
    pub(crate) sound_path: &'static str,
    pub(crate) quad_fired: bool,
}

/// Per-frame simulation summary returned by [`BotArena::step`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BotStepOutcome {
    pub(crate) player_damage_taken: i32,
    pub(crate) player_knockback: [f32; 3],
    pub(crate) bot_fire_events: Vec<BotShotVisual>,
    pub(crate) fragged_bots: Vec<String>,
    pub(crate) bot_respawns: Vec<[f32; 3]>,
    pub(crate) chat_lines: Vec<String>,
}

/// Outcome of a player hitscan ray or splash explosion striking an arena bot.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BotHitResult {
    pub(crate) bot_id: usize,
    pub(crate) bot_name: String,
    pub(crate) hit_pos: [f32; 3],
    pub(crate) killed: bool,
}

/// Live or respawning 3D Quake III Arena AI bot.
#[derive(Clone, Debug)]
pub(crate) struct ArenaBot {
    pub(crate) id: usize,
    pub(crate) name: String,
    pub(crate) model_name: String,
    pub(crate) skin_name: String,
    pub(crate) team: Option<String>,
    pub(crate) skill: f32,
    pub(crate) brain: BotBrain,
    pub(crate) skill_profile: BotSkillProfile,
    pub(crate) ps: PlayerState,
    pub(crate) frags: i32,
    pub(crate) deaths: i32,
    pub(crate) next_fire_ms: i32,
    pub(crate) respawn_at_ms: Option<i32>,
    pub(crate) pain_flash_until_ms: i32,
    last_fire_ms: i32,
    patrol_target_idx: usize,
    patrol_retarget_ms: i32,
    rng_seed: i32,
    chat_slot: usize,
}

impl ArenaBot {
    /// Returns the normalized `"<model>/<skin>"` specifier for this bot.
    pub(crate) fn model_spec(&self) -> String {
        format!("{}/{}", self.model_name, self.skin_name)
    }

    /// Returns `true` when this bot is alive and active in the arena.
    pub(crate) const fn is_alive(&self) -> bool {
        self.ps.stats[STAT_HEALTH] > 0 && self.ps.pm_type != PM_DEAD && self.respawn_at_ms.is_none()
    }

    /// World-space axis-aligned bounding box (`[-15, -15, -24]..[15, 15, 32]` around `ps.origin`).
    pub(crate) fn aabb(&self) -> ([f32; 3], [f32; 3]) {
        (
            vector_add(&self.ps.origin, &BOT_MINS),
            vector_add(&self.ps.origin, &BOT_MAXS),
        )
    }

    /// World-space eye origin used for LOS traces and weapon muzzle computation.
    pub(crate) const fn eye_position(&self) -> [f32; 3] {
        [
            self.ps.origin[0],
            self.ps.origin[1],
            self.ps.origin[2] + DEFAULT_VIEWHEIGHT,
        ]
    }

    /// Current bot health points (`ps.stats[STAT_HEALTH]`).
    pub(crate) const fn health(&self) -> i32 {
        self.ps.stats[STAT_HEALTH]
    }

    fn entity_num(&self) -> i32 {
        i32::try_from(self.id)
            .ok()
            .and_then(|v| v.checked_add(1))
            .unwrap_or(1)
    }

    fn active_weapon_id(&self) -> usize {
        usize::try_from(self.ps.weapon)
            .ok()
            .filter(|&w| w > WP_NONE)
            .unwrap_or(WP_MACHINEGUN)
    }
}

/// Reserved virtual client slot for the local human player in [`ServerBotChat`].
const HUMAN_CHAT_SLOT: usize = 0;
/// Default map identifier used for offline bot chat variable substitution until overridden.
const DEFAULT_OFFLINE_MAP_NAME: &str = "q3dm1";
/// Default clean player name used for offline bot chat variable substitution until overridden.
const DEFAULT_OFFLINE_PLAYER_NAME: &str = "UnnamedPlayer";
/// Window in milliseconds during which a delayed player death is attributed to the last bot hit.
const RECENT_BOT_HIT_ATTRIBUTION_MS: i32 = 300;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ChatPollPhase {
    #[default]
    Unpolled,
    Polled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PlayerLifePhase {
    #[default]
    UnobservedOrDead,
    Alive,
    DeathNotified,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlayerCombatPresence {
    Alive,
    Dead,
}

#[derive(Debug)]
struct OfflineChatContext {
    gametype: i32,
    map_name: String,
    player_name: String,
    poll_phase: ChatPollPhase,
    player_life: PlayerLifePhase,
    last_player_attacker: Option<(usize, i32, i32)>,
    last_time_ms: i32,
}

impl OfflineChatContext {
    fn new(gametype: i32, now_ms: i32) -> Self {
        Self {
            gametype,
            map_name: DEFAULT_OFFLINE_MAP_NAME.to_owned(),
            player_name: DEFAULT_OFFLINE_PLAYER_NAME.to_owned(),
            poll_phase: ChatPollPhase::Unpolled,
            player_life: PlayerLifePhase::UnobservedOrDead,
            last_player_attacker: None,
            last_time_ms: now_ms,
        }
    }
}

/// Manages all 3D arena bots, map spawn points, patrol waypoints, combat, chat, and MD3 submission.
#[derive(Debug)]
pub(crate) struct BotArena {
    bots: Vec<ArenaBot>,
    roster: Arc<BotRoster>,
    spawns: Vec<SpawnPoint>,
    waypoints: Vec<[f32; 3]>,
    player_frags: i32,
    next_bot_id: usize,
    roster_rng_seed: i32,
    chat: ServerBotChat,
    chat_ctx: OfflineChatContext,
}

/// Alias for [`BotArena`] acting as the offline skirmish bot and chat manager.
pub(crate) type BotManager = BotArena;

#[derive(Clone, Copy, Debug)]
struct BotSnapshot {
    id: usize,
    entity_num: i32,
    origin: [f32; 3],
    velocity: [f32; 3],
    health: i32,
    alive: bool,
}

#[derive(Clone, Copy, Debug)]
struct WeaponCombatSpec {
    cooldown_ms: i32,
    damage: i32,
    knockback: i32,
    sound_path: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShotTarget {
    HumanPlayer,
    OtherBot(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FragAttribution {
    Player,
    Bot(usize),
}

#[derive(Clone, Copy, Debug)]
struct PendingBotHit {
    attacker_idx: usize,
    victim_idx: usize,
    weapon_id: usize,
    damage: i32,
    knockback: i32,
    dir: [f32; 3],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ModelAnimFrames {
    pub(crate) torso_stand: i32,
    pub(crate) torso_attack_start: i32,
    pub(crate) torso_attack_len: i32,
    pub(crate) legs_idle_start: i32,
    pub(crate) legs_idle_len: i32,
    pub(crate) legs_run_start: i32,
    pub(crate) legs_run_len: i32,
    pub(crate) legs_jump_start: i32,
}

struct ResolvedBotSpec {
    base_name: String,
    model_name: String,
    skin_name: String,
    combat_style: BotCombatStyle,
}

fn combat_style_for_bot(name: &str, aifile: &str) -> BotCombatStyle {
    let key = strip_q3_color_codes(name).to_ascii_lowercase();
    match key.as_str() {
        "sarge" | "anarki" | "orbb" | "xaero" | "klesk" | "doom" | "bones" | "biker"
        | "hossman" | "keel" | "tankjr" => BotCombatStyle::Aggressive,
        "crash" | "mynx" | "angel" | "lucy" | "patriot" | "daemia" => BotCombatStyle::Defensive,
        _ => {
            if aifile.to_ascii_lowercase().contains("crash") {
                BotCombatStyle::Defensive
            } else {
                BotCombatStyle::Balanced
            }
        }
    }
}

fn normalized_bot_key(text: &str) -> String {
    strip_q3_color_codes(text)
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Looks up a bot in `roster` by canonical `name` (case-insensitive), color-stripped `funname`,
/// `model` specifier (or skin suffix / model directory), or whitespace-normalized name
/// (e.g. `"Tank Jr"` -> `TankJr`).
pub(crate) fn lookup_bot_in_roster<'a>(roster: &'a BotRoster, query: &str) -> Option<&'a BotInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = roster.by_name(trimmed) {
        return Some(found);
    }
    let query_stripped = strip_q3_color_codes(trimmed);
    if let Some(found) = roster
        .iter()
        .find(|bot| strip_q3_color_codes(bot.display_name()).eq_ignore_ascii_case(&query_stripped))
    {
        return Some(found);
    }
    if let Some(found) = roster
        .iter()
        .find(|bot| bot.model.eq_ignore_ascii_case(trimmed))
    {
        return Some(found);
    }
    if let Some(found) = roster.iter().find(|bot| {
        let (model_dir, skin) = split_model_and_skin(&bot.model);
        (skin != DEFAULT_BOT_SKIN && skin.eq_ignore_ascii_case(trimmed))
            || (skin == DEFAULT_BOT_SKIN && model_dir.eq_ignore_ascii_case(trimmed))
    }) {
        return Some(found);
    }
    let query_norm = normalized_bot_key(trimmed);
    if !query_norm.is_empty() {
        return roster.iter().find(|bot| {
            normalized_bot_key(&bot.name) == query_norm
                || normalized_bot_key(bot.display_name()) == query_norm
        });
    }
    None
}

fn resolved_spec_from_bot_info(info: &BotInfo) -> ResolvedBotSpec {
    let base_name = if info.name.is_empty() {
        "UnnamedPlayer".to_owned()
    } else {
        info.name.clone()
    };
    let (model_name, skin_name) = split_model_and_skin(&info.model);
    let combat_style = combat_style_for_bot(&base_name, &info.aifile);
    ResolvedBotSpec {
        base_name,
        model_name,
        skin_name,
        combat_style,
    }
}

fn effective_skin_for_team(base_skin: &str, team: Option<&str>) -> String {
    match team.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("red" | "r") => "red".to_owned(),
        Some("blue" | "b") => "blue".to_owned(),
        _ => base_skin.to_owned(),
    }
}

impl BotArena {
    /// Extracts `info_player_deathmatch` spawns (falling back to `info_player_start`) and
    /// places `bot_count` classic Q3A bots at distinct spawn points.
    pub(crate) fn from_map(entity_string: &str, bot_count: usize, skill: f32, now_ms: i32) -> Self {
        Self::from_map_with_roster_for_gametype(
            entity_string,
            Arc::new(BotRoster::new()),
            bot_count,
            skill,
            GT_FFA,
            now_ms,
        )
    }

    /// Extracts `info_player_deathmatch` spawns (falling back to `info_player_start`), binds
    /// `roster` loaded from `scripts/bots.txt` + `scripts/*.bot`, and optionally spawns
    /// `bot_count` initial bots (for CLI `--bots N`) using default `GT_FFA` entity filtering.
    #[cfg(test)]
    pub(crate) fn from_map_with_roster(
        entity_string: &str,
        roster: Arc<BotRoster>,
        bot_count: usize,
        skill: f32,
        now_ms: i32,
    ) -> Self {
        Self::from_map_with_roster_for_gametype(
            entity_string,
            roster,
            bot_count,
            skill,
            GT_FFA,
            now_ms,
        )
    }

    /// Extracts gametype-filtered `info_player_deathmatch` spawns and item waypoints, binds
    /// `roster` loaded from `scripts/bots.txt` + `scripts/*.bot`, and optionally spawns
    /// `bot_count` initial bots.
    pub(crate) fn from_map_with_roster_for_gametype(
        entity_string: &str,
        roster: Arc<BotRoster>,
        bot_count: usize,
        skill: f32,
        gametype: i32,
        now_ms: i32,
    ) -> Self {
        let (spawns, waypoints) = extract_map_spawns_and_waypoints(entity_string, gametype);
        let mut arena = Self {
            bots: Vec::with_capacity(bot_count),
            roster,
            spawns,
            waypoints,
            player_frags: 0,
            next_bot_id: 0,
            roster_rng_seed: BASE_BOT_RNG_SEED ^ 0x1357_2468,
            chat: ServerBotChat::new(),
            chat_ctx: OfflineChatContext::new(gametype, now_ms),
        };

        if !arena.spawns.is_empty() {
            for idx in 0..bot_count {
                let spec = arena.default_bot_spec_for_index(idx);
                let _ = arena.spawn_resolved_bot(&spec, skill, None, None, now_ms);
            }
        }

        arena
    }

    fn default_bot_spec_for_index(&self, idx: usize) -> ResolvedBotSpec {
        if let Some(entry) = CLASSIC_BOT_ROSTER.get(idx) {
            return ResolvedBotSpec {
                base_name: entry.name.to_owned(),
                model_name: entry.model_name.to_owned(),
                skin_name: DEFAULT_BOT_SKIN.to_owned(),
                combat_style: entry.combat_style,
            };
        }
        if !self.roster.is_empty() {
            let candidate = self
                .roster
                .iter()
                .find(|info| {
                    !self
                        .bots
                        .iter()
                        .any(|b| b.name.eq_ignore_ascii_case(&info.name))
                })
                .or_else(|| self.roster.by_number(idx % self.roster.len()));
            if let Some(info) = candidate {
                return resolved_spec_from_bot_info(info);
            }
        }
        let entry = CLASSIC_BOT_ROSTER[idx % CLASSIC_BOT_ROSTER.len()];
        ResolvedBotSpec {
            base_name: entry.name.to_owned(),
            model_name: entry.model_name.to_owned(),
            skin_name: DEFAULT_BOT_SKIN.to_owned(),
            combat_style: entry.combat_style,
        }
    }

    /// Adds a specific bot matching `requested_name` (or `"random"`) from the loaded
    /// `scripts/bots.txt` roster, returning [`AddedBotInfo`] with its exact resolved name,
    /// model directory, skin name, and clamped skill (`G_AddBot`).
    pub(crate) fn add_bot_spec(
        &mut self,
        requested_name: &str,
        skill: f32,
        team: Option<&str>,
        altname: Option<&str>,
        now_ms: i32,
    ) -> Result<AddedBotInfo, AddBotError> {
        if self.spawns.is_empty() {
            return Err(AddBotError::NoSpawnPoints);
        }
        let resolved = self.resolve_requested_bot(requested_name)?;
        self.spawn_resolved_bot(&resolved, skill, team, altname, now_ms)
            .ok_or(AddBotError::NoSpawnPoints)
    }

    fn resolve_requested_bot(
        &mut self,
        requested_name: &str,
    ) -> Result<ResolvedBotSpec, AddBotError> {
        let trimmed = requested_name.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("random") {
            if !self.roster.is_empty() {
                let active_names: Vec<&str> = self.bots.iter().map(|b| b.name.as_str()).collect();
                if let Some(chosen) = self
                    .roster
                    .select_random_bot_index(&active_names, &mut self.roster_rng_seed)
                    .and_then(|idx| self.roster.by_number(idx))
                {
                    return Ok(resolved_spec_from_bot_info(chosen));
                }
            }
            let entry = CLASSIC_BOT_ROSTER[self.next_bot_id % CLASSIC_BOT_ROSTER.len()];
            return Ok(ResolvedBotSpec {
                base_name: entry.name.to_owned(),
                model_name: entry.model_name.to_owned(),
                skin_name: DEFAULT_BOT_SKIN.to_owned(),
                combat_style: entry.combat_style,
            });
        }

        if let Some(info) = lookup_bot_in_roster(&self.roster, trimmed) {
            return Ok(resolved_spec_from_bot_info(info));
        }

        if self.roster.is_empty()
            && let Some(entry) = CLASSIC_BOT_ROSTER.iter().copied().find(|candidate| {
                candidate.name.eq_ignore_ascii_case(trimmed)
                    || candidate.model_name.eq_ignore_ascii_case(trimmed)
            })
        {
            return Ok(ResolvedBotSpec {
                base_name: entry.name.to_owned(),
                model_name: entry.model_name.to_owned(),
                skin_name: DEFAULT_BOT_SKIN.to_owned(),
                combat_style: entry.combat_style,
            });
        }

        Err(AddBotError::BotNotDefined(trimmed.to_owned()))
    }

    fn spawn_resolved_bot(
        &mut self,
        spec: &ResolvedBotSpec,
        skill: f32,
        team: Option<&str>,
        altname: Option<&str>,
        now_ms: i32,
    ) -> Option<AddedBotInfo> {
        let spawn = *self.spawns.get(
            (usize::from(self.spawns.len() > 1) + self.bots.len()) % self.spawns.len().max(1),
        )?;
        let id = self.next_bot_id;
        self.next_bot_id = self.next_bot_id.saturating_add(1);

        let name = if let Some(alt) = altname.map(str::trim).filter(|s| !s.is_empty()) {
            alt.to_owned()
        } else {
            self.deduplicate_bot_name(&spec.base_name)
        };
        let skin_name = effective_skin_for_team(&spec.skin_name, team);
        let normalized_team = team
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_ascii_lowercase);
        let clamped_skill = skill.clamp(1.0, 5.0);
        let skill_profile = BotSkillProfile::for_skill_and_style(clamped_skill, spec.combat_style);
        let idx_i32 = i32::try_from(id).unwrap_or(0);
        let rng_seed = BASE_BOT_RNG_SEED.wrapping_add(idx_i32.wrapping_mul(BOT_RNG_STRIDE));
        let brain = BotBrain::with_seed(skill_profile, rng_seed);
        let ps = build_bot_player_state(id, spawn, now_ms);
        let patrol_target_idx = if self.waypoints.is_empty() {
            0
        } else {
            (id + 2) % self.waypoints.len()
        };
        let chat_slot = self.allocate_bot_chat_slot();
        let model_spec = format!("{}/{skin_name}", spec.model_name);

        self.bots.push(ArenaBot {
            id,
            name: name.clone(),
            model_name: spec.model_name.clone(),
            skin_name: skin_name.clone(),
            team: normalized_team,
            skill: clamped_skill,
            brain,
            skill_profile,
            ps,
            frags: 0,
            deaths: 0,
            next_fire_ms: now_ms.saturating_add(SPAWN_FIRE_GRACE_MS),
            respawn_at_ms: None,
            pain_flash_until_ms: 0,
            last_fire_ms: now_ms.saturating_sub(1_000),
            patrol_target_idx,
            patrol_retarget_ms: now_ms.saturating_add(PATROL_RETARGET_INTERVAL_MS),
            rng_seed: rng_seed.wrapping_add(31_337),
            chat_slot,
        });
        self.chat_ctx.last_time_ms = self.chat_ctx.last_time_ms.max(now_ms);
        if self.chat.is_active() && chat_slot > HUMAN_CHAT_SLOT && chat_slot < MAX_CLIENTS {
            let _ = self
                .chat
                .register_bot(chat_slot, &name, &model_spec, clamped_skill, now_ms);
            let participants = self.build_chat_participants(PlayerCombatPresence::Alive);
            self.chat.trigger_enter_game(
                chat_slot,
                self.chat_ctx.gametype,
                &self.chat_ctx.map_name,
                &participants,
                now_ms,
            );
        }

        Some(AddedBotInfo {
            name,
            model_name: spec.model_name.clone(),
            skin_name,
            skill: clamped_skill,
        })
    }

    fn deduplicate_bot_name(&self, base_name: &str) -> String {
        if !self
            .bots
            .iter()
            .any(|b| b.name.eq_ignore_ascii_case(base_name))
        {
            return base_name.to_owned();
        }
        let mut suffix = 2_usize;
        loop {
            let candidate = format!("{base_name} {suffix}");
            if !self
                .bots
                .iter()
                .any(|b| b.name.eq_ignore_ascii_case(&candidate))
            {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    /// Removes bots matching `target` (`"allbots"`/`"all"` removes every bot), returning how many
    /// bots were kicked.
    pub(crate) fn kick_bots(&mut self, target: &str) -> usize {
        let cleaned = parse_kick_arg(target).unwrap_or_else(|| target.trim().to_owned());
        if cleaned.is_empty() {
            return 0;
        }
        let before = self.bots.len();
        let mut removed_slots = Vec::new();
        if cleaned.eq_ignore_ascii_case("allbots") || cleaned.eq_ignore_ascii_case("all") {
            removed_slots.extend(self.bots.iter().map(|bot| bot.chat_slot));
            self.bots.clear();
        } else {
            let needle_stripped = strip_q3_color_codes(&cleaned);
            let needle_norm = normalized_bot_key(&cleaned);
            self.bots.retain(|bot| {
                let bot_stripped = strip_q3_color_codes(&bot.name);
                let exact_match = bot.name.eq_ignore_ascii_case(&cleaned)
                    || bot_stripped.eq_ignore_ascii_case(&needle_stripped)
                    || (!needle_norm.is_empty() && normalized_bot_key(&bot.name) == needle_norm)
                    || bot.model_spec().eq_ignore_ascii_case(&cleaned)
                    || (bot.skin_name != DEFAULT_BOT_SKIN
                        && bot.skin_name.eq_ignore_ascii_case(&cleaned));
                if exact_match {
                    removed_slots.push(bot.chat_slot);
                }
                !exact_match
            });
        }
        for slot in removed_slots {
            self.chat.unregister_bot(slot);
        }
        before.saturating_sub(self.bots.len())
    }

    /// Removes a bot by its `client_num` (`clientkick <clientNum>`), returning `true` if removed.
    pub(crate) fn kick_client_num(&mut self, client_num: i32) -> bool {
        let before = self.bots.len();
        let mut removed_slots = Vec::new();
        self.bots.retain(|bot| {
            let keep = bot.ps.client_num != client_num;
            if !keep {
                removed_slots.push(bot.chat_slot);
            }
            keep
        });
        for slot in removed_slots {
            self.chat.unregister_bot(slot);
        }
        self.bots.len() < before
    }

    /// Loads authentic Quake III Arena `botfiles/` chat scripts from `paks`, registers any
    /// already-spawned bots onto deterministic virtual slots `1..=self.bots.len()` (reserving
    /// slot `0` for the local human player), and queues initial `BotChat_EnterGame` greetings.
    pub(crate) fn enable_chat_from_paks(&mut self, paks: Arc<PakSet>) -> bool {
        if !self.chat.attach_paks(paks) {
            return false;
        }
        for (idx, bot) in self.bots.iter_mut().enumerate() {
            bot.chat_slot = idx.saturating_add(1);
        }
        self.register_existing_bots_for_chat();
        true
    }

    /// Configures `bot_nochat` ([`BotChatPolicy`]) and `bot_fastchat` ([`BotChatPace`]) on the
    /// embedded [`ServerBotChat`], triggering initial enter-game lines for any pre-spawned bots
    /// if chat has not yet been polled.
    pub(crate) fn configure_chat(&mut self, policy: BotChatPolicy, pace: BotChatPace) {
        self.chat.set_policy(policy);
        self.chat.set_pace(pace);
        if self.chat.is_active()
            && self.chat_ctx.poll_phase == ChatPollPhase::Unpolled
            && policy == BotChatPolicy::Enabled
        {
            self.trigger_enter_for_existing_bots();
        }
    }

    /// Sets the active map shortname (e.g. `"q3dm17"`) used in offline bot chat templates.
    pub(crate) fn set_chat_map_name(&mut self, map_name: &str) {
        let trimmed = map_name.trim();
        if !trimmed.is_empty() {
            trimmed.clone_into(&mut self.chat_ctx.map_name);
        }
    }

    /// Sets the local human player's display name used in offline bot chat variable expansion.
    pub(crate) fn set_chat_player_name(&mut self, player_name: &str) {
        let trimmed = player_name.trim();
        if !trimmed.is_empty() {
            trimmed.clone_into(&mut self.chat_ctx.player_name);
        }
    }

    /// Feeds a local human player's offline `say` message through `botfiles/rchat.c` so arena
    /// bots generate authentic character-specific replies on subsequent simulation steps.
    pub(crate) fn notify_player_chat(
        &mut self,
        player_name: &str,
        message: &str,
        gametype: i32,
        map_name: &str,
        now_ms: i32,
    ) {
        self.chat_ctx.last_time_ms = self.chat_ctx.last_time_ms.max(now_ms);
        self.chat_ctx.gametype = gametype;
        self.set_chat_map_name(map_name);
        self.set_chat_player_name(player_name);
        let participants = self.build_chat_participants(PlayerCombatPresence::Alive);
        self.chat.notify_player_chat(
            HUMAN_CHAT_SLOT,
            message,
            self.chat_ctx.gametype,
            &participants,
            now_ms,
        );
    }

    /// Read-only slice of all arena bots.
    pub(crate) fn bots(&self) -> &[ArenaBot] {
        &self.bots
    }

    /// Mutable slice of all arena bots.
    pub(crate) fn bots_mut(&mut self) -> &mut [ArenaBot] {
        &mut self.bots
    }

    /// Number of currently alive bots in the arena.
    pub(crate) fn live_bot_count(&self) -> usize {
        self.bots.iter().filter(|bot| bot.is_alive()).count()
    }

    /// Total frags awarded to the human player for eliminating bots.
    pub(crate) const fn player_frags(&self) -> i32 {
        self.player_frags
    }

    /// Extracted map spawn points.
    pub(crate) fn spawn_points(&self) -> &[SpawnPoint] {
        &self.spawns
    }

    /// Advances AI thinking, `bg_pmove::pmove` collision physics, LOS-gated bot shooting,
    /// 3-second dead-bot respawning, and authentic Q3A bot chat polling for one simulation frame.
    pub(crate) fn step(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        player_vel: [f32; 3],
        player_health: i32,
        clip: &ClipMap,
    ) -> BotStepOutcome {
        self.chat_ctx.last_time_ms = self.chat_ctx.last_time_ms.max(now_ms);
        self.sync_pre_step_player_life(player_health, now_ms);

        let mut outcome = BotStepOutcome::default();

        // 1. Respawn dead bots whose 3-second timer has elapsed at the furthest spawn from the player,
        //    and clear expired timed powerups on live bots.
        self.process_respawns(now_ms, player_origin, clip, &mut outcome);
        for bot in &mut self.bots {
            expire_player_powerups(&mut bot.ps, now_ms);
        }

        // 2. Think + pmove + shooting for each live bot against an immutable perception snapshot.
        let mut pending_bot_hits = Vec::new();
        let lethal_player_attacker = self.step_live_bots(
            now_ms,
            player_origin,
            player_vel,
            player_health,
            clip,
            &mut outcome,
            &mut pending_bot_hits,
        );

        let post_player_presence = if player_health.saturating_sub(outcome.player_damage_taken) > 0
        {
            PlayerCombatPresence::Alive
        } else {
            PlayerCombatPresence::Dead
        };

        // 3. Apply bot-vs-bot hits deferred from the per-bot loop.
        self.apply_pending_bot_hits(
            &pending_bot_hits,
            post_player_presence,
            now_ms,
            &mut outcome,
        );

        // 4. Notify bot chat if a bot fragged the local human player on this step, then drain chat.
        if let Some((killer_slot, weap_id)) = lethal_player_attacker
            && self.chat_ctx.player_life != PlayerLifePhase::DeathNotified
        {
            self.chat_ctx.player_life = PlayerLifePhase::DeathNotified;
            self.notify_chat_death(
                Some(killer_slot),
                HUMAN_CHAT_SLOT,
                mod_for_weapon_id(weap_id),
                PlayerCombatPresence::Dead,
                now_ms,
            );
        }
        outcome.chat_lines = self.poll_bot_chat_lines(post_player_presence, now_ms);

        outcome
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "per-frame live-bot loop threads player state, BSP ClipMap, outcome, and deferred hit buffer"
    )]
    fn step_live_bots(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        player_vel: [f32; 3],
        player_health: i32,
        clip: &ClipMap,
        outcome: &mut BotStepOutcome,
        pending_bot_hits: &mut Vec<PendingBotHit>,
    ) -> Option<(usize, usize)> {
        let snapshots = self.snapshot_bots();
        let waypoints = &self.waypoints;
        let mut lethal_player_attacker = None;

        for (bot_idx, bot) in self.bots.iter_mut().enumerate() {
            if !bot.is_alive() {
                continue;
            }
            let dmg_before = outcome.player_damage_taken;
            step_single_bot(
                bot,
                bot_idx,
                &snapshots,
                waypoints,
                now_ms,
                player_origin,
                player_vel,
                player_health,
                clip,
                outcome,
                pending_bot_hits,
            );
            if outcome.player_damage_taken > dmg_before {
                let weap_id = outcome
                    .bot_fire_events
                    .last()
                    .map_or_else(|| bot.active_weapon_id(), |ev| ev.weapon_id);
                self.chat_ctx.last_player_attacker =
                    Some((bot.chat_slot, mod_for_weapon_id(weap_id), now_ms));
                if player_health > 0
                    && dmg_before < player_health
                    && outcome.player_damage_taken >= player_health
                {
                    lethal_player_attacker = Some((bot.chat_slot, weap_id));
                }
            }
        }
        lethal_player_attacker
    }

    fn snapshot_bots(&self) -> Vec<BotSnapshot> {
        self.bots
            .iter()
            .map(|bot| BotSnapshot {
                id: bot.id,
                entity_num: bot.entity_num(),
                origin: bot.ps.origin,
                velocity: bot.ps.velocity,
                health: bot.ps.stats[STAT_HEALTH],
                alive: bot.is_alive(),
            })
            .collect()
    }

    fn apply_pending_bot_hits(
        &mut self,
        pending_bot_hits: &[PendingBotHit],
        player_presence: PlayerCombatPresence,
        now_ms: i32,
        outcome: &mut BotStepOutcome,
    ) {
        for &hit in pending_bot_hits {
            let victim_killed = if let Some(victim) = self.bots.get_mut(hit.victim_idx) {
                if !victim.is_alive() {
                    continue;
                }
                let killed =
                    apply_damage_to_bot(victim, hit.damage, hit.knockback, hit.dir, 0, now_ms);
                killed.then(|| (victim.name.clone(), victim.chat_slot))
            } else {
                None
            };
            if let Some((name, victim_slot)) = victim_killed {
                outcome.fragged_bots.push(name);
                self.award_frag(FragAttribution::Bot(hit.attacker_idx));
                let attacker_slot = self.bots.get(hit.attacker_idx).map(|b| b.chat_slot);
                self.notify_chat_death(
                    attacker_slot,
                    victim_slot,
                    mod_for_weapon_id(hit.weapon_id),
                    player_presence,
                    now_ms,
                );
            }
        }
    }

    /// Tests a player hitscan segment (`start` -> `end`) against all live bots' AABBs,
    /// applying `damage` to the closest intersected bot, killing it if health reaches `<= 0`,
    /// awarding a player frag, and scheduling a 3-second respawn.
    pub(crate) fn apply_hitscan_ray(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        damage: i32,
        now_ms: i32,
    ) -> Option<BotHitResult> {
        if damage <= 0 {
            return None;
        }

        let mut closest: Option<(usize, f32, [f32; 3])> = None;
        for (idx, bot) in self.bots.iter().enumerate() {
            if !bot.is_alive() {
                continue;
            }
            let (mins, maxs) = bot.aabb();
            if let Some((t, hit_pos)) = ray_segment_aabb_hit(start, end, mins, maxs) {
                let is_closer = closest.is_none_or(|(_, best_t, _)| t < best_t);
                if is_closer {
                    closest = Some((idx, t, hit_pos));
                }
            }
        }

        let (bot_idx, _, hit_pos) = closest?;
        let dir = vector_subtract(&end, &start);
        let killed = apply_damage_to_bot(&mut self.bots[bot_idx], damage, damage, dir, 0, now_ms);
        if killed {
            self.award_frag(FragAttribution::Player);
            let victim_slot = self.bots[bot_idx].chat_slot;
            self.notify_chat_death(
                Some(HUMAN_CHAT_SLOT),
                victim_slot,
                mod_for_hitscan_damage(damage),
                PlayerCombatPresence::Alive,
                now_ms,
            );
        }

        Some(BotHitResult {
            bot_id: self.bots[bot_idx].id,
            bot_name: self.bots[bot_idx].name.clone(),
            hit_pos,
            killed,
        })
    }

    /// Scans along a `131_072`-unit ray from `eye` in direction `forward`
    /// (`CG_ScanForCrosshairEntity`, `code/cgame/cg_draw.c`), returning the display name of the
    /// closest living, non-invisible, non-fogged bot in front of any `CONTENTS_SOLID` world wall.
    pub(crate) fn scan_crosshair_target(
        &self,
        eye: [f32; 3],
        forward: [f32; 3],
        clip: Option<&ClipMap>,
        now_ms: i32,
    ) -> Option<&str> {
        const CROSSHAIR_SCAN_RANGE: f32 = 131_072.0;

        if !eye.iter().all(|c| c.is_finite()) || !forward.iter().all(|c| c.is_finite()) {
            return None;
        }
        let (fwd_len, fwd_dir) = vector_normalize2(&forward);
        if fwd_len <= 1.0e-6_f32 {
            return None;
        }
        let end = vector_ma(&eye, CROSSHAIR_SCAN_RANGE, &fwd_dir);

        let wall_frac = if let Some(cm) = clip {
            let tr = box_trace(cm, eye, end, [0.0; 3], [0.0; 3], 0, CONTENTS_SOLID, false);
            if tr.startsolid || tr.allsolid {
                return None;
            }
            tr.fraction
        } else {
            1.0_f32
        };

        let mut closest: Option<(&str, f32, [f32; 3])> = None;
        for bot in &self.bots {
            if !bot.is_alive() {
                continue;
            }
            if bot.ps.powerups[PW_INVIS] > 0 && bot.ps.powerups[PW_INVIS] > now_ms {
                continue;
            }
            let (mins, maxs) = bot.aabb();
            let Some((t, hit_pos)) = ray_segment_aabb_hit(eye, end, mins, maxs) else {
                continue;
            };
            if t >= wall_frac {
                continue;
            }
            if closest.is_none_or(|(_, best_t, _)| t < best_t) {
                closest = Some((bot.name.as_str(), t, hit_pos));
            }
        }

        let (target_name, _, hit_pos) = closest?;
        if let Some(cm) = clip
            && (cm.point_contents(hit_pos, 0) & CONTENTS_FOG) != 0
        {
            return None;
        }
        Some(target_name)
    }

    /// Returns world-space AABBs of all currently alive bots for direct projectile collision.
    pub(crate) fn live_target_boxes(&self) -> Vec<ProjectileTargetBox> {
        self.bots
            .iter()
            .filter(|bot| bot.is_alive())
            .map(|bot| {
                let (mins, maxs) = bot.aabb();
                ProjectileTargetBox {
                    target_id: bot.id,
                    mins,
                    maxs,
                }
            })
            .collect()
    }

    /// Applies direct impact damage (e.g. direct Rocket/Grenade/Plasma/BFG hit) to the bot
    /// matching `bot_id`, honoring knockback, Battle Suit protection, and frag scoring.
    pub(crate) fn apply_direct_damage(
        &mut self,
        bot_id: usize,
        damage: i32,
        dir: [f32; 3],
        now_ms: i32,
    ) -> Option<BotHitResult> {
        if damage <= 0 {
            return None;
        }
        let bot_idx = self
            .bots
            .iter()
            .position(|bot| bot.id == bot_id && bot.is_alive())?;
        let killed = apply_damage_to_bot(&mut self.bots[bot_idx], damage, damage, dir, 0, now_ms);
        if killed {
            self.award_frag(FragAttribution::Player);
            let victim_slot = self.bots[bot_idx].chat_slot;
            self.notify_chat_death(
                Some(HUMAN_CHAT_SLOT),
                victim_slot,
                mod_for_direct_damage(damage),
                PlayerCombatPresence::Alive,
                now_ms,
            );
        }
        Some(BotHitResult {
            bot_id: self.bots[bot_idx].id,
            bot_name: self.bots[bot_idx].name.clone(),
            hit_pos: self.bots[bot_idx].ps.origin,
            killed,
        })
    }

    /// Applies Q3A radial splash damage (`g_combat::radius_damage_points` + `can_damage` LOS +
    /// `compute_damage` knockback) from an explosion at `origin` to every live bot within `radius`.
    #[cfg(test)]
    pub(crate) fn apply_splash_damage(
        &mut self,
        origin: [f32; 3],
        radius: f32,
        max_damage: i32,
        clip: &ClipMap,
        now_ms: i32,
    ) -> Vec<BotHitResult> {
        self.apply_splash_damage_excluding(origin, radius, max_damage, None, clip, now_ms)
    }

    /// Applies Q3A radial splash damage to every live bot within `radius`, optionally excluding
    /// a direct-hit `exclude_bot_id` (`G_RadiusDamage(..., ignore)` in `g_missile.c`).
    pub(crate) fn apply_splash_damage_excluding(
        &mut self,
        origin: [f32; 3],
        radius: f32,
        max_damage: i32,
        exclude_bot_id: Option<usize>,
        clip: &ClipMap,
        now_ms: i32,
    ) -> Vec<BotHitResult> {
        if max_damage <= 0 || radius <= 0.0_f32 || !radius.is_finite() {
            return Vec::new();
        }

        let mut results = Vec::new();
        let max_damage_f = i32_to_f32(max_damage);
        let mut host = ClipMapHost::new(clip);

        for bot_idx in 0..self.bots.len() {
            if !self.bots[bot_idx].is_alive() {
                continue;
            }
            if exclude_bot_id == Some(self.bots[bot_idx].id) {
                continue;
            }
            let bot_origin = self.bots[bot_idx].ps.origin;
            let Some((points, dir)) =
                radius_damage_points(origin, bot_origin, BOT_MINS, BOT_MAXS, max_damage_f, radius)
            else {
                continue;
            };

            let (absmin, absmax) = self.bots[bot_idx].aabb();
            let ent_num = self.bots[bot_idx].entity_num();
            if !can_damage(&mut host, ent_num, absmin, absmax, origin) {
                continue;
            }

            let dmg_points = f32_to_i32_trunc(points);
            if dmg_points <= 0 {
                continue;
            }

            let killed = apply_damage_to_bot(
                &mut self.bots[bot_idx],
                dmg_points,
                dmg_points,
                dir,
                DAMAGE_RADIUS,
                now_ms,
            );
            if killed {
                self.award_frag(FragAttribution::Player);
                let victim_slot = self.bots[bot_idx].chat_slot;
                self.notify_chat_death(
                    Some(HUMAN_CHAT_SLOT),
                    victim_slot,
                    MOD_ROCKET_SPLASH,
                    PlayerCombatPresence::Alive,
                    now_ms,
                );
            }

            results.push(BotHitResult {
                bot_id: self.bots[bot_idx].id,
                bot_name: self.bots[bot_idx].name.clone(),
                hit_pos: self.bots[bot_idx].ps.origin,
                killed,
            });
        }

        results
    }

    /// Submits articulated 3-part MD3 models (`lower.md3`, `upper.md3` via `tag_torso`,
    /// `head.md3` via `tag_head`) and held weapon MD3 (`tag_weapon`) for every live bot,
    /// dynamically registering and caching each bot's `CharacterModelRig` on demand.
    pub(crate) fn submit_to_renderer<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &mut BotModelAssets,
        now_ms: i32,
    ) {
        self.submit_to_renderer_with_shadows(renderer, assets, now_ms, None, ShadowMode::Off);
    }

    /// Submit all alive arena bots together with authentic `cg_shadows` floor decals /
    /// stencil or projected shadow flags (`CG_PlayerShadow`).
    pub(crate) fn submit_to_renderer_with_shadows<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &mut BotModelAssets,
        now_ms: i32,
        clip: Option<&ClipMap>,
        shadow_mode: ShadowMode,
    ) {
        for bot in &self.bots {
            if !bot.is_alive() {
                continue;
            }
            let model_spec = bot.model_spec();
            let Some(rig) = assets.ensure_rig(renderer, &model_spec) else {
                continue;
            };
            if !rig.parts.lower_model.is_valid() {
                continue;
            }
            submit_articulated_bot(renderer, bot, rig, assets, now_ms, clip, shadow_mode);
        }
    }

    fn process_respawns(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        clip: &ClipMap,
        outcome: &mut BotStepOutcome,
    ) {
        if self.spawns.is_empty() {
            return;
        }
        for bot in &mut self.bots {
            let Some(respawn_at) = bot.respawn_at_ms else {
                continue;
            };
            if now_ms < respawn_at {
                continue;
            }
            let spawn = select_furthest_spawn(&self.spawns, player_origin);
            let clear_origin = ensure_clear_spawn_origin(spawn.origin, clip);
            let cleared_spawn = SpawnPoint {
                origin: clear_origin,
                yaw: spawn.yaw,
            };
            bot.ps = build_bot_player_state(bot.id, cleared_spawn, now_ms);
            bot.brain.reset();
            bot.respawn_at_ms = None;
            bot.pain_flash_until_ms = 0;
            bot.next_fire_ms = now_ms.saturating_add(SPAWN_FIRE_GRACE_MS);
            bot.patrol_retarget_ms = now_ms.saturating_add(PATROL_RETARGET_INTERVAL_MS);
            outcome.bot_respawns.push(bot.ps.origin);
        }
    }

    fn award_frag(&mut self, attribution: FragAttribution) {
        match attribution {
            FragAttribution::Player => {
                self.player_frags = self.player_frags.saturating_add(1);
            }
            FragAttribution::Bot(attacker_idx) => {
                if let Some(attacker) = self.bots.get_mut(attacker_idx) {
                    attacker.frags = attacker.frags.saturating_add(1);
                }
            }
        }
    }

    fn allocate_bot_chat_slot(&self) -> usize {
        (1..MAX_CLIENTS)
            .find(|&candidate| !self.bots.iter().any(|bot| bot.chat_slot == candidate))
            .unwrap_or(MAX_CLIENTS)
    }

    fn register_existing_bots_for_chat(&mut self) {
        let now_ms = self.chat_ctx.last_time_ms;
        let registrations: Vec<(usize, String, String, f32)> = self
            .bots
            .iter()
            .filter(|bot| bot.chat_slot > HUMAN_CHAT_SLOT && bot.chat_slot < MAX_CLIENTS)
            .map(|bot| (bot.chat_slot, bot.name.clone(), bot.model_spec(), bot.skill))
            .collect();

        for (slot, name, model_spec, skill) in registrations {
            let _ = self
                .chat
                .register_bot(slot, &name, &model_spec, skill, now_ms);
        }
        self.trigger_enter_for_existing_bots();
    }

    fn trigger_enter_for_existing_bots(&mut self) {
        if !self.chat.is_active() {
            return;
        }
        let now_ms = self.chat_ctx.last_time_ms;
        let participants = self.build_chat_participants(PlayerCombatPresence::Alive);
        let slots: Vec<usize> = self
            .bots
            .iter()
            .map(|bot| bot.chat_slot)
            .filter(|&slot| slot > HUMAN_CHAT_SLOT && slot < MAX_CLIENTS)
            .collect();
        for slot in slots {
            self.chat.trigger_enter_game(
                slot,
                self.chat_ctx.gametype,
                &self.chat_ctx.map_name,
                &participants,
                now_ms,
            );
        }
    }

    fn sync_pre_step_player_life(&mut self, player_health: i32, now_ms: i32) {
        if player_health > 0 {
            self.chat_ctx.player_life = PlayerLifePhase::Alive;
            return;
        }
        if self.chat_ctx.player_life == PlayerLifePhase::Alive {
            self.chat_ctx.player_life = PlayerLifePhase::DeathNotified;
            let (killer, mod_id) = self
                .chat_ctx
                .last_player_attacker
                .filter(|&(_, _, hit_ms)| {
                    now_ms.saturating_sub(hit_ms) <= RECENT_BOT_HIT_ATTRIBUTION_MS
                })
                .map_or((None, MOD_SUICIDE), |(slot, mod_id, _)| {
                    (Some(slot), mod_id)
                });
            self.notify_chat_death(
                killer,
                HUMAN_CHAT_SLOT,
                mod_id,
                PlayerCombatPresence::Dead,
                now_ms,
            );
        }
    }

    fn notify_chat_death(
        &mut self,
        killer: Option<usize>,
        victim: usize,
        mod_id: i32,
        player_presence: PlayerCombatPresence,
        now_ms: i32,
    ) {
        if !self.chat.is_active() {
            return;
        }
        self.chat_ctx.last_time_ms = self.chat_ctx.last_time_ms.max(now_ms);
        let participants = self.build_chat_participants(player_presence);
        self.chat.notify_death(
            killer,
            victim,
            mod_id,
            self.chat_ctx.gametype,
            &participants,
            now_ms,
        );
    }

    fn poll_bot_chat_lines(
        &mut self,
        player_presence: PlayerCombatPresence,
        now_ms: i32,
    ) -> Vec<String> {
        if !self.chat.is_active() {
            return Vec::new();
        }
        self.chat_ctx.poll_phase = ChatPollPhase::Polled;
        let participants = self.build_chat_participants(player_presence);
        let ready = self.chat.poll_frame(
            self.chat_ctx.gametype,
            &self.chat_ctx.map_name,
            &participants,
            now_ms,
        );
        ready
            .iter()
            .filter_map(|utterance| self.format_outbound_chat(utterance))
            .collect()
    }

    fn format_outbound_chat(&self, utterance: &OutboundBotChat) -> Option<String> {
        let bot = self
            .bots
            .iter()
            .find(|bot| bot.chat_slot == utterance.bot_slot)?;
        Some(format!("{}^7: ^2{}", bot.name, utterance.message))
    }

    fn build_chat_participants(
        &self,
        player_presence: PlayerCombatPresence,
    ) -> Vec<ActiveChatParticipant> {
        let mut participants = Vec::with_capacity(self.bots.len().saturating_add(1));
        let stripped_player = strip_q3_color_codes(self.chat_ctx.player_name.trim());
        let clean_player = if stripped_player.is_empty() {
            DEFAULT_OFFLINE_PLAYER_NAME.to_owned()
        } else {
            stripped_player
        };
        participants.push(ActiveChatParticipant {
            slot: HUMAN_CHAT_SLOT,
            clean_name: clean_player,
            score: self.player_frags,
            in_combat: false,
        });

        for bot in &self.bots {
            if bot.chat_slot == HUMAN_CHAT_SLOT || bot.chat_slot >= MAX_CLIENTS {
                continue;
            }
            let stripped_bot = strip_q3_color_codes(bot.name.trim());
            let in_combat = bot.is_alive()
                && bot.brain.current_enemy().is_some_and(|enemy_ent| {
                    if enemy_ent == HUMAN_PLAYER_ENTITY_NUM {
                        player_presence == PlayerCombatPresence::Alive
                    } else {
                        self.bots
                            .iter()
                            .any(|other| other.is_alive() && other.entity_num() == enemy_ent)
                    }
                });
            participants.push(ActiveChatParticipant {
                slot: bot.chat_slot,
                clean_name: if stripped_bot.is_empty() {
                    "Bot".to_owned()
                } else {
                    stripped_bot
                },
                score: bot.frags,
                in_combat,
            });
        }
        participants
    }
}

const fn mod_for_weapon_id(weapon_id: usize) -> i32 {
    match weapon_id {
        WP_GAUNTLET => MOD_GAUNTLET,
        WP_SHOTGUN => MOD_SHOTGUN,
        WP_GRENADE_LAUNCHER => MOD_GRENADE,
        WP_ROCKET_LAUNCHER => MOD_ROCKET,
        WP_LIGHTNING => MOD_LIGHTNING,
        WP_RAILGUN => MOD_RAILGUN,
        WP_PLASMAGUN => MOD_PLASMA,
        WP_BFG => MOD_BFG,
        _ => MOD_MACHINEGUN,
    }
}

const fn mod_for_hitscan_damage(damage: i32) -> i32 {
    match damage {
        50 | 150 => MOD_GAUNTLET,
        8 | 24 => MOD_LIGHTNING,
        10 | 30 => MOD_SHOTGUN,
        d if d >= 90 => MOD_RAILGUN,
        _ => MOD_MACHINEGUN,
    }
}

const fn mod_for_direct_damage(damage: i32) -> i32 {
    if damage <= 25 { MOD_PLASMA } else { MOD_ROCKET }
}

fn extract_map_spawns_and_waypoints(
    entity_string: &str,
    gametype: i32,
) -> (Vec<SpawnPoint>, Vec<[f32; 3]>) {
    let entities = parse_entity_lump(entity_string);
    let mut dm_spawns = Vec::new();
    let mut fallback_spawns = Vec::new();
    let mut waypoints = Vec::new();

    for vars in &entities {
        if !should_spawn_entity_for_gametype(vars, gametype) {
            continue;
        }
        let Some(classname) = vars.get("classname") else {
            continue;
        };
        let (origin, has_origin) = spawn_vector(vars, "origin", "0 0 0");
        if !has_origin {
            continue;
        }
        if classname.eq_ignore_ascii_case("info_player_deathmatch") {
            let (yaw, _) = spawn_float(vars, "angle", "0");
            dm_spawns.push(SpawnPoint { origin, yaw });
            waypoints.push(origin);
        } else if classname.eq_ignore_ascii_case("info_player_start") {
            let (yaw, _) = spawn_float(vars, "angle", "0");
            fallback_spawns.push(SpawnPoint { origin, yaw });
        } else if classname.starts_with("weapon_")
            || classname.starts_with("item_")
            || classname.starts_with("ammo_")
        {
            waypoints.push(origin);
        }
    }

    let spawns = if dm_spawns.is_empty() {
        for sp in &fallback_spawns {
            waypoints.push(sp.origin);
        }
        fallback_spawns
    } else {
        dm_spawns
    };

    (spawns, waypoints)
}

fn build_bot_player_state(bot_id: usize, spawn: SpawnPoint, now_ms: i32) -> PlayerState {
    let mut ps = PlayerState {
        command_time: now_ms,
        pm_type: PM_NORMAL,
        origin: spawn.origin,
        velocity: [0.0; 3],
        gravity: BOT_GRAVITY,
        speed: BOT_MOVE_SPEED,
        ground_entity_num: ENTITYNUM_NONE,
        client_num: i32::try_from(bot_id).unwrap_or(0).saturating_add(1),
        weapon: i32::try_from(WP_MACHINEGUN).unwrap_or(2),
        weaponstate: WEAPON_READY,
        viewangles: [0.0, spawn.yaw, 0.0],
        viewheight: 26,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = BOT_SPAWN_HEALTH;
    ps.stats[STAT_MAX_HEALTH] = BOT_SPAWN_HEALTH;
    ps.stats[STAT_ARMOR] = 0;
    ps.stats[STAT_WEAPONS] = BOT_OWNED_WEAPONS_MASK;
    ps.ammo[WP_GAUNTLET] = -1;
    ps.ammo[WP_MACHINEGUN] = 100;
    ps.ammo[WP_ROCKET_LAUNCHER] = 10;
    ps.ammo[WP_RAILGUN] = 5;
    ps
}

fn ensure_clear_spawn_origin(origin: [f32; 3], clip: &ClipMap) -> [f32; 3] {
    let check = box_trace(
        clip,
        origin,
        origin,
        BOT_MINS,
        BOT_MAXS,
        0,
        BOT_PMOVE_MASK,
        false,
    );
    if !check.startsolid && !check.allsolid {
        return origin;
    }
    let lifted = [origin[0], origin[1], origin[2] + 9.0_f32];
    let lifted_check = box_trace(
        clip,
        lifted,
        lifted,
        BOT_MINS,
        BOT_MAXS,
        0,
        BOT_PMOVE_MASK,
        false,
    );
    if !lifted_check.startsolid && !lifted_check.allsolid {
        lifted
    } else {
        origin
    }
}

fn select_furthest_spawn(spawns: &[SpawnPoint], player_origin: [f32; 3]) -> SpawnPoint {
    let mut best = spawns[0];
    let mut best_dist_sq = -1.0_f32;
    for &spawn in spawns {
        let delta = vector_subtract(&spawn.origin, &player_origin);
        let dist_sq = vector_length_squared(&delta);
        if dist_sq > best_dist_sq {
            best_dist_sq = dist_sq;
            best = spawn;
        }
    }
    best
}

fn build_perception(
    bot: &ArenaBot,
    snapshots: &[BotSnapshot],
    waypoints: &[[f32; 3]],
    now_ms: i32,
    player_origin: [f32; 3],
    player_vel: [f32; 3],
    player_health: i32,
) -> BotWorldPerception {
    let mut enemies = Vec::with_capacity(snapshots.len());

    let to_player = vector_subtract(&player_origin, &bot.ps.origin);
    let player_dist = vector_length(&to_player);
    if player_health > 0 && player_dist <= MAX_BOT_SIGHT_RANGE {
        enemies.push(BotEnemyObservation {
            entity_num: HUMAN_PLAYER_ENTITY_NUM,
            origin: player_origin,
            velocity: player_vel,
            visible: true,
            health_estimate: player_health,
            distance: player_dist,
            last_seen_ms: now_ms,
        });
    }

    for other in snapshots {
        if other.id == bot.id || !other.alive {
            continue;
        }
        let delta = vector_subtract(&other.origin, &bot.ps.origin);
        let dist = vector_length(&delta);
        if dist <= MAX_BOT_SIGHT_RANGE {
            enemies.push(BotEnemyObservation {
                entity_num: other.entity_num,
                origin: other.origin,
                velocity: other.velocity,
                visible: true,
                health_estimate: other.health,
                distance: dist,
                last_seen_ms: now_ms,
            });
        }
    }

    let ltg_goal = if waypoints.is_empty() {
        None
    } else {
        let target = waypoints[bot.patrol_target_idx % waypoints.len()];
        Some(BotGoalTarget {
            origin: target,
            item_importance: 50.0,
            is_nearby: false,
        })
    };

    BotWorldPerception {
        origin: bot.ps.origin,
        velocity: bot.ps.velocity,
        viewangles: bot.ps.viewangles,
        health: bot.ps.stats[STAT_HEALTH],
        armor: bot.ps.stats[STAT_ARMOR],
        weapon: bot.active_weapon_id(),
        weapons_mask: bot.ps.stats[STAT_WEAPONS],
        ammo: bot.ps.ammo,
        now_ms,
        enemies,
        ltg_goal,
        nbg_goal: None,
        in_intermission: false,
    }
}

fn resolve_fire_target(
    current_enemy: Option<i32>,
    player_origin: [f32; 3],
    player_health: i32,
    snapshots: &[BotSnapshot],
) -> Option<(ShotTarget, [f32; 3])> {
    let enemy_ent = current_enemy?;
    if enemy_ent == HUMAN_PLAYER_ENTITY_NUM {
        if player_health > 0 {
            return Some((ShotTarget::HumanPlayer, player_origin));
        }
        return None;
    }
    snapshots
        .iter()
        .find(|snap| snap.alive && snap.entity_num == enemy_ent)
        .map(|snap| (ShotTarget::OtherBot(snap.id), snap.origin))
}

fn visible_aim_point(
    bot_eye: [f32; 3],
    target_origin: [f32; 3],
    clip: &ClipMap,
) -> Option<[f32; 3]> {
    let candidates = [
        [target_origin[0], target_origin[1], target_origin[2] + 8.0],
        [target_origin[0], target_origin[1], target_origin[2] + 20.0],
        target_origin,
    ];
    for point in candidates {
        let trace = box_trace(
            clip,
            bot_eye,
            point,
            [0.0; 3],
            [0.0; 3],
            0,
            CONTENTS_SOLID,
            false,
        );
        if !trace.startsolid && !trace.allsolid && trace.fraction >= 1.0_f32 {
            return Some(point);
        }
    }
    None
}

#[expect(
    clippy::too_many_arguments,
    reason = "shot resolution threads shooter state, target geometry, clock, ClipMap, and outcome accumulators"
)]
fn resolve_bot_shot(
    bot: &mut ArenaBot,
    attacker_idx: usize,
    weapon_id: usize,
    shot_target: ShotTarget,
    target_origin: [f32; 3],
    aim_point: [f32; 3],
    now_ms: i32,
    clip: &ClipMap,
    outcome: &mut BotStepOutcome,
    pending_bot_hits: &mut Vec<PendingBotHit>,
) {
    let spec = weapon_combat_spec(weapon_id);
    bot.next_fire_ms = now_ms.saturating_add(spec.cooldown_ms);
    bot.last_fire_ms = now_ms;

    let bot_eye = bot.eye_position();
    let (forward, right, up) = angle_vectors(&bot.ps.viewangles);
    let muzzle = vector_ma(
        &vector_ma(
            &vector_ma(&bot_eye, MUZZLE_FORWARD_OFFSET, &forward),
            4.0_f32,
            &right,
        ),
        -3.0_f32,
        &up,
    );

    let to_target = vector_subtract(&aim_point, &bot_eye);
    let (dist, aim_dir) = vector_normalize2(&to_target);

    // Skill-scaled accuracy with gentle distance attenuation.
    let dist_factor = (1.0_f32 - dist / 2_400.0_f32).clamp(0.35_f32, 1.0_f32);
    let hit_chance = (bot.skill_profile.aim_accuracy * dist_factor).clamp(0.10_f32, 0.95_f32);
    let roll = q_random(&mut bot.rng_seed);

    let quad_fired = bot.ps.powerups[PW_QUAD] > now_ms;
    let shot_damage = if quad_fired {
        spec.damage.saturating_mul(3)
    } else {
        spec.damage
    };
    let shot_knockback = if quad_fired {
        spec.knockback.saturating_mul(3)
    } else {
        spec.knockback
    };

    let (visual_target, hit_wall_normal) = if roll < hit_chance {
        let dir = vector_subtract(&target_origin, &bot.ps.origin);
        match shot_target {
            ShotTarget::HumanPlayer => {
                let dmg = compute_damage(
                    1_000,
                    0,
                    shot_damage,
                    shot_knockback,
                    dir,
                    0,
                    DEFAULT_PLAYER_MASS,
                );
                let taken = dmg.health_delta.saturating_neg();
                outcome.player_damage_taken = outcome.player_damage_taken.saturating_add(taken);
                outcome.player_knockback =
                    vector_add(&outcome.player_knockback, &dmg.knockback_vel);
            }
            ShotTarget::OtherBot(victim_idx) => {
                pending_bot_hits.push(PendingBotHit {
                    attacker_idx,
                    victim_idx,
                    weapon_id,
                    damage: shot_damage,
                    knockback: shot_knockback,
                    dir,
                });
            }
        }
        (aim_point, None)
    } else {
        // Missed shot: deflect laterally/vertically proportional to inaccuracy and trace to world.
        let inaccuracy = (1.0_f32 - bot.skill_profile.aim_accuracy).clamp(0.05_f32, 1.0_f32);
        let side = perpendicular_vector(&aim_dir);
        let up_perp = cross_product(&aim_dir, &side);
        let jitter_scale = (24.0_f32 + dist * 0.08_f32) * inaccuracy;
        let offset_side = q_crandom(&mut bot.rng_seed) * jitter_scale;
        let offset_up = q_crandom(&mut bot.rng_seed) * jitter_scale * 0.6_f32;
        let miss_end = vector_ma(
            &vector_ma(
                &vector_ma(&bot_eye, dist + 256.0_f32, &aim_dir),
                offset_side,
                &side,
            ),
            offset_up,
            &up_perp,
        );
        let tr = box_trace(
            clip,
            muzzle,
            miss_end,
            [0.0; 3],
            [0.0; 3],
            0,
            CONTENTS_SOLID,
            false,
        );
        let wall_normal =
            (tr.fraction < 1.0 && !tr.startsolid && (tr.surface_flags & SURF_NOIMPACT) == 0)
                .then_some(tr.plane.normal);
        (tr.endpos, wall_normal)
    };

    outcome.bot_fire_events.push(BotShotVisual {
        bot_id: bot.id,
        muzzle,
        target: visual_target,
        hit_wall_normal,
        weapon_id,
        sound_path: spec.sound_path,
        quad_fired,
    });
}

fn apply_damage_to_bot(
    bot: &mut ArenaBot,
    damage: i32,
    knockback: i32,
    dir: [f32; 3],
    dflags: i32,
    now_ms: i32,
) -> bool {
    let has_battlesuit = bot.ps.powerups[PW_BATTLESUIT] > now_ms;
    let effective_damage = if has_battlesuit {
        if (dflags & DAMAGE_RADIUS) != 0 {
            0
        } else {
            (damage / 2).max(1)
        }
    } else {
        damage
    };
    let dmg = compute_damage(
        bot.ps.stats[STAT_HEALTH],
        bot.ps.stats[STAT_ARMOR],
        effective_damage,
        knockback,
        dir,
        dflags,
        DEFAULT_PLAYER_MASS,
    );

    bot.ps.stats[STAT_HEALTH] = bot.ps.stats[STAT_HEALTH].saturating_add(dmg.health_delta);
    bot.ps.stats[STAT_ARMOR] = bot.ps.stats[STAT_ARMOR]
        .saturating_add(dmg.armor_delta)
        .max(0);
    bot.ps.velocity = vector_add(&bot.ps.velocity, &dmg.knockback_vel);
    bot.pain_flash_until_ms = now_ms.saturating_add(BOT_PAIN_FLASH_MS);

    if dmg.killed {
        bot.ps.pm_type = PM_DEAD;
        bot.ps.stats[STAT_HEALTH] = bot.ps.stats[STAT_HEALTH].min(0);
        bot.deaths = bot.deaths.saturating_add(1);
        bot.respawn_at_ms = Some(now_ms.saturating_add(BOT_RESPAWN_DELAY_MS));
    }
    dmg.killed
}

const fn weapon_combat_spec(weapon_id: usize) -> WeaponCombatSpec {
    match weapon_id {
        WP_GAUNTLET => WeaponCombatSpec {
            cooldown_ms: 400,
            damage: GAUNTLET_DAMAGE,
            knockback: 40,
            sound_path: "sound/weapons/melee/fstatck.wav",
        },
        WP_SHOTGUN => WeaponCombatSpec {
            cooldown_ms: 1_000,
            damage: DEFAULT_SHOTGUN_DAMAGE * 4,
            knockback: 40,
            sound_path: "sound/weapons/shotgun/sshotf1b.wav",
        },
        WP_GRENADE_LAUNCHER => WeaponCombatSpec {
            cooldown_ms: 800,
            damage: 45,
            knockback: 60,
            sound_path: "sound/weapons/grenade/grenlf1a.wav",
        },
        WP_ROCKET_LAUNCHER => WeaponCombatSpec {
            cooldown_ms: 800,
            damage: 45,
            knockback: 75,
            sound_path: "sound/weapons/rocket/rocklf1a.wav",
        },
        WP_LIGHTNING => WeaponCombatSpec {
            cooldown_ms: 50,
            damage: LIGHTNING_DAMAGE,
            knockback: 10,
            sound_path: "sound/weapons/lightning/lg_fire.wav",
        },
        WP_RAILGUN => WeaponCombatSpec {
            cooldown_ms: 1_500,
            damage: 60,
            knockback: 80,
            sound_path: "sound/weapons/railgun/railgf1a.wav",
        },
        WP_PLASMAGUN => WeaponCombatSpec {
            cooldown_ms: 100,
            damage: 15,
            knockback: 15,
            sound_path: "sound/weapons/plasma/hyprbf1a.wav",
        },
        WP_BFG => WeaponCombatSpec {
            cooldown_ms: 200,
            damage: 50,
            knockback: 70,
            sound_path: "sound/weapons/bfg/bfg_fire.wav",
        },
        _ => WeaponCombatSpec {
            cooldown_ms: 100,
            damage: MACHINEGUN_DAMAGE,
            knockback: 10,
            sound_path: "sound/weapons/machinegun/machgf1b.wav",
        },
    }
}

/// Slab-method segment-vs-AABB intersection (`t in [0.0, 1.0]`).
fn ray_segment_aabb_hit(
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<(f32, [f32; 3])> {
    if !start.iter().all(|c| c.is_finite()) || !end.iter().all(|c| c.is_finite()) {
        return None;
    }

    let dir = vector_subtract(&end, &start);
    let mut t_min = 0.0_f32;
    let mut t_max = 1.0_f32;

    for axis in 0..3 {
        let d = dir[axis];
        if d.abs() < 1.0e-6_f32 {
            if start[axis] < mins[axis] || start[axis] > maxs[axis] {
                return None;
            }
        } else {
            let inv_d = 1.0_f32 / d;
            let mut t1 = (mins[axis] - start[axis]) * inv_d;
            let mut t2 = (maxs[axis] - start[axis]) * inv_d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return None;
            }
        }
    }

    let hit_t = t_min.clamp(0.0_f32, 1.0_f32);
    let hit_pos = [
        start[0] + dir[0] * hit_t,
        start[1] + dir[1] * hit_t,
        start[2] + dir[2] * hit_t,
    ];
    Some((hit_t, hit_pos))
}

/// Authentic Q3A `animation.cfg` frame tables (lower frame offsets already shifted by torso count).
fn anim_frames_for_model(model_name: &str) -> ModelAnimFrames {
    match model_name.to_ascii_lowercase().as_str() {
        "visor" => ModelAnimFrames {
            torso_stand: 151,
            torso_attack_start: 130,
            torso_attack_len: 6,
            legs_idle_start: 157,
            legs_idle_len: 10,
            legs_run_start: 110,
            legs_run_len: 9,
            legs_jump_start: 139,
        },
        "anarki" => ModelAnimFrames {
            torso_stand: 144,
            torso_attack_start: 123,
            torso_attack_len: 6,
            legs_idle_start: 202,
            legs_idle_len: 14,
            legs_run_start: 112,
            legs_run_len: 26,
            legs_jump_start: 161,
        },
        "major" => ModelAnimFrames {
            torso_stand: 153,
            torso_attack_start: 132,
            torso_attack_len: 6,
            legs_idle_start: 185,
            legs_idle_len: 10,
            legs_run_start: 128,
            legs_run_len: 10,
            legs_jump_start: 158,
        },
        "crash" => ModelAnimFrames {
            torso_stand: 131,
            torso_attack_start: 110,
            torso_attack_len: 6,
            legs_idle_start: 168,
            legs_idle_len: 13,
            legs_run_start: 103,
            legs_run_len: 10,
            legs_jump_start: 133,
        },
        _ => ModelAnimFrames {
            // Sarge defaults
            torso_stand: 151,
            torso_attack_start: 130,
            torso_attack_len: 6,
            legs_idle_start: 166,
            legs_idle_len: 10,
            legs_run_start: 110,
            legs_run_len: 11,
            legs_jump_start: 141,
        },
    }
}

fn select_legs_frame(bot: &ArenaBot, anim: ModelAnimFrames, now_ms: i32) -> i32 {
    let legs_anim = bot.ps.legs_anim & !ANIM_TOGGLEBIT;
    let xy_speed_sq =
        bot.ps.velocity[0] * bot.ps.velocity[0] + bot.ps.velocity[1] * bot.ps.velocity[1];

    if legs_anim == ANIM_LEGS_JUMP || legs_anim == ANIM_LEGS_JUMPB {
        return anim.legs_jump_start;
    }
    if legs_anim == ANIM_LEGS_RUN || legs_anim == ANIM_LEGS_BACK || xy_speed_sq > 100.0_f32 {
        let step = (now_ms.max(0) / 50) % anim.legs_run_len.max(1);
        return anim.legs_run_start + step;
    }
    let step = (now_ms.max(0) / 70) % anim.legs_idle_len.max(1);
    anim.legs_idle_start + step
}

fn select_torso_frame(bot: &ArenaBot, anim: ModelAnimFrames, now_ms: i32) -> i32 {
    let torso_anim = bot.ps.torso_anim & !ANIM_TOGGLEBIT;
    let recently_fired = now_ms >= bot.last_fire_ms
        && now_ms.saturating_sub(bot.last_fire_ms) < BOT_MUZZLE_FLASH_WINDOW_MS;
    if recently_fired || torso_anim == ANIM_TORSO_ATTACK || torso_anim == ANIM_TORSO_ATTACK2 {
        let elapsed = now_ms.saturating_sub(bot.last_fire_ms).max(0);
        let step = (elapsed / 40) % anim.torso_attack_len.max(1);
        return anim.torso_attack_start + step;
    }
    anim.torso_stand
}

#[expect(
    clippy::too_many_arguments,
    reason = "single-bot simulation step threads snapshots, waypoints, player telemetry, ClipMap, and outcome accumulators"
)]
fn step_single_bot(
    bot: &mut ArenaBot,
    bot_idx: usize,
    snapshots: &[BotSnapshot],
    waypoints: &[[f32; 3]],
    now_ms: i32,
    player_origin: [f32; 3],
    player_vel: [f32; 3],
    player_health: i32,
    clip: &ClipMap,
    outcome: &mut BotStepOutcome,
    pending_bot_hits: &mut Vec<PendingBotHit>,
) {
    let perception = build_perception(
        bot,
        snapshots,
        waypoints,
        now_ms,
        player_origin,
        player_vel,
        player_health,
    );
    let decision = bot.brain.think(&perception, Some(clip));

    // Advance physics through real Q3A `bg_pmove::pmove` against the BSP `ClipMap`.
    let mut pm = Pmove {
        ps: bot.ps,
        cmd: decision.usercmd,
        tracemask: BOT_PMOVE_MASK,
        mins: BOT_MINS,
        maxs: BOT_MAXS,
        ..Pmove::default()
    };
    let mut host = ClipMapHost::new(clip);
    pmove(&mut pm, &mut host);
    sanitize_player_state(&mut pm.ps, bot.ps.origin);
    bot.ps = pm.ps;

    // Keep machinegun supplied so bots always retain a ranged weapon in long matches.
    if bot.ps.ammo[WP_MACHINEGUN] < 25 {
        bot.ps.ammo[WP_MACHINEGUN] = 100;
    }

    // Advance patrol waypoint when out of combat and either arrived or timed out.
    if decision.next_node == BotAiNode::SeekLtG && !waypoints.is_empty() {
        let goal = waypoints[bot.patrol_target_idx % waypoints.len()];
        let dx = goal[0] - bot.ps.origin[0];
        let dy = goal[1] - bot.ps.origin[1];
        let horiz_dist = (dx * dx + dy * dy).sqrt();
        if horiz_dist <= PATROL_ARRIVAL_RADIUS || now_ms >= bot.patrol_retarget_ms {
            bot.patrol_target_idx = (bot.patrol_target_idx + 1) % waypoints.len();
            bot.patrol_retarget_ms = now_ms.saturating_add(PATROL_RETARGET_INTERVAL_MS);
        }
    }

    // Handle LOS-gated, cooldown-gated, skill-scaled bot weapon fire.
    if decision.fire && now_ms >= bot.next_fire_ms {
        let weapon_id = if decision.selected_weapon > WP_NONE {
            decision.selected_weapon
        } else {
            bot.active_weapon_id()
        };
        if let Some((shot_target, target_origin)) = resolve_fire_target(
            bot.brain.current_enemy(),
            player_origin,
            player_health,
            snapshots,
        ) {
            let bot_eye = bot.eye_position();
            if let Some(aim_point) = visible_aim_point(bot_eye, target_origin, clip) {
                resolve_bot_shot(
                    bot,
                    bot_idx,
                    weapon_id,
                    shot_target,
                    target_origin,
                    aim_point,
                    now_ms,
                    clip,
                    outcome,
                    pending_bot_hits,
                );
            }
        }
    }
}

fn submit_articulated_bot<R: RefExport>(
    renderer: &mut R,
    bot: &ArenaBot,
    rig: CharacterModelRig,
    assets: &BotModelAssets,
    now_ms: i32,
    clip: Option<&ClipMap>,
    shadow_mode: ShadowMode,
) {
    let (parts, anim) = (rig.parts, rig.anim);
    let legs_frame = select_legs_frame(bot, anim, now_ms);
    let torso_frame = select_torso_frame(bot, anim, now_ms);
    let shader_rgba = if now_ms < bot.pain_flash_until_ms {
        [255, 80, 80, 255]
    } else {
        [255, 255, 255, 255]
    };

    let powerups_mask = powerups_bitmask_from_ps(&bot.ps, now_ms);
    submit_player_powerup_dlight(renderer, bot.ps.origin, powerups_mask, now_ms);
    let shadow_input = PlayerShadowInput {
        origin: bot.ps.origin,
        legs_yaw_deg: bot.ps.viewangles[1],
        powerups: powerups_mask,
        mode: shadow_mode,
        shadow_shader: assets.shadow_shader,
    };
    let shadow = player_shadow(&shadow_input, clip, renderer);

    // 1. Lower body (`lower.md3`) oriented strictly by yaw so legs remain upright.
    let mut lower = RefEntity {
        re_type: RefEntityType::Model,
        h_model: parts.lower_model,
        custom_skin: parts.lower_skin,
        origin: bot.ps.origin,
        oldorigin: bot.ps.origin,
        axis: angles_to_axis(&[0.0, bot.ps.viewangles[1], 0.0]),
        frame: legs_frame,
        oldframe: legs_frame,
        renderfx: RF_MINLIGHT,
        shader_rgba,
        ..RefEntity::default()
    };
    shadow.apply_to_entity(&mut lower);
    add_ref_entity_with_powerups(
        renderer,
        &lower,
        powerups_mask,
        &assets.powerup_shaders,
        now_ms,
    );

    // 2. Upper torso (`upper.md3`) attached to `lower.md3` via `tag_torso`.
    let clamped_pitch = bot.ps.viewangles[0].clamp(-45.0_f32, 45.0_f32);
    let local_torso_axis = angles_to_axis(&[clamped_pitch * 0.5_f32, 0.0, 0.0]);
    let (upper_origin, upper_axis) = renderer
        .lerp_tag(parts.lower_model, legs_frame, legs_frame, 0.0, "tag_torso")
        .map_or_else(
            || {
                (
                    [lower.origin[0], lower.origin[1], lower.origin[2] + 16.0_f32],
                    matrix_multiply(&local_torso_axis, &lower.axis),
                )
            },
            |tag| position_rotated_on_tag(lower.origin, lower.axis, local_torso_axis, tag),
        );

    let mut upper = RefEntity {
        re_type: RefEntityType::Model,
        h_model: parts.upper_model,
        custom_skin: parts.upper_skin,
        origin: upper_origin,
        oldorigin: upper_origin,
        axis: upper_axis,
        frame: torso_frame,
        oldframe: torso_frame,
        backlerp: 0.0,
        renderfx: RF_MINLIGHT,
        shader_rgba,
        ..RefEntity::default()
    };
    shadow.apply_to_entity(&mut upper);
    if parts.upper_model.is_valid() {
        add_ref_entity_with_powerups(
            renderer,
            &upper,
            powerups_mask,
            &assets.powerup_shaders,
            now_ms,
        );
    }

    let weapon_model = assets.weapon_model_for(bot.active_weapon_id());
    let barrel_model = if weapon_model == assets.machinegun_model {
        assets.machinegun_barrel_model
    } else {
        QHandle::INVALID
    };
    submit_bot_head_and_weapon(
        renderer,
        &upper,
        parts,
        (weapon_model, barrel_model),
        torso_frame,
        clamped_pitch,
        shader_rgba,
        powerups_mask,
        &assets.powerup_shaders,
        shadow,
        now_ms,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "articulated bot head/weapon helper threads torso pose, part handles, animation, shadow, and powerup overlay state"
)]
fn submit_bot_head_and_weapon<R: RefExport>(
    renderer: &mut R,
    upper: &RefEntity,
    parts: BotPartHandles,
    (weapon_model, barrel_model): (QHandle, QHandle),
    torso_frame: i32,
    clamped_pitch: f32,
    shader_rgba: [u8; 4],
    powerups_mask: i32,
    powerup_shaders: &PowerupShaders,
    shadow: PlayerShadowResult,
    now_ms: i32,
) {
    // 3. Head (`head.md3`) attached to `upper.md3` via `tag_head`.
    if parts.head_model.is_valid() {
        let local_head_axis = angles_to_axis(&[clamped_pitch * 0.5_f32, 0.0, 0.0]);
        let (head_origin, head_axis) = renderer
            .lerp_tag(parts.upper_model, torso_frame, torso_frame, 0.0, "tag_head")
            .map_or_else(
                || {
                    (
                        [upper.origin[0], upper.origin[1], upper.origin[2] + 16.0_f32],
                        matrix_multiply(&local_head_axis, &upper.axis),
                    )
                },
                |tag| position_rotated_on_tag(upper.origin, upper.axis, local_head_axis, tag),
            );

        let mut head = RefEntity {
            re_type: RefEntityType::Model,
            h_model: parts.head_model,
            custom_skin: parts.head_skin,
            origin: head_origin,
            oldorigin: head_origin,
            axis: head_axis,
            frame: 0,
            oldframe: 0,
            backlerp: 0.0,
            renderfx: RF_MINLIGHT,
            shader_rgba,
            ..RefEntity::default()
        };
        shadow.apply_to_entity(&mut head);
        add_ref_entity_with_powerups(renderer, &head, powerups_mask, powerup_shaders, now_ms);
    }

    // 4. Held weapon MD3 attached to `upper.md3` via `tag_weapon`.
    if weapon_model.is_valid() {
        let (weapon_origin, weapon_axis) = renderer
            .lerp_tag(
                parts.upper_model,
                torso_frame,
                torso_frame,
                0.0,
                "tag_weapon",
            )
            .map_or_else(
                || {
                    (
                        vector_ma(&upper.origin, 10.0_f32, &upper.axis[0]),
                        upper.axis,
                    )
                },
                |tag| position_on_tag(upper.origin, upper.axis, tag),
            );

        let mut weapon = RefEntity {
            re_type: RefEntityType::Model,
            h_model: weapon_model,
            origin: weapon_origin,
            oldorigin: weapon_origin,
            axis: weapon_axis,
            frame: 0,
            oldframe: 0,
            backlerp: 0.0,
            renderfx: RF_MINLIGHT,
            shader_rgba: [255, 255, 255, 255],
            ..RefEntity::default()
        };
        shadow.apply_to_entity(&mut weapon);
        add_weapon_with_powerups(renderer, &weapon, powerups_mask, powerup_shaders);

        // Attach spinning rotary barrel for Machinegun (`CG_AddPlayerWeapon` in `cg_weapons.c`).
        if barrel_model.is_valid() {
            let (barrel_origin, barrel_axis) = renderer
                .lerp_tag(weapon_model, 0, 0, 0.0, "tag_barrel")
                .map_or((weapon.origin, weapon.axis), |tag| {
                    position_on_tag(weapon.origin, weapon.axis, tag)
                });
            let mut barrel = RefEntity {
                re_type: RefEntityType::Model,
                h_model: barrel_model,
                origin: barrel_origin,
                oldorigin: barrel_origin,
                axis: barrel_axis,
                frame: 0,
                oldframe: 0,
                backlerp: 0.0,
                renderfx: RF_MINLIGHT,
                shader_rgba: [255, 255, 255, 255],
                ..RefEntity::default()
            };
            shadow.apply_to_entity(&mut barrel);
            add_weapon_with_powerups(renderer, &barrel, powerups_mask, powerup_shaders);
        }
    }
}

/// `CG_PositionEntityOnTag`: places an attached entity (such as a weapon) directly on a parent tag.
fn position_on_tag(
    parent_origin: [f32; 3],
    parent_axis: [[f32; 3]; 3],
    tag: Orientation,
) -> ([f32; 3], [[f32; 3]; 3]) {
    let mut origin = parent_origin;
    for i in 0..3 {
        origin = vector_ma(&origin, tag.origin[i], &parent_axis[i]);
    }
    let axis = matrix_multiply(&tag.axis, &parent_axis);
    (origin, axis)
}

/// `CG_PositionRotatedEntityOnTag`: places an articulated child (`upper` or `head`) on a parent
/// tag while preserving its local pitch/yaw rotation relative to the tag frame.
fn position_rotated_on_tag(
    parent_origin: [f32; 3],
    parent_axis: [[f32; 3]; 3],
    local_axis: [[f32; 3]; 3],
    tag: Orientation,
) -> ([f32; 3], [[f32; 3]; 3]) {
    let mut origin = parent_origin;
    for i in 0..3 {
        origin = vector_ma(&origin, tag.origin[i], &parent_axis[i]);
    }
    let temp = matrix_multiply(&local_axis, &tag.axis);
    let axis = matrix_multiply(&temp, &parent_axis);
    (origin, axis)
}

fn sanitize_player_state(ps: &mut PlayerState, fallback_origin: [f32; 3]) {
    if !ps.origin.iter().all(|c| c.is_finite()) {
        ps.origin = fallback_origin;
    }
    if !ps.velocity.iter().all(|c| c.is_finite()) {
        ps.velocity = [0.0; 3];
    }
    if !ps.viewangles.iter().all(|c| c.is_finite()) {
        ps.viewangles = [0.0; 3];
    }
}

/// Exact split conversion from `i32` to `f32` without `as` casts.
fn i32_to_f32(value: i32) -> f32 {
    let hi = i16::try_from(value >> 16).unwrap_or(0);
    let lo = u16::try_from(value & 0xffff).unwrap_or(0);
    f32::from(hi) * 65_536.0_f32 + f32::from(lo)
}

/// Saturating truncating conversion from `f32` to `i32` without `as` casts.
fn f32_to_i32_trunc(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let neg = (bits >> 31) != 0;
    let exp_raw = (bits >> 23) & 0xff;
    if exp_raw < 127 {
        return 0;
    }
    let exp = exp_raw - 127;
    if exp >= 31 {
        return if neg { i32::MIN } else { i32::MAX };
    }
    let sig = (bits & 0x007f_ffff) | 0x0080_0000;
    let mag = if exp >= 23 {
        sig << (exp - 23)
    } else {
        sig >> (23 - exp)
    };
    let signed = i32::try_from(mag).unwrap_or(i32::MAX);
    if neg { -signed } else { signed }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_game::bg_public::{
        CONTENTS_SOLID, PM_DEAD, PM_NORMAL, WP_MACHINEGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER,
    };
    use ioq3_qcommon::cm_load::{CONTENTS_FOG, ClipMap};
    use ioq3_qcommon::cm_trace::box_trace;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::q_math::{angles_to_axis, vectoangles, vector_length, vector_subtract};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle, RefDef,
        RefEntity, RefEntityType, RefExport, StereoFrame,
    };

    use super::{
        AddBotError, BOT_MAXS, BOT_MINS, BOT_PAIN_FLASH_MS, BOT_RESPAWN_DELAY_MS, BOT_SPAWN_HEALTH,
        BotArena, BotModelAssets, CLASSIC_BOT_ROSTER, f32_to_i32_trunc, i32_to_f32,
        lookup_bot_in_roster, parse_addbot_args, parse_kick_arg, ray_segment_aabb_hit,
        split_model_and_skin,
    };

    const SYNTHETIC_FOUR_SPAWN_ENTITIES: &str = r#"
{
"classname" "info_player_deathmatch"
"origin" "0 0 24"
"angle" "0"
}
{
"classname" "info_player_deathmatch"
"origin" "200 0 24"
"angle" "180"
}
{
"classname" "info_player_deathmatch"
"origin" "0 500 24"
"angle" "270"
}
{
"classname" "info_player_deathmatch"
"origin" "1200 1200 24"
"angle" "225"
}
"#;

    /// Transparent `RefExport` wrapper around `Q3Renderer<MockGl>` recording submitted entities.
    struct RecordingRenderer {
        inner: Q3Renderer<MockGl>,
        entities: Vec<RefEntity>,
        polys: Vec<(QHandle, Vec<PolyVert>)>,
        lights: Vec<([f32; 3], f32, [f32; 3])>,
    }

    impl RecordingRenderer {
        fn new(inner: Q3Renderer<MockGl>) -> Self {
            Self {
                inner,
                entities: Vec::new(),
                polys: Vec::new(),
                lights: Vec::new(),
            }
        }
    }

    impl RefExport for RecordingRenderer {
        fn begin_registration(&mut self) -> GlConfig {
            self.inner.begin_registration()
        }
        fn register_model(&mut self, name: &str) -> QHandle {
            self.inner.register_model(name)
        }
        fn register_skin(&mut self, name: &str) -> QHandle {
            self.inner.register_skin(name)
        }
        fn register_shader(&mut self, name: &str) -> QHandle {
            self.inner.register_shader(name)
        }
        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            self.inner.register_shader_no_mip(name)
        }
        fn load_world(&mut self, name: &str) {
            self.inner.load_world(name);
        }
        fn end_registration(&mut self) {
            self.inner.end_registration();
        }
        fn clear_scene(&mut self) {
            self.entities.clear();
            self.polys.clear();
            self.lights.clear();
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.entities.push(*entity);
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
            self.polys.push((shader, verts.to_vec()));
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
            self.inner.add_light_to_scene(org, intensity, rgb);
        }
        fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.inner.add_additive_light_to_scene(org, intensity, rgb);
        }
        fn render_scene(&mut self, refdef: &RefDef) {
            self.inner.render_scene(refdef);
        }
        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.inner.set_color(rgba);
        }
        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            s1: f32,
            t1: f32,
            s2: f32,
            t2: f32,
            shader: QHandle,
        ) {
            self.inner
                .draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
        }
        fn begin_frame(&mut self, stereo_frame: StereoFrame) {
            self.inner.begin_frame(stereo_frame);
        }
        fn end_frame(&mut self) -> (i32, i32) {
            self.inner.end_frame()
        }
        fn mark_fragments(
            &self,
            points: &[[f32; 3]],
            projection: [f32; 3],
            max_points: usize,
            max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
            self.inner
                .mark_fragments(points, projection, max_points, max_fragments)
        }
        fn lerp_tag(
            &self,
            model: QHandle,
            start_frame: i32,
            end_frame: i32,
            frac: f32,
            tag_name: &str,
        ) -> Option<Orientation> {
            self.inner
                .lerp_tag(model, start_frame, end_frame, frac, tag_name)
        }
        fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.inner.model_bounds(model)
        }
        fn remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str) {
            self.inner.remap_shader(old_shader, new_shader, time_offset);
        }
        fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
            self.inner.in_pvs(p1, p2)
        }
    }

    fn load_q3dm1_clip() -> Option<(Arc<PakSet>, Vec<u8>, ClipMap)> {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.join("pak0.pk3").is_file() {
            eprintln!("skipping q3dm1 bots test: {DEFAULT_BASEDIR}/pak0.pk3 missing");
            return None;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open baseq3 pak set"));
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load maps/q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("parse q3dm1 ClipMap");
        Some((paks, bsp_bytes, clip))
    }

    #[test]
    fn ray_aabb_hits_misses_and_selects_closest_bot() {
        let mins = [185.0, -15.0, 0.0];
        let maxs = [215.0, 15.0, 56.0];

        let (t, pos) = ray_segment_aabb_hit([0.0, 0.0, 24.0], [400.0, 0.0, 24.0], mins, maxs)
            .expect("center ray should hit AABB");
        assert!(
            (pos[0] - 185.0).abs() < 1e-3 && pos[1].abs() < 1e-3,
            "entry hit should lie on X=185 face, got {pos:?}"
        );
        assert!(
            t > 0.4 && t < 0.5,
            "entry parameter should be 185/400 = 0.4625, got {t}"
        );

        assert!(
            ray_segment_aabb_hit([0.0, 40.0, 24.0], [400.0, 40.0, 24.0], mins, maxs).is_none(),
            "parallel ray outside Y slab must miss"
        );
        assert!(
            ray_segment_aabb_hit([0.0, 0.0, 24.0], [100.0, 0.0, 24.0], mins, maxs).is_none(),
            "short ray ending before box must miss"
        );
        assert!(
            ray_segment_aabb_hit([0.0, 0.0, 24.0], [-400.0, 0.0, 24.0], mins, maxs).is_none(),
            "ray pointing away from box must miss"
        );
        let (inside_t, _) =
            ray_segment_aabb_hit([200.0, 0.0, 24.0], [400.0, 0.0, 24.0], mins, maxs)
                .expect("ray starting inside box must hit at t=0");
        assert!(
            inside_t.abs() < 1e-6,
            "inside start must clamp hit_t to 0.0, got {inside_t}"
        );

        // Two collinear bots along +X: hitscan ray must strike the closer one.
        let collinear = r#"
{ "classname" "info_player_deathmatch" "origin" "0 0 24" }
{ "classname" "info_player_deathmatch" "origin" "200 0 24" }
{ "classname" "info_player_deathmatch" "origin" "400 0 24" }
"#;
        let mut arena = BotArena::from_map(collinear, 2, 3.0, 1000);
        let hit = arena
            .apply_hitscan_ray([0.0, 0.0, 24.0], [600.0, 0.0, 24.0], 25, 1000)
            .expect("ray must strike closer bot");
        assert_eq!(hit.bot_id, 0, "closer bot at X=200 must be hit first");
        assert_eq!(
            arena.bots()[0].health(),
            75,
            "closer bot should take 25 damage"
        );
        assert_eq!(
            arena.bots()[1].health(),
            100,
            "farther bot must stay unharmed"
        );
    }

    #[test]
    fn hitscan_kill_awards_frag_and_respawns_at_furthest_spawn() {
        let mut arena = BotArena::from_map(SYNTHETIC_FOUR_SPAWN_ENTITIES, 1, 3.0, 1000);
        assert_eq!(arena.bots().len(), 1, "one bot spawned");
        assert_eq!(arena.bots()[0].name, "Sarge", "first classic bot is Sarge");
        assert_eq!(
            arena.bots()[0].ps.origin,
            [200.0, 0.0, 24.0],
            "bot spawns at index 1 leaving spawn 0 free for player"
        );
        let (mins, maxs) = arena.bots()[0].aabb();
        assert_eq!(
            mins,
            [200.0 + BOT_MINS[0], BOT_MINS[1], 24.0 + BOT_MINS[2]],
            "bot AABB mins match [-15,-15,-24]"
        );
        assert_eq!(
            maxs,
            [200.0 + BOT_MAXS[0], BOT_MAXS[1], 24.0 + BOT_MAXS[2]],
            "bot AABB maxs match [15,15,32]"
        );

        // Non-lethal hitscan strike: deducts health and triggers pain flash.
        let hit1 = arena
            .apply_hitscan_ray([0.0, 0.0, 30.0], [500.0, 0.0, 30.0], 40, 1100)
            .expect("first hitscan must hit Sarge");
        assert_eq!(hit1.bot_name, "Sarge", "hit reports Sarge");
        assert!(!hit1.killed, "40 damage is non-lethal on 100 HP bot");
        assert_eq!(arena.bots()[0].health(), 60, "health reduced to 60");
        assert_eq!(
            arena.bots()[0].pain_flash_until_ms,
            1100 + BOT_PAIN_FLASH_MS,
            "pain flash scheduled"
        );
        assert!(arena.bots()[0].is_alive(), "bot remains alive");
        assert_eq!(arena.player_frags(), 0, "no frag yet");

        // Lethal hitscan strike: kills bot, increments deaths & player frags, schedules 3s respawn.
        let hit2 = arena
            .apply_hitscan_ray([0.0, 0.0, 30.0], [500.0, 0.0, 30.0], 100, 1200)
            .expect("second hitscan must kill Sarge");
        assert!(hit2.killed, "100 damage rail shot must kill 60 HP bot");
        assert!(!arena.bots()[0].is_alive(), "killed bot is no longer alive");
        assert_eq!(
            arena.bots()[0].ps.pm_type,
            PM_DEAD,
            "pm_type set to PM_DEAD"
        );
        assert_eq!(arena.bots()[0].deaths, 1, "bot death count incremented");
        assert_eq!(arena.player_frags(), 1, "player frag count incremented");
        assert_eq!(
            arena.bots()[0].respawn_at_ms,
            Some(1200 + BOT_RESPAWN_DELAY_MS),
            "respawn scheduled 3000ms after death"
        );
        assert!(
            arena
                .apply_hitscan_ray([0.0, 0.0, 30.0], [500.0, 0.0, 30.0], 50, 1250)
                .is_none(),
            "dead bot must not absorb further hitscan rays"
        );

        let empty_clip = ClipMap::default();
        let player_pos = [0.0, 0.0, 24.0];

        // Before 3000ms elapses, bot remains dead.
        let early = arena.step(
            1200 + BOT_RESPAWN_DELAY_MS - 1,
            player_pos,
            [0.0; 3],
            100,
            &empty_clip,
        );
        assert!(early.bot_respawns.is_empty(), "must not respawn early");
        assert!(!arena.bots()[0].is_alive(), "still dead before 3000ms");

        // At exactly 3000ms, bot respawns at furthest spawn point `(1200, 1200, 24)` from player.
        let respawned = arena.step(
            1200 + BOT_RESPAWN_DELAY_MS,
            player_pos,
            [0.0; 3],
            100,
            &empty_clip,
        );
        assert_eq!(
            respawned.bot_respawns.len(),
            1,
            "one bot respawn event emitted"
        );
        assert!(arena.bots()[0].is_alive(), "bot is alive after respawn");
        assert_eq!(
            arena.bots()[0].ps.pm_type,
            PM_NORMAL,
            "pm_type restored to PM_NORMAL"
        );
        assert_eq!(
            arena.bots()[0].health(),
            BOT_SPAWN_HEALTH,
            "health restored to 100"
        );
        assert_eq!(arena.bots()[0].respawn_at_ms, None, "respawn timer cleared");
        assert!(
            vector_length(&vector_subtract(
                &respawned.bot_respawns[0],
                &[1200.0, 1200.0, 24.0]
            )) < 1.0,
            "bot must respawn at furthest spawn (1200, 1200, 24), got {:?}",
            respawned.bot_respawns[0]
        );
    }

    #[test]
    fn rocket_splash_applies_falloff_knockback_and_kill() {
        let mut arena = BotArena::from_map(SYNTHETIC_FOUR_SPAWN_ENTITIES, 2, 3.0, 1000);
        // Bot 0 at (200, 0, 24), Bot 1 at (0, 500, 24).
        let clip = ClipMap::default();
        let blast_origin = [165.0, 0.0, 16.0];

        let hits = arena.apply_splash_damage(blast_origin, 120.0, 100, &clip, 1500);
        assert_eq!(
            hits.len(),
            1,
            "only bot within 120u splash radius should be damaged"
        );
        assert_eq!(hits[0].bot_id, 0, "close bot at X=200 hit by splash");
        assert!(!hits[0].killed, "partial distance splash leaves bot alive");
        assert!(
            arena.bots()[0].health() < 100 && arena.bots()[0].health() > 0,
            "close bot took attenuated splash damage, remaining health {}",
            arena.bots()[0].health()
        );
        assert!(
            arena.bots()[0].ps.velocity[0] > 100.0 && arena.bots()[0].ps.velocity[2] > 50.0,
            "rocket splash must impart outward + upward knockback, got {:?}",
            arena.bots()[0].ps.velocity
        );
        assert_eq!(
            arena.bots()[1].health(),
            100,
            "distant bot at Y=500 must be completely untouched"
        );

        // Second direct splash finishes off bot 0.
        let kill_hits = arena.apply_splash_damage([200.0, 0.0, 24.0], 120.0, 100, &clip, 1600);
        assert_eq!(kill_hits.len(), 1, "direct splash hits close bot");
        assert!(kill_hits[0].killed, "second splash kills damaged bot");
        assert!(!arena.bots()[0].is_alive(), "bot 0 dead after splash kill");
        assert_eq!(arena.player_frags(), 1, "splash kill awards player frag");
    }

    #[test]
    fn bot_shoots_visible_player_with_cooldown_and_skill_accuracy() {
        let clip = ClipMap::default();
        let single_spawn =
            r#"{ "classname" "info_player_deathmatch" "origin" "260 0 24" "angle" "180" }"#;

        // Run skill-5 bot facing player in open space and check shots, cooldowns, and damage.
        let mut high_arena = BotArena::from_map(single_spawn, 1, 5.0, 0);
        let mut high_shots = 0_usize;
        let mut high_damage = 0_i32;
        let mut last_shot_time: Option<i32> = None;
        let mut total_knockback_len = 0.0_f32;

        for step_idx in 1..=80 {
            let now_ms = step_idx * 50;
            // Pin bot Z so open empty ClipMap gravity does not pull it out of sight range.
            high_arena.bots_mut()[0].ps.origin = [260.0, 0.0, 24.0];
            high_arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let out = high_arena.step(now_ms, [0.0, 0.0, 24.0], [0.0; 3], 100, &clip);
            for shot in &out.bot_fire_events {
                if let Some(prev) = last_shot_time {
                    assert!(
                        now_ms - prev >= 50,
                        "bot fire events must obey weapon cooldowns"
                    );
                }
                last_shot_time = Some(now_ms);
                assert!(
                    !shot.sound_path.is_empty(),
                    "bot fire event must include weapon sound path"
                );
                assert!(
                    shot.muzzle.iter().all(|c| c.is_finite())
                        && shot.target.iter().all(|c| c.is_finite()),
                    "shot muzzle and target must be finite"
                );
                high_shots += 1;
            }
            high_damage += out.player_damage_taken;
            total_knockback_len += vector_length(&out.player_knockback);
        }

        assert!(
            high_shots >= 3,
            "skill-5 bot should fire multiple shots over 4s, fired {high_shots}"
        );
        assert!(
            high_damage > 0,
            "skill-5 bot should inflict damage on stationary visible player"
        );
        assert!(
            total_knockback_len > 0.0,
            "bot hits must impart knockback velocity to player"
        );

        // Compare skill-1 bot over the same duration: lower skill deals less total damage.
        let mut low_arena = BotArena::from_map(single_spawn, 1, 1.0, 0);
        let mut low_damage = 0_i32;
        for step_idx in 1..=80 {
            let now_ms = step_idx * 50;
            low_arena.bots_mut()[0].ps.origin = [260.0, 0.0, 24.0];
            low_arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let out = low_arena.step(now_ms, [0.0, 0.0, 24.0], [0.0; 3], 100, &clip);
            low_damage += out.player_damage_taken;
        }
        assert!(
            high_damage > low_damage,
            "skill-5 bot ({high_damage} dmg) should out-damage skill-1 bot ({low_damage} dmg)"
        );
    }

    #[test]
    fn q3dm1_spawns_five_classic_bots_and_steps_multiframe_pmove_without_nans() {
        let Some((_paks, _bsp, clip)) = load_q3dm1_clip() else {
            return;
        };

        let mut arena = BotArena::from_map(&clip.entity_string, 5, 3.0, 1000);
        assert_eq!(arena.bots().len(), 5, "five classic bots spawned on q3dm1");
        assert_eq!(arena.live_bot_count(), 5, "all five bots start alive");
        assert!(
            arena.spawn_points().len() >= 6,
            "q3dm1 should provide >= 6 info_player_deathmatch spawns, got {}",
            arena.spawn_points().len()
        );

        let expected_names: Vec<&str> = CLASSIC_BOT_ROSTER.iter().map(|e| e.name).collect();
        let actual_names: Vec<&str> = arena.bots().iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            actual_names, expected_names,
            "bots should instantiate Sarge, Visor, Anarki, Major, Crash"
        );

        let initial_origins: Vec<[f32; 3]> = arena.bots().iter().map(|b| b.ps.origin).collect();
        let distinct_spawns: HashSet<[i32; 3]> = initial_origins
            .iter()
            .map(|o| {
                [
                    f32_to_i32_trunc(o[0]),
                    f32_to_i32_trunc(o[1]),
                    f32_to_i32_trunc(o[2]),
                ]
            })
            .collect();
        assert_eq!(
            distinct_spawns.len(),
            5,
            "all 5 bots must occupy distinct q3dm1 spawn points"
        );

        let player_origin = arena.spawn_points()[0].origin;
        for frame in 1..=120 {
            let now_ms = 1000 + frame * 16;
            let _outcome = arena.step(now_ms, player_origin, [0.0; 3], 100, &clip);
            for bot in arena.bots() {
                assert!(
                    bot.ps.origin.iter().all(|c| c.is_finite()),
                    "bot {} origin must remain finite at frame {frame}: {:?}",
                    bot.name,
                    bot.ps.origin
                );
                assert!(
                    bot.ps.velocity.iter().all(|c| c.is_finite()),
                    "bot {} velocity must remain finite at frame {frame}: {:?}",
                    bot.name,
                    bot.ps.velocity
                );
                assert!(
                    bot.ps.viewangles.iter().all(|c| c.is_finite()),
                    "bot {} viewangles must remain finite at frame {frame}: {:?}",
                    bot.name,
                    bot.ps.viewangles
                );
            }
        }

        let moved_count = arena
            .bots()
            .iter()
            .zip(initial_origins.iter())
            .filter(|(bot, start)| vector_length(&vector_subtract(&bot.ps.origin, start)) > 10.0)
            .count();
        assert!(
            moved_count >= 3,
            "bots driven by BotBrain + pmove should actively move on q3dm1, moved {moved_count}/5"
        );
    }

    #[test]
    fn q3dm1_los_wall_blocks_bot_fire_and_splash_damage() {
        let Some((_paks, _bsp, clip)) = load_q3dm1_clip() else {
            return;
        };

        let arena_all = BotArena::from_map(&clip.entity_string, 5, 5.0, 1000);
        let spawns = arena_all.spawn_points();
        // Find two spawn points on q3dm1 that are separated by solid BSP geometry.
        let mut occluded_pair = None;
        'outer: for (i, a) in spawns.iter().enumerate() {
            for b in spawns.iter().skip(i + 1) {
                let eye_a = [a.origin[0], a.origin[1], a.origin[2] + 26.0];
                let target_b = [b.origin[0], b.origin[1], b.origin[2] + 16.0];
                let tr = box_trace(
                    &clip,
                    eye_a,
                    target_b,
                    [0.0; 3],
                    [0.0; 3],
                    0,
                    CONTENTS_SOLID,
                    false,
                );
                if tr.fraction < 1.0 && !tr.startsolid {
                    occluded_pair = Some((a.origin, b.origin));
                    break 'outer;
                }
            }
        }
        let (player_pos, bot_pos) =
            occluded_pair.expect("q3dm1 must have at least one wall-occluded spawn pair");

        let one_spawn = format!(
            r#"{{ "classname" "info_player_deathmatch" "origin" "{} {} {}" "angle" "0" }}"#,
            bot_pos[0], bot_pos[1], bot_pos[2]
        );
        let mut arena = BotArena::from_map(&one_spawn, 1, 5.0, 1000);
        for step_idx in 1..=10 {
            let now_ms = 1000 + step_idx * 50;
            // Pin bot to the occluded spawn so we test LOS occlusion deterministically.
            arena.bots_mut()[0].ps.origin = bot_pos;
            arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let outcome = arena.step(now_ms, player_pos, [0.0; 3], 100, &clip);
            assert!(
                outcome.bot_fire_events.is_empty(),
                "wall-occluded bot must not shoot through q3dm1 BSP geometry"
            );
            assert_eq!(
                outcome.player_damage_taken, 0,
                "wall-occluded bot must deal zero damage"
            );
        }

        // Splash detonation on the far side of solid BSP geometry must not damage bot.
        let far_splash = arena.apply_splash_damage(player_pos, 4_000.0, 100, &clip, 2000);
        assert!(
            far_splash.is_empty(),
            "solid q3dm1 wall must block splash damage via can_damage"
        );
    }

    #[test]
    fn q3dm1_bot_model_assets_loads_all_classic_models_skins_and_tags() {
        let Some((paks, _bsp_bytes, _clip)) = load_q3dm1_clip() else {
            return;
        };

        let inner =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 640, 480).expect("init Q3Renderer");
        let mut renderer = RecordingRenderer::new(inner);
        let assets = BotModelAssets::register(&mut renderer);

        for entry in CLASSIC_BOT_ROSTER {
            let parts = assets
                .parts_for(entry.model_name)
                .expect("classic bot parts registered");
            assert!(
                parts.is_complete(),
                "all lower/upper/head MD3 models and default skins must load for {}",
                entry.model_name
            );
        }
        assert!(
            assets.machinegun_model.is_valid(),
            "machinegun.md3 must load"
        );
        assert!(assets.rocketl_model.is_valid(), "rocketl.md3 must load");
        assert!(assets.railgun_model.is_valid(), "railgun.md3 must load");
        assert_eq!(
            assets.weapon_model_for(WP_MACHINEGUN),
            assets.machinegun_model,
            "WP_MACHINEGUN resolves to machinegun.md3"
        );
        assert_eq!(
            assets.weapon_model_for(WP_ROCKET_LAUNCHER),
            assets.rocketl_model,
            "WP_ROCKET_LAUNCHER resolves to rocketl.md3"
        );
        assert_eq!(
            assets.weapon_model_for(WP_RAILGUN),
            assets.railgun_model,
            "WP_RAILGUN resolves to railgun.md3"
        );

        let sarge_parts = assets.parts_for("sarge").expect("sarge parts loaded");
        assert!(
            renderer
                .lerp_tag(sarge_parts.lower_model, 166, 166, 0.0, "tag_torso")
                .is_some(),
            "sarge lower.md3 must expose tag_torso"
        );
        assert!(
            renderer
                .lerp_tag(sarge_parts.upper_model, 151, 151, 0.0, "tag_head")
                .is_some(),
            "sarge upper.md3 must expose tag_head"
        );
        assert!(
            renderer
                .lerp_tag(sarge_parts.upper_model, 151, 151, 0.0, "tag_weapon")
                .is_some(),
            "sarge upper.md3 must expose tag_weapon"
        );
    }

    #[test]
    fn q3dm1_articulated_md3_submission_with_real_sarge_and_q3renderer_mockgl() {
        let Some((paks, bsp_bytes, clip)) = load_q3dm1_clip() else {
            return;
        };

        let mut inner =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 640, 480).expect("init Q3Renderer");
        inner
            .load_world_bytes(&bsp_bytes)
            .expect("load q3dm1 world into Q3Renderer");
        let mut renderer = RecordingRenderer::new(inner);

        let mut assets = BotModelAssets::register(&mut renderer);
        let sarge_parts = assets.parts_for("sarge").expect("sarge parts loaded");
        let mut arena = BotArena::from_map(&clip.entity_string, 1, 3.0, 1000);
        let bot_origin = arena.bots()[0].ps.origin;

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        arena.submit_to_renderer(&mut renderer, &mut assets, 1000);

        assert_eq!(
            renderer.entities.len(),
            5,
            "one live articulated bot with machinegun submits lower + upper + head + machinegun + machinegun_barrel (5 RefEntities)"
        );
        let lower_ent = renderer.entities[0];
        let upper_ent = renderer.entities[1];
        let head_ent = renderer.entities[2];
        let weapon_ent = renderer.entities[3];
        let barrel_ent = renderer.entities[4];

        assert_eq!(lower_ent.re_type, RefEntityType::Model, "lower is Model");
        assert_eq!(
            lower_ent.h_model, sarge_parts.lower_model,
            "lower uses sarge/lower.md3"
        );
        assert_eq!(
            lower_ent.custom_skin, sarge_parts.lower_skin,
            "lower uses lower_default.skin"
        );
        assert_eq!(
            upper_ent.h_model, sarge_parts.upper_model,
            "upper uses sarge/upper.md3"
        );
        assert_eq!(
            upper_ent.custom_skin, sarge_parts.upper_skin,
            "upper uses upper_default.skin"
        );
        assert_eq!(
            head_ent.h_model, sarge_parts.head_model,
            "head uses sarge/head.md3"
        );
        assert_eq!(
            head_ent.custom_skin, sarge_parts.head_skin,
            "head uses head_default.skin"
        );
        assert_eq!(
            weapon_ent.h_model, assets.machinegun_model,
            "weapon uses machinegun.md3"
        );
        assert_eq!(
            barrel_ent.h_model, assets.machinegun_barrel_model,
            "machinegun attaches machinegun_barrel.md3 on tag_barrel"
        );
        assert!(
            head_ent.origin[2] > upper_ent.origin[2] && upper_ent.origin[2] > lower_ent.origin[2],
            "tag attachment hierarchy must stack head ({:.1}) > upper ({:.1}) > lower ({:.1})",
            head_ent.origin[2],
            upper_ent.origin[2],
            lower_ent.origin[2]
        );

        // Render full 3D scene pointed directly at Sarge and verify triangles draw cleanly.
        let camera_origin = [bot_origin[0] - 96.0, bot_origin[1], bot_origin[2] + 24.0];
        let look_angles = vectoangles(&vector_subtract(&bot_origin, &camera_origin));
        let refdef = RefDef {
            width: 640,
            height: 480,
            vieworg: camera_origin,
            viewaxis: angles_to_axis(&look_angles),
            time: 1000,
            ..RefDef::default()
        };
        renderer.render_scene(&refdef);
        let _ = renderer.end_frame();
        assert!(
            renderer.inner.last_frame_stats().triangles_drawn > 0,
            "Q3Renderer<MockGl> must rasterize articulated Sarge MD3 triangles"
        );

        // Kill Sarge: dead bot must not submit render entities until respawned.
        let kill = arena
            .apply_hitscan_ray(
                [bot_origin[0] - 80.0, bot_origin[1], bot_origin[2] + 10.0],
                [bot_origin[0] + 80.0, bot_origin[1], bot_origin[2] + 10.0],
                150,
                1100,
            )
            .expect("kill shot hits Sarge");
        assert!(kill.killed, "150 dmg shot kills Sarge");

        renderer.clear_scene();
        arena.submit_to_renderer(&mut renderer, &mut assets, 1200);
        assert!(
            renderer.entities.is_empty(),
            "dead bot must not submit articulated meshes"
        );
    }

    #[test]
    fn bot_vs_bot_duel_frags_victim_and_credits_attacker() {
        let clip = ClipMap::default();
        let duel_spawns = r#"
{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }
{ "classname" "info_player_deathmatch" "origin" "200 0 24" "angle" "0" }
{ "classname" "info_player_deathmatch" "origin" "420 0 24" "angle" "180" }
"#;
        let mut arena = BotArena::from_map(duel_spawns, 2, 5.0, 0);
        // Set bot 1 to low health so bot 0 can frag it quickly in FFA combat while player is dead.
        arena.bots_mut()[1].ps.stats[ioq3_game::bg_public::STAT_HEALTH] = 15;

        let mut fragged_names = Vec::new();
        for step_idx in 1..=60 {
            let now_ms = step_idx * 50;
            if arena.bots()[0].is_alive() {
                arena.bots_mut()[0].ps.origin = [200.0, 0.0, 24.0];
                arena.bots_mut()[0].ps.velocity = [0.0; 3];
            }
            if arena.bots()[1].is_alive() {
                arena.bots_mut()[1].ps.origin = [420.0, 0.0, 24.0];
                arena.bots_mut()[1].ps.velocity = [0.0; 3];
            }
            let out = arena.step(now_ms, [0.0, 0.0, 24.0], [0.0; 3], 0, &clip);
            fragged_names.extend(out.fragged_bots);
            if !fragged_names.is_empty() {
                break;
            }
        }

        assert!(
            !fragged_names.is_empty(),
            "bot-vs-bot FFA combat should produce a frag event"
        );
        let total_bot_frags: i32 = arena.bots().iter().map(|b| b.frags).sum();
        let total_bot_deaths: i32 = arena.bots().iter().map(|b| b.deaths).sum();
        assert_eq!(total_bot_frags, 1, "winning bot should be awarded 1 frag");
        assert_eq!(total_bot_deaths, 1, "eliminated bot should record 1 death");
    }

    #[test]
    fn cast_free_numeric_helpers_cover_bounds() {
        assert_eq!(f32_to_i32_trunc(0.0), 0, "zero");
        assert_eq!(f32_to_i32_trunc(42.9), 42, "positive trunc");
        assert_eq!(f32_to_i32_trunc(-42.9), -42, "negative trunc");
        assert_eq!(f32_to_i32_trunc(f32::NAN), 0, "NaN -> 0");
        assert_eq!(f32_to_i32_trunc(f32::INFINITY), i32::MAX, "+inf saturates");
        assert_eq!(
            f32_to_i32_trunc(f32::NEG_INFINITY),
            i32::MIN,
            "-inf saturates"
        );
        assert!(
            (i32_to_f32(123_456) - 123_456.0).abs() < 1e-3,
            "positive i32_to_f32"
        );
        assert!(
            (i32_to_f32(-98_765) - (-98_765.0)).abs() < 1e-3,
            "negative i32_to_f32"
        );
    }

    #[test]
    fn parse_addbot_and_kick_args_handles_quoted_names_and_optional_fields() {
        assert!(parse_addbot_args("").is_none(), "empty addbot prints usage");
        assert!(
            parse_addbot_args("   ").is_none(),
            "whitespace-only addbot prints usage"
        );

        let orbb = parse_addbot_args("orbb 2").expect("parse orbb 2");
        assert_eq!(orbb.name, "orbb");
        assert_eq!(orbb.skill, Some(2.0));
        assert_eq!(orbb.team, None);
        assert_eq!(orbb.delay_ms, 0);
        assert_eq!(orbb.altname, None);

        let tank = parse_addbot_args("\"Tank Jr\" 3 red 1500 \"Heavy Tank\"")
            .expect("parse quoted bot name and altname");
        assert_eq!(tank.name, "Tank Jr");
        assert_eq!(tank.skill, Some(3.0));
        assert_eq!(tank.team.as_deref(), Some("red"));
        assert_eq!(tank.delay_ms, 1500);
        assert_eq!(tank.altname.as_deref(), Some("Heavy Tank"));

        assert_eq!(parse_kick_arg("\"Tank Jr\"").as_deref(), Some("Tank Jr"));
        assert_eq!(parse_kick_arg("allbots").as_deref(), Some("allbots"));
        assert_eq!(parse_kick_arg("   "), None);
    }

    const SYNTHETIC_BOTS_TXT: &str = r"
{
name Orbb
model orbb
aifile bots/orbb_c.c
}
{
name Hossman
model biker/hossman
aifile bots/hossman_c.c
}
{
name Biker
model biker
aifile bots/biker_c.c
}
{
name TankJr
model tankjr
aifile bots/tankjr_c.c
}
{
name Anarki
funname ^1A^2n^3a^4r^5k^6i
model anarki
aifile bots/anarki_c.c
}
";

    #[test]
    fn split_model_and_skin_and_roster_lookup_cover_default_and_custom_skins() {
        assert_eq!(
            split_model_and_skin("orbb"),
            ("orbb".to_owned(), "default".to_owned())
        );
        assert_eq!(
            split_model_and_skin("biker/hossman"),
            ("biker".to_owned(), "hossman".to_owned())
        );
        assert_eq!(
            split_model_and_skin("MAJOR/Daemia"),
            ("major".to_owned(), "daemia".to_owned())
        );
        assert_eq!(
            split_model_and_skin(""),
            ("sarge".to_owned(), "default".to_owned())
        );

        let roster = ioq3_game::g_bot::BotRoster::load_from_text(SYNTHETIC_BOTS_TXT);
        assert_eq!(
            lookup_bot_in_roster(&roster, "orbb").map(|b| b.name.as_str()),
            Some("Orbb")
        );
        assert_eq!(
            lookup_bot_in_roster(&roster, "hossman").map(|b| b.model.as_str()),
            Some("biker/hossman")
        );
        assert_eq!(
            lookup_bot_in_roster(&roster, "Tank Jr").map(|b| b.name.as_str()),
            Some("TankJr")
        );
        assert_eq!(
            lookup_bot_in_roster(&roster, "anarki").map(|b| b.name.as_str()),
            Some("Anarki")
        );
    }

    #[test]
    fn add_bot_spec_and_kick_handle_skins_quoted_names_and_unknown_bots() {
        let roster = Arc::new(ioq3_game::g_bot::BotRoster::load_from_text(
            SYNTHETIC_BOTS_TXT,
        ));
        let mut arena =
            BotArena::from_map_with_roster(SYNTHETIC_FOUR_SPAWN_ENTITIES, roster, 0, 2.0, 1000);
        assert!(
            arena.bots().is_empty(),
            "zero initial bots should not spawn default Sarge/Visor"
        );

        let added_orbb = arena
            .add_bot_spec("orbb", 2.0, Some("red"), None, 1000)
            .expect("add Orbb");
        assert_eq!(added_orbb.name, "Orbb");
        assert_eq!(added_orbb.model_name, "orbb");
        assert_eq!(added_orbb.skin_name, "red");
        assert_eq!(arena.bots()[0].team.as_deref(), Some("red"));
        assert!((arena.bots()[0].skill - 2.0).abs() < 1e-6);

        let added_biker = arena
            .add_bot_spec("biker", 2.0, None, None, 1000)
            .expect("add Biker");
        assert_eq!(added_biker.name, "Biker");

        let added_hossman = arena
            .add_bot_spec("hossman", 2.0, None, None, 1000)
            .expect("add Hossman");
        assert_eq!(
            added_hossman.name, "Hossman",
            "Hossman sharing biker mesh with Biker must keep exact name Hossman"
        );
        assert_eq!(added_hossman.model_name, "biker");
        assert_eq!(added_hossman.skin_name, "hossman");

        let added_tank = arena
            .add_bot_spec("Tank Jr", 3.0, None, None, 1000)
            .expect("quoted Tank Jr resolves to TankJr");
        assert_eq!(added_tank.name, "TankJr");
        assert_eq!(added_tank.model_name, "tankjr");

        assert_eq!(
            arena.add_bot_spec("does_not_exist", 2.0, None, None, 1000),
            Err(AddBotError::BotNotDefined("does_not_exist".to_owned())),
            "unknown bot must fail cleanly instead of silently spawning Sarge/Visor"
        );

        assert_eq!(
            arena.kick_bots("biker"),
            1,
            "kicking biker must remove only Biker, not Hossman"
        );
        assert!(
            arena.bots().iter().any(|b| b.name == "Hossman"),
            "Hossman must survive kick biker"
        );
        assert_eq!(
            arena.kick_bots("\"Tank Jr\""),
            1,
            "quoted kick Tank Jr removes TankJr"
        );
        assert_eq!(
            arena.kick_bots("allbots"),
            2,
            "kick allbots clears remaining"
        );
        assert!(arena.bots().is_empty());
    }

    #[test]
    fn real_pak_bots_txt_loads_all_32_bots_including_orbb_and_hossman() {
        let Some((paks, _bsp, _clip)) = load_q3dm1_clip() else {
            return;
        };
        let roster =
            ioq3_game::g_bot::BotRoster::load_from_pak_set(&paks).expect("load scripts/bots.txt");
        assert_eq!(
            roster.len(),
            32,
            "real baseq3/pak0.pk3 scripts/bots.txt must define all 32 Q3A bots"
        );

        let orbb = lookup_bot_in_roster(&roster, "orbb").expect("Orbb present in scripts/bots.txt");
        assert_eq!(orbb.name, "Orbb");
        assert_eq!(orbb.model, "orbb");
        assert_eq!(
            split_model_and_skin(&orbb.model),
            ("orbb".to_owned(), "default".to_owned())
        );

        let hossman =
            lookup_bot_in_roster(&roster, "hossman").expect("Hossman present in scripts/bots.txt");
        assert_eq!(hossman.name, "Hossman");
        assert_eq!(hossman.model, "biker/hossman");
        assert_eq!(
            split_model_and_skin(&hossman.model),
            ("biker".to_owned(), "hossman".to_owned())
        );

        for expected in [
            "Xaero", "Uriel", "Bones", "Klesk", "Keel", "TankJr", "Doom", "Ranger", "Sarge",
            "Visor", "Crash", "Major", "Anarki",
        ] {
            assert!(
                lookup_bot_in_roster(&roster, expected).is_some(),
                "expected Q3A bot {expected} in scripts/bots.txt"
            );
        }
    }

    #[test]
    fn real_pak_addbot_orbb_and_hossman_spawns_exact_bots_with_distinct_models_and_skins() {
        let Some((paks, bsp_bytes, clip)) = load_q3dm1_clip() else {
            return;
        };

        let roster = Arc::new(
            ioq3_game::g_bot::BotRoster::load_from_pak_set(&paks).expect("load scripts/bots.txt"),
        );
        let mut arena = BotArena::from_map_with_roster(&clip.entity_string, roster, 0, 2.0, 1000);
        assert!(
            arena.bots().is_empty(),
            "skirmish map load with 0 CLI bots must start empty before addbot runs"
        );

        let cmd_orbb = parse_addbot_args("orbb 2").expect("parse addbot orbb 2");
        let cmd_hossman = parse_addbot_args("hossman 2").expect("parse addbot hossman 2");
        let added_orbb = arena
            .add_bot_spec(
                &cmd_orbb.name,
                cmd_orbb.skill.unwrap_or(2.0),
                cmd_orbb.team.as_deref(),
                cmd_orbb.altname.as_deref(),
                1000,
            )
            .expect("spawn Orbb");
        let added_hossman = arena
            .add_bot_spec(
                &cmd_hossman.name,
                cmd_hossman.skill.unwrap_or(2.0),
                cmd_hossman.team.as_deref(),
                cmd_hossman.altname.as_deref(),
                1000,
            )
            .expect("spawn Hossman");

        let spawned_names: Vec<&str> = arena.bots().iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            spawned_names,
            vec!["Orbb", "Hossman"],
            "addbot orbb 2 + addbot hossman 2 must spawn Orbb and Hossman, NOT Sarge/Visor"
        );
        assert_eq!(added_orbb.model_spec(), "orbb/default");
        assert_eq!(added_hossman.model_spec(), "biker/hossman");

        let mut inner = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("init Q3Renderer");
        inner
            .load_world_bytes(&bsp_bytes)
            .expect("load q3dm1 world");
        let mut renderer = RecordingRenderer::new(inner);
        let mut assets = BotModelAssets::register_with_paks(&mut renderer, Arc::clone(&paks));

        let sarge_rig = assets
            .ensure_rig(&mut renderer, "sarge/default")
            .expect("sarge fallback rig");
        let visor_rig = assets
            .ensure_rig(&mut renderer, "visor/default")
            .expect("visor rig");
        let biker_default_rig = assets
            .ensure_rig(&mut renderer, "biker/default")
            .expect("biker default rig");

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        arena.submit_to_renderer(&mut renderer, &mut assets, 1000);

        let orbb_rig = assets
            .rig_for("orbb/default")
            .expect("orbb/default dynamically registered & cached");
        let hossman_rig = assets
            .rig_for("biker/hossman")
            .expect("biker/hossman dynamically registered & cached");

        assert!(orbb_rig.parts.is_complete() && hossman_rig.parts.is_complete());
        assert_ne!(orbb_rig.parts.lower_model, sarge_rig.parts.lower_model);
        assert_ne!(orbb_rig.parts.head_model, visor_rig.parts.head_model);
        assert_ne!(hossman_rig.parts.lower_model, sarge_rig.parts.lower_model);
        assert_ne!(hossman_rig.parts.head_model, visor_rig.parts.head_model);
        assert_ne!(orbb_rig.parts.lower_model, hossman_rig.parts.lower_model);
        assert_ne!(
            hossman_rig.parts.head_skin,
            biker_default_rig.parts.head_skin
        );
        assert_eq!(
            orbb_rig.anim.torso_attack_start, 93,
            "Orbb rig must parse real models/players/orbb/animation.cfg (TORSO_ATTACK=93)"
        );

        assert_eq!(renderer.entities.len(), 10);
        assert_eq!(renderer.entities[0].h_model, orbb_rig.parts.lower_model);
        assert_eq!(renderer.entities[0].custom_skin, orbb_rig.parts.lower_skin);
        assert_eq!(renderer.entities[1].h_model, orbb_rig.parts.upper_model);
        assert_eq!(renderer.entities[2].h_model, orbb_rig.parts.head_model);
        assert_eq!(renderer.entities[5].h_model, hossman_rig.parts.lower_model);
        assert_eq!(
            renderer.entities[5].custom_skin,
            hossman_rig.parts.lower_skin
        );
        assert_eq!(renderer.entities[6].h_model, hossman_rig.parts.upper_model);
        assert_eq!(renderer.entities[7].h_model, hossman_rig.parts.head_model);
        assert_eq!(
            renderer.entities[7].custom_skin,
            hossman_rig.parts.head_skin
        );
    }

    #[test]
    fn real_pak_missing_skin_and_model_fall_back_to_default_and_sarge() {
        let Some((paks, _bsp_bytes, _clip)) = load_q3dm1_clip() else {
            return;
        };
        let inner = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("init Q3Renderer");
        let mut renderer = RecordingRenderer::new(inner);
        let mut assets = BotModelAssets::register_with_paks(&mut renderer, Arc::clone(&paks));

        let sarge_rig = assets
            .ensure_rig(&mut renderer, "sarge/default")
            .expect("sarge fallback rig");
        let orbb_rig = assets
            .ensure_rig(&mut renderer, "orbb/default")
            .expect("orbb default rig");
        let orbb_missing_skin = assets
            .ensure_rig(&mut renderer, "orbb/no_such_skin")
            .expect("missing skin falls back to default");
        assert_eq!(
            orbb_missing_skin.parts, orbb_rig.parts,
            "missing skin on existing model falls back to default skin"
        );
        let missing_model = assets
            .ensure_rig(&mut renderer, "no_such_model_xyz/default")
            .expect("missing model falls back to sarge");
        assert_eq!(
            missing_model.parts, sarge_rig.parts,
            "missing model falls back to sarge/default"
        );
    }

    #[test]
    fn real_pak_all_32_bots_register_complete_rigs_without_sarge_fallback() {
        let Some((paks, _bsp, _clip)) = load_q3dm1_clip() else {
            return;
        };
        let roster =
            ioq3_game::g_bot::BotRoster::load_from_pak_set(&paks).expect("load scripts/bots.txt");
        let inner = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("init Q3Renderer");
        let mut renderer = RecordingRenderer::new(inner);
        let mut assets = BotModelAssets::register_with_paks(&mut renderer, Arc::clone(&paks));
        let sarge_rig = assets
            .ensure_rig(&mut renderer, "sarge/default")
            .expect("sarge rig");

        for bot in &roster {
            let rig = assets
                .ensure_rig(&mut renderer, &bot.model)
                .unwrap_or_else(|| {
                    panic!("failed to register rig for {} ({})", bot.name, bot.model)
                });
            assert!(
                rig.parts.is_complete(),
                "bot {} ({}) must load complete lower/upper/head MD3 + skins",
                bot.name,
                bot.model
            );
            let (model_dir, _) = split_model_and_skin(&bot.model);
            if model_dir != "sarge" {
                assert_ne!(
                    rig.parts.head_model, sarge_rig.parts.head_model,
                    "bot {} ({}) must load its own head.md3, not sarge fallback",
                    bot.name, bot.model
                );
            }
        }
    }

    #[test]
    fn quad_third_person_bot_submits_quad_shell_and_blue_dlight_and_honors_quad_damage() {
        use ioq3_game::bg_public::{PW_QUAD, STAT_HEALTH};
        use ioq3_qcommon::player_state::PlayerState;

        use super::{BotPartHandles, CharacterModelRig, anim_frames_for_model};

        let _clip = ClipMap::default();
        let mut arena = BotArena::from_map(SYNTHETIC_FOUR_SPAWN_ENTITIES, 1, 2.0, 1_000);
        assert_eq!(arena.bots().len(), 1);
        arena.bots_mut()[0].model_name = "sarge".to_owned();
        arena.bots_mut()[0].skin_name = "default".to_owned();
        arena.bots_mut()[0].ps.origin = [200.0, 0.0, 24.0];
        arena.bots_mut()[0].ps.stats[STAT_HEALTH] = 200;

        // 1. Quad hitscan (3x MG = 21 dmg) vs normal MG (7 dmg), and Quad melee (3x Gauntlet = 150 dmg).
        let mut player_ps = PlayerState::default();
        player_ps.powerups[PW_QUAD] = 35_000;
        let q_factor = crate::world_sim::quad_damage_factor(&player_ps, 5_000, 3.0);
        let mg_quad = crate::world_sim::scale_quad_damage(7, q_factor);
        assert_eq!(mg_quad, 21);
        let hit = arena
            .apply_hitscan_ray([0.0, 0.0, 24.0], [300.0, 0.0, 24.0], mg_quad, 5_000)
            .expect("quad MG hits bot");
        assert!(!hit.killed);
        assert_eq!(arena.bots()[0].health(), 179);

        // Gauntlet melee with Quad (50 * 3 = 150) drops 179 -> 29.
        let melee_quad = crate::world_sim::scale_quad_damage(50, q_factor);
        assert_eq!(melee_quad, 150);
        let hit2 = arena
            .apply_hitscan_ray([180.0, 0.0, 24.0], [228.0, 0.0, 24.0], melee_quad, 5_400)
            .expect("quad gauntlet hits bot");
        assert!(!hit2.killed);
        assert_eq!(arena.bots()[0].health(), 29);

        // After expiry, damage returns to 1x (MG = 7 -> 29 - 7 = 22).
        let normal_factor = crate::world_sim::quad_damage_factor(&player_ps, 40_000, 3.0);
        let mg_normal = crate::world_sim::scale_quad_damage(7, normal_factor);
        assert_eq!(mg_normal, 7);
        let _ = arena
            .apply_hitscan_ray([0.0, 0.0, 24.0], [300.0, 0.0, 24.0], mg_normal, 40_000)
            .expect("post-expiry MG hits bot");
        assert_eq!(arena.bots()[0].health(), 22);

        // 2. Third-person bot with PW_QUAD submits powerups/quad shell on lower/upper/head,
        //    powerups/quadWeapon on weapon/barrel, and blue dynamic light [0.2, 0.2, 1.0].
        arena.bots_mut()[0].ps.powerups[PW_QUAD] = 50_000;
        let inner = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut rec = RecordingRenderer::new(inner);
        let mut assets = BotModelAssets::register(&mut rec);
        assets.machinegun_model = QHandle::new(20);
        assets.machinegun_barrel_model = QHandle::new(21);
        let rig = CharacterModelRig {
            parts: BotPartHandles {
                lower_model: QHandle::new(30),
                upper_model: QHandle::new(31),
                head_model: QHandle::new(32),
                lower_skin: QHandle::INVALID,
                upper_skin: QHandle::INVALID,
                head_skin: QHandle::INVALID,
            },
            anim: anim_frames_for_model("sarge"),
        };
        assets.rigs.insert("sarge/default".to_owned(), rig);

        rec.clear_scene();
        arena.submit_to_renderer(&mut rec, &mut assets, 10_000);

        let quad_shell_count = rec
            .entities
            .iter()
            .filter(|e| e.custom_shader == assets.powerup_shaders.quad)
            .count();
        let quad_weapon_count = rec
            .entities
            .iter()
            .filter(|e| e.custom_shader == assets.powerup_shaders.quad_weapon)
            .count();
        assert_eq!(
            quad_shell_count, 3,
            "third-person Quad bot must submit powerups/quad shell on lower, upper, and head"
        );
        assert_eq!(
            quad_weapon_count, 2,
            "third-person Quad bot must submit powerups/quadWeapon on gun and barrel"
        );
        assert_eq!(rec.lights.len(), 1, "Quad bot must emit blue dynamic light");
        assert!(
            (200.0..=231.0).contains(&rec.lights[0].1),
            "Quad bot dlight intensity must be 200..=231, got {}",
            rec.lights[0].1
        );
        assert_eq!(rec.lights[0].2, crate::view_bob::QUAD_DLIGHT_RGB);
    }

    fn synthetic_solid_floor_clipmap() -> ClipMap {
        use ioq3_qcommon::cm_load::{CBrush, CBrushSide, CLeaf, CModel, CNode, CPlane};

        let mut planes = Vec::new();
        let defs: [([f32; 3], f32); 6] = [
            ([-1.0, 0.0, 0.0], 500.0),
            ([1.0, 0.0, 0.0], 500.0),
            ([0.0, -1.0, 0.0], 500.0),
            ([0.0, 1.0, 0.0], 500.0),
            ([0.0, 0.0, -1.0], 32.0),
            ([0.0, 0.0, 1.0], 0.0),
        ];
        let mut sides = Vec::with_capacity(6);
        for (normal, dist) in defs {
            let signbits = u8::from(normal[0] < 0.0)
                | (u8::from(normal[1] < 0.0) << 1)
                | (u8::from(normal[2] < 0.0) << 2);
            let plane_index = planes.len();
            planes.push(CPlane {
                normal,
                dist,
                signbits,
            });
            sides.push(CBrushSide {
                plane_index,
                surface_flags: 0,
                shader_num: 0,
            });
        }
        ClipMap {
            planes,
            nodes: vec![CNode {
                plane_index: 0,
                children: [-1, -1],
            }],
            leafs: vec![CLeaf {
                cluster: 0,
                area: 0,
                mins: [-500.0, -500.0, -32.0],
                maxs: [500.0, 500.0, 0.0],
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 1,
            }],
            leaf_brushes: vec![0],
            brushes: vec![CBrush {
                shader_num: 0,
                contents: CONTENTS_SOLID,
                bounds_min: [-500.0, -500.0, -32.0],
                bounds_max: [500.0, 500.0, 0.0],
                sides,
                check_count: 0,
            }],
            models: vec![CModel::default()],
            num_clusters: 1,
            cluster_bytes: 1,
            visibility: vec![0xff],
            num_areas: 1,
            area_portals: vec![0],
            ..ClipMap::default()
        }
    }

    #[test]
    fn offline_bot_submission_respects_cg_shadows_modes() {
        use super::{BotPartHandles, CharacterModelRig, anim_frames_for_model};
        use ioq3_cgame::cg_shadows::ShadowMode;
        use ioq3_renderer::RF_NOSHADOW;

        let clip = synthetic_solid_floor_clipmap();

        let mut arena = BotArena::from_map(SYNTHETIC_FOUR_SPAWN_ENTITIES, 1, 2.0, 1_000);
        arena.bots_mut()[0].ps.origin = [0.0, 0.0, 24.0];

        let inner = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut rec = RecordingRenderer::new(inner);
        let mut assets = BotModelAssets::register(&mut rec);
        let rig = CharacterModelRig {
            parts: BotPartHandles {
                lower_model: QHandle::new(30),
                upper_model: QHandle::new(31),
                head_model: QHandle::new(32),
                lower_skin: QHandle::INVALID,
                upper_skin: QHandle::INVALID,
                head_skin: QHandle::INVALID,
            },
            anim: anim_frames_for_model("sarge"),
        };
        assets.rigs.insert("sarge/default".to_owned(), rig);

        rec.clear_scene();
        arena.submit_to_renderer_with_shadows(
            &mut rec,
            &mut assets,
            2_000,
            Some(&clip),
            ShadowMode::BlobMark,
        );
        assert_eq!(
            rec.polys.len(),
            1,
            "cg_shadows=1 must emit 1 floor blob shadow poly for offline bot"
        );
        assert_eq!(
            rec.polys[0].0, assets.shadow_shader,
            "offline bot shadow poly must use gfx/damage/shadow shader"
        );

        rec.clear_scene();
        arena.submit_to_renderer_with_shadows(
            &mut rec,
            &mut assets,
            2_000,
            Some(&clip),
            ShadowMode::Off,
        );
        assert!(
            rec.polys.is_empty(),
            "cg_shadows=0 must emit zero shadow polys for offline bot"
        );

        rec.clear_scene();
        arena.submit_to_renderer_with_shadows(
            &mut rec,
            &mut assets,
            2_000,
            Some(&clip),
            ShadowMode::Stencil,
        );
        assert!(
            rec.polys.is_empty(),
            "cg_shadows=2 must emit zero blob shadow polys for offline bot"
        );
        assert!(
            rec.entities.iter().all(|e| (e.renderfx & RF_NOSHADOW) == 0),
            "cg_shadows=2 must leave offline bot RefEntities without RF_NOSHADOW"
        );
    }

    fn open_discovered_baseq3_paks() -> Option<Arc<PakSet>> {
        let basedir = ioq3_qcommon::pak::discover_game_basedir(None)
            .ok()
            .or_else(|| {
                let fallback = Path::new(DEFAULT_BASEDIR).to_path_buf();
                fallback.join("pak0.pk3").is_file().then_some(fallback)
            });
        let Some(basedir) = basedir else {
            eprintln!("skipping offline bot chat test: baseq3 basedir not discovered");
            return None;
        };
        let Ok(paks) = PakSet::open(&basedir) else {
            eprintln!(
                "skipping offline bot chat test: failed to open PakSet at {}",
                basedir.display()
            );
            return None;
        };
        if !paks.contains_file("botfiles/rchat.c") {
            eprintln!("skipping offline bot chat test: botfiles/rchat.c missing from PakSet");
            return None;
        }
        Some(Arc::new(paks))
    }

    fn collect_chat_until(
        arena: &mut super::BotManager,
        start_ms: i32,
        end_ms: i32,
        player_origin: [f32; 3],
        player_health: i32,
        clip: &ClipMap,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        let mut now_ms = start_ms;
        while now_ms <= end_ms {
            let outcome = arena.step(now_ms, player_origin, [0.0; 3], player_health, clip);
            lines.extend(outcome.chat_lines);
            now_ms += 100;
        }
        lines
    }

    fn assert_formatted_bot_chat_line(line: &str, expected_bot_name: &str) {
        let expected_prefix = format!("{expected_bot_name}^7: ^2");
        assert!(
            line.starts_with(&expected_prefix),
            "expected chat line from {expected_bot_name} prefixed with {expected_prefix:?}, got {line:?}"
        );
        let body = &line[expected_prefix.len()..];
        assert!(
            !body.trim().is_empty() && !body.contains("[invalid var]"),
            "bot chat message body must be non-empty and cleanly expanded, got {line:?}"
        );
    }

    #[test]
    fn offline_bot_chat_emits_authentic_enter_and_death_lines_from_pakset() {
        use ioq3_game::bg_public::GT_FFA;
        use ioq3_game::g_bot::BotRoster;

        use super::{BotChatPace, BotChatPolicy, BotManager};

        let Some(paks) = open_discovered_baseq3_paks() else {
            return;
        };
        let clip = synthetic_solid_floor_clipmap();
        let roster = Arc::new(BotRoster::load_from_pak_set(&paks).expect("load scripts/bots.txt"));

        // Pre-spawn Sarge before attaching PakSet so virtual slot 1 registration is exercised,
        // then add Orbb after attaching PakSet so dynamic slot 2 enter-game registration is exercised.
        let mut arena = BotManager::from_map_with_roster_for_gametype(
            SYNTHETIC_FOUR_SPAWN_ENTITIES,
            roster,
            1,
            4.0,
            GT_FFA,
            1_000,
        );
        arena.set_chat_player_name("Ranger");
        arena.set_chat_map_name("q3dm17");
        assert!(
            arena.enable_chat_from_paks(Arc::clone(&paks)),
            "enable_chat_from_paks must load real Q3A botfiles"
        );
        arena.configure_chat(BotChatPolicy::Enabled, BotChatPace::Fast);
        let added = arena
            .add_bot_spec("orbb", 4.0, None, None, 1_000)
            .expect("add Orbb");
        assert_eq!(added.name, "Orbb", "second bot must resolve to Orbb");
        assert_eq!(arena.bots()[0].chat_slot, 1, "Sarge occupies slot 1");
        assert_eq!(arena.bots()[1].chat_slot, 2, "Orbb occupies slot 2");

        let far_player = [10_000.0, 0.0, 24.0];
        let enter_lines = collect_chat_until(&mut arena, 1_100, 5_500, far_player, 100, &clip);
        assert!(
            enter_lines.iter().any(|l| l.starts_with("Sarge^7: ^2")),
            "pre-spawned Sarge must emit authentic game_enter chat: {enter_lines:?}"
        );
        assert!(
            enter_lines.iter().any(|l| l.starts_with("Orbb^7: ^2")),
            "newly added Orbb must emit authentic game_enter chat: {enter_lines:?}"
        );
        for line in &enter_lines {
            let speaker = if line.starts_with("Sarge") {
                "Sarge"
            } else {
                "Orbb"
            };
            assert_formatted_bot_chat_line(line, speaker);
        }

        // Lethal railgun hitscan from player onto Orbb triggers authentic BotChat_Death.
        let orbb_origin = arena.bots()[1].ps.origin;
        let hit = arena
            .apply_hitscan_ray(
                [orbb_origin[0] - 80.0, orbb_origin[1], orbb_origin[2] + 10.0],
                [orbb_origin[0] + 80.0, orbb_origin[1], orbb_origin[2] + 10.0],
                150,
                6_000,
            )
            .expect("rail shot must strike Orbb");
        assert!(hit.killed, "150 damage rail shot must kill Orbb");

        let death_lines = collect_chat_until(&mut arena, 6_100, 10_400, far_player, 100, &clip);
        let orbb_death = death_lines
            .iter()
            .find(|l| l.starts_with("Orbb^7: ^2"))
            .expect("fragged Orbb must emit authentic death chat line");
        assert_formatted_bot_chat_line(orbb_death, "Orbb");
    }

    #[test]
    fn offline_bot_chat_emits_frag_taunt_rchat_reply_and_honors_muted_policy() {
        use ioq3_game::bg_public::GT_FFA;
        use ioq3_game::g_bot::BotRoster;

        use super::{BotChatPace, BotChatPolicy, BotManager};

        let Some(paks) = open_discovered_baseq3_paks() else {
            return;
        };
        let clip = ClipMap::default();
        let single_spawn =
            r#"{ "classname" "info_player_deathmatch" "origin" "220 0 24" "angle" "180" }"#;
        let roster = Arc::new(BotRoster::load_from_pak_set(&paks).expect("load scripts/bots.txt"));

        let mut arena = BotManager::from_map_with_roster_for_gametype(
            single_spawn,
            roster,
            0,
            5.0,
            GT_FFA,
            1_000,
        );
        arena.set_chat_player_name("Ranger");
        arena.configure_chat(BotChatPolicy::Enabled, BotChatPace::Fast);
        assert!(
            arena.enable_chat_from_paks(Arc::clone(&paks)),
            "attach real Q3A paks"
        );
        arena
            .add_bot_spec("anarki", 5.0, None, None, 1_000)
            .expect("spawn Anarki");

        // Drain Anarki's initial game_enter line while keeping the human player out of sight.
        for step_idx in 1..=45 {
            let now_ms = 1_000 + step_idx * 100;
            arena.bots_mut()[0].ps.origin = [220.0, 0.0, 24.0];
            arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let _ = arena.step(now_ms, [10_000.0, 0.0, 24.0], [0.0; 3], 100, &clip);
        }

        // 1. Place low-health human player directly in front of Anarki so Anarki scores a frag
        //    and emits an authentic character-specific kill taunt.
        let mut frag_chat_lines = Vec::new();
        let mut current_player_hp = 5_i32;
        for step_idx in 0..=45 {
            let now_ms = 6_000 + step_idx * 100;
            arena.bots_mut()[0].ps.origin = [220.0, 0.0, 24.0];
            arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let out = arena.step(now_ms, [0.0, 0.0, 24.0], [0.0; 3], current_player_hp, &clip);
            current_player_hp = current_player_hp.saturating_sub(out.player_damage_taken);
            frag_chat_lines.extend(out.chat_lines);
        }
        assert!(
            current_player_hp <= 0,
            "skill-5 Anarki must frag 5-HP visible player, remaining hp {current_player_hp}"
        );
        assert!(
            !frag_chat_lines.is_empty(),
            "Anarki must emit kill chat after fragging human player"
        );
        assert_formatted_bot_chat_line(&frag_chat_lines[0], "Anarki");

        // 2. Player `say` message triggers authentic `botfiles/rchat.c` reply from Anarki.
        arena.notify_player_chat("Ranger", "you look strange today", GT_FFA, "q3dm1", 15_000);
        let mut reply_lines = Vec::new();
        for step_idx in 1..=45 {
            let now_ms = 15_000 + step_idx * 100;
            arena.bots_mut()[0].ps.origin = [220.0, 0.0, 24.0];
            arena.bots_mut()[0].ps.velocity = [0.0; 3];
            let out = arena.step(now_ms, [10_000.0, 0.0, 24.0], [0.0; 3], 100, &clip);
            reply_lines.extend(out.chat_lines);
        }
        assert!(
            !reply_lines.is_empty(),
            "Anarki must reply to player say via botfiles/rchat.c"
        );
        assert_formatted_bot_chat_line(&reply_lines[0], "Anarki");

        // 3. Muted policy suppresses all enter, death, random, and rchat utterances.
        arena.configure_chat(BotChatPolicy::Muted, BotChatPace::Fast);
        arena.notify_player_chat("Ranger", "are you male or female", GT_FFA, "q3dm1", 25_000);
        let _ = arena.apply_hitscan_ray([0.0, 0.0, 24.0], [300.0, 0.0, 24.0], 200, 25_100);
        let muted_lines = collect_chat_until(
            &mut arena,
            25_200,
            32_000,
            [10_000.0, 0.0, 24.0],
            100,
            &clip,
        );
        assert!(
            muted_lines.is_empty(),
            "BotChatPolicy::Muted must suppress all offline bot chat lines, got {muted_lines:?}"
        );
    }

    fn synthetic_box_brush_clipmap(mins: [f32; 3], maxs: [f32; 3], contents: i32) -> ClipMap {
        use ioq3_qcommon::cm_load::{CBrush, CBrushSide, CLeaf, CModel, CNode, CPlane};

        let defs: [([f32; 3], f32); 6] = [
            ([-1.0, 0.0, 0.0], -mins[0]),
            ([1.0, 0.0, 0.0], maxs[0]),
            ([0.0, -1.0, 0.0], -mins[1]),
            ([0.0, 1.0, 0.0], maxs[1]),
            ([0.0, 0.0, -1.0], -mins[2]),
            ([0.0, 0.0, 1.0], maxs[2]),
        ];
        let mut planes = Vec::with_capacity(6);
        let mut sides = Vec::with_capacity(6);
        for (normal, dist) in defs {
            let signbits = u8::from(normal[0] < 0.0)
                | (u8::from(normal[1] < 0.0) << 1)
                | (u8::from(normal[2] < 0.0) << 2);
            let plane_index = planes.len();
            planes.push(CPlane {
                normal,
                dist,
                signbits,
            });
            sides.push(CBrushSide {
                plane_index,
                surface_flags: 0,
                shader_num: 0,
            });
        }
        ClipMap {
            planes,
            nodes: vec![CNode {
                plane_index: 0,
                children: [-1, -1],
            }],
            leafs: vec![CLeaf {
                cluster: 0,
                area: 0,
                mins,
                maxs,
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 1,
            }],
            leaf_brushes: vec![0],
            brushes: vec![CBrush {
                shader_num: 0,
                contents,
                bounds_min: mins,
                bounds_max: maxs,
                sides,
                check_count: 0,
            }],
            models: vec![CModel::default()],
            num_clusters: 1,
            cluster_bytes: 1,
            visibility: vec![0xff],
            num_areas: 1,
            area_portals: vec![0],
            ..ClipMap::default()
        }
    }

    #[test]
    fn scan_crosshair_target_selects_closest_bot_and_ignores_dead_invis_fog_and_walls() {
        use ioq3_game::bg_public::PW_INVIS;

        let collinear = r#"
{ "classname" "info_player_deathmatch" "origin" "0 0 24" }
{ "classname" "info_player_deathmatch" "origin" "200 0 24" }
{ "classname" "info_player_deathmatch" "origin" "400 0 24" }
"#;
        let mut arena = BotArena::from_map(collinear, 2, 3.0, 1_000);
        let eye = [0.0, 0.0, 40.0];
        let forward = [1.0, 0.0, 0.0];

        assert_eq!(
            arena.scan_crosshair_target(eye, forward, None, 1_000),
            Some("Sarge"),
            "crosshair ray must return the closest aimed-at bot"
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, [0.0, 1.0, 0.0], None, 1_000),
            None,
            "off-axis crosshair ray must return None"
        );

        let blocking_wall = synthetic_box_brush_clipmap(
            [90.0, -128.0, -64.0],
            [110.0, 128.0, 128.0],
            CONTENTS_SOLID,
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, Some(&blocking_wall), 1_000),
            None,
            "BSP solid wall in front of bot must block crosshair target scan"
        );
        let back_wall = synthetic_box_brush_clipmap(
            [300.0, -128.0, -64.0],
            [320.0, 128.0, 128.0],
            CONTENTS_SOLID,
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, Some(&back_wall), 1_000),
            Some("Sarge"),
            "wall behind closer bot must not block sighting it"
        );

        let fog_volume = synthetic_box_brush_clipmap(
            [170.0, -128.0, -64.0],
            [230.0, 128.0, 128.0],
            CONTENTS_FOG,
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, Some(&fog_volume), 1_000),
            None,
            "bot inside CONTENTS_FOG volume must not show crosshair name"
        );

        arena.bots_mut()[0].ps.powerups[PW_INVIS] = 5_000;
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, None, 1_000),
            Some("Visor"),
            "invisible bot must be skipped in favor of visible bot behind it"
        );
        arena.bots_mut()[1].ps.powerups[PW_INVIS] = 5_000;
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, None, 1_000),
            None,
            "all invisible bots must return None"
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, None, 5_000),
            Some("Sarge"),
            "expired PW_INVIS (powerups[PW_INVIS] <= now_ms) must make bot visible again"
        );
        arena.bots_mut()[0].ps.powerups[PW_INVIS] = 0;
        arena.bots_mut()[1].ps.powerups[PW_INVIS] = 0;

        let kill = arena
            .apply_hitscan_ray([0.0, 0.0, 24.0], [250.0, 0.0, 24.0], 500, 1_000)
            .expect("lethal ray should kill Sarge");
        assert!(kill.killed, "Sarge must be dead");
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, None, 1_000),
            Some("Visor"),
            "dead closer bot must be ignored so living bot behind it is sighted"
        );
        assert_eq!(
            arena.scan_crosshair_target(eye, forward, Some(&back_wall), 1_000),
            None,
            "wall at X=300 must block sighting Visor at X=400 once Sarge is dead"
        );
    }
}
