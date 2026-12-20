//! Authentic Quake III Arena TAB Scoreboard (`code/cgame/cg_scoreboard.c`)
//! rendered through [`ioq3_renderer::RefExport`].
//!
//! Layout coordinates match Quake III's virtual 640x480 space (`SB_HEADER`,
//! `SB_TOP`, `SB_SCORE_X`, `SB_PING_X`, `SB_TIME_X`, `SB_NAME_X`,
//! `SB_NORMAL_HEIGHT`, `SB_INTER_HEIGHT`) and support both offline bot
//! skirmishes and live multiplayer (`mp_world`) sessions.

use std::cmp::Ordering;

use ioq3_cgame::cg_draw::Team as CgTeam;
use ioq3_cgame::cg_runtime::CgRuntime;
use ioq3_cgame::cg_snapshot::CS_PLAYERS;
use ioq3_game::bg_public::{PERS_TEAM, PM_DEAD, STAT_HEALTH, TEAM_SPECTATOR};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_renderer::{QHandle, RefExport};

use crate::bots::{BotArena, BotModelAssets};
use crate::console_font::parse_colored;
use crate::hud::{
    BIGCHAR_HEIGHT, BIGCHAR_WIDTH, FADE_TIME_MS, HudAssets, HudIconMode, HudLayout, ICON_SIZE,
    TextColorMode, TextStyle, VIRTUAL_WIDTH, draw_3d_model, draw_rect, draw_string,
    head_origin_from_bounds, visible_char_count,
};

/// Base X offset of the scoreboard in 640x480 virtual space (`SCOREBOARD_X`).
pub(crate) const SCOREBOARD_X: f32 = 0.0;
/// Virtual Y coordinate of the column header tabs (`SB_HEADER`).
pub(crate) const SB_HEADER: f32 = 86.0;
/// Virtual Y coordinate of the first player row (`SB_TOP = SB_HEADER + 32`).
pub(crate) const SB_TOP: f32 = SB_HEADER + 32.0;
/// Virtual Y coordinate where the bottom status bar begins (`SB_STATUSBAR`).
pub(crate) const SB_STATUSBAR: usize = 420;
const SB_TOP_USIZE: usize = 118;
const SB_NORMAL_HEIGHT_USIZE: usize = 40;
const SB_INTER_HEIGHT_USIZE: usize = 16;

/// Virtual row height in normal-density mode (`SB_NORMAL_HEIGHT`).
pub(crate) const SB_NORMAL_HEIGHT: f32 = 40.0;
/// Virtual row height in compact/interleaved mode (`SB_INTER_HEIGHT`).
pub(crate) const SB_INTER_HEIGHT: f32 = 16.0;

/// Maximum rows shown in normal-density format (`(SB_STATUSBAR - SB_TOP) / SB_NORMAL_HEIGHT = 7`).
pub(crate) const SB_MAXCLIENTS_NORMAL: usize =
    (SB_STATUSBAR - SB_TOP_USIZE) / SB_NORMAL_HEIGHT_USIZE;
/// Maximum rows shown in compact format (`(SB_STATUSBAR - SB_TOP) / SB_INTER_HEIGHT - 1 = 17`).
pub(crate) const SB_MAXCLIENTS_INTER: usize =
    (SB_STATUSBAR - SB_TOP_USIZE) / SB_INTER_HEIGHT_USIZE - 1;

/// Base X coordinate for bot skill badges (`SB_BOTICON_X`).
pub(crate) const SB_BOTICON_X: f32 = SCOREBOARD_X + 32.0;
/// Base X coordinate for 3D player head portraits (`SB_HEAD_X`).
pub(crate) const SB_HEAD_X: f32 = SCOREBOARD_X + 64.0;
/// Base X coordinate for formatted score lines (`SB_SCORELINE_X`).
pub(crate) const SB_SCORELINE_X: f32 = 112.0;
/// Legacy Q3A rating column width used to align headers and rows (`SB_RATING_WIDTH`).
pub(crate) const SB_RATING_WIDTH: f32 = 6.0 * BIGCHAR_WIDTH;
/// Virtual X anchor for the Score column (`SB_SCORE_X`).
pub(crate) const SB_SCORE_X: f32 = SB_SCORELINE_X + BIGCHAR_WIDTH;
/// Virtual X anchor for the Ping column (`SB_PING_X`).
pub(crate) const SB_PING_X: f32 = SB_SCORELINE_X + 12.0 * BIGCHAR_WIDTH + 8.0;
/// Virtual X anchor for the Time column (`SB_TIME_X`).
pub(crate) const SB_TIME_X: f32 = SB_SCORELINE_X + 17.0 * BIGCHAR_WIDTH + 8.0;
/// Virtual X anchor for the Name column (`SB_NAME_X`).
pub(crate) const SB_NAME_X: f32 = SB_SCORELINE_X + 22.0 * BIGCHAR_WIDTH;

/// Fade-out duration in milliseconds after releasing Tab (`FADE_TIME`).
pub(crate) const SCOREBOARD_FADE_MS: i32 = FADE_TIME_MS;
/// Minimum interval in milliseconds between reliable `"score"` requests to an MP server.
pub(crate) const MP_SCORE_REQUEST_INTERVAL_MS: i32 = 2_000;
/// Number of Quake III bot skill medals (`menu/art/skill1.tga`..`skill5.tga`).
pub(crate) const BOT_SKILL_COUNT: usize = 5;

const BOT_SKILL_SHADER_NAMES: [&str; BOT_SKILL_COUNT] = [
    "menu/art/skill1.tga",
    "menu/art/skill2.tga",
    "menu/art/skill3.tga",
    "menu/art/skill4.tga",
    "menu/art/skill5.tga",
];

// Subtle translucent local player highlight tints (`cg_scoreboard.c`).
const LOCAL_HIGHLIGHT_LEAD: [f32; 4] = [0.25, 0.45, 0.9, 0.25];
const LOCAL_HIGHLIGHT_DEFAULT: [f32; 4] = [0.7, 0.7, 0.7, 0.2];
const HEADER_DIVIDER_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 0.35];
const TEAM_BG_RED: [f32; 4] = [1.0, 0.0, 0.0, 0.25];
const TEAM_BG_BLUE: [f32; 4] = [0.0, 0.0, 1.0, 0.25];

/// Whether the `+scores` (Tab) key is currently held or released.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScoreboardTrigger {
    /// `+scores` is released.
    Released,
    /// `+scores` is actively held.
    Held,
}

/// Whether gameplay state forces the scoreboard to remain visible (`PM_DEAD` / `PM_INTERMISSION`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScoreboardForce {
    /// Normal living play; scoreboard obeys Tab hold and 200ms fade-out.
    Normal,
    /// Player is dead or in match intermission; scoreboard stays visible at full alpha.
    DeadOrIntermission,
}

/// Whether the local player shares their score with at least one other active player.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlacementTie {
    /// Unique score at this rank.
    Untied,
    /// Tied with one or more opponents.
    Tied,
}

/// Scoreboard row height density matching `SB_NORMAL_HEIGHT` vs `SB_INTER_HEIGHT`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RowDensity {
    /// Up to 7 players (`SB_NORMAL_HEIGHT = 40`, 48x48 heads, 32x32 skill medals).
    Normal,
    /// More than 7 players (`SB_INTER_HEIGHT = 16`, 16x16 heads, 16x16 skill medals).
    Compact,
}

/// Outcome of attempting to draw a row's 3D head portrait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeadRenderResult {
    NotDrawn,
    Drawn3D,
}

/// Shader and fallback model handles registered once for TAB scoreboard rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScoreboardAssets {
    /// Column header shader `"menu/tab/score.tga"`.
    pub(crate) score_header: QHandle,
    /// Column header shader `"menu/tab/ping.tga"`.
    pub(crate) ping_header: QHandle,
    /// Column header shader `"menu/tab/time.tga"`.
    pub(crate) time_header: QHandle,
    /// Column header shader `"menu/tab/name.tga"`.
    pub(crate) name_header: QHandle,
    /// Bot skill medal shaders `"menu/art/skill1.tga"`..`"menu/art/skill5.tga"`.
    pub(crate) bot_skill_shaders: [QHandle; BOT_SKILL_COUNT],
    /// Bitmap font `"gfx/2d/bigchars"`.
    pub(crate) bigchars: QHandle,
    /// Solid white shader for highlight bars, dividers, and team backgrounds.
    pub(crate) white: QHandle,
    /// Default fallback 3D head model (`models/players/sarge/head.md3`).
    pub(crate) default_head_model: QHandle,
    /// Default fallback 3D head skin (`models/players/sarge/head_default.skin`).
    pub(crate) default_head_skin: QHandle,
    /// Fallback 2D portrait icon (`models/players/sarge/icon_default`).
    pub(crate) default_head_icon: QHandle,
}

impl ScoreboardAssets {
    /// Register authentic Quake III scoreboard tab headers and bot skill badges,
    /// reusing shared font/white/default-head handles from [`HudAssets`].
    pub(crate) fn register<R: RefExport>(renderer: &mut R, hud: &HudAssets) -> Self {
        let bot_skill_shaders =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(BOT_SKILL_SHADER_NAMES[idx]));
        Self {
            score_header: renderer.register_shader_no_mip("menu/tab/score.tga"),
            ping_header: renderer.register_shader_no_mip("menu/tab/ping.tga"),
            time_header: renderer.register_shader_no_mip("menu/tab/time.tga"),
            name_header: renderer.register_shader_no_mip("menu/tab/name.tga"),
            bot_skill_shaders,
            bigchars: hud.bigchars,
            white: hud.white,
            default_head_model: hud.head_model,
            default_head_skin: hud.head_skin,
            default_head_icon: hud.head_icon,
        }
    }
}

/// Team affiliation of a scoreboard row.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ScoreboardTeam {
    /// Free-for-all / tournament active participant (`TEAM_FREE`).
    #[default]
    Free,
    /// Red team participant (`TEAM_RED`).
    Red,
    /// Blue team participant (`TEAM_BLUE`).
    Blue,
    /// Non-playing spectator (`TEAM_SPECTATOR`).
    Spectator,
}

impl ScoreboardTeam {
    const fn from_cgame(team: CgTeam) -> Self {
        match team {
            CgTeam::Free => Self::Free,
            CgTeam::Red => Self::Red,
            CgTeam::Blue => Self::Blue,
            CgTeam::Spectator => Self::Spectator,
        }
    }

    const fn is_spectator(self) -> bool {
        matches!(self, Self::Spectator)
    }
}

/// Single player or bot entry rendered on the TAB scoreboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScoreboardRow {
    /// Player display name (supports Q3A `^0..^7` color escapes).
    pub(crate) name: String,
    /// Frag or point total.
    pub(crate) score: i32,
    /// Network ping in milliseconds (`0` for local/bots, `-1` for connecting).
    pub(crate) ping: i32,
    /// Elapsed minutes connected to the match.
    pub(crate) time_min: i32,
    /// Team affiliation.
    pub(crate) team: ScoreboardTeam,
    /// True when this row belongs to the local human player.
    pub(crate) is_local: bool,
    /// Optional bot skill tier (`1..=5`) for AI bots (`menu/art/skill1..5`).
    pub(crate) bot_skill: Option<u8>,
    /// Optional 3D head MD3 handle (`QHandle::INVALID` falls back to default head).
    pub(crate) head_model: QHandle,
    /// Optional 3D head skin handle (`QHandle::INVALID` falls back to default skin).
    pub(crate) head_skin: QHandle,
}

/// Complete match scoreboard snapshot rendered by [`draw_scoreboard`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScoreboardSnapshot {
    /// Player and bot score rows (sorted by [`draw_scoreboard`]).
    pub(crate) rows: Vec<ScoreboardRow>,
    /// True for teamplay gametypes (TDM/CTF).
    pub(crate) is_team_game: bool,
    /// Team score totals `[red, blue]` when `is_team_game` is true.
    pub(crate) team_scores: [i32; 2],
    /// Optional `"Fragged by <killer>"` line when recently eliminated.
    pub(crate) killer_name: Option<String>,
    /// Icon rendering mode (`Models3D`, `Icons2D`, or `Hidden`).
    pub(crate) icon_mode: HudIconMode,
}

/// Persistent scoreboard hold and `FADE_TIME` (`200 ms`) fade-out state
/// mirroring `cg.showScores`, `cg.scoreFadeTime`, and `cg.scoresRequestTime`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScoreboardState {
    show_scores: bool,
    fade_start_ms: i32,
    last_mp_request_ms: i32,
}

impl ScoreboardState {
    /// Create a fresh hidden scoreboard state.
    pub(crate) const fn new() -> Self {
        Self {
            show_scores: false,
            fade_start_ms: 0,
            last_mp_request_ms: 0,
        }
    }

    /// Reset scoreboard hold, fade, and MP request timers (e.g., on map change).
    pub(crate) const fn reset(&mut self) {
        self.show_scores = false;
        self.fade_start_ms = 0;
        self.last_mp_request_ms = 0;
    }

    /// Update hold/release state for the current frame at `now_ms`.
    ///
    /// Returns `true` when an active multiplayer client should send a reliable
    /// `"score"` command (throttled to [`MP_SCORE_REQUEST_INTERVAL_MS`]).
    pub(crate) fn update(&mut self, trigger: ScoreboardTrigger, now_ms: i32) -> bool {
        let mut should_request_mp = false;
        match trigger {
            ScoreboardTrigger::Held => {
                let needs_refresh = self.last_mp_request_ms == 0
                    || now_ms.saturating_sub(self.last_mp_request_ms)
                        >= MP_SCORE_REQUEST_INTERVAL_MS;
                if needs_refresh {
                    self.last_mp_request_ms = now_ms.max(1);
                    should_request_mp = true;
                }
                self.show_scores = true;
            }
            ScoreboardTrigger::Released => {
                if self.show_scores {
                    self.show_scores = false;
                    self.fade_start_ms = now_ms.max(1);
                }
            }
        }
        should_request_mp
    }

    /// Compute current scoreboard opacity in `[0.0, 1.0]`.
    ///
    /// Returns `1.0` while `+scores` is held or when `force` is
    /// [`ScoreboardForce::DeadOrIntermission`] (matching `CG_DrawOldScoreboard`),
    /// then fades smoothly from `1.0` to `0.0` over [`SCOREBOARD_FADE_MS`]
    /// (`200 ms`) after releasing Tab.
    #[must_use]
    pub(crate) fn fade_alpha(&self, now_ms: i32, force: ScoreboardForce) -> f32 {
        if self.show_scores || force == ScoreboardForce::DeadOrIntermission {
            return 1.0;
        }
        if self.fade_start_ms == 0 {
            return 0.0;
        }
        let elapsed = now_ms.saturating_sub(self.fade_start_ms);
        if !(0..SCOREBOARD_FADE_MS).contains(&elapsed) {
            return 0.0;
        }
        let remaining = SCOREBOARD_FADE_MS - elapsed;
        (i32_to_f32(remaining) / i32_to_f32(SCOREBOARD_FADE_MS)).clamp(0.0, 1.0)
    }

    /// Return whether the scoreboard is currently visible (`fade_alpha > 0`).
    #[must_use]
    pub(crate) fn is_visible(&self, now_ms: i32, force: ScoreboardForce) -> bool {
        self.fade_alpha(now_ms, force) > 0.001
    }
}

/// Format a 1-based rank into its English ordinal (`"1st"`, `"2nd"`, `"3rd"`, `"4th"`,
/// `"11th"`, `"12th"`, `"13th"`, `"21st"`, ...), matching `CG_PlaceString`.
#[must_use]
pub(crate) fn ordinal_place(rank: usize) -> String {
    let mod100 = rank % 100;
    let suffix = if (11..=13).contains(&mod100) {
        "th"
    } else {
        match rank % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{rank}{suffix}")
}

/// Format the authentic Q3A FFA scoreboard top banner phrasing:
/// - 1st solo: `"You lead with <score>"`
/// - Tied 1st: `"You are tied for the lead with <score>"`
/// - Trailing: `"You are in <Nth> place with <score>"`
#[must_use]
pub(crate) fn format_placement_banner(
    rank_1_based: usize,
    tie: PlacementTie,
    score: i32,
) -> String {
    if rank_1_based <= 1 {
        match tie {
            PlacementTie::Tied => format!("You are tied for the lead with {score}"),
            PlacementTie::Untied => format!("You lead with {score}"),
        }
    } else {
        format!(
            "You are in {} place with {score}",
            ordinal_place(rank_1_based)
        )
    }
}

/// Format the authentic Q3A teamplay scoreboard top banner (`CG_DrawOldScoreboard`).
#[must_use]
pub(crate) fn format_team_banner(red: i32, blue: i32) -> String {
    match red.cmp(&blue) {
        Ordering::Equal => format!("Teams are tied at {red}"),
        Ordering::Greater => format!("Red leads {red} to {blue}"),
        Ordering::Less => format!("Blue leads {blue} to {red}"),
    }
}

/// Compute the local player's 1-based FFA rank and tie status `(rank, tie, score)`
/// from a list of scoreboard rows (ignoring spectators).
#[must_use]
pub(crate) fn local_ffa_placement(rows: &[ScoreboardRow]) -> Option<(usize, PlacementTie, i32)> {
    let local = rows
        .iter()
        .find(|row| row.is_local && !row.team.is_spectator())?;
    let mut higher = 0_usize;
    let mut same = 0_usize;
    for row in rows {
        if row.team.is_spectator() {
            continue;
        }
        match row.score.cmp(&local.score) {
            Ordering::Greater => higher += 1,
            Ordering::Equal => same += 1,
            Ordering::Less => {}
        }
    }
    let rank = higher + 1;
    let tie = if same > 1 {
        PlacementTie::Tied
    } else {
        PlacementTie::Untied
    };
    Some((rank, tie, local.score))
}

/// Compute the FFA scoreboard top banner string for `rows`, if the local player is active.
#[must_use]
pub(crate) fn compute_ffa_banner(rows: &[ScoreboardRow]) -> Option<String> {
    let (rank, tie, score) = local_ffa_placement(rows)?;
    Some(format_placement_banner(rank, tie, score))
}

/// Sort scoreboard rows in authentic order: active players before spectators,
/// descending by score, then ascending by color-stripped name (case-insensitive).
pub(crate) fn sort_rows(rows: &mut [ScoreboardRow]) {
    rows.sort_by(|a, b| {
        a.team
            .is_spectator()
            .cmp(&b.team.is_spectator())
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| strip_q3_colors_lower(&a.name).cmp(&strip_q3_colors_lower(&b.name)))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Determine `(max_clients, line_height, density)` matching `cg_scoreboard.c`.
#[must_use]
pub(crate) const fn row_layout_for_count(total_rows: usize) -> (usize, f32, RowDensity) {
    if total_rows > SB_MAXCLIENTS_NORMAL {
        (SB_MAXCLIENTS_INTER, SB_INTER_HEIGHT, RowDensity::Compact)
    } else {
        (SB_MAXCLIENTS_NORMAL, SB_NORMAL_HEIGHT, RowDensity::Normal)
    }
}

/// Clip `sorted` rows to `max_clients` while ensuring the local player is always
/// shown (appended at the bottom if outside the visible slice, matching `cg_scoreboard.c`).
#[must_use]
pub(crate) fn visible_rows(sorted: &[ScoreboardRow], max_clients: usize) -> Vec<&ScoreboardRow> {
    let mut out: Vec<&ScoreboardRow> = sorted.iter().take(max_clients).collect();
    let local_included = out.iter().any(|row| row.is_local);
    if !local_included && let Some(local) = sorted.iter().find(|row| row.is_local) {
        out.push(local);
    }
    out
}

/// Build an offline skirmish [`ScoreboardSnapshot`] containing the local player
/// and every spawned AI bot with live frags, skill badges, and 3D head handles.
#[expect(
    clippy::too_many_arguments,
    reason = "assembles offline scoreboard snapshot from player identity, match clock, bots, and registered assets"
)]
#[must_use]
pub(crate) fn build_offline_snapshot(
    player_name: &str,
    player_model: &str,
    player_score: i32,
    match_time_ms: i32,
    bots: &BotArena,
    bot_assets: &BotModelAssets,
    hud_assets: &HudAssets,
    icon_mode: HudIconMode,
) -> ScoreboardSnapshot {
    let time_min = match_time_ms.max(0) / 60_000;
    let display_name = if player_name.trim().is_empty() {
        "UnnamedPlayer".to_owned()
    } else {
        player_name.to_owned()
    };

    let (local_head_model, local_head_skin) =
        resolve_head_handles(player_model, bot_assets, hud_assets);

    let mut rows = Vec::with_capacity(1 + bots.bots().len());
    rows.push(ScoreboardRow {
        name: display_name,
        score: player_score,
        ping: 0,
        time_min,
        team: ScoreboardTeam::Free,
        is_local: true,
        bot_skill: None,
        head_model: local_head_model,
        head_skin: local_head_skin,
    });

    for bot in bots.bots() {
        let (head_model, head_skin) =
            resolve_head_handles(&bot.model_spec(), bot_assets, hud_assets);
        rows.push(ScoreboardRow {
            name: bot.name.clone(),
            score: bot.frags,
            ping: 0,
            time_min,
            team: ScoreboardTeam::Free,
            is_local: false,
            bot_skill: Some(skill_float_to_tier(bot.skill_profile.skill)),
            head_model,
            head_skin,
        });
    }

    ScoreboardSnapshot {
        rows,
        is_team_game: false,
        team_scores: [0, 0],
        killer_name: None,
        icon_mode,
    }
}

/// Build a live multiplayer [`ScoreboardSnapshot`] from [`CgRuntime`]'s parsed
/// `scores` rows and `CS_PLAYERS` configstrings.
#[must_use]
pub(crate) fn build_mp_snapshot(
    cgame: &CgRuntime,
    bot_assets: &BotModelAssets,
    hud_assets: &HudAssets,
    icon_mode: HudIconMode,
) -> ScoreboardSnapshot {
    let sb = &cgame.scoreboard;
    let mut rows = Vec::with_capacity(sb.entries.len().max(1));

    for entry in &sb.entries {
        let (model_name, bot_skill) = extract_mp_client_meta(cgame, entry.client_num);
        let (head_model, head_skin) = resolve_head_handles(&model_name, bot_assets, hud_assets);
        let team = if entry.effective_spectator() {
            ScoreboardTeam::Spectator
        } else {
            ScoreboardTeam::from_cgame(entry.team)
        };
        rows.push(ScoreboardRow {
            name: entry.name.clone(),
            score: entry.score,
            ping: entry.ping,
            time_min: entry.time_min,
            team,
            is_local: entry.is_local_player,
            bot_skill,
            head_model,
            head_skin,
        });
    }

    let active_ps = cgame
        .last_predicted_ps
        .as_ref()
        .or_else(|| cgame.snapshots.snap.as_ref().map(|s| &s.ps));

    // Before the first server `scores` response arrives, synthesize rows from `CS_PLAYERS`
    // so holding Tab immediately shows connected players.
    if rows.is_empty() {
        let local_client = active_ps.map(|ps| ps.client_num);
        let local_score = active_ps.map_or(0, |ps| ps.persistant[0]);

        for client_num in 0..64 {
            let Some(info) = cgame.client_info(client_num) else {
                continue;
            };
            if info.name.is_empty() {
                continue;
            }
            let is_local = local_client
                .and_then(|c| usize::try_from(c).ok())
                .is_some_and(|c| c == client_num);
            let (model_name, bot_skill) = extract_mp_client_meta(cgame, client_num);
            let (head_model, head_skin) = resolve_head_handles(&model_name, bot_assets, hud_assets);
            rows.push(ScoreboardRow {
                name: info.name.clone(),
                score: if is_local { local_score } else { 0 },
                ping: 0,
                time_min: 0,
                team: ScoreboardTeam::from_cgame(info.team),
                is_local,
                bot_skill,
                head_model,
                head_skin,
            });
        }
    }

    let is_dead = active_ps.is_some_and(|ps| {
        ps.persistant[PERS_TEAM] != TEAM_SPECTATOR
            && (ps.pm_type == PM_DEAD || ps.stats[STAT_HEALTH] <= 0)
    });
    let killer_name = if is_dead {
        cgame.killer_name.clone()
    } else {
        None
    };

    ScoreboardSnapshot {
        rows,
        is_team_game: sb.gametype.is_team_game(),
        team_scores: sb.team_scores,
        killer_name,
        icon_mode,
    }
}

/// Draw the authentic Quake III Arena TAB scoreboard (`CG_DrawOldScoreboard`).
///
/// Returns `true` when the scoreboard was drawn (`fade > 0.001` and valid viewport).
pub(crate) fn draw_scoreboard<R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    snap: &ScoreboardSnapshot,
    raw_fade: f32,
    width: i32,
    height: i32,
    now_ms: i32,
) -> bool {
    if !raw_fade.is_finite() || raw_fade <= 0.001 {
        return false;
    }
    let Some(layout) = HudLayout::from_viewport(width, height) else {
        return false;
    };
    let fade = raw_fade.clamp(0.0, 1.0);

    let mut sorted = snap.rows.clone();
    sort_rows(&mut sorted);

    let local_rank = local_ffa_placement(&sorted).map(|(rank, _, _)| rank);

    // 1. Optional "Fragged by <killer>" line at y = 40 (`cg_scoreboard.c`).
    if let Some(killer) = snap.killer_name.as_deref()
        && !killer.trim().is_empty()
    {
        let fragged_line = format!("Fragged by {killer}");
        draw_centered_big_line(renderer, assets, &layout, 40.0, &fragged_line, fade);
    }

    // 2. Top placement / team lead banner at y = 60 (`cg_scoreboard.c`).
    let banner = if snap.is_team_game {
        Some(format_team_banner(snap.team_scores[0], snap.team_scores[1]))
    } else {
        compute_ffa_banner(&sorted)
    };
    if let Some(headline) = banner.as_deref() {
        draw_centered_big_line(renderer, assets, &layout, 60.0, headline, fade);
    }

    // 3. Column headers at SB_HEADER (y = 86) + horizontal divider bar.
    draw_column_headers(renderer, assets, &layout, fade);

    // 4. Plan row Y positions for normal (40px) or compact (16px) layout.
    let (max_clients, line_height, density) = row_layout_for_count(sorted.len());
    let placed_rows = if snap.is_team_game {
        plan_and_shade_team_rows(
            renderer,
            assets,
            &layout,
            &sorted,
            snap.team_scores,
            fade,
            max_clients,
            line_height,
            density,
        )
    } else {
        visible_rows(&sorted, max_clients)
            .into_iter()
            .enumerate()
            .map(|(idx, row)| (SB_TOP + usize_to_f32(idx) * line_height, row))
            .collect()
    };

    // 5. Render all 3D head models in one batched pass (`CG_DrawHead` via `RDF_NOWORLDMODEL`).
    let mut head_results = Vec::with_capacity(placed_rows.len());
    for &(row_y, row) in &placed_rows {
        let drawn = draw_row_head_3d(
            renderer,
            assets,
            &layout,
            row_y,
            row,
            density,
            snap.icon_mode,
            now_ms,
        );
        head_results.push(drawn);
    }

    // 6. Render 2D row highlight bars, bot skill medals, 2D head fallbacks, and score/name text.
    for (&(row_y, row), &head_drawn) in placed_rows.iter().zip(head_results.iter()) {
        draw_row_2d(
            renderer,
            assets,
            &layout,
            row_y,
            row,
            local_rank,
            fade,
            density,
            snap.icon_mode,
            head_drawn,
        );
    }

    renderer.set_color(None);
    true
}

#[expect(
    clippy::too_many_arguments,
    reason = "lays out Red/Blue/Spectator blocks and draws translucent team backdrops"
)]
fn plan_and_shade_team_rows<'a, R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    layout: &HudLayout,
    sorted: &'a [ScoreboardRow],
    team_scores: [i32; 2],
    fade: f32,
    max_clients: usize,
    line_height: f32,
    density: RowDensity,
) -> Vec<(f32, &'a ScoreboardRow)> {
    let mut y = SB_TOP + line_height * 0.5;
    let (first_team, second_team) = if team_scores[0] >= team_scores[1] {
        (ScoreboardTeam::Red, ScoreboardTeam::Blue)
    } else {
        (ScoreboardTeam::Blue, ScoreboardTeam::Red)
    };
    let mut planned = Vec::new();
    let mut remaining = max_clients;
    let top_pad = match density {
        RowDensity::Normal => 16.0,
        RowDensity::Compact => 8.0,
    };
    let bottom_pad = 16.0;

    for team in [first_team, second_team] {
        let team_rows: Vec<&ScoreboardRow> = sorted
            .iter()
            .filter(|r| r.team == team)
            .take(remaining)
            .collect();
        let count = team_rows.len();
        if count > 0 {
            let bg = match team {
                ScoreboardTeam::Red => TEAM_BG_RED,
                ScoreboardTeam::Blue => TEAM_BG_BLUE,
                ScoreboardTeam::Free | ScoreboardTeam::Spectator => [0.5, 0.5, 0.5, 0.2],
            };
            draw_rect(
                renderer,
                assets.white,
                layout.rect_center(
                    0.0,
                    y - top_pad,
                    VIRTUAL_WIDTH,
                    usize_to_f32(count) * line_height + bottom_pad,
                ),
                [bg[0], bg[1], bg[2], bg[3] * fade],
            );
            for (idx, row) in team_rows.into_iter().enumerate() {
                planned.push((y + usize_to_f32(idx) * line_height, row));
            }
            y += usize_to_f32(count) * line_height + BIGCHAR_HEIGHT;
            remaining = remaining.saturating_sub(count);
        }
    }

    let spec_rows: Vec<&ScoreboardRow> = sorted
        .iter()
        .filter(|r| r.team.is_spectator())
        .take(remaining)
        .collect();
    for (idx, row) in spec_rows.into_iter().enumerate() {
        planned.push((y + usize_to_f32(idx) * line_height, row));
    }
    if !planned.iter().any(|(_, r)| r.is_local)
        && let Some(local) = sorted.iter().find(|r| r.is_local)
    {
        planned.push((y, local));
    }
    planned
}

fn draw_centered_big_line<R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    layout: &HudLayout,
    vy: f32,
    text: &str,
    fade: f32,
) {
    let char_count = visible_char_count(text);
    if char_count == 0 {
        return;
    }
    let line_w = usize_to_f32(char_count) * BIGCHAR_WIDTH;
    let vx = (VIRTUAL_WIDTH - line_w) * 0.5;
    let rect = layout.rect_center(vx, vy, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        text,
        rect[0],
        rect[1],
        TextStyle {
            char_w: rect[2],
            char_h: rect[3],
            color: [1.0, 1.0, 1.0, fade],
            color_mode: TextColorMode::ParseCodes,
        },
    );
}

fn draw_column_headers<R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    layout: &HudLayout,
    fade: f32,
) {
    let rating_half = SB_RATING_WIDTH * 0.5;
    let headers = [
        (SB_SCORE_X + rating_half, assets.score_header, "Score"),
        (SB_PING_X - rating_half, assets.ping_header, "Ping"),
        (SB_TIME_X - rating_half, assets.time_header, "Time"),
        (SB_NAME_X - rating_half, assets.name_header, "Name"),
    ];
    let tint = [1.0, 1.0, 1.0, fade];

    for (vx, shader, fallback_label) in headers {
        if shader.is_valid() {
            draw_rect(
                renderer,
                shader,
                layout.rect_center(vx, SB_HEADER, 64.0, 32.0),
                tint,
            );
        } else {
            let rect = layout.rect_center(vx, SB_HEADER + 8.0, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
            draw_string(
                renderer,
                assets.bigchars,
                fallback_label,
                rect[0],
                rect[1],
                TextStyle {
                    char_w: rect[2],
                    char_h: rect[3],
                    color: tint,
                    color_mode: TextColorMode::Fixed,
                },
            );
        }
    }

    // Subtle horizontal divider bar directly beneath the column headers.
    let divider_x = SB_BOTICON_X + rating_half;
    let divider_w = (VIRTUAL_WIDTH - divider_x - 16.0).max(0.0);
    draw_rect(
        renderer,
        assets.white,
        layout.rect_center(divider_x, SB_TOP - 4.0, divider_w, 2.0),
        [
            HEADER_DIVIDER_COLOR[0],
            HEADER_DIVIDER_COLOR[1],
            HEADER_DIVIDER_COLOR[2],
            HEADER_DIVIDER_COLOR[3] * fade,
        ],
    );
}

fn head_rect_virtual(row_y: f32, density: RowDensity) -> [f32; 4] {
    let head_x = SB_HEAD_X + SB_RATING_WIDTH * 0.5;
    match density {
        RowDensity::Normal => [
            head_x,
            row_y - (ICON_SIZE - BIGCHAR_HEIGHT) * 0.5,
            ICON_SIZE,
            ICON_SIZE,
        ],
        RowDensity::Compact => [head_x, row_y, 16.0, 16.0],
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders one scoreboard row 3D head portrait with assets, layout, row state, and clock"
)]
fn draw_row_head_3d<R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    layout: &HudLayout,
    row_y: f32,
    row: &ScoreboardRow,
    density: RowDensity,
    icon_mode: HudIconMode,
    now_ms: i32,
) -> HeadRenderResult {
    if icon_mode != HudIconMode::Models3D {
        return HeadRenderResult::NotDrawn;
    }
    let model = if row.head_model.is_valid() {
        row.head_model
    } else {
        assets.default_head_model
    };
    if !model.is_valid() {
        return HeadRenderResult::NotDrawn;
    }
    let skin = if row.head_skin.is_valid() {
        row.head_skin
    } else {
        assets.default_head_skin
    };
    let vrect = head_rect_virtual(row_y, density);
    let rect_px = layout.rect_center(vrect[0], vrect[1], vrect[2], vrect[3]);
    let origin = head_origin_from_bounds(renderer.model_bounds(model));
    draw_3d_model(
        renderer,
        rect_px,
        model,
        skin,
        origin,
        [0.0, 180.0, 0.0],
        now_ms,
    );
    HeadRenderResult::Drawn3D
}

#[expect(
    clippy::too_many_arguments,
    reason = "draws highlight bar, bot skill medal, fallback 2D head, and colored row text for one client"
)]
fn draw_row_2d<R: RefExport>(
    renderer: &mut R,
    assets: &ScoreboardAssets,
    layout: &HudLayout,
    row_y: f32,
    row: &ScoreboardRow,
    local_rank: Option<usize>,
    fade: f32,
    density: RowDensity,
    icon_mode: HudIconMode,
    head_drawn: HeadRenderResult,
) {
    let rating_half = SB_RATING_WIDTH * 0.5;
    let icon_x = SB_BOTICON_X + rating_half;

    // 1. Local player subtle translucent highlight bar (`cg_scoreboard.c`).
    if row.is_local {
        let base = if local_rank == Some(1) && !row.team.is_spectator() {
            LOCAL_HIGHLIGHT_LEAD
        } else {
            LOCAL_HIGHLIGHT_DEFAULT
        };
        let bar_x = SB_SCORELINE_X + BIGCHAR_WIDTH + rating_half;
        let bar_w = (VIRTUAL_WIDTH - bar_x - 16.0).max(0.0);
        draw_rect(
            renderer,
            assets.white,
            layout.rect_center(bar_x, row_y, bar_w, BIGCHAR_HEIGHT + 1.0),
            [base[0], base[1], base[2], base[3] * fade],
        );
    }

    // 2. Bot skill medal (`menu/art/skill1..5`).
    if icon_mode != HudIconMode::Hidden
        && let Some(skill) = row.bot_skill
        && (1..=5).contains(&skill)
    {
        let shader = assets.bot_skill_shaders[usize::from(skill - 1)];
        if shader.is_valid() {
            let (badge_y, badge_size) = match density {
                RowDensity::Normal => (row_y - (32.0 - BIGCHAR_HEIGHT) * 0.5, 32.0),
                RowDensity::Compact => (row_y, 16.0),
            };
            draw_rect(
                renderer,
                shader,
                layout.rect_center(icon_x, badge_y, badge_size, badge_size),
                [1.0, 1.0, 1.0, fade],
            );
        }
    }

    // 3. Fallback 2D portrait icon if 3D head was not drawn.
    if head_drawn == HeadRenderResult::NotDrawn
        && icon_mode != HudIconMode::Hidden
        && assets.default_head_icon.is_valid()
    {
        let vrect = head_rect_virtual(row_y, density);
        draw_rect(
            renderer,
            assets.default_head_icon,
            layout.rect_center(vrect[0], vrect[1], vrect[2], vrect[3]),
            [1.0, 1.0, 1.0, fade],
        );
    }

    // 4. Score, ping, time, and Q3 color-coded player name (`CG_DrawClientScore`).
    let line = format_score_line(row);
    let text_x = SB_SCORELINE_X + rating_half;
    let rect = layout.rect_center(text_x, row_y, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        &line,
        rect[0],
        rect[1],
        TextStyle {
            char_w: rect[2],
            char_h: rect[3],
            color: [1.0, 1.0, 1.0, fade],
            color_mode: TextColorMode::ParseCodes,
        },
    );
}

/// Format a single client score row matching `CG_DrawClientScore` (`"%5i %4i %4i %s"`).
#[must_use]
pub(crate) fn format_score_line(row: &ScoreboardRow) -> String {
    if row.ping == -1 {
        format!(" connecting    {}", row.name)
    } else if row.team.is_spectator() {
        format!(" SPECT {:3} {:4} {}", row.ping, row.time_min, row.name)
    } else {
        format!(
            "{:5} {:4} {:4} {}",
            row.score, row.ping, row.time_min, row.name
        )
    }
}

fn resolve_head_handles(
    model_name: &str,
    bot_assets: &BotModelAssets,
    hud_assets: &HudAssets,
) -> (QHandle, QHandle) {
    let base_model = model_name.split('/').next().unwrap_or(model_name);
    if let Some(parts) = bot_assets.parts_for(base_model)
        && parts.head_model.is_valid()
    {
        return (parts.head_model, parts.head_skin);
    }
    (hud_assets.head_model, hud_assets.head_skin)
}

fn extract_mp_client_meta(cgame: &CgRuntime, client_num: usize) -> (String, Option<u8>) {
    let Some(raw) = cgame.configstrings.get(CS_PLAYERS + client_num) else {
        return ("sarge".to_owned(), None);
    };
    let model = info_value_for_key(raw.as_bytes(), b"hmodel")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            info_value_for_key(raw.as_bytes(), b"model")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .map_or_else(
            || "sarge".to_owned(),
            |v| String::from_utf8_lossy(&v).into_owned(),
        );
    let bot_skill = info_value_for_key(raw.as_bytes(), b"skill")
        .ok()
        .and_then(|v| std::str::from_utf8(&v).ok()?.trim().parse::<f32>().ok())
        .filter(|&s| s >= 1.0)
        .map(skill_float_to_tier);
    (model, bot_skill)
}

fn strip_q3_colors_lower(text: &str) -> String {
    parse_colored(text.as_bytes())
        .into_iter()
        .map(|cell| char::from(cell.ch.to_ascii_lowercase()))
        .collect()
}

fn skill_float_to_tier(skill: f32) -> u8 {
    if !skill.is_finite() || skill < 1.5 {
        1
    } else if skill < 2.5 {
        2
    } else if skill < 3.5 {
        3
    } else if skill < 4.5 {
        4
    } else {
        5
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small millisecond durations converted to f32 for fade ratio"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small scoreboard row and character counts converted to f32"
)]
const fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle,
        RDF_NOWORLDMODEL, RefDef, RefEntity, RefExport, StereoFrame,
    };

    use super::{
        BOT_SKILL_COUNT, LOCAL_HIGHLIGHT_DEFAULT, LOCAL_HIGHLIGHT_LEAD,
        MP_SCORE_REQUEST_INTERVAL_MS, PlacementTie, RowDensity, SB_HEADER, SB_INTER_HEIGHT,
        SB_MAXCLIENTS_INTER, SB_MAXCLIENTS_NORMAL, SB_NAME_X, SB_NORMAL_HEIGHT, SB_PING_X,
        SB_RATING_WIDTH, SB_SCORE_X, SB_TIME_X, SB_TOP, SCOREBOARD_FADE_MS, ScoreboardAssets,
        ScoreboardForce, ScoreboardRow, ScoreboardSnapshot, ScoreboardState, ScoreboardTeam,
        ScoreboardTrigger, build_mp_snapshot, build_offline_snapshot, compute_ffa_banner,
        draw_scoreboard, format_placement_banner, format_score_line, format_team_banner,
        ordinal_place, row_layout_for_count, sort_rows, visible_rows,
    };
    use crate::bots::{BotArena, BotModelAssets};
    use crate::hud::{HudAssets, HudIconMode};

    #[derive(Clone, Debug)]
    struct RecordedPic {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shader: QHandle,
        color: [f32; 4],
    }

    #[derive(Clone, Debug)]
    struct RecordedScene {
        refdef: RefDef,
        entities: Vec<RefEntity>,
    }

    #[derive(Debug, Default)]
    struct RecordingRefExport {
        next_handle: i32,
        registered_shaders: Vec<String>,
        registered_models: Vec<(QHandle, String)>,
        registered_skins: Vec<(QHandle, String)>,
        current_color: [f32; 4],
        pics: Vec<RecordedPic>,
        pending_entities: Vec<RefEntity>,
        scenes: Vec<RecordedScene>,
    }

    impl RecordingRefExport {
        fn new() -> Self {
            Self {
                next_handle: 1,
                current_color: [1.0, 1.0, 1.0, 1.0],
                ..Self::default()
            }
        }
    }

    impl RefExport for RecordingRefExport {
        fn begin_registration(&mut self) -> GlConfig {
            GlConfig::default()
        }

        fn register_model(&mut self, name: &str) -> QHandle {
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_models.push((handle, name.to_owned()));
            handle
        }

        fn register_skin(&mut self, name: &str) -> QHandle {
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_skins.push((handle, name.to_owned()));
            handle
        }

        fn register_shader(&mut self, name: &str) -> QHandle {
            self.register_shader_no_mip(name)
        }

        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_shaders.push(name.to_owned());
            handle
        }

        fn load_world(&mut self, _name: &str) {}
        fn end_registration(&mut self) {}

        fn clear_scene(&mut self) {
            self.pending_entities.clear();
        }

        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.pending_entities.push(*entity);
        }

        fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

        fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
            None
        }

        fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
        fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
        }

        fn render_scene(&mut self, refdef: &RefDef) {
            self.scenes.push(RecordedScene {
                refdef: refdef.clone(),
                entities: self.pending_entities.clone(),
            });
        }

        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.current_color = rgba.unwrap_or([1.0, 1.0, 1.0, 1.0]);
        }

        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            _s1: f32,
            _t1: f32,
            _s2: f32,
            _t2: f32,
            shader: QHandle,
        ) {
            self.pics.push(RecordedPic {
                x,
                y,
                w,
                h,
                shader,
                color: self.current_color,
            });
        }

        fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

        fn end_frame(&mut self) -> (i32, i32) {
            (1, 0)
        }

        fn mark_fragments(
            &self,
            _points: &[[f32; 3]],
            _projection: [f32; 3],
            _max_points: usize,
            _max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
            (Vec::new(), Vec::new())
        }

        fn lerp_tag(
            &self,
            _model: QHandle,
            _start_frame: i32,
            _end_frame: i32,
            _frac: f32,
            _tag_name: &str,
        ) -> Option<Orientation> {
            None
        }

        fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.registered_models
                .iter()
                .find(|(h, _)| *h == model)
                .map(|_| ([-8.0, -8.0, -4.0], [8.0, 8.0, 14.0]))
        }

        fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

        fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
            false
        }
    }

    fn local_row(name: &str, score: i32) -> ScoreboardRow {
        ScoreboardRow {
            name: name.to_owned(),
            score,
            ping: 0,
            time_min: 3,
            team: ScoreboardTeam::Free,
            is_local: true,
            bot_skill: None,
            head_model: QHandle::INVALID,
            head_skin: QHandle::INVALID,
        }
    }

    fn bot_row(name: &str, score: i32, bot_skill: Option<u8>) -> ScoreboardRow {
        ScoreboardRow {
            name: name.to_owned(),
            score,
            ping: 0,
            time_min: 3,
            team: ScoreboardTeam::Free,
            is_local: false,
            bot_skill,
            head_model: QHandle::INVALID,
            head_skin: QHandle::INVALID,
        }
    }

    #[test]
    fn exact_q3a_ordinal_and_placement_banner_strings() {
        assert_eq!(ordinal_place(1), "1st", "1 -> 1st");
        assert_eq!(ordinal_place(2), "2nd", "2 -> 2nd");
        assert_eq!(ordinal_place(3), "3rd", "3 -> 3rd");
        assert_eq!(ordinal_place(4), "4th", "4 -> 4th");
        assert_eq!(ordinal_place(11), "11th", "11 -> 11th");
        assert_eq!(ordinal_place(12), "12th", "12 -> 12th");
        assert_eq!(ordinal_place(13), "13th", "13 -> 13th");
        assert_eq!(ordinal_place(21), "21st", "21 -> 21st");
        assert_eq!(ordinal_place(22), "22nd", "22 -> 22nd");
        assert_eq!(ordinal_place(23), "23rd", "23 -> 23rd");
        assert_eq!(ordinal_place(111), "111th", "111 -> 111th");

        assert_eq!(
            format_placement_banner(1, PlacementTie::Untied, 14),
            "You lead with 14",
            "solo first place phrasing"
        );
        assert_eq!(
            format_placement_banner(1, PlacementTie::Tied, 10),
            "You are tied for the lead with 10",
            "tied first place phrasing"
        );
        assert_eq!(
            format_placement_banner(2, PlacementTie::Untied, 8),
            "You are in 2nd place with 8",
            "second place phrasing"
        );
        assert_eq!(
            format_placement_banner(3, PlacementTie::Untied, 5),
            "You are in 3rd place with 5",
            "third place phrasing"
        );
        assert_eq!(
            format_placement_banner(4, PlacementTie::Untied, 1),
            "You are in 4th place with 1",
            "fourth place phrasing"
        );
        assert_eq!(
            format_placement_banner(11, PlacementTie::Untied, 0),
            "You are in 11th place with 0",
            "eleventh place phrasing"
        );
        assert_eq!(
            format_placement_banner(21, PlacementTie::Untied, -1),
            "You are in 21st place with -1",
            "twenty-first place phrasing"
        );

        let solo_lead = vec![local_row("Player", 12), bot_row("Sarge", 9, Some(2))];
        assert_eq!(
            compute_ffa_banner(&solo_lead).as_deref(),
            Some("You lead with 12"),
            "computed solo lead banner"
        );

        let tied_lead = vec![
            local_row("Player", 12),
            bot_row("Visor", 12, Some(3)),
            bot_row("Sarge", 4, Some(2)),
        ];
        assert_eq!(
            compute_ffa_banner(&tied_lead).as_deref(),
            Some("You are tied for the lead with 12"),
            "computed tied lead banner"
        );

        let trailing = vec![
            bot_row("Anarki", 15, Some(4)),
            bot_row("Visor", 15, Some(3)),
            local_row("Player", 7),
        ];
        assert_eq!(
            compute_ffa_banner(&trailing).as_deref(),
            Some("You are in 3rd place with 7"),
            "two players ahead puts local in 3rd place"
        );

        assert_eq!(
            format_team_banner(10, 10),
            "Teams are tied at 10",
            "tied team banner"
        );
        assert_eq!(
            format_team_banner(12, 7),
            "Red leads 12 to 7",
            "red leads team banner"
        );
        assert_eq!(
            format_team_banner(4, 9),
            "Blue leads 9 to 4",
            "blue leads team banner"
        );
    }

    #[test]
    fn sorts_descending_by_score_then_name_and_clips_at_normal_and_inter_limits() {
        let mut rows = vec![
            bot_row("^1Visor", 5, Some(3)),
            bot_row("^2Anarki", 5, Some(2)),
            bot_row("Sarge", 12, Some(4)),
            ScoreboardRow {
                team: ScoreboardTeam::Spectator,
                ..bot_row("SpectatorOne", 99, None)
            },
            local_row("Player", 8),
        ];
        sort_rows(&mut rows);

        let ordered_names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            ordered_names,
            vec!["Sarge", "Player", "^2Anarki", "^1Visor", "SpectatorOne"],
            "active players sorted by score desc then color-stripped name asc, spectators last"
        );

        // Layout thresholds match authentic cg_scoreboard.c (7 normal, 17 compact).
        assert_eq!(
            row_layout_for_count(SB_MAXCLIENTS_NORMAL),
            (SB_MAXCLIENTS_NORMAL, SB_NORMAL_HEIGHT, RowDensity::Normal),
            "up to SB_MAXCLIENTS_NORMAL (7) uses normal 40px height"
        );
        assert_eq!(
            row_layout_for_count(SB_MAXCLIENTS_NORMAL + 1),
            (SB_MAXCLIENTS_INTER, SB_INTER_HEIGHT, RowDensity::Compact),
            "more than SB_MAXCLIENTS_NORMAL uses compact 16px height (17 max)"
        );

        // 22 players with local ranked last: clip to 17 + append local player at bottom.
        let mut many: Vec<ScoreboardRow> = (0..21)
            .map(|i| bot_row(&format!("Bot{i:02}"), 30 - i, Some(2)))
            .collect();
        many.push(local_row("LocalTail", -2));
        sort_rows(&mut many);
        let (max_clients, _, density) = row_layout_for_count(many.len());
        assert_eq!(max_clients, SB_MAXCLIENTS_INTER, "22 players use inter cap");
        assert_eq!(density, RowDensity::Compact, "22 players use compact mode");

        let clipped = visible_rows(&many, max_clients);
        assert_eq!(
            clipped.len(),
            SB_MAXCLIENTS_INTER + 1,
            "17 clipped rows plus local player pinned at bottom"
        );
        assert!(
            clipped.last().is_some_and(|r| r.is_local),
            "local player must always appear at bottom when ranked below clip limit"
        );
    }

    #[test]
    fn fade_alpha_tracks_hold_release_200ms_fade_and_forced_visibility() {
        let mut state = ScoreboardState::new();
        assert!(
            state.fade_alpha(1_000, ScoreboardForce::Normal).abs() < f32::EPSILON,
            "initially hidden with 0.0 alpha"
        );
        assert!(
            !state.is_visible(1_000, ScoreboardForce::Normal),
            "initially not visible when released and alive"
        );

        // Pressing Tab makes alpha = 1.0 and requests MP scores immediately.
        assert!(
            state.update(ScoreboardTrigger::Held, 1_000),
            "initial Tab press must trigger MP score request"
        );
        assert!(
            (state.fade_alpha(1_000, ScoreboardForce::Normal) - 1.0).abs() < f32::EPSILON,
            "alpha is 1.0 while Tab is held"
        );
        assert!(
            !state.update(ScoreboardTrigger::Held, 1_500),
            "MP score request is throttled within 2000ms"
        );
        assert!(
            state.update(
                ScoreboardTrigger::Held,
                1_000 + MP_SCORE_REQUEST_INTERVAL_MS
            ),
            "MP score request fires again after 2000ms"
        );

        // Releasing Tab at t = 4000 begins linear 200ms fade-out.
        assert!(
            !state.update(ScoreboardTrigger::Released, 4_000),
            "release never requests scores"
        );
        assert!(
            (state.fade_alpha(4_000, ScoreboardForce::Normal) - 1.0).abs() < 1e-5,
            "alpha starts at 1.0 on exact release tick"
        );
        assert!(
            (state.fade_alpha(4_050, ScoreboardForce::Normal) - 0.75).abs() < 1e-4,
            "alpha is 0.75 at 50ms after release"
        );
        assert!(
            (state.fade_alpha(4_100, ScoreboardForce::Normal) - 0.50).abs() < 1e-4,
            "alpha is 0.50 halfway through 200ms fade"
        );
        assert!(
            (state.fade_alpha(4_150, ScoreboardForce::Normal) - 0.25).abs() < 1e-4,
            "alpha is 0.25 at 150ms after release"
        );
        assert!(
            state
                .fade_alpha(4_000 + SCOREBOARD_FADE_MS, ScoreboardForce::Normal)
                .abs()
                < f32::EPSILON,
            "alpha reaches 0.0 at 200ms after release"
        );
        assert!(
            state.fade_alpha(4_500, ScoreboardForce::Normal).abs() < f32::EPSILON,
            "alpha stays 0.0 after 200ms"
        );

        // Dead / intermission forces alpha = 1.0 even while Tab is released.
        assert!(
            (state.fade_alpha(4_500, ScoreboardForce::DeadOrIntermission) - 1.0).abs()
                < f32::EPSILON,
            "dead or intermission keeps scoreboard visible at 1.0"
        );
        assert!(
            state.is_visible(4_500, ScoreboardForce::DeadOrIntermission),
            "is_visible is true while dead or in intermission"
        );
    }

    #[test]
    fn draw_scoreboard_emits_headers_divider_medals_and_3d_heads() {
        let mut spy = RecordingRefExport::new();
        let hud_assets = HudAssets::register(&mut spy);
        let sb_assets = ScoreboardAssets::register(&mut spy, &hud_assets);
        let bot_assets = BotModelAssets::register(&mut spy);

        assert_eq!(
            sb_assets.bot_skill_shaders.len(),
            BOT_SKILL_COUNT,
            "5 bot skill medal shaders registered"
        );

        let entity_lump = r#"
            { "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }
            { "classname" "info_player_deathmatch" "origin" "128 0 24" "angle" "90" }
            { "classname" "info_player_deathmatch" "origin" "256 0 24" "angle" "180" }
        "#;
        let mut arena = BotArena::from_map(entity_lump, 2, 3.0, 1_000);
        arena.bots_mut()[0].frags = 7;
        arena.bots_mut()[1].frags = 3;

        let snap = build_offline_snapshot(
            "^2Ranger",
            "sarge",
            5,
            185_000,
            &arena,
            &bot_assets,
            &hud_assets,
            HudIconMode::Models3D,
        );
        assert_eq!(snap.rows.len(), 3, "local player + 2 bots");
        assert!(
            draw_scoreboard(&mut spy, &sb_assets, &snap, 1.0, 640, 480, 2_000),
            "draw_scoreboard must draw when fade = 1.0"
        );

        // Column header pics at authentic cg_scoreboard.c 640x480 positions.
        let half = SB_RATING_WIDTH * 0.5;
        let expected_headers = [
            (sb_assets.score_header, SB_SCORE_X + half),
            (sb_assets.ping_header, SB_PING_X - half),
            (sb_assets.time_header, SB_TIME_X - half),
            (sb_assets.name_header, SB_NAME_X - half),
        ];
        for (shader, expected_x) in expected_headers {
            assert!(
                spy.pics.iter().any(|p| {
                    p.shader == shader
                        && (p.x - expected_x).abs() < 0.5
                        && (p.y - SB_HEADER).abs() < 0.5
                        && (p.w - 64.0).abs() < 0.5
                }),
                "expected 64px column header pic at authentic X={expected_x}, Y={SB_HEADER}"
            );
        }

        // Horizontal divider bar at y = SB_TOP - 4.0.
        assert!(
            spy.pics.iter().any(|p| {
                p.shader == sb_assets.white
                    && (p.y - (SB_TOP - 4.0)).abs() < 0.5
                    && (p.h - 2.0).abs() < 0.5
                    && p.w > 400.0
            }),
            "expected full-width horizontal divider bar below column headers"
        );

        // Bot skill medal shaders drawn for the 2 skill-3 bots.
        let skill3_count = spy
            .pics
            .iter()
            .filter(|p| p.shader == sb_assets.bot_skill_shaders[2])
            .count();
        assert_eq!(skill3_count, 2, "expected 2 skill-3 bot medals drawn");

        // 3D head models rendered via RDF_NOWORLDMODEL for all 3 participants.
        assert_eq!(
            spy.scenes.len(),
            3,
            "expected 3D head sub-viewport for local player + 2 bots"
        );
        assert!(
            spy.scenes
                .iter()
                .all(|s| (s.refdef.rdflags & RDF_NOWORLDMODEL) != 0 && s.entities.len() == 1),
            "every scoreboard head scene must use RDF_NOWORLDMODEL with 1 head entity"
        );
    }

    #[test]
    fn local_player_highlight_and_zero_fade_suppression() {
        let mut spy = RecordingRefExport::new();
        let hud_assets = HudAssets::register(&mut spy);
        let sb_assets = ScoreboardAssets::register(&mut spy, &hud_assets);

        // Trailing local player gets LOCAL_HIGHLIGHT_DEFAULT ([0.7, 0.7, 0.7, 0.2]).
        let trailing = ScoreboardSnapshot {
            rows: vec![bot_row("Sarge", 10, Some(3)), local_row("Player", 4)],
            icon_mode: HudIconMode::Models3D,
            ..ScoreboardSnapshot::default()
        };
        assert!(
            draw_scoreboard(&mut spy, &sb_assets, &trailing, 1.0, 640, 480, 2_000),
            "trailing scoreboard draws"
        );
        assert!(
            spy.pics.iter().any(|p| {
                p.shader == sb_assets.white
                    && (p.color[0] - LOCAL_HIGHLIGHT_DEFAULT[0]).abs() < 1e-4
                    && (p.color[3] - LOCAL_HIGHLIGHT_DEFAULT[3]).abs() < 1e-4
            }),
            "trailing local player must receive subtle grey/white highlight bar"
        );

        // Leading local player gets subtle translucent blue highlight bar.
        spy.pics.clear();
        let leading = ScoreboardSnapshot {
            rows: vec![local_row("^4Leader", 15), bot_row("Sarge", 10, Some(3))],
            icon_mode: HudIconMode::Models3D,
            ..ScoreboardSnapshot::default()
        };
        assert!(
            draw_scoreboard(&mut spy, &sb_assets, &leading, 1.0, 640, 480, 2_000),
            "leading scoreboard draws"
        );
        assert!(
            spy.pics.iter().any(|p| {
                p.shader == sb_assets.white
                    && (p.color[2] - LOCAL_HIGHLIGHT_LEAD[2]).abs() < 1e-4
                    && (p.color[3] - LOCAL_HIGHLIGHT_LEAD[3]).abs() < 1e-4
            }),
            "leading local player must receive subtle blue highlight bar"
        );

        // Zero fade draws nothing and returns false.
        spy.pics.clear();
        spy.scenes.clear();
        assert!(
            !draw_scoreboard(&mut spy, &sb_assets, &leading, 0.0, 640, 480, 2_000),
            "fade = 0.0 must not draw scoreboard"
        );
        assert!(
            spy.pics.is_empty() && spy.scenes.is_empty(),
            "zero fade must emit zero draw calls"
        );
    }

    #[test]
    fn renders_into_q3_renderer_mock_gl_with_2d_and_3d_heads_without_panicking() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let _cfg = renderer.begin_registration();
        let hud_assets = HudAssets::register(&mut renderer);
        let sb_assets = ScoreboardAssets::register(&mut renderer, &hud_assets);
        let bot_assets = BotModelAssets::register(&mut renderer);
        renderer.end_registration();

        let snap = ScoreboardSnapshot {
            rows: vec![
                ScoreboardRow {
                    name: "^2UnnamedPlayer".to_owned(),
                    score: 11,
                    ping: 0,
                    time_min: 4,
                    team: ScoreboardTeam::Free,
                    is_local: true,
                    bot_skill: None,
                    head_model: hud_assets.head_model,
                    head_skin: hud_assets.head_skin,
                },
                ScoreboardRow {
                    name: "^1Sarge".to_owned(),
                    score: 9,
                    ping: 0,
                    time_min: 4,
                    team: ScoreboardTeam::Free,
                    is_local: false,
                    bot_skill: Some(3),
                    head_model: bot_assets
                        .parts_for("sarge")
                        .map_or(QHandle::INVALID, |p| p.head_model),
                    head_skin: bot_assets
                        .parts_for("sarge")
                        .map_or(QHandle::INVALID, |p| p.head_skin),
                },
                ScoreboardRow {
                    name: "^5Visor".to_owned(),
                    score: 6,
                    ping: 42,
                    time_min: 3,
                    team: ScoreboardTeam::Free,
                    is_local: false,
                    bot_skill: Some(4),
                    head_model: bot_assets
                        .parts_for("visor")
                        .map_or(QHandle::INVALID, |p| p.head_model),
                    head_skin: bot_assets
                        .parts_for("visor")
                        .map_or(QHandle::INVALID, |p| p.head_skin),
                },
            ],
            is_team_game: false,
            team_scores: [0, 0],
            killer_name: Some("Sarge".to_owned()),
            icon_mode: HudIconMode::Models3D,
        };

        renderer.begin_frame(StereoFrame::Center);
        let drew = draw_scoreboard(&mut renderer, &sb_assets, &snap, 0.85, 1280, 720, 5_000);
        let _ = renderer.end_frame();

        assert!(drew, "Q3Renderer<MockGl> scoreboard render must succeed");
        let stats = renderer.last_frame_stats();
        assert!(
            stats.cmds_2d_drawn > 50,
            "expected banner, headers, divider, highlight, medals, and row glyphs (>50 2D commands), got {}",
            stats.cmds_2d_drawn
        );

        // Verify score line formatting matches authentic CG_DrawClientScore widths.
        assert_eq!(
            format_score_line(&snap.rows[0]),
            "   11    0    4 ^2UnnamedPlayer",
            "active score row format"
        );
        let connecting_row = ScoreboardRow {
            ping: -1,
            ..snap.rows[2].clone()
        };
        assert_eq!(
            format_score_line(&connecting_row),
            " connecting    ^5Visor",
            "connecting row format"
        );
        let spec_row = ScoreboardRow {
            team: ScoreboardTeam::Spectator,
            ..snap.rows[2].clone()
        };
        assert_eq!(
            format_score_line(&spec_row),
            " SPECT  42    3 ^5Visor",
            "spectator row format"
        );
    }

    #[test]
    fn renders_real_baseq3_scoreboard_assets_and_3d_heads_when_available() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open baseq3 pak set"));
        let mut renderer =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 1280, 720).expect("init Q3Renderer");
        let _cfg = renderer.begin_registration();
        let hud_assets = HudAssets::register(&mut renderer);
        let sb_assets = ScoreboardAssets::register(&mut renderer, &hud_assets);
        let bot_assets = BotModelAssets::register(&mut renderer);
        renderer.end_registration();

        let entity_lump = r#"
            { "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }
            { "classname" "info_player_deathmatch" "origin" "128 0 24" "angle" "90" }
        "#;
        let arena = BotArena::from_map(entity_lump, 3, 2.0, 1_000);
        let snap = build_offline_snapshot(
            "^3QuakePlayer",
            "sarge",
            4,
            120_000,
            &arena,
            &bot_assets,
            &hud_assets,
            HudIconMode::Models3D,
        );

        renderer.begin_frame(StereoFrame::Center);
        let drew = draw_scoreboard(&mut renderer, &sb_assets, &snap, 1.0, 1280, 720, 121_000);
        let _ = renderer.end_frame();
        assert!(drew, "real PakSet scoreboard must draw");
        let stats = renderer.last_frame_stats();
        assert!(
            stats.cmds_2d_drawn > 50,
            "real PakSet scoreboard must emit 2D headers, medals, and text, got {}",
            stats.cmds_2d_drawn
        );
        assert!(
            stats.triangles_drawn > 0,
            "real PakSet scoreboard must render 3D MD3 head triangles, got {}",
            stats.triangles_drawn
        );
    }

    #[test]
    fn build_mp_snapshot_populates_obituary_killer_name_only_while_dead() {
        use ioq3_cgame::cg_obituary::OBITUARY_EVENT_ID;
        use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
        use ioq3_cgame::cg_runtime::{CgRuntime, CgRuntimeConfig};
        use ioq3_cgame::cg_snapshot::{CS_PLAYERS, CS_SERVERINFO, ET_EVENTS};
        use ioq3_cgame::cg_view::PmovePredictor;
        use ioq3_game::bg_public::{MOD_RAILGUN, PM_DEAD, PM_NORMAL, STAT_HEALTH};
        use ioq3_qcommon::cm_load::ClipMap;
        use ioq3_qcommon::entity_state::EntityState;
        use ioq3_qcommon::msg::UserCmd;
        use ioq3_qcommon::player_state::PlayerState;

        struct NoopPred;
        impl PmovePredictor for NoopPred {
            fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip: Option<&ClipMap>) {}
        }

        let mut rec = RecordingRefExport::new();
        let hud_assets = HudAssets::register(&mut rec);
        let sb_assets = ScoreboardAssets::register(&mut rec, &hud_assets);
        let bot_assets = BotModelAssets::register(&mut rec);
        let mut cgame = CgRuntime::init(CgRuntimeConfig::default(), &mut rec);

        let mut gs = CgameGameState::new();
        assert!(
            gs.set_configstring(CS_SERVERINFO, r"\mapname\q3dm17\g_gametype\0"),
            "set CS_SERVERINFO"
        );
        assert!(
            gs.set_configstring(CS_PLAYERS, r"n\Ranger\t\0\model\sarge"),
            "set CS_PLAYERS 0"
        );
        assert!(
            gs.set_configstring(CS_PLAYERS + 1, r"n\Orbb\t\0\model\orbb"),
            "set CS_PLAYERS 1"
        );
        cgame.ingest_gamestate(&gs);

        let mut dead_ps = PlayerState {
            client_num: 1,
            command_time: 4_000,
            pm_type: PM_DEAD,
            ..PlayerState::default()
        };
        dead_ps.stats[STAT_HEALTH] = 0;
        let obit_ent = EntityState {
            number: 72,
            e_type: ET_EVENTS + OBITUARY_EVENT_ID,
            other_entity_num: 1,
            other_entity_num2: 0,
            event_parm: MOD_RAILGUN,
            ..EntityState::default()
        };
        cgame.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 4_000,
            ps: dead_ps,
            entities: vec![obit_ent],
            ..CgameSnapshot::default()
        });
        let mut pred = NoopPred;
        let _ = cgame.draw_active_frame(4_000, &[], None, &mut pred, &mut rec);

        let dead_snap = build_mp_snapshot(&cgame, &bot_assets, &hud_assets, HudIconMode::Icons2D);
        assert_eq!(
            dead_snap.killer_name.as_deref(),
            Some("Ranger^7"),
            "PM_DEAD MP scoreboard must expose killer_name from EV_OBITUARY"
        );

        rec.pics.clear();
        let drew = draw_scoreboard(&mut rec, &sb_assets, &dead_snap, 1.0, 640, 480, 4_000);
        assert!(drew, "dead MP scoreboard must draw");
        let y40_glyphs = rec
            .pics
            .iter()
            .filter(|p| p.shader == sb_assets.bigchars && (p.y - 40.0).abs() < 0.01)
            .count();
        assert_eq!(
            y40_glyphs, 15,
            "'Fragged by Ranger' has 15 foreground bigchars glyphs at y = 40"
        );

        let mut alive_ps = PlayerState {
            client_num: 1,
            command_time: 6_000,
            pm_type: PM_NORMAL,
            ..PlayerState::default()
        };
        alive_ps.stats[STAT_HEALTH] = 125;
        cgame.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 6_000,
            ps: alive_ps,
            ..CgameSnapshot::default()
        });
        let _ = cgame.draw_active_frame(6_000, &[], None, &mut pred, &mut rec);
        let alive_snap = build_mp_snapshot(&cgame, &bot_assets, &hud_assets, HudIconMode::Icons2D);
        assert_eq!(
            alive_snap.killer_name, None,
            "living MP scoreboard must not display stale killer_name"
        );
    }
}
