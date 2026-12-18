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

use ioq3_game::ai_main::{
    BotAiNode, BotBrain, BotCombatStyle, BotEnemyObservation, BotGoalTarget, BotSkillProfile,
    BotWorldPerception,
};
use ioq3_game::bg_pmove::{ENTITYNUM_NONE, pmove};
use ioq3_game::bg_public::{
    ANIM_TOGGLEBIT, CONTENTS_PLAYERCLIP, CONTENTS_SOLID, DEFAULT_HEIGHT, DEFAULT_VIEWHEIGHT,
    MINS_Z, PLAYER_WIDTH, PM_DEAD, PM_NORMAL, Pmove, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH,
    STAT_WEAPONS, WEAPON_READY, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_combat::{
    DAMAGE_RADIUS, DEFAULT_PLAYER_MASS, can_damage, compute_damage, radius_damage_points,
};
use ioq3_game::g_spawn::{parse_entity_lump, spawn_float, spawn_vector};
use ioq3_game::g_weapon::{
    ClipMapHost, DEFAULT_SHOTGUN_DAMAGE, GAUNTLET_DAMAGE, LIGHTNING_DAMAGE, MACHINEGUN_DAMAGE,
    MUZZLE_FORWARD_OFFSET, SURF_NOIMPACT,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, angles_to_axis, cross_product, matrix_multiply, perpendicular_vector, q_crandom,
    q_random, vector_add, vector_length, vector_length_squared, vector_ma, vector_normalize2,
    vector_subtract,
};
use ioq3_renderer::{Orientation, QHandle, RF_MINLIGHT, RefEntity, RefEntityType, RefExport};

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
    /// Returns `true` when all three MD3 meshes and default skins loaded with valid handles.
    pub(crate) const fn is_complete(self) -> bool {
        self.lower_model.is_valid()
            && self.upper_model.is_valid()
            && self.head_model.is_valid()
            && self.lower_skin.is_valid()
            && self.upper_skin.is_valid()
            && self.head_skin.is_valid()
    }
}

/// Registered MD3 models and skins for classic Q3A bots and their held weapons.
#[derive(Clone, Debug, Default)]
pub(crate) struct BotModelAssets {
    pub(crate) players: HashMap<String, BotPartHandles>,
    pub(crate) machinegun_model: QHandle,
    pub(crate) machinegun_barrel_model: QHandle,
    pub(crate) rocketl_model: QHandle,
    pub(crate) railgun_model: QHandle,
}

impl BotModelAssets {
    /// Registers articulated 3-part player MD3 models/skins (`sarge`, `visor`, `anarki`,
    /// `major`, `crash`) and weapon models (`machinegun`, `rocketl`, `railgun`) with `renderer`.
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let mut players = HashMap::with_capacity(CLASSIC_BOT_ROSTER.len());
        for entry in CLASSIC_BOT_ROSTER {
            let model = entry.model_name;
            let handles = BotPartHandles {
                lower_model: renderer.register_model(&format!("models/players/{model}/lower.md3")),
                upper_model: renderer.register_model(&format!("models/players/{model}/upper.md3")),
                head_model: renderer.register_model(&format!("models/players/{model}/head.md3")),
                lower_skin: renderer
                    .register_skin(&format!("models/players/{model}/lower_default.skin")),
                upper_skin: renderer
                    .register_skin(&format!("models/players/{model}/upper_default.skin")),
                head_skin: renderer
                    .register_skin(&format!("models/players/{model}/head_default.skin")),
            };
            players.insert(model.to_string(), handles);
        }

        Self {
            players,
            machinegun_model: renderer.register_model("models/weapons2/machinegun/machinegun.md3"),
            machinegun_barrel_model: renderer
                .register_model("models/weapons2/machinegun/machinegun_barrel.md3"),
            rocketl_model: renderer.register_model("models/weapons2/rocketl/rocketl.md3"),
            railgun_model: renderer.register_model("models/weapons2/railgun/railgun.md3"),
        }
    }

    /// Resolves registered 3-part handles for `model_name`, falling back to `"sarge"`.
    pub(crate) fn parts_for(&self, model_name: &str) -> Option<BotPartHandles> {
        let key = model_name.to_ascii_lowercase();
        self.players
            .get(&key)
            .copied()
            .or_else(|| self.players.get("sarge").copied())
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
}

/// Per-frame simulation summary returned by [`BotArena::step`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BotStepOutcome {
    pub(crate) player_damage_taken: i32,
    pub(crate) player_knockback: [f32; 3],
    pub(crate) bot_fire_events: Vec<BotShotVisual>,
    pub(crate) fragged_bots: Vec<String>,
    pub(crate) bot_respawns: Vec<[f32; 3]>,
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
}

impl ArenaBot {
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

/// Manages all 3D arena bots, map spawn points, patrol waypoints, combat, and MD3 submission.
#[derive(Clone, Debug)]
pub(crate) struct BotArena {
    bots: Vec<ArenaBot>,
    spawns: Vec<SpawnPoint>,
    waypoints: Vec<[f32; 3]>,
    player_frags: i32,
}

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
    damage: i32,
    knockback: i32,
    dir: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
struct ModelAnimFrames {
    torso_stand: i32,
    torso_attack_start: i32,
    torso_attack_len: i32,
    legs_idle_start: i32,
    legs_idle_len: i32,
    legs_run_start: i32,
    legs_run_len: i32,
    legs_jump_start: i32,
}

impl BotArena {
    /// Extracts `info_player_deathmatch` spawns (falling back to `info_player_start`) and
    /// places `bot_count` classic Q3A bots at distinct spawn points.
    pub(crate) fn from_map(entity_string: &str, bot_count: usize, skill: f32, now_ms: i32) -> Self {
        let (spawns, waypoints) = extract_map_spawns_and_waypoints(entity_string);
        let mut bots = Vec::with_capacity(bot_count);

        if !spawns.is_empty() {
            // Start at spawn index 1 when multiple spawns exist so index 0 stays free for the player.
            let start_offset = usize::from(spawns.len() > 1);
            for idx in 0..bot_count {
                let spawn = spawns[(start_offset + idx) % spawns.len()];
                let roster_idx = idx % CLASSIC_BOT_ROSTER.len();
                let entry = CLASSIC_BOT_ROSTER[roster_idx];
                let cycle = idx / CLASSIC_BOT_ROSTER.len();
                let name = if cycle == 0 {
                    entry.name.to_string()
                } else {
                    format!("{} {}", entry.name, cycle + 1)
                };

                let skill_profile = BotSkillProfile::for_skill_and_style(skill, entry.combat_style);
                let idx_i32 = i32::try_from(idx).unwrap_or(0);
                let rng_seed = BASE_BOT_RNG_SEED.wrapping_add(idx_i32.wrapping_mul(BOT_RNG_STRIDE));
                let brain = BotBrain::with_seed(skill_profile, rng_seed);
                let ps = build_bot_player_state(idx, spawn, now_ms);
                let patrol_target_idx = if waypoints.is_empty() {
                    0
                } else {
                    (idx + 2) % waypoints.len()
                };

                bots.push(ArenaBot {
                    id: idx,
                    name,
                    model_name: entry.model_name.to_string(),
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
                });
            }
        }

        Self {
            bots,
            spawns,
            waypoints,
            player_frags: 0,
        }
    }

    /// Adds a single bot to the arena at an available spawn point, returning its assigned name.
    pub(crate) fn add_bot(
        &mut self,
        requested_name: Option<&str>,
        skill: f32,
        now_ms: i32,
    ) -> Option<String> {
        let spawn = *self.spawns.get(
            (usize::from(self.spawns.len() > 1) + self.bots.len()) % self.spawns.len().max(1),
        )?;
        let idx = self.bots.len();
        let entry = requested_name
            .and_then(|req| {
                CLASSIC_BOT_ROSTER.iter().copied().find(|candidate| {
                    candidate.name.eq_ignore_ascii_case(req)
                        || candidate.model_name.eq_ignore_ascii_case(req)
                })
            })
            .unwrap_or(CLASSIC_BOT_ROSTER[idx % CLASSIC_BOT_ROSTER.len()]);
        let same_model_count = self
            .bots
            .iter()
            .filter(|b| b.model_name.eq_ignore_ascii_case(entry.model_name))
            .count();
        let name = if same_model_count == 0 {
            entry.name.to_string()
        } else {
            format!("{} {}", entry.name, same_model_count + 1)
        };
        let clamped_skill = skill.clamp(1.0, 5.0);
        let skill_profile = BotSkillProfile::for_skill_and_style(clamped_skill, entry.combat_style);
        let idx_i32 = i32::try_from(idx).unwrap_or(0);
        let rng_seed = BASE_BOT_RNG_SEED.wrapping_add(idx_i32.wrapping_mul(BOT_RNG_STRIDE));
        let brain = BotBrain::with_seed(skill_profile, rng_seed);
        let ps = build_bot_player_state(idx, spawn, now_ms);
        let patrol_target_idx = if self.waypoints.is_empty() {
            0
        } else {
            (idx + 2) % self.waypoints.len()
        };
        self.bots.push(ArenaBot {
            id: idx,
            name: name.clone(),
            model_name: entry.model_name.to_string(),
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
        });
        Some(name)
    }

    /// Removes bots matching `target` (`"allbots"`/`"all"` removes every bot), returning how many
    /// bots were kicked.
    pub(crate) fn kick_bots(&mut self, target: &str) -> usize {
        let before = self.bots.len();
        if target.eq_ignore_ascii_case("allbots") || target.eq_ignore_ascii_case("all") {
            self.bots.clear();
        } else {
            let needle = target.to_ascii_lowercase();
            self.bots.retain(|bot| {
                !bot.name.to_ascii_lowercase().contains(&needle)
                    && !bot.model_name.eq_ignore_ascii_case(&needle)
            });
        }
        before.saturating_sub(self.bots.len())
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
    /// and 3-second dead-bot respawning for one simulation frame.
    pub(crate) fn step(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        player_vel: [f32; 3],
        player_health: i32,
        clip: &ClipMap,
    ) -> BotStepOutcome {
        let mut outcome = BotStepOutcome::default();

        // 1. Respawn dead bots whose 3-second timer has elapsed at the furthest spawn from the player.
        self.process_respawns(now_ms, player_origin, clip, &mut outcome);

        // 2. Capture immutable perception snapshot of all bots before stepping each bot.
        let snapshots = self.snapshot_bots();
        let mut pending_bot_hits = Vec::new();
        let waypoints = &self.waypoints;

        // 3. Think + pmove + shooting for each live bot.
        for (bot_idx, bot) in self.bots.iter_mut().enumerate() {
            if !bot.is_alive() {
                continue;
            }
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
                &mut outcome,
                &mut pending_bot_hits,
            );
        }

        // 4. Apply bot-vs-bot hits deferred from the per-bot loop.
        self.apply_pending_bot_hits(&pending_bot_hits, now_ms, &mut outcome);

        outcome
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
        now_ms: i32,
        outcome: &mut BotStepOutcome,
    ) {
        for &hit in pending_bot_hits {
            let victim_name = if let Some(victim) = self.bots.get_mut(hit.victim_idx) {
                if !victim.is_alive() {
                    continue;
                }
                let killed =
                    apply_damage_to_bot(victim, hit.damage, hit.knockback, hit.dir, 0, now_ms);
                killed.then(|| victim.name.clone())
            } else {
                None
            };
            if let Some(name) = victim_name {
                outcome.fragged_bots.push(name);
                self.award_frag(FragAttribution::Bot(hit.attacker_idx));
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
        }

        Some(BotHitResult {
            bot_id: self.bots[bot_idx].id,
            bot_name: self.bots[bot_idx].name.clone(),
            hit_pos,
            killed,
        })
    }

    /// Applies Q3A radial splash damage (`g_combat::radius_damage_points` + `can_damage` LOS +
    /// `compute_damage` knockback) from an explosion at `origin` to every live bot within `radius`.
    pub(crate) fn apply_splash_damage(
        &mut self,
        origin: [f32; 3],
        radius: f32,
        max_damage: i32,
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
    /// `head.md3` via `tag_head`) and held weapon MD3 (`tag_weapon`) for every live bot.
    pub(crate) fn submit_to_renderer<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &BotModelAssets,
        now_ms: i32,
    ) {
        for bot in &self.bots {
            if !bot.is_alive() {
                continue;
            }
            let Some(parts) = assets.parts_for(&bot.model_name) else {
                continue;
            };
            if !parts.lower_model.is_valid() {
                continue;
            }
            submit_articulated_bot(renderer, bot, parts, assets, now_ms);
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
}

fn extract_map_spawns_and_waypoints(entity_string: &str) -> (Vec<SpawnPoint>, Vec<[f32; 3]>) {
    let entities = parse_entity_lump(entity_string);
    let mut dm_spawns = Vec::new();
    let mut fallback_spawns = Vec::new();
    let mut waypoints = Vec::new();

    for vars in &entities {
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

    let (visual_target, hit_wall_normal) = if roll < hit_chance {
        let dir = vector_subtract(&target_origin, &bot.ps.origin);
        match shot_target {
            ShotTarget::HumanPlayer => {
                let dmg = compute_damage(
                    1_000,
                    0,
                    spec.damage,
                    spec.knockback,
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
                    damage: spec.damage,
                    knockback: spec.knockback,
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
    let dmg = compute_damage(
        bot.ps.stats[STAT_HEALTH],
        bot.ps.stats[STAT_ARMOR],
        damage,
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
    parts: BotPartHandles,
    assets: &BotModelAssets,
    now_ms: i32,
) {
    let anim = anim_frames_for_model(&bot.model_name);
    let legs_frame = select_legs_frame(bot, anim, now_ms);
    let torso_frame = select_torso_frame(bot, anim, now_ms);
    let shader_rgba = if now_ms < bot.pain_flash_until_ms {
        [255, 80, 80, 255]
    } else {
        [255, 255, 255, 255]
    };

    // 1. Lower body (`lower.md3`) oriented strictly by yaw so legs remain upright.
    let legs_axis = angles_to_axis(&[0.0, bot.ps.viewangles[1], 0.0]);
    let lower = RefEntity {
        re_type: RefEntityType::Model,
        h_model: parts.lower_model,
        custom_skin: parts.lower_skin,
        origin: bot.ps.origin,
        oldorigin: bot.ps.origin,
        axis: legs_axis,
        frame: legs_frame,
        oldframe: legs_frame,
        backlerp: 0.0,
        renderfx: RF_MINLIGHT,
        shader_rgba,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&lower);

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

    let upper = RefEntity {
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
    if parts.upper_model.is_valid() {
        renderer.add_ref_entity_to_scene(&upper);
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
    );
}

fn submit_bot_head_and_weapon<R: RefExport>(
    renderer: &mut R,
    upper: &RefEntity,
    parts: BotPartHandles,
    (weapon_model, barrel_model): (QHandle, QHandle),
    torso_frame: i32,
    clamped_pitch: f32,
    shader_rgba: [u8; 4],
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

        let head = RefEntity {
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
        renderer.add_ref_entity_to_scene(&head);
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

        let weapon = RefEntity {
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
        renderer.add_ref_entity_to_scene(&weapon);

        // Attach spinning rotary barrel for Machinegun (`CG_AddPlayerWeapon` in `cg_weapons.c`).
        if barrel_model.is_valid() {
            let (barrel_origin, barrel_axis) = renderer
                .lerp_tag(weapon_model, 0, 0, 0.0, "tag_barrel")
                .map_or((weapon.origin, weapon.axis), |tag| {
                    position_on_tag(weapon.origin, weapon.axis, tag)
                });
            let barrel = RefEntity {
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
            renderer.add_ref_entity_to_scene(&barrel);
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
    use ioq3_qcommon::cm_load::ClipMap;
    use ioq3_qcommon::cm_trace::box_trace;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::q_math::{angles_to_axis, vectoangles, vector_length, vector_subtract};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle, RefDef,
        RefEntity, RefEntityType, RefExport, StereoFrame,
    };

    use super::{
        BOT_MAXS, BOT_MINS, BOT_PAIN_FLASH_MS, BOT_RESPAWN_DELAY_MS, BOT_SPAWN_HEALTH, BotArena,
        BotModelAssets, CLASSIC_BOT_ROSTER, f32_to_i32_trunc, i32_to_f32, ray_segment_aabb_hit,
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
    }

    impl RecordingRenderer {
        fn new(inner: Q3Renderer<MockGl>) -> Self {
            Self {
                inner,
                entities: Vec::new(),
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
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.entities.push(*entity);
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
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

        let assets = BotModelAssets::register(&mut renderer);
        let sarge_parts = assets.parts_for("sarge").expect("sarge parts loaded");
        let mut arena = BotArena::from_map(&clip.entity_string, 1, 3.0, 1000);
        let bot_origin = arena.bots()[0].ps.origin;

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        arena.submit_to_renderer(&mut renderer, &assets, 1000);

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
        arena.submit_to_renderer(&mut renderer, &assets, 1200);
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
}
