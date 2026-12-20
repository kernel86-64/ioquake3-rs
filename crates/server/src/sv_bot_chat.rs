//! Authentic Quake III Arena server-side bot chat coordinator (`code/game/ai_chat.c`).
//!
//! Connects [`ChatEngine`] and per-bot [`BotChatState`] instances loaded from real
//! `botfiles/syn.c`, `botfiles/rnd.c`, `botfiles/match.c`, `botfiles/rchat.c`, and
//! `botfiles/bots/*_{c,t}.c` scripts inside [`PakSet`] to live bots in `NativeGameBackend`.

use std::sync::Arc;

use ioq3_botlib::ai_char::{
    BotCharacter, CHARACTERISTIC_CHAT_CPM, CHARACTERISTIC_CHAT_DEATH,
    CHARACTERISTIC_CHAT_ENEMYSUICIDE, CHARACTERISTIC_CHAT_ENTEREXITGAME, CHARACTERISTIC_CHAT_FILE,
    CHARACTERISTIC_CHAT_INSULT, CHARACTERISTIC_CHAT_KILL, CHARACTERISTIC_CHAT_MISC,
    CHARACTERISTIC_CHAT_NAME, CHARACTERISTIC_CHAT_RANDOM, CHARACTERISTIC_CHAT_REPLY,
    CHARACTERISTIC_GENDER, load_character_from_pakset,
};
use ioq3_botlib::ai_chat_engine::{
    BotChatState, CHAT_GENDERFEMALE, CHAT_GENDERLESS, CHAT_GENDERMALE, ChatContexts, ChatEngine,
    unify_white_spaces,
};
use ioq3_game::bg_public::{
    GT_TEAM, GT_TOURNAMENT, MOD_BFG, MOD_BFG_SPLASH, MOD_CRUSH, MOD_FALLING, MOD_GAUNTLET,
    MOD_GRAPPLE, MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_LAVA, MOD_LIGHTNING, MOD_MACHINEGUN,
    MOD_PLASMA, MOD_PLASMA_SPLASH, MOD_RAILGUN, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_SHOTGUN,
    MOD_SLIME, MOD_SUICIDE, MOD_TARGET_LASER, MOD_TELEFRAG, MOD_TRIGGER_HURT, MOD_UNKNOWN,
    MOD_WATER,
};
use ioq3_game::g_bot::BotRoster;
use ioq3_game::g_client::clean_client_name;
use ioq3_game::missionpack::{
    MOD_CHAINGUN, MOD_JUICED, MOD_KAMIKAZE, MOD_NAIL, MOD_PROXIMITY_MINE,
};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::q_random;

use crate::sv_ccmds::MAX_CLIENTS;

/// Default minimum delay between two chat lines from the same bot (`TIME_BETWEENCHATTING = 25s`).
const TIME_BETWEEN_CHATTING_MS: i32 = 25_000;
/// Reduced cooldown when `bot_fastchat` is enabled.
const FAST_CHAT_COOLDOWN_MS: i32 = 3_000;
/// Interval between periodic `BotChat_Random` checks per bot.
const RANDOM_CHAT_CHECK_INTERVAL_MS: i32 = 6_000;
/// `CONTEXT_NORMAL` from `botfiles/syn.h`.
const CONTEXT_NORMAL: u64 = 1;
/// `CONTEXT_REPLY` from `botfiles/syn.h`.
const CONTEXT_REPLY: u64 = 16;
/// `CONTEXT_NAMES` from `botfiles/syn.h`.
const CONTEXT_NAMES: u64 = 1024;

/// Whether bot chat is globally enabled (`bot_nochat 0`) or muted (`bot_nochat 1`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BotChatPolicy {
    /// Bots emit authentic chat lines (`bot_nochat 0`).
    #[default]
    Enabled,
    /// Bot chat is suppressed (`bot_nochat 1`).
    Muted,
}

/// Pacing mode controlled by `bot_fastchat`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BotChatPace {
    /// Standard Q3A probabilities and 25-second per-bot cooldown (`bot_fastchat 0`).
    #[default]
    Standard,
    /// Bypass probability rolls and shorten cooldown (`bot_fastchat 1`).
    Fast,
}

/// Summary of an active non-spectator participant passed into [`ServerBotChat`].
#[derive(Clone, Debug)]
pub struct ActiveChatParticipant {
    /// Server client slot (`0..MAX_CLIENTS`).
    pub slot: usize,
    /// Clean display name (color codes stripped for `EasyClientName` variable substitution).
    pub clean_name: String,
    /// Current `PERS_SCORE`.
    pub score: i32,
    /// Whether this participant is alive and currently engaging an enemy.
    pub in_combat: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeathCause {
    EnemyFrag,
    SelfOrHazard,
}
/// Ready-to-broadcast chat utterance from a bot slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboundBotChat {
    /// Bot client slot (`0..MAX_CLIENTS`).
    pub bot_slot: usize,
    /// Expanded plain-text message body.
    pub message: String,
}

#[derive(Clone, Copy, Debug)]
struct BotChatTendencies {
    cpm: i32,
    insult: f32,
    misc: f32,
    enter_exit: f32,
    kill: f32,
    death: f32,
    enemy_suicide: f32,
    random: f32,
    reply: f32,
}

impl Default for BotChatTendencies {
    fn default() -> Self {
        Self {
            cpm: 400,
            insult: 0.5,
            misc: 0.5,
            enter_exit: 0.5,
            kill: 0.5,
            death: 0.5,
            enemy_suicide: 0.5,
            random: 0.5,
            reply: 0.5,
        }
    }
}

#[derive(Debug)]
struct BotSlotChat {
    clean_name: String,
    state: BotChatState,
    tendencies: BotChatTendencies,
    last_chat_ms: Option<i32>,
    last_killed_slot: Option<usize>,
    next_random_check_ms: i32,
    pending: Option<(i32, String)>,
}

/// Server-side manager driving authentic Quake III Arena bot chat across all bot slots.
pub struct ServerBotChat {
    paks: Option<Arc<PakSet>>,
    roster: BotRoster,
    engine: Option<ChatEngine>,
    slots: Vec<Option<BotSlotChat>>,
    policy: BotChatPolicy,
    pace: BotChatPace,
    rng_seed: i32,
}

impl std::fmt::Debug for ServerBotChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerBotChat")
            .field("has_engine", &self.engine.is_some())
            .field("policy", &self.policy)
            .field("pace", &self.pace)
            .finish_non_exhaustive()
    }
}

impl Default for ServerBotChat {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerBotChat {
    /// Create an unattached [`ServerBotChat`] (no-op until [`Self::attach_paks`] is called).
    #[must_use]
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(MAX_CLIENTS);
        slots.resize_with(MAX_CLIENTS, || None);
        Self {
            paks: None,
            roster: BotRoster::new(),
            engine: None,
            slots,
            policy: BotChatPolicy::Enabled,
            pace: BotChatPace::Standard,
            rng_seed: 0x3b71_9a5d,
        }
    }

    /// Load `botfiles/{syn,rnd,match,rchat}.c` and `scripts/bots.txt` from `paks`.
    ///
    /// Returns `true` when the Q3A chat engine initialized successfully.
    pub fn attach_paks(&mut self, paks: Arc<PakSet>) -> bool {
        let paks_for_loader = Arc::clone(&paks);
        let loader = move |path: &str| paks_for_loader.read_file(path).ok().flatten();
        let Ok(engine) = ChatEngine::setup(loader) else {
            return false;
        };
        self.roster = BotRoster::load_from_pak_set(&paks).unwrap_or_default();
        self.paks = Some(paks);
        self.engine = Some(engine);
        true
    }

    /// Returns `true` if `botfiles/` chat tables have been loaded.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.engine.is_some()
    }

    /// Configure `bot_nochat` policy.
    pub const fn set_policy(&mut self, policy: BotChatPolicy) {
        self.policy = policy;
    }

    /// Current `bot_nochat` policy.
    #[must_use]
    pub const fn policy(&self) -> BotChatPolicy {
        self.policy
    }

    /// Configure `bot_fastchat` pacing.
    pub const fn set_pace(&mut self, pace: BotChatPace) {
        self.pace = pace;
    }

    /// Current `bot_fastchat` pacing.
    #[must_use]
    pub const fn pace(&self) -> BotChatPace {
        self.pace
    }

    /// Reset transient per-level timers while keeping loaded bot chat states.
    pub fn reset_for_map_restart(&mut self, now_ms: i32) {
        for slot in self.slots.iter_mut().flatten() {
            slot.last_chat_ms = None;
            slot.pending = None;
            slot.next_random_check_ms = now_ms.saturating_add(RANDOM_CHAT_CHECK_INTERVAL_MS);
        }
    }

    /// Remove a disconnected bot slot.
    pub fn unregister_bot(&mut self, slot: usize) {
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = None;
        }
    }

    /// Allocate and load a [`BotChatState`] for `slot` (`bots/<char>_c.c` + `bots/<char>_t.c`),
    /// and optionally queue an initial `BotChat_EnterGame` greeting.
    pub fn register_bot(
        &mut self,
        slot: usize,
        display_name: &str,
        model: &str,
        skill: f32,
        now_ms: i32,
    ) -> bool {
        if slot >= MAX_CLIENTS {
            return false;
        }
        let Some(paks) = self.paks.as_ref().map(Arc::clone) else {
            return false;
        };
        let clean = strip_color_codes(&clean_client_name(display_name));
        let base_model = model.split('/').next().unwrap_or("sarge").trim();
        let char_path = self.resolve_char_file(&clean, base_model, &paks);
        let character = load_character_from_pakset(&char_path, skill, &paks).ok();

        let (chat_file, chat_name, gender, tendencies) =
            extract_chat_profile(character.as_ref(), &clean, base_model);

        let mut state = BotChatState::new();
        let client_i32 = i32::try_from(slot).unwrap_or(0);
        state.set_chat_name(&clean, client_i32);
        state.set_chat_gender(gender);

        let paks_primary = Arc::clone(&paks);
        let loaded_primary = state
            .load_chat_file(&chat_file, &chat_name, move |path: &str| {
                paks_primary.read_file(path).ok().flatten()
            })
            .is_ok();
        if !loaded_primary {
            let paks_fallback = Arc::clone(&paks);
            let fallback_ok = state
                .load_chat_file("bots/sarge_t.c", "sarge", move |path: &str| {
                    paks_fallback.read_file(path).ok().flatten()
                })
                .is_ok();
            if !fallback_ok {
                return false;
            }
        }

        let stagger = i32::try_from((slot * 1_700) % 5_000).unwrap_or(1_500);
        self.slots[slot] = Some(BotSlotChat {
            clean_name: clean,
            state,
            tendencies,
            last_chat_ms: None,
            last_killed_slot: None,
            next_random_check_ms: now_ms
                .saturating_add(RANDOM_CHAT_CHECK_INTERVAL_MS)
                .saturating_add(stagger),
            pending: None,
        });
        true
    }

    /// Trigger `BotChat_EnterGame` (`"game_enter"`) for `bot_slot`.
    pub fn trigger_enter_game(
        &mut self,
        bot_slot: usize,
        gametype: i32,
        map_name: &str,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        if !self.chat_allowed_in_mode(gametype, participants) {
            return;
        }
        let prob = self
            .slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .map_or(0.0, |b| b.tendencies.enter_exit);
        if !self.can_bot_initiate(bot_slot, prob, now_ms) {
            return;
        }
        let self_name = self.bot_clean_name(bot_slot);
        let opp = self.pick_random_opponent_name(bot_slot, participants);
        let vars = [
            Some(self_name.as_str()),
            Some(opp.as_str()),
            Some("[invalid var]"),
            Some("[invalid var]"),
            Some(map_name),
        ];
        self.queue_initial_chat(bot_slot, "game_enter", &vars, now_ms, 1_500);
    }

    /// Trigger `BotChat_Kill` and `BotChat_Death` / `BotChat_EnemySuicide` on a player death.
    pub fn notify_death(
        &mut self,
        killer: Option<usize>,
        victim: usize,
        mod_id: i32,
        gametype: i32,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        if !self.chat_allowed_in_mode(gametype, participants) {
            return;
        }
        let cause = if killer.is_none_or(|k| k == victim) {
            DeathCause::SelfOrHazard
        } else {
            DeathCause::EnemyFrag
        };

        if let Some(k_slot) = killer
            && cause == DeathCause::EnemyFrag
        {
            if let Some(Some(bot)) = self.slots.get_mut(k_slot) {
                bot.last_killed_slot = Some(victim);
            }
            let killer_busy = participants.iter().any(|p| p.slot == k_slot && p.in_combat);
            if !killer_busy {
                self.try_trigger_bot_kill(k_slot, victim, mod_id, participants, now_ms);
            }
        }

        if self.slots.get(victim).and_then(Option::as_ref).is_some() {
            self.try_trigger_bot_death(victim, killer, cause, mod_id, participants, now_ms);
        } else if cause == DeathCause::SelfOrHazard {
            self.try_trigger_enemy_suicide(victim, participants, now_ms);
        }
    }

    /// Feed a human player's global `say` message through `botfiles/rchat.c` so bots can reply.
    pub fn notify_player_chat(
        &mut self,
        speaker_slot: usize,
        raw_message: &str,
        gametype: i32,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        if !self.chat_allowed_in_mode(gametype, participants) {
            return;
        }
        let trimmed = strip_color_codes(raw_message.trim().trim_matches('"'));
        if trimmed.is_empty() {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let speaker_name = participant_name(speaker_slot, participants);
        let mut normalized = trimmed;
        unify_white_spaces(&mut normalized);
        engine.replace_synonyms(&mut normalized, CONTEXT_NORMAL);

        let cooldown = cooldown_ms(self.pace);
        let now_sec = ms_to_sec(now_ms);
        let mut candidates: Vec<usize> = (0..MAX_CLIENTS)
            .filter(|&slot| slot != speaker_slot && self.slots[slot].is_some())
            .collect();
        // Rotate starting bot deterministically so different bots get a chance to reply.
        if !candidates.is_empty() {
            let offset =
                usize::try_from(self.rng_seed.unsigned_abs()).unwrap_or(0) % candidates.len();
            candidates.rotate_left(offset);
        }

        for bot_slot in candidates {
            let Some(bot) = self.slots[bot_slot].as_mut() else {
                continue;
            };
            if bot.pending.is_some() {
                continue;
            }
            if let Some(last) = bot.last_chat_ms
                && now_ms.saturating_sub(last) < cooldown
            {
                continue;
            }
            if self.pace == BotChatPace::Standard
                && q_random(&mut self.rng_seed) > bot.tendencies.reply
            {
                continue;
            }
            let bot_name = bot.clean_name.clone();
            let vars = [
                None,
                None,
                None,
                None,
                None,
                None,
                Some(bot_name.as_str()),
                Some(speaker_name.as_str()),
            ];
            if bot.state.reply_chat(
                engine,
                &normalized,
                ChatContexts::new(CONTEXT_NORMAL, CONTEXT_REPLY),
                &vars,
                now_sec,
                &mut self.rng_seed,
            ) {
                let text = bot.state.get_chat_message();
                if !text.trim().is_empty() {
                    let delay = typing_delay_ms(&text, bot.tendencies.cpm, 600);
                    bot.last_chat_ms = Some(now_ms);
                    bot.pending = Some((now_ms.saturating_add(delay), text));
                    break;
                }
            }
        }
    }

    /// Evaluate periodic `BotChat_Random` checks and drain any pending bot chat lines whose
    /// simulated typing delay has elapsed.
    pub fn poll_frame(
        &mut self,
        gametype: i32,
        map_name: &str,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) -> Vec<OutboundBotChat> {
        if self.policy == BotChatPolicy::Muted || self.engine.is_none() {
            return Vec::new();
        }
        if self.chat_allowed_in_mode(gametype, participants) {
            self.step_random_banter(map_name, participants, now_ms);
        }

        let mut ready = Vec::new();
        for (slot, entry) in self.slots.iter_mut().enumerate() {
            let Some(bot) = entry.as_mut() else {
                continue;
            };
            if let Some((due_ms, _)) = bot.pending.as_ref()
                && now_ms >= *due_ms
                && let Some((_, message)) = bot.pending.take()
            {
                ready.push(OutboundBotChat {
                    bot_slot: slot,
                    message,
                });
            }
        }
        ready
    }

    fn step_random_banter(
        &mut self,
        map_name: &str,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        for bot_slot in 0..MAX_CLIENTS {
            let due = self
                .slots
                .get(bot_slot)
                .and_then(Option::as_ref)
                .is_some_and(|b| now_ms >= b.next_random_check_ms);
            if !due {
                continue;
            }
            if let Some(Some(bot)) = self.slots.get_mut(bot_slot) {
                bot.next_random_check_ms = now_ms.saturating_add(RANDOM_CHAT_CHECK_INTERVAL_MS);
            }
            let in_combat = participants
                .iter()
                .any(|p| p.slot == bot_slot && p.in_combat);
            if in_combat {
                continue;
            }
            let (rnd_tendency, misc_tendency, last_victim) = self
                .slots
                .get(bot_slot)
                .and_then(Option::as_ref)
                .map_or((0.0, 0.5, None), |b| {
                    (b.tendencies.random, b.tendencies.misc, b.last_killed_slot)
                });
            let eff_prob = if self.pace == BotChatPace::Fast {
                1.0
            } else {
                rnd_tendency * 0.25
            };
            if !self.can_bot_initiate(bot_slot, eff_prob, now_ms) {
                continue;
            }
            let opp = self.pick_random_opponent_name(bot_slot, participants);
            let victim_name = last_victim
                .filter(|&s| s != bot_slot)
                .map_or_else(|| opp.clone(), |s| participant_name(s, participants));
            let weap = random_weapon_name(&mut self.rng_seed);
            let chat_type = if q_random(&mut self.rng_seed) < misc_tendency {
                "random_misc"
            } else {
                "random_insult"
            };
            let vars = [
                Some(opp.as_str()),
                Some(victim_name.as_str()),
                Some("[invalid var]"),
                Some("[invalid var]"),
                Some(map_name),
                Some(weap),
            ];
            self.queue_initial_chat(bot_slot, chat_type, &vars, now_ms, 800);
        }
    }

    fn try_trigger_bot_kill(
        &mut self,
        bot_slot: usize,
        victim_slot: usize,
        mod_id: i32,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        let (kill_prob, insult_prob) = self
            .slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .map_or((0.0, 0.5), |b| (b.tendencies.kill, b.tendencies.insult));
        if !self.can_bot_initiate(bot_slot, kill_prob, now_ms) {
            return;
        }
        let victim_name = participant_name(victim_slot, participants);
        let chat_type = match mod_id {
            MOD_GAUNTLET => "kill_gauntlet",
            MOD_RAILGUN => "kill_rail",
            MOD_TELEFRAG => "kill_telefrag",
            MOD_KAMIKAZE if self.bot_has_chat_type(bot_slot, "kill_kamikaze") => "kill_kamikaze",
            _ if q_random(&mut self.rng_seed) < insult_prob => "kill_insult",
            _ => "kill_praise",
        };
        let vars = [Some(victim_name.as_str())];
        self.queue_initial_chat(bot_slot, chat_type, &vars, now_ms, 700);
    }

    fn try_trigger_bot_death(
        &mut self,
        bot_slot: usize,
        killer: Option<usize>,
        cause: DeathCause,
        mod_id: i32,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        let (death_prob, insult_prob) = self
            .slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .map_or((0.0, 0.5), |b| (b.tendencies.death, b.tendencies.insult));
        if !self.can_bot_initiate(bot_slot, death_prob, now_ms) {
            return;
        }
        let opp = self.pick_random_opponent_name(bot_slot, participants);
        let killer_name = killer.filter(|&k| k != bot_slot).map_or_else(
            || "[world]".to_owned(),
            |k| participant_name(k, participants),
        );
        let weap = weapon_name_for_mod(mod_id);

        let (chat_type, arg0, arg1): (&str, &str, Option<&str>) = if mod_id == MOD_WATER {
            ("death_drown", opp.as_str(), None)
        } else if mod_id == MOD_SLIME {
            ("death_slime", opp.as_str(), None)
        } else if mod_id == MOD_LAVA {
            ("death_lava", opp.as_str(), None)
        } else if mod_id == MOD_FALLING {
            ("death_cratered", opp.as_str(), None)
        } else if cause == DeathCause::SelfOrHazard
            || matches!(
                mod_id,
                MOD_CRUSH | MOD_SUICIDE | MOD_TARGET_LASER | MOD_TRIGGER_HURT | MOD_UNKNOWN
            )
        {
            ("death_suicide", opp.as_str(), None)
        } else if mod_id == MOD_TELEFRAG {
            ("death_telefrag", killer_name.as_str(), None)
        } else if mod_id == MOD_KAMIKAZE && self.bot_has_chat_type(bot_slot, "death_kamikaze") {
            ("death_kamikaze", killer_name.as_str(), None)
        } else if matches!(
            mod_id,
            MOD_GAUNTLET | MOD_RAILGUN | MOD_BFG | MOD_BFG_SPLASH
        ) && q_random(&mut self.rng_seed) < 0.5
        {
            let special = match mod_id {
                MOD_GAUNTLET => "death_gauntlet",
                MOD_RAILGUN => "death_rail",
                _ => "death_bfg",
            };
            (special, killer_name.as_str(), Some(weap))
        } else if q_random(&mut self.rng_seed) < insult_prob {
            ("death_insult", killer_name.as_str(), Some(weap))
        } else {
            ("death_praise", killer_name.as_str(), Some(weap))
        };

        let vars = [Some(arg0), arg1];
        self.queue_initial_chat(bot_slot, chat_type, &vars, now_ms, 700);
    }

    fn try_trigger_enemy_suicide(
        &mut self,
        victim_slot: usize,
        participants: &[ActiveChatParticipant],
        now_ms: i32,
    ) {
        let victim_name = participant_name(victim_slot, participants);
        for bot_slot in 0..MAX_CLIENTS {
            let prob = self
                .slots
                .get(bot_slot)
                .and_then(Option::as_ref)
                .map_or(0.0, |b| b.tendencies.enemy_suicide);
            let in_combat = participants
                .iter()
                .any(|p| p.slot == bot_slot && p.in_combat);
            if in_combat || !self.can_bot_initiate(bot_slot, prob, now_ms) {
                continue;
            }
            let vars = [Some(victim_name.as_str())];
            if self.queue_initial_chat(bot_slot, "enemy_suicide", &vars, now_ms, 800) {
                break;
            }
        }
    }

    fn chat_allowed_in_mode(&self, gametype: i32, participants: &[ActiveChatParticipant]) -> bool {
        self.policy == BotChatPolicy::Enabled
            && self.engine.is_some()
            && gametype < GT_TEAM
            && gametype != GT_TOURNAMENT
            && participants.len() > 1
    }

    fn can_bot_initiate(&mut self, bot_slot: usize, probability: f32, now_ms: i32) -> bool {
        let Some(Some(bot)) = self.slots.get(bot_slot) else {
            return false;
        };
        if bot.pending.is_some() {
            return false;
        }
        let cooldown = cooldown_ms(self.pace);
        if let Some(last) = bot.last_chat_ms
            && now_ms.saturating_sub(last) < cooldown
        {
            return false;
        }
        self.pace == BotChatPace::Fast || q_random(&mut self.rng_seed) <= probability
    }

    fn bot_has_chat_type(&self, bot_slot: usize, chat_type: &str) -> bool {
        self.slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .is_some_and(|b| b.state.num_initial_chats(chat_type) > 0)
    }

    fn queue_initial_chat(
        &mut self,
        bot_slot: usize,
        chat_type: &str,
        vars: &[Option<&str>],
        now_ms: i32,
        min_delay_ms: i32,
    ) -> bool {
        let Some(engine) = self.engine.as_ref() else {
            return false;
        };
        let Some(Some(bot)) = self.slots.get_mut(bot_slot) else {
            return false;
        };
        let now_sec = ms_to_sec(now_ms);
        if !bot.state.initial_chat(
            engine,
            chat_type,
            CONTEXT_NORMAL | CONTEXT_NAMES,
            vars,
            now_sec,
            &mut self.rng_seed,
        ) {
            return false;
        }
        let text = bot.state.get_chat_message();
        if text.trim().is_empty() {
            return false;
        }
        let delay = typing_delay_ms(&text, bot.tendencies.cpm, min_delay_ms);
        bot.last_chat_ms = Some(now_ms);
        bot.pending = Some((now_ms.saturating_add(delay), text));
        true
    }

    fn bot_clean_name(&self, bot_slot: usize) -> String {
        self.slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .map_or_else(|| "Bot".to_owned(), |b| b.clean_name.clone())
    }

    fn pick_random_opponent_name(
        &mut self,
        bot_slot: usize,
        participants: &[ActiveChatParticipant],
    ) -> String {
        let others: Vec<&str> = participants
            .iter()
            .filter(|p| p.slot != bot_slot && !p.clean_name.is_empty())
            .map(|p| p.clean_name.as_str())
            .collect();
        if others.is_empty() {
            return "Player".to_owned();
        }
        let idx = usize::try_from(self.rng_seed.unsigned_abs()).unwrap_or(0) % others.len();
        let _ = q_random(&mut self.rng_seed);
        others[idx].to_owned()
    }

    fn resolve_char_file(&self, clean_name: &str, base_model: &str, paks: &PakSet) -> String {
        if let Some(info) = self.roster.by_name(clean_name)
            && let Some(file) = info.value_for_key("file")
        {
            let trimmed = file.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        for stem in [
            clean_name.to_ascii_lowercase(),
            base_model.to_ascii_lowercase(),
        ] {
            if stem.is_empty() {
                continue;
            }
            let rel = format!("bots/{stem}_c.c");
            let vfs_path = format!("botfiles/{rel}");
            if paks.contains_file(&vfs_path) {
                return rel;
            }
        }
        "bots/sarge_c.c".to_owned()
    }
}

const fn cooldown_ms(pace: BotChatPace) -> i32 {
    match pace {
        BotChatPace::Standard => TIME_BETWEEN_CHATTING_MS,
        BotChatPace::Fast => FAST_CHAT_COOLDOWN_MS,
    }
}

fn ms_to_sec(ms: i32) -> f32 {
    let clamped = ms.max(0);
    let secs_whole = i16::try_from((clamped / 1_000).min(30_000)).unwrap_or(30_000);
    let rem_ms = i16::try_from(clamped % 1_000).unwrap_or(0);
    f32::from(secs_whole) + f32::from(rem_ms) * 0.001
}

fn typing_delay_ms(message: &str, cpm: i32, min_delay_ms: i32) -> i32 {
    let eff_cpm = i64::from(cpm.clamp(100, 4_000));
    let chars = i64::try_from(message.chars().count()).unwrap_or(20);
    let raw = i32::try_from((chars.saturating_mul(60_000)) / eff_cpm).unwrap_or(1_500);
    raw.clamp(min_delay_ms.max(300), 4_200)
}

fn extract_chat_profile(
    character: Option<&BotCharacter>,
    clean_name: &str,
    base_model: &str,
) -> (String, String, i32, BotChatTendencies) {
    let Some(ch) = character else {
        let stem = base_model.to_ascii_lowercase();
        return (
            format!("bots/{stem}_t.c"),
            stem,
            CHAT_GENDERMALE,
            BotChatTendencies::default(),
        );
    };

    let chat_file = ch
        .characteristic_string(CHARACTERISTIC_CHAT_FILE)
        .map_or_else(
            |_| format!("bots/{}_t.c", base_model.to_ascii_lowercase()),
            str::to_owned,
        );
    let chat_name = ch
        .characteristic_string(CHARACTERISTIC_CHAT_NAME)
        .map_or_else(|_| clean_name.to_ascii_lowercase(), str::to_owned);
    let gender = match ch
        .characteristic_string(CHARACTERISTIC_GENDER)
        .unwrap_or("male")
        .chars()
        .next()
        .map(|c| c.to_ascii_lowercase())
    {
        Some('f') => CHAT_GENDERFEMALE,
        Some('i' | 'n') => CHAT_GENDERLESS,
        _ => CHAT_GENDERMALE,
    };
    let tendencies = BotChatTendencies {
        cpm: ch
            .characteristic_binteger(CHARACTERISTIC_CHAT_CPM, 1, 4_000)
            .unwrap_or(400),
        insult: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_INSULT, 0.0, 1.0)
            .unwrap_or(0.5),
        misc: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_MISC, 0.0, 1.0)
            .unwrap_or(0.5),
        enter_exit: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_ENTEREXITGAME, 0.0, 1.0)
            .unwrap_or(0.5),
        kill: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_KILL, 0.0, 1.0)
            .unwrap_or(0.5),
        death: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_DEATH, 0.0, 1.0)
            .unwrap_or(0.5),
        enemy_suicide: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_ENEMYSUICIDE, 0.0, 1.0)
            .unwrap_or(0.5),
        random: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_RANDOM, 0.0, 1.0)
            .unwrap_or(0.5),
        reply: ch
            .characteristic_bfloat(CHARACTERISTIC_CHAT_REPLY, 0.0, 1.0)
            .unwrap_or(0.5),
    };

    (chat_file, chat_name, gender, tendencies)
}

fn participant_name(slot: usize, participants: &[ActiveChatParticipant]) -> String {
    participants
        .iter()
        .find(|p| p.slot == slot)
        .map_or_else(|| "Player".to_owned(), |p| p.clean_name.clone())
}

/// Strip Quake III `^X` color codes from a display name (`EasyClientName`).
#[must_use]
pub fn strip_color_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '^' && chars.peek().is_some_and(char::is_ascii_alphanumeric) {
            let _ = chars.next();
            continue;
        }
        out.push(ch);
    }
    out
}

const fn weapon_name_for_mod(mod_id: i32) -> &'static str {
    match mod_id {
        MOD_SHOTGUN => "Shotgun",
        MOD_GAUNTLET => "Gauntlet",
        MOD_MACHINEGUN => "Machinegun",
        MOD_GRENADE | MOD_GRENADE_SPLASH => "Grenade Launcher",
        MOD_ROCKET | MOD_ROCKET_SPLASH => "Rocket Launcher",
        MOD_PLASMA | MOD_PLASMA_SPLASH => "Plasmagun",
        MOD_RAILGUN => "Railgun",
        MOD_LIGHTNING => "Lightning Gun",
        MOD_BFG | MOD_BFG_SPLASH => "BFG10K",
        MOD_NAIL => "Nailgun",
        MOD_CHAINGUN => "Chaingun",
        MOD_PROXIMITY_MINE => "Proximity Launcher",
        MOD_KAMIKAZE => "Kamikaze",
        MOD_JUICED => "Prox mine",
        MOD_GRAPPLE => "Grapple",
        _ => "[unknown weapon]",
    }
}

fn random_weapon_name(seed: &mut i32) -> &'static str {
    let idx = usize::try_from(seed.unsigned_abs()).unwrap_or(0) % 9;
    let _ = q_random(seed);
    match idx {
        0 => "Gauntlet",
        1 => "Shotgun",
        2 => "Machinegun",
        3 => "Grenade Launcher",
        4 => "Rocket Launcher",
        5 => "Plasmagun",
        6 => "Railgun",
        7 => "Lightning Gun",
        _ => "BFG10K",
    }
}
