//! Extended team overlay HUD, player location callouts, chat area feeds, and
//! owner-draw widget dispatcher (`code/cgame/cg_newdraw.c`,
//! `code/cgame/cg_draw.c`).
//!
//! All coordinates are expressed in Quake III Arena's virtual 640x480 screen
//! space and projected onto the physical viewport via [`ScreenScale`]. Every
//! 2D quad is emitted through [`RefExport`] by reusing the drawing primitives
//! and shader handles from [`crate::cg_draw`].
//!
//! # Main Components
//!
//! - [`draw_team_overlay`]: Renders the compact teammate status panel anchored
//!   to [`TeamOverlayAnchor::TopRight`], [`TeamOverlayAnchor::BottomRight`], or
//!   [`TeamOverlayAnchor::BottomLeft`], capped at [`MAX_TEAM_OVERLAY_PLAYERS`].
//! - [`ChatFeedRing`] and [`draw_chat_feed`]: Fixed-capacity FIFO ring buffer
//!   and renderer for system and team chat areas (`MAX_TEAMCHAT_HEIGHT = 8`).
//! - [`OwnerDrawWidget`], [`OwnerDrawContext`], [`draw_owner_widget`], and
//!   [`format_player_status`]: Typed dispatcher for Team Arena HUD owner-draw
//!   widgets.
//!
//! # Examples
//!
//! ```
//! use ioq3_cgame::cg_newdraw::{
//!     ChatFeedRing, ChatMessageLine, PlayerTaskStatus, format_player_status,
//! };
//!
//! let mut feed = ChatFeedRing::new();
//! feed.push(ChatMessageLine::new("Incoming high!", 1_000));
//! assert_eq!(feed.active_lines(2_500, 3_000).len(), 1);
//! assert_eq!(
//!     format_player_status(PlayerTaskStatus::Defense),
//!     "is defending the base"
//! );
//! ```

use std::borrow::Cow;
use std::collections::VecDeque;

use ioq3_renderer::types::{QHandle, RefExport};

use crate::cg_draw::{
    BIGCHAR_HEIGHT, BIGCHAR_WIDTH, CgHudMedia, ColorMode, DrawStringStyle, GameType, HudToggle,
    ICON_SIZE, Rect, SCORE_NOT_PRESENT, SCREEN_HEIGHT, SCREEN_WIDTH, SMALLCHAR_HEIGHT,
    SMALLCHAR_WIDTH, ScreenScale, TINYCHAR_HEIGHT, TINYCHAR_WIDTH, Team, TextShadow,
    color_for_health, draw_pic, draw_string_ext, draw_strlen, fill_rect,
};
use crate::cg_effects::{PW_BLUEFLAG, PW_NEUTRALFLAG, PW_REDFLAG};

/// Maximum number of teammates displayed simultaneously in [`draw_team_overlay`]
/// (`CG_DrawTeamOverlay` caps `count` at `8`).
pub const MAX_TEAM_OVERLAY_PLAYERS: usize = 8;

/// Maximum visible characters rendered for a teammate name in the team overlay
/// (`TEAM_OVERLAY_MAXNAME_WIDTH` in `cg_local.h`).
pub const TEAM_OVERLAY_MAXNAME_WIDTH: usize = 12;

/// Maximum visible characters rendered for a location callout in the team overlay
/// (`TEAM_OVERLAY_MAXLOCATION_WIDTH` in `cg_local.h`).
pub const TEAM_OVERLAY_MAXLOCATION_WIDTH: usize = 16;

/// Maximum number of lines retained in [`ChatFeedRing`] (`TEAMCHAT_HEIGHT` in
/// `cg_local.h`).
pub const MAX_TEAMCHAT_HEIGHT: usize = 8;

/// Default chat line expiration timeout in milliseconds (`cg_teamChatTime` in
/// `cg_main.c`).
pub const DEFAULT_TEAMCHAT_TIME_MS: i32 = 3_000;

/// Default Red team name (`DEFAULT_REDTEAM_NAME` in `cg_local.h`).
pub const DEFAULT_RED_TEAM_NAME: &str = "Stroggs";

/// Default Blue team name (`DEFAULT_BLUETEAM_NAME` in `cg_local.h`).
pub const DEFAULT_BLUE_TEAM_NAME: &str = "Pagans";

/// Screen corner anchor for [`draw_team_overlay`] (`cg_drawTeamOverlay` 1..=3).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TeamOverlayAnchor {
    /// Upper-right corner (`cg_drawTeamOverlay == 1`).
    #[default]
    TopRight,
    /// Lower-right corner stacked above the bottom status bar (`cg_drawTeamOverlay == 2`).
    BottomRight,
    /// Lower-left corner stacked above the bottom status bar (`cg_drawTeamOverlay == 3`).
    BottomLeft,
}

impl TeamOverlayAnchor {
    /// Returns whether the overlay panel is anchored to the right screen edge.
    pub const fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }

    /// Returns whether the overlay panel grows downward from the top screen edge.
    pub const fn is_upper(self) -> bool {
        matches!(self, Self::TopRight)
    }
}

/// Flag currently carried by a teammate in [`TeamMateOverlay`]
/// (`PW_REDFLAG`, `PW_BLUEFLAG`, `PW_NEUTRALFLAG`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TeamFlagState {
    /// Teammate is not carrying any flag.
    #[default]
    None,
    /// Teammate is carrying the Red team's flag (`PW_REDFLAG`).
    Red,
    /// Teammate is carrying the Blue team's flag (`PW_BLUEFLAG`).
    Blue,
    /// Teammate is carrying the neutral One-Flag CTF flag (`PW_NEUTRALFLAG`).
    Neutral,
}

impl TeamFlagState {
    /// Extracts the carried flag state from a Quake III `clientInfo_t::powerups`
    /// bitmask.
    pub const fn from_powerups(powerups: i32) -> Self {
        if (powerups & (1_i32 << PW_REDFLAG)) != 0 {
            Self::Red
        } else if (powerups & (1_i32 << PW_BLUEFLAG)) != 0 {
            Self::Blue
        } else if (powerups & (1_i32 << PW_NEUTRALFLAG)) != 0 {
            Self::Neutral
        } else {
            Self::None
        }
    }
}

/// Base status of a team's CTF flag (`FLAG_ATBASE`, `FLAG_TAKEN`, `FLAG_DROPPED`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(usize)]
pub enum CtfFlagStatus {
    /// Flag is at its home base (`FLAG_ATBASE = 0`).
    #[default]
    AtBase = 0,
    /// Flag is carried by an enemy player (`FLAG_TAKEN = 1`).
    Taken = 1,
    /// Flag has been dropped in the arena (`FLAG_DROPPED = 2`).
    Dropped = 2,
}

impl CtfFlagStatus {
    /// Returns the index (`0..=2`) into [`crate::cg_draw::FlagIcons::red`] or
    /// [`crate::cg_draw::FlagIcons::blue`].
    pub const fn shader_index(self) -> usize {
        match self {
            Self::AtBase => 0,
            Self::Taken => 1,
            Self::Dropped => 2,
        }
    }

    /// Converts a Quake III `FLAG_*` integer code into [`CtfFlagStatus`],
    /// defaulting unknown values to [`Self::AtBase`].
    pub const fn from_q3_code(code: i32) -> Self {
        match code {
            1 => Self::Taken,
            2 => Self::Dropped,
            _ => Self::AtBase,
        }
    }
}

/// Teamplay task order / status assigned to a player (`teamtask_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum PlayerTaskStatus {
    /// No specific task assigned (`TEAMTASK_NONE`).
    #[default]
    None = 0,
    /// Attacking the enemy base to capture the flag (`TEAMTASK_OFFENSE`).
    Offense = 1,
    /// Defending the friendly base and flag (`TEAMTASK_DEFENSE`).
    Defense = 2,
    /// Patrolling key arena routes (`TEAMTASK_PATROL`).
    Patrol = 3,
    /// Following and accompanying a teammate (`TEAMTASK_FOLLOW`).
    Follow = 4,
    /// Returning a dropped or stolen flag (`TEAMTASK_RETRIEVE`).
    Retrieve = 5,
    /// Escorting the friendly flag carrier (`TEAMTASK_ESCORT`).
    Escort = 6,
    /// Holding / camping a defensive position (`TEAMTASK_CAMP`).
    Camp = 7,
}

impl PlayerTaskStatus {
    /// Converts a Quake III `TEAMTASK_*` integer into [`PlayerTaskStatus`],
    /// defaulting unrecognized values to [`Self::None`].
    pub const fn from_q3_task(task: i32) -> Self {
        match task {
            1 => Self::Offense,
            2 => Self::Defense,
            3 => Self::Patrol,
            4 => Self::Follow,
            5 => Self::Retrieve,
            6 => Self::Escort,
            7 => Self::Camp,
            _ => Self::None,
        }
    }
}

/// Teammate status row displayed by [`draw_team_overlay`] (`CG_DrawTeamOverlay`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamMateOverlay {
    /// Connected client slot number (`0..MAX_CLIENTS`).
    pub client_num: usize,
    /// Player display name (may include Quake III `^0`..`^7` color escapes).
    pub name: String,
    /// Arena location callout (empty string renders `"unknown"` when locations are active).
    pub location: String,
    /// Current health points (`STAT_HEALTH`).
    pub health: i32,
    /// Current armor points (`STAT_ARMOR`).
    pub armor: i32,
    /// Active weapon slot (`weapon_t`, `1..=9` index into [`CgHudMedia::weapon_icons`]).
    pub weapon: i32,
    /// CTF flag currently carried by this teammate.
    pub carrying_flag: TeamFlagState,
    /// Active powerups bitmask (`1 << PW_*` from `clientInfo_t::powerups`).
    pub powerups: i32,
}

/// Single timestamped message stored in [`ChatFeedRing`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChatMessageLine {
    /// Message text (may contain Quake III `^0`..`^7` color escapes).
    pub text: String,
    /// Client timestamp in milliseconds when the message arrived.
    pub time_ms: i32,
}

impl ChatMessageLine {
    /// Creates a new timestamped [`ChatMessageLine`].
    pub fn new(text: impl Into<String>, time_ms: i32) -> Self {
        Self {
            text: text.into(),
            time_ms,
        }
    }
}

/// Fixed-capacity FIFO ring buffer of timestamped chat lines (`TEAMCHAT_HEIGHT = 8`).
///
/// Pushing beyond the ring's capacity evicts the oldest entry first. Lines are
/// filtered dynamically against a caller-supplied timeout via
/// [`Self::active_lines`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatFeedRing {
    lines: VecDeque<ChatMessageLine>,
    capacity: usize,
}

impl Default for ChatFeedRing {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatFeedRing {
    /// Creates an empty chat ring with capacity [`MAX_TEAMCHAT_HEIGHT`] (`8`).
    pub fn new() -> Self {
        Self {
            lines: VecDeque::with_capacity(MAX_TEAMCHAT_HEIGHT),
            capacity: MAX_TEAMCHAT_HEIGHT,
        }
    }

    /// Creates an empty chat ring whose capacity is clamped to `0..=MAX_TEAMCHAT_HEIGHT`.
    ///
    /// A capacity of `0` disables line retention (matching `cg_teamChatHeight 0`).
    pub fn with_capacity(capacity: usize) -> Self {
        let clamped = capacity.min(MAX_TEAMCHAT_HEIGHT);
        Self {
            lines: VecDeque::with_capacity(clamped),
            capacity: clamped,
        }
    }

    /// Appends `line` to the ring, evicting the oldest stored line when full.
    pub fn push(&mut self, line: ChatMessageLine) {
        if self.capacity == 0 {
            return;
        }
        while self.lines.len() >= self.capacity {
            let _ = self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    /// Convenience helper that constructs and pushes a [`ChatMessageLine`].
    pub fn push_text(&mut self, text: impl Into<String>, time_ms: i32) {
        self.push(ChatMessageLine::new(text, time_ms));
    }

    /// Returns references to all unexpired lines in oldest-to-newest FIFO order.
    ///
    /// A line is active when `chat_time_ms > 0` and
    /// `0 <= now_ms.saturating_sub(line.time_ms) <= chat_time_ms`, matching
    /// `CG_DrawTeamInfo`'s `cg.time - msgTime > cg_teamChatTime` expiration rule.
    pub fn active_lines(&self, now_ms: i32, chat_time_ms: i32) -> Vec<&ChatMessageLine> {
        if chat_time_ms <= 0 {
            return Vec::new();
        }
        self.lines
            .iter()
            .filter(|line| {
                let age = now_ms.saturating_sub(line.time_ms);
                (0..=chat_time_ms).contains(&age)
            })
            .collect()
    }

    /// Removes expired lines from the buffer in place and returns how many were pruned.
    pub fn prune_expired(&mut self, now_ms: i32, chat_time_ms: i32) -> usize {
        let before = self.lines.len();
        if chat_time_ms <= 0 {
            self.lines.clear();
            return before;
        }
        self.lines.retain(|line| {
            let age = now_ms.saturating_sub(line.time_ms);
            (0..=chat_time_ms).contains(&age)
        });
        before - self.lines.len()
    }

    /// Returns the number of stored lines (including any that may have expired).
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Returns `true` when no lines are currently stored in the ring.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Returns the maximum number of lines retained by this ring.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clears all stored lines from the ring (`CG_InitTeamChat`).
    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

/// Optional translucent backdrop rendered behind active lines in [`draw_chat_feed`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ChatFeedBackdrop {
    /// Draw chat glyphs directly without a background bar (`CG_DrawAreaSystemChat`).
    #[default]
    None,
    /// Draw a translucent team-tinted backdrop (`alpha = 0.33`) behind active lines (`CG_DrawTeamInfo`).
    TeamTinted(Team),
}

/// Timing and styling parameters for [`draw_chat_feed`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatFeedConfig {
    /// Current client time in milliseconds (`cg.time`).
    pub now_ms: i32,
    /// Chat visibility window in milliseconds (`cg_teamChatTime`).
    pub chat_time_ms: i32,
    /// Base RGBA color applied to chat glyphs.
    pub text_color: [f32; 4],
    /// Optional backdrop bar rendered behind active chat lines.
    pub backdrop: ChatFeedBackdrop,
}

impl Default for ChatFeedConfig {
    fn default() -> Self {
        Self {
            now_ms: 0,
            chat_time_ms: DEFAULT_TEAMCHAT_TIME_MS,
            text_color: [1.0, 1.0, 1.0, 1.0],
            backdrop: ChatFeedBackdrop::None,
        }
    }
}

impl ChatFeedConfig {
    /// Constructs a [`ChatFeedConfig`] with default white text and no backdrop.
    pub const fn new(now_ms: i32, chat_time_ms: i32) -> Self {
        Self {
            now_ms,
            chat_time_ms,
            text_color: [1.0, 1.0, 1.0, 1.0],
            backdrop: ChatFeedBackdrop::None,
        }
    }
}

/// Team Arena owner-draw HUD widget identifier (`CG_OwnerDraw` in `cg_newdraw.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum OwnerDrawWidget {
    /// Local player health value (`CG_PLAYER_HEALTH`).
    PlayerHealth,
    /// Local player armor value (`CG_PLAYER_ARMOR_VALUE`).
    PlayerArmor,
    /// Local player active weapon ammo count (`CG_PLAYER_AMMO_VALUE`).
    PlayerAmmoValue,
    /// Local player arena location callout (`CG_PLAYER_LOCATION`).
    PlayerLocation,
    /// Currently selected teammate display name (`CG_SELECTEDPLAYER_NAME`).
    SelectedPlayerName,
    /// Currently selected teammate arena location (`CG_SELECTEDPLAYER_LOCATION`).
    SelectedPlayerLocation,
    /// Currently selected teammate status description (`CG_SELECTEDPLAYER_STATUS`).
    SelectedPlayerStatus,
    /// Red team score (`CG_RED_SCORE`).
    RedScore,
    /// Blue team score (`CG_BLUE_SCORE`).
    BlueScore,
    /// Red team name (`CG_RED_NAME`).
    RedName,
    /// Blue team name (`CG_BLUE_NAME`).
    BlueName,
    /// CTF flag status icons (`CG_RED_FLAGSTATUS` / `CG_BLUE_FLAGSTATUS`).
    FlagStatus,
    /// Human-readable match gametype name (`CG_GAME_TYPE`).
    GameType,
    /// Elapsed match timer formatted as `M:SS` (`CG_DrawTimer`).
    GameTime,
    /// Compact teammate status overlay (`CG_DrawTeamOverlay` / `CG_TEAMINFO`).
    TeamOverlay,
    /// System chat message feed area (`CG_AREA_SYSTEMCHAT`).
    AreaSystemChat,
    /// Team chat message feed area (`CG_AREA_TEAMCHAT`).
    AreaTeamChat,
}

/// Aggregated HUD state consumed by [`draw_owner_widget`] (`CG_OwnerDraw`).
#[derive(Clone, Debug, PartialEq)]
pub struct OwnerDrawContext {
    /// Master status HUD visibility switch (`cg_drawStatus`).
    pub status_visibility: HudToggle,
    /// Local player health (`STAT_HEALTH`).
    pub player_health: i32,
    /// Local player armor (`STAT_ARMOR`).
    pub player_armor: i32,
    /// Local player active weapon ammo (`-1` hides the ammo readout).
    pub player_ammo: i32,
    /// Local player arena location callout (empty renders `"unknown"`).
    pub player_location: String,
    /// Currently selected teammate name (empty renders `"Everyone"`).
    pub selected_player_name: String,
    /// Currently selected teammate location (empty renders `"unknown"`).
    pub selected_player_location: String,
    /// Currently selected teammate teamplay task status.
    pub selected_player_status: PlayerTaskStatus,
    /// Red team score (`SCORE_NOT_PRESENT` renders `"-"`).
    pub red_score: i32,
    /// Blue team score (`SCORE_NOT_PRESENT` renders `"-"`).
    pub blue_score: i32,
    /// Red team display name (`cg_redTeamName`).
    pub red_name: String,
    /// Blue team display name (`cg_blueTeamName`).
    pub blue_name: String,
    /// Red team CTF flag status (`cgs.redflag`).
    pub red_flag_status: CtfFlagStatus,
    /// Blue team CTF flag status (`cgs.blueflag`).
    pub blue_flag_status: CtfFlagStatus,
    /// Active match gametype (`cgs.gametype`).
    pub gametype: GameType,
    /// Current client time in milliseconds (`cg.time`).
    pub time_ms: i32,
    /// Match start timestamp in milliseconds (`cgs.levelStartTime`).
    pub level_start_time_ms: i32,
    /// Local player's assigned team (`PERS_TEAM`).
    pub team: Team,
    /// Screen corner anchor used by [`OwnerDrawWidget::TeamOverlay`].
    pub team_overlay_anchor: TeamOverlayAnchor,
    /// Sorted teammate rows rendered by [`OwnerDrawWidget::TeamOverlay`].
    pub teammates: Vec<TeamMateOverlay>,
    /// Ring buffer of system chat lines rendered by [`OwnerDrawWidget::AreaSystemChat`].
    pub system_chat: ChatFeedRing,
    /// Ring buffer of team chat lines rendered by [`OwnerDrawWidget::AreaTeamChat`].
    pub team_chat: ChatFeedRing,
    /// Expiration timeout in milliseconds for chat feeds (`cg_teamChatTime`).
    pub chat_time_ms: i32,
    /// Base RGBA color applied to text widgets.
    pub text_color: [f32; 4],
}

impl Default for OwnerDrawContext {
    fn default() -> Self {
        Self {
            status_visibility: HudToggle::Enabled,
            player_health: 100,
            player_armor: 0,
            player_ammo: -1,
            player_location: String::new(),
            selected_player_name: String::new(),
            selected_player_location: String::new(),
            selected_player_status: PlayerTaskStatus::None,
            red_score: 0,
            blue_score: 0,
            red_name: DEFAULT_RED_TEAM_NAME.to_owned(),
            blue_name: DEFAULT_BLUE_TEAM_NAME.to_owned(),
            red_flag_status: CtfFlagStatus::AtBase,
            blue_flag_status: CtfFlagStatus::AtBase,
            gametype: GameType::Ffa,
            time_ms: 0,
            level_start_time_ms: 0,
            team: Team::Free,
            team_overlay_anchor: TeamOverlayAnchor::TopRight,
            teammates: Vec::new(),
            system_chat: ChatFeedRing::new(),
            team_chat: ChatFeedRing::new(),
            chat_time_ms: DEFAULT_TEAMCHAT_TIME_MS,
            text_color: [1.0, 1.0, 1.0, 1.0],
        }
    }
}

/// Returns the translucent RGBA backdrop tint (`alpha = 0.33`) used by
/// [`draw_team_overlay`] for [`Team::Red`] and [`Team::Blue`], or `None` for
/// non-team participants (`CG_DrawTeamOverlay` / `CG_DrawTeamBackground`).
pub const fn team_overlay_backdrop_color(team: Team) -> Option<[f32; 4]> {
    match team {
        Team::Red => Some([1.0, 0.0, 0.0, 0.33]),
        Team::Blue => Some([0.0, 0.0, 1.0, 0.33]),
        Team::Free | Team::Spectator => None,
    }
}

/// Formats a [`PlayerTaskStatus`] into its Quake III Arena team status phrase.
///
/// # Examples
///
/// ```
/// use ioq3_cgame::cg_newdraw::{PlayerTaskStatus, format_player_status};
///
/// assert_eq!(
///     format_player_status(PlayerTaskStatus::Offense),
///     "is getting the enemy flag"
/// );
/// assert_eq!(
///     format_player_status(PlayerTaskStatus::Retrieve),
///     "is returning the flag"
/// );
/// ```
pub const fn format_player_status(status: PlayerTaskStatus) -> &'static str {
    match status {
        PlayerTaskStatus::Defense => "is defending the base",
        PlayerTaskStatus::Offense => "is getting the enemy flag",
        PlayerTaskStatus::Patrol => "is patrolling",
        PlayerTaskStatus::Follow => "is accompanying",
        PlayerTaskStatus::Camp => "is camping",
        PlayerTaskStatus::Retrieve => "is returning the flag",
        PlayerTaskStatus::Escort => "is escorting the flag carrier",
        PlayerTaskStatus::None => "",
    }
}

/// Returns the human-readable gametype label (`CG_GameTypeString` in `cg_newdraw.c`).
pub const fn gametype_label(gametype: GameType) -> &'static str {
    match gametype {
        GameType::Ffa => "Free For All",
        GameType::Tournament => "Tournament",
        GameType::SinglePlayer => "Single Player",
        GameType::Team => "Team Deathmatch",
        GameType::Ctf => "Capture the Flag",
    }
}

/// Formats elapsed match time (`time_ms - level_start_time_ms`) as `"M:SS"`,
/// clamping negative elapsed values to `"0:00"` (`CG_DrawTimer`).
pub fn format_game_time(time_ms: i32, level_start_time_ms: i32) -> String {
    let elapsed_ms = time_ms.saturating_sub(level_start_time_ms).max(0);
    let total_secs = elapsed_ms / 1_000;
    let mins = total_secs / 60;
    let rem_secs = total_secs - mins * 60;
    format!("{mins}:{rem_secs:02}")
}

/// Draws the compact Quake III Arena team overlay panel (`CG_DrawTeamOverlay` in
/// `code/cgame/cg_draw.c`), returning the total number of `draw_stretch_pic`
/// calls emitted to `renderer`.
///
/// Renders at most [`MAX_TEAM_OVERLAY_PLAYERS`] (`8`) teammates with a
/// translucent team-tinted backdrop, player name, location callout,
/// health-colored `HP AP` readout, active weapon icon, and carried flag icon.
/// Returns `0` when `teammates` is empty or `team` is not [`Team::Red`] or
/// [`Team::Blue`].
pub fn draw_team_overlay(
    teammates: &[TeamMateOverlay],
    anchor: TeamOverlayAnchor,
    team: Team,
    scale: &ScreenScale,
    media: &CgHudMedia,
    renderer: &mut impl RefExport,
) -> usize {
    let Some(backdrop_color) = team_overlay_backdrop_color(team) else {
        return 0;
    };

    let visible_count = teammates.len().min(MAX_TEAM_OVERLAY_PLAYERS);
    if visible_count == 0 {
        return 0;
    }
    let visible = &teammates[..visible_count];

    let pwidth = visible
        .iter()
        .map(|entry| draw_strlen(&entry.name))
        .max()
        .unwrap_or(0)
        .min(TEAM_OVERLAY_MAXNAME_WIDTH);

    let has_any_location = visible.iter().any(|entry| !entry.location.is_empty());
    let lwidth = if has_any_location {
        visible
            .iter()
            .map(|entry| draw_strlen(effective_location(&entry.location)))
            .max()
            .unwrap_or(0)
            .min(TEAM_OVERLAY_MAXLOCATION_WIDTH)
    } else {
        0
    };

    let tiny_w = i32_to_f32(TINYCHAR_WIDTH);
    let tiny_h = i32_to_f32(TINYCHAR_HEIGHT);
    let panel_w = usize_to_f32(pwidth + lwidth + 4 + 7) * tiny_w;
    let panel_h = usize_to_f32(visible_count) * tiny_h;
    let (origin_x, origin_y) = overlay_origin(anchor, panel_w, panel_h);
    let layout = TeamOverlayLayout {
        origin_x,
        panel_w,
        pwidth,
        lwidth,
        anchor,
    };

    let mut draw_calls = draw_tinted_backdrop(
        renderer,
        scale,
        media,
        Rect::new(origin_x, origin_y, panel_w, panel_h),
        backdrop_color,
    );

    for (idx, teammate) in visible.iter().enumerate() {
        let row_y = origin_y + usize_to_f32(idx) * tiny_h;
        draw_calls += draw_team_overlay_row(teammate, row_y, layout, scale, media, renderer);
    }

    draw_calls
}

#[derive(Clone, Copy)]
struct TeamOverlayLayout {
    origin_x: f32,
    panel_w: f32,
    pwidth: usize,
    lwidth: usize,
    anchor: TeamOverlayAnchor,
}

fn draw_team_overlay_row(
    teammate: &TeamMateOverlay,
    row_y: f32,
    layout: TeamOverlayLayout,
    scale: &ScreenScale,
    media: &CgHudMedia,
    renderer: &mut impl RefExport,
) -> usize {
    let tiny_w = i32_to_f32(TINYCHAR_WIDTH);
    let tiny_h = i32_to_f32(TINYCHAR_HEIGHT);
    let name_style = DrawStringStyle {
        color: [1.0, 1.0, 1.0, 1.0],
        color_mode: ColorMode::AllowColorEscapes,
        shadow: TextShadow::None,
        char_width: TINYCHAR_WIDTH,
        char_height: TINYCHAR_HEIGHT,
        max_chars: Some(TEAM_OVERLAY_MAXNAME_WIDTH),
    };
    let mut draw_calls = draw_string_ext(
        renderer,
        scale,
        media.charset,
        layout.origin_x + tiny_w,
        row_y,
        &teammate.name,
        &name_style,
    );

    if layout.lwidth > 0 {
        let loc_style = DrawStringStyle {
            max_chars: Some(TEAM_OVERLAY_MAXLOCATION_WIDTH),
            ..name_style
        };
        let loc_x = layout.origin_x + usize_to_f32(2 + layout.pwidth) * tiny_w;
        draw_calls += draw_string_ext(
            renderer,
            scale,
            media.charset,
            loc_x,
            row_y,
            effective_location(&teammate.location),
            &loc_style,
        );
    }

    let stats_text = format!("{:3} {:3}", teammate.health, teammate.armor);
    let stats_x = layout.origin_x + usize_to_f32(3 + layout.pwidth + layout.lwidth) * tiny_w;
    let stats_style = DrawStringStyle {
        color: color_for_health(teammate.health, teammate.armor),
        color_mode: ColorMode::ForceBaseColor,
        shadow: TextShadow::None,
        char_width: TINYCHAR_WIDTH,
        char_height: TINYCHAR_HEIGHT,
        max_chars: None,
    };
    draw_calls += draw_string_ext(
        renderer,
        scale,
        media.charset,
        stats_x,
        row_y,
        &stats_text,
        &stats_style,
    );

    if let Some(weapon_shader) = weapon_icon_shader(media, teammate.weapon) {
        let weapon_x = stats_x + 3.0 * tiny_w;
        draw_pic(
            renderer,
            scale,
            Rect::new(weapon_x, row_y, tiny_w, tiny_h),
            weapon_shader,
        );
        draw_calls += 1;
    }

    let carried_flag = match teammate.carrying_flag {
        TeamFlagState::None => TeamFlagState::from_powerups(teammate.powerups),
        explicit => explicit,
    };
    if let Some((flag_shader, tint)) = carried_flag_shader(media, carried_flag) {
        let flag_x = if layout.anchor.is_right() {
            layout.origin_x
        } else {
            layout.origin_x + layout.panel_w - tiny_w
        };
        if let Some(rgba) = tint {
            renderer.set_color(Some(rgba));
        }
        draw_pic(
            renderer,
            scale,
            Rect::new(flag_x, row_y, tiny_w, tiny_h),
            flag_shader,
        );
        if tint.is_some() {
            renderer.set_color(None);
        }
        draw_calls += 1;
    }

    draw_calls
}

fn effective_location(location: &str) -> &str {
    if location.is_empty() {
        "unknown"
    } else {
        location
    }
}

/// Renders active (unexpired) lines from `feed` inside `rect` (`CG_DrawTeamInfo`,
/// `CG_DrawAreaSystemChat`, `CG_DrawAreaTeamChat`), returning the total number
/// of `draw_stretch_pic` calls emitted to `renderer`.
///
/// Active lines are bottom-aligned inside `rect` in oldest-to-newest order and
/// truncated to the number of lines that fit within `rect.h` (always showing
/// the newest lines). Returns `0` when no active lines remain.
pub fn draw_chat_feed(
    feed: &ChatFeedRing,
    rect: Rect,
    config: &ChatFeedConfig,
    scale: &ScreenScale,
    media: &CgHudMedia,
    renderer: &mut impl RefExport,
) -> usize {
    let active = feed.active_lines(config.now_ms, config.chat_time_ms);
    if active.is_empty() {
        return 0;
    }

    let char_w = i32_to_f32(TINYCHAR_WIDTH);
    let line_h = i32_to_f32(TINYCHAR_HEIGHT);
    let max_visible = if rect.h > 0.0 {
        f32_to_usize_floor(rect.h / line_h).max(1)
    } else {
        active.len()
    };
    let start_idx = active.len().saturating_sub(max_visible);
    let visible = &active[start_idx..];

    let total_h = usize_to_f32(visible.len()) * line_h;
    let start_y = if rect.h > 0.0 {
        (rect.y + rect.h - total_h).max(rect.y)
    } else {
        rect.y
    };

    let mut draw_calls = 0_usize;
    if let ChatFeedBackdrop::TeamTinted(team) = config.backdrop {
        draw_calls += draw_tinted_backdrop(
            renderer,
            scale,
            media,
            Rect::new(rect.x, start_y, rect.w, total_h),
            chat_backdrop_color(team),
        );
    }

    let text_x = rect.x + char_w;
    let max_chars = if rect.w > char_w {
        Some(f32_to_usize_floor((rect.w - char_w) / char_w).max(1))
    } else {
        None
    };
    let style = DrawStringStyle {
        color: config.text_color,
        color_mode: ColorMode::AllowColorEscapes,
        shadow: TextShadow::None,
        char_width: TINYCHAR_WIDTH,
        char_height: TINYCHAR_HEIGHT,
        max_chars,
    };

    for (idx, line) in visible.iter().enumerate() {
        let row_y = start_y + usize_to_f32(idx) * line_h;
        draw_calls += draw_string_ext(
            renderer,
            scale,
            media.charset,
            text_x,
            row_y,
            &line.text,
            &style,
        );
    }

    draw_calls
}

/// Dispatches rendering for a Team Arena owner-draw HUD widget (`CG_OwnerDraw`
/// in `code/cgame/cg_newdraw.c`), returning the total number of
/// `draw_stretch_pic` calls emitted to `renderer`.
///
/// Returns `0` immediately when `ctx.status_visibility` is
/// [`HudToggle::Disabled`]. For [`OwnerDrawWidget::TeamOverlay`], layout is
/// anchored to `ctx.team_overlay_anchor` in 640x480 screen space.
pub fn draw_owner_widget(
    widget: OwnerDrawWidget,
    rect: Rect,
    ctx: &OwnerDrawContext,
    scale: &ScreenScale,
    media: &CgHudMedia,
    renderer: &mut impl RefExport,
) -> usize {
    if ctx.status_visibility == HudToggle::Disabled {
        return 0;
    }

    match widget {
        OwnerDrawWidget::FlagStatus => draw_flag_status_widget(renderer, scale, media, rect, ctx),
        OwnerDrawWidget::TeamOverlay => draw_team_overlay(
            &ctx.teammates,
            ctx.team_overlay_anchor,
            ctx.team,
            scale,
            media,
            renderer,
        ),
        OwnerDrawWidget::AreaSystemChat => draw_chat_feed(
            &ctx.system_chat,
            rect,
            &ChatFeedConfig {
                now_ms: ctx.time_ms,
                chat_time_ms: ctx.chat_time_ms,
                text_color: ctx.text_color,
                backdrop: ChatFeedBackdrop::None,
            },
            scale,
            media,
            renderer,
        ),
        OwnerDrawWidget::AreaTeamChat => draw_chat_feed(
            &ctx.team_chat,
            rect,
            &ChatFeedConfig {
                now_ms: ctx.time_ms,
                chat_time_ms: ctx.chat_time_ms,
                text_color: ctx.text_color,
                backdrop: ChatFeedBackdrop::TeamTinted(ctx.team),
            },
            scale,
            media,
            renderer,
        ),
        text_widget => {
            let Some(spec) = resolve_owner_text_widget(text_widget, ctx) else {
                return 0;
            };
            let (char_width, char_height) = match spec.size {
                WidgetCharSize::Big => (BIGCHAR_WIDTH, BIGCHAR_HEIGHT),
                WidgetCharSize::Small => (SMALLCHAR_WIDTH, SMALLCHAR_HEIGHT),
            };
            let style = DrawStringStyle {
                color: ctx.text_color,
                color_mode: ColorMode::AllowColorEscapes,
                shadow: TextShadow::None,
                char_width,
                char_height,
                max_chars: None,
            };
            draw_aligned_widget_text(
                renderer,
                scale,
                media.charset,
                rect,
                &spec.text,
                &style,
                spec.align,
            )
        }
    }
}

#[derive(Clone, Copy)]
enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
enum WidgetCharSize {
    Big,
    Small,
}

struct OwnerTextSpec<'a> {
    text: Cow<'a, str>,
    size: WidgetCharSize,
    align: TextAlign,
}

fn resolve_owner_text_widget(
    widget: OwnerDrawWidget,
    ctx: &OwnerDrawContext,
) -> Option<OwnerTextSpec<'_>> {
    let (text, size, align) = match widget {
        OwnerDrawWidget::PlayerHealth => (
            Cow::Owned(format!("{}", ctx.player_health)),
            WidgetCharSize::Big,
            TextAlign::Center,
        ),
        OwnerDrawWidget::PlayerArmor => (
            Cow::Owned(format!("{}", ctx.player_armor)),
            WidgetCharSize::Big,
            TextAlign::Center,
        ),
        OwnerDrawWidget::PlayerAmmoValue => {
            if ctx.player_ammo < 0 {
                return None;
            }
            (
                Cow::Owned(format!("{}", ctx.player_ammo)),
                WidgetCharSize::Big,
                TextAlign::Center,
            )
        }
        OwnerDrawWidget::PlayerLocation => (
            Cow::Borrowed(effective_location(&ctx.player_location)),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::SelectedPlayerName => (
            Cow::Borrowed(if ctx.selected_player_name.is_empty() {
                "Everyone"
            } else {
                ctx.selected_player_name.as_str()
            }),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::SelectedPlayerLocation => (
            Cow::Borrowed(effective_location(&ctx.selected_player_location)),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::SelectedPlayerStatus => (
            Cow::Borrowed(format_player_status(ctx.selected_player_status)),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::RedScore => (
            format_team_score(ctx.red_score),
            WidgetCharSize::Big,
            TextAlign::Right,
        ),
        OwnerDrawWidget::BlueScore => (
            format_team_score(ctx.blue_score),
            WidgetCharSize::Big,
            TextAlign::Right,
        ),
        OwnerDrawWidget::RedName => (
            Cow::Borrowed(ctx.red_name.as_str()),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::BlueName => (
            Cow::Borrowed(ctx.blue_name.as_str()),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::GameType => (
            Cow::Borrowed(gametype_label(ctx.gametype)),
            WidgetCharSize::Small,
            TextAlign::Left,
        ),
        OwnerDrawWidget::GameTime => (
            Cow::Owned(format_game_time(ctx.time_ms, ctx.level_start_time_ms)),
            WidgetCharSize::Big,
            TextAlign::Center,
        ),
        OwnerDrawWidget::FlagStatus
        | OwnerDrawWidget::TeamOverlay
        | OwnerDrawWidget::AreaSystemChat
        | OwnerDrawWidget::AreaTeamChat => return None,
    };
    Some(OwnerTextSpec { text, size, align })
}

fn overlay_origin(anchor: TeamOverlayAnchor, width: f32, height: f32) -> (f32, f32) {
    let x = if anchor.is_right() {
        SCREEN_WIDTH - width
    } else {
        0.0
    };
    let y = if anchor.is_upper() {
        0.0
    } else {
        SCREEN_HEIGHT - ICON_SIZE - height
    };
    (x, y)
}

const fn chat_backdrop_color(team: Team) -> [f32; 4] {
    match team {
        Team::Red => [1.0, 0.0, 0.0, 0.33],
        Team::Blue => [0.0, 0.0, 1.0, 0.33],
        Team::Free | Team::Spectator => [0.0, 1.0, 0.0, 0.33],
    }
}

fn draw_tinted_backdrop(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    rect: Rect,
    color: [f32; 4],
) -> usize {
    if media.team_status_bar.is_valid() {
        renderer.set_color(Some(color));
        draw_pic(renderer, scale, rect, media.team_status_bar);
        renderer.set_color(None);
        1
    } else if media.white.is_valid() {
        fill_rect(renderer, scale, media.white, rect, color);
        1
    } else {
        0
    }
}

fn weapon_icon_shader(media: &CgHudMedia, weapon: i32) -> Option<QHandle> {
    let slot = usize::try_from(weapon).ok()?;
    let handle = *media.weapon_icons.get(slot)?;
    handle.is_valid().then_some(handle)
}

fn carried_flag_shader(
    media: &CgHudMedia,
    flag: TeamFlagState,
) -> Option<(QHandle, Option<[f32; 4]>)> {
    let (handle, tint) = match flag {
        TeamFlagState::None => return None,
        TeamFlagState::Red => (media.flag_icons.red[0], None),
        TeamFlagState::Blue => (media.flag_icons.blue[0], None),
        TeamFlagState::Neutral => (media.flag_icons.red[0], Some([1.0, 1.0, 1.0, 1.0])),
    };
    handle.is_valid().then_some((handle, tint))
}

fn format_team_score(score: i32) -> Cow<'static, str> {
    if score == SCORE_NOT_PRESENT {
        Cow::Borrowed("-")
    } else {
        Cow::Owned(format!("{score}"))
    }
}

fn draw_aligned_widget_text(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    charset: QHandle,
    rect: Rect,
    text: &str,
    style: &DrawStringStyle,
    align: TextAlign,
) -> usize {
    if text.is_empty() {
        return 0;
    }
    let text_w = usize_to_f32(draw_strlen(text)) * i32_to_f32(style.char_width);
    let char_h = i32_to_f32(style.char_height);
    let x = match align {
        TextAlign::Left => rect.x,
        TextAlign::Center => rect.x + (rect.w - text_w) * 0.5,
        TextAlign::Right => rect.x + rect.w - text_w,
    };
    let y = rect.y + (rect.h - char_h).max(0.0) * 0.5;
    draw_string_ext(renderer, scale, charset, x, y, text, style)
}

fn draw_flag_status_widget(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    rect: Rect,
    ctx: &OwnerDrawContext,
) -> usize {
    if ctx.gametype != GameType::Ctf {
        return 0;
    }

    let half_w = rect.w * 0.5;
    let red_shader = media.flag_icons.red[ctx.red_flag_status.shader_index()];
    let blue_shader = media.flag_icons.blue[ctx.blue_flag_status.shader_index()];
    let mut draw_calls = 0_usize;

    if red_shader.is_valid() {
        draw_pic(
            renderer,
            scale,
            Rect::new(rect.x, rect.y, half_w, rect.h),
            red_shader,
        );
        draw_calls += 1;
    }
    if blue_shader.is_valid() {
        draw_pic(
            renderer,
            scale,
            Rect::new(rect.x + half_w, rect.y, half_w, rect.h),
            blue_shader,
        );
        draw_calls += 1;
    }

    draw_calls
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "virtual 640x480 HUD layout converts small i32 dimensions to f32 matching Q3 C"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small HUD string lengths and row counts convert usize to f32 for virtual coordinates"
)]
const fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "positive finite chat area dimensions convert floored ratio to usize line/char cap"
)]
fn f32_to_usize_floor(value: f32) -> usize {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    value.floor().min(usize_to_f32(usize::MAX)) as usize
}
