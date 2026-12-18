//! Client spawn selection, userinfo parsing, and spawn/respawn setup ported
//! from `code/game/g_client.c`.

use ioq3_qcommon::entity_state::ENTITYNUM_NONE;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    bounds_intersect, q_random, vectoangles, vector_add, vector_length, vector_subtract,
};
use ioq3_qcommon::q_shared::{
    Q_COLOR_ESCAPE, info_validate, info_value_for_key, q_is_color_string,
};

use crate::bg_public::{
    CS_PLAYERS, EF_TEAMVOTED, EF_TELEPORT_BIT, EF_VOTED, PERS_SPAWN_COUNT, PERS_TEAM, PM_NORMAL,
    PM_SPECTATOR, PMF_RESPAWNED, PMF_TIME_KNOCKBACK, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS,
    WEAPON_READY, WP_GAUNTLET, WP_GRAPPLING_HOOK, WP_MACHINEGUN, WP_NONE,
};
pub use crate::bg_public::{
    GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT, TEAM_BLUE, TEAM_FREE, TEAM_RED,
    TEAM_SPECTATOR,
};
use crate::g_utils::{GEntity, find_by_targetname};

/// Standing player bounding box minimum (`playerMins` in `g_client.c`).
pub const PLAYER_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
/// Standing player bounding box maximum (`playerMaxs` in `g_client.c`).
pub const PLAYER_MAXS: [f32; 3] = [15.0, 15.0, 32.0];

/// Spawnflag bit marking an initial spawn point (`info_player_deathmatch` bit 0).
pub const SPAWNFLAG_INITIAL: i32 = 1;
/// Vertical clearance applied to deathmatch spawn origins (`origin[2] += 9`).
pub const SPAWN_Z_OFFSET: f32 = 9.0;
/// Maximum candidate spawn points ranked by `SelectRandomFurthestSpawnPoint`.
pub const MAX_SPAWN_POINTS: usize = 128;

/// `FL_NO_BOTS` entity flag from `g_local.h`.
pub const FL_NO_BOTS: i32 = 0x0000_2000;
/// `FL_NO_HUMANS` entity flag from `g_local.h`.
pub const FL_NO_HUMANS: i32 = 0x0000_4000;

/// Maximum `netname` buffer size including NUL terminator (`MAX_NETNAME`).
pub const MAX_NETNAME: usize = 36;
/// Fallback player name when cleaned input is empty or contains no visible chars.
pub const DEFAULT_PLAYER_NAME: &str = "UnnamedPlayer";
/// Default player body/head model when absent from userinfo.
pub const DEFAULT_MODEL: &str = "sarge";
/// Default primary rail/effect color (`color1`).
pub const DEFAULT_COLOR1: &str = "4";
/// Default secondary rail/effect color (`color2`).
pub const DEFAULT_COLOR2: &str = "5";
/// Default player handicap / max health (`1..=100`).
pub const DEFAULT_HANDICAP: i32 = 100;

/// Default player gravity (`g_gravity`).
pub const DEFAULT_GRAVITY_INT: i32 = 800;
/// Default player movement speed (`g_speed`).
pub const DEFAULT_PLAYER_SPEED: i32 = 320;
/// Default standing player eye height (`DEFAULT_VIEWHEIGHT`).
pub const DEFAULT_VIEWHEIGHT_INT: i32 = 26;
/// Temporary health bonus above max health granted on spawn (`+25`).
pub const SPAWN_HEALTH_BONUS: i32 = 25;
/// Starting machinegun ammo in FFA / Tournament / CTF gametypes.
pub const MACHINEGUN_AMMO_FFA: i32 = 100;
/// Starting machinegun ammo in Team Deathmatch (`GT_TEAM`).
pub const MACHINEGUN_AMMO_TEAM: i32 = 50;
/// Default standing torso animation (`TORSO_STAND`).
pub const TORSO_STAND: i32 = 11;
/// Default idle legs animation (`LEGS_IDLE`).
pub const LEGS_IDLE: i32 = 22;

const RESPAWN_PM_TIME_MS: i32 = 100;
const PRESERVED_SPAWN_EFLAGS: i32 = EF_TELEPORT_BIT | EF_VOTED | EF_TEAMVOTED;

/// Map spawn point extracted from level entities.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpawnPoint {
    /// World-space spawn origin.
    pub origin: [f32; 3],
    /// Initial pitch/yaw/roll angles in degrees.
    pub angles: [f32; 3],
    /// Editor `spawnflags` bitmask (bit 0 = `initial`).
    pub spawnflags: i32,
    /// Entity classname (e.g. `info_player_deathmatch`, `info_player_intermission`).
    pub classname: String,
}

impl SpawnPoint {
    /// Returns `true` if this spawn point has the `initial` flag (`spawnflags & 1`).
    #[must_use]
    pub const fn is_initial(&self) -> bool {
        (self.spawnflags & SPAWNFLAG_INITIAL) != 0
    }

    /// Returns `true` if this is a deathmatch/start spawn point.
    #[must_use]
    pub fn is_deathmatch(&self) -> bool {
        self.classname
            .eq_ignore_ascii_case("info_player_deathmatch")
            || self.classname.eq_ignore_ascii_case("info_player_start")
    }

    /// Returns `true` if this is an intermission/spectator viewpoint entity.
    #[must_use]
    pub fn is_intermission(&self) -> bool {
        self.classname
            .eq_ignore_ascii_case("info_player_intermission")
    }

    fn shifted_up(&self) -> Self {
        Self {
            origin: [
                self.origin[0],
                self.origin[1],
                self.origin[2] + SPAWN_Z_OFFSET,
            ],
            angles: self.angles,
            spawnflags: self.spawnflags,
            classname: self.classname.clone(),
        }
    }
}

fn is_spawn_classname(classname: &str) -> bool {
    classname.eq_ignore_ascii_case("info_player_deathmatch")
        || classname.eq_ignore_ascii_case("info_player_start")
        || classname.eq_ignore_ascii_case("info_player_intermission")
        || classname.eq_ignore_ascii_case("team_CTF_redplayer")
        || classname.eq_ignore_ascii_case("team_CTF_blueplayer")
        || classname.eq_ignore_ascii_case("team_CTF_redspawn")
        || classname.eq_ignore_ascii_case("team_CTF_bluespawn")
}

/// Collects all active player and intermission spawn points from `entities`.
///
/// For `info_player_intermission` entities with a `target`, resolves the target
/// entity and computes view angles pointing toward it (matching C
/// `FindIntermissionPoint`).
#[must_use]
pub fn collect_spawn_points(entities: &[GEntity]) -> Vec<SpawnPoint> {
    let mut points = Vec::new();
    for ent in entities {
        if !ent.inuse || !is_spawn_classname(&ent.classname) {
            continue;
        }
        let mut angles = ent.angles;
        if ent
            .classname
            .eq_ignore_ascii_case("info_player_intermission")
            && !ent.target.is_empty()
            && let Some(target_idx) = find_by_targetname(entities, &ent.target, 0)
            && let Some(target_ent) = entities.get(target_idx)
        {
            let dir = vector_subtract(&target_ent.origin, &ent.origin);
            angles = vectoangles(&dir);
        }
        points.push(SpawnPoint {
            origin: ent.origin,
            angles,
            spawnflags: ent.spawnflags,
            classname: ent.classname.clone(),
        });
    }
    points
}

/// `SpotWouldTelefrag`: returns `true` if a player bounding box placed at
/// `spot_origin` intersects any occupied player's bounding box (`PLAYER_MINS` /
/// `PLAYER_MAXS`).
#[must_use]
pub fn spot_would_telefrag(spot_origin: [f32; 3], occupied_player_origins: &[[f32; 3]]) -> bool {
    let spot_mins = vector_add(&spot_origin, &PLAYER_MINS);
    let spot_maxs = vector_add(&spot_origin, &PLAYER_MAXS);

    for player_origin in occupied_player_origins {
        let player_mins = vector_add(player_origin, &PLAYER_MINS);
        let player_maxs = vector_add(player_origin, &PLAYER_MAXS);
        if bounds_intersect(&spot_mins, &spot_maxs, &player_mins, &player_maxs) {
            return true;
        }
    }
    false
}

/// `SelectNearestDeathmatchSpawnPoint`: returns the deathmatch spawn point
/// closest to `from`, or `None` if `spots` contains no deathmatch spawn points.
#[must_use]
pub fn select_nearest_deathmatch_spawn_point(
    spots: &[SpawnPoint],
    from: [f32; 3],
) -> Option<&SpawnPoint> {
    let mut nearest: Option<(&SpawnPoint, f32)> = None;
    for spot in spots {
        if !spot.is_deathmatch() {
            continue;
        }
        let delta = vector_subtract(&spot.origin, &from);
        let dist = vector_length(&delta);
        if nearest.is_none_or(|(_, best_dist)| dist < best_dist) {
            nearest = Some((spot, dist));
        }
    }
    nearest.map(|(spot, _)| spot)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "matches C rnd = random() * (numSpots / 2) truncating non-negative float to index"
)]
fn non_negative_f32_to_usize(value: f32) -> usize {
    if value <= 0.0 { 0 } else { value as usize }
}

fn min_distance_to_reference_points(origin: [f32; 3], reference_points: &[[f32; 3]]) -> f32 {
    if reference_points.is_empty() {
        return vector_length(&origin);
    }
    let mut closest = f32::INFINITY;
    for point in reference_points {
        let delta = vector_subtract(&origin, point);
        let dist = vector_length(&delta);
        if dist < closest {
            closest = dist;
        }
    }
    closest
}

fn select_ranked_furthest_spot(
    spots: &[SpawnPoint],
    reference_points: &[[f32; 3]],
    occupied_player_origins: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    let mut ranked: Vec<(f32, &SpawnPoint)> = Vec::new();
    let mut first_dm_spot: Option<&SpawnPoint> = None;

    for spot in spots {
        if !spot.is_deathmatch() {
            continue;
        }
        if first_dm_spot.is_none() {
            first_dm_spot = Some(spot);
        }
        if spot_would_telefrag(spot.origin, occupied_player_origins) {
            continue;
        }
        let dist = min_distance_to_reference_points(spot.origin, reference_points);
        ranked.push((dist, spot));
    }

    if ranked.is_empty() {
        return first_dm_spot.map(SpawnPoint::shifted_up);
    }

    // Stable descending sort preserves original spot order on ties, matching
    // C's strict `dist > list_dist[i]` insertion sort.
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.truncate(MAX_SPAWN_POINTS);

    let top_half = ranked.len() / 2;
    let chosen_idx = if top_half == 0 {
        0
    } else {
        let top_half_u16 = u16::try_from(top_half).unwrap_or(1);
        let scaled = q_random(prng_seed) * f32::from(top_half_u16);
        non_negative_f32_to_usize(scaled).min(top_half - 1)
    };

    ranked.get(chosen_idx).map(|(_, spot)| spot.shifted_up())
}

/// `SelectRandomFurthestSpawnPoint`: ranks all non-telefragging deathmatch
/// spawn points by distance to the closest occupied player (or `[0, 0, 0]` if
/// none are occupied), picks randomly among the top 50% using `prng_seed`, and
/// applies the `+9` Z clearance shift.
///
/// Falls back to the first deathmatch spawn point if every spot would telefrag,
/// or returns `None` if no deathmatch spawn points exist.
pub fn select_random_furthest_spawn_point(
    spots: &[SpawnPoint],
    occupied_player_origins: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    select_ranked_furthest_spot(
        spots,
        occupied_player_origins,
        occupied_player_origins,
        prng_seed,
    )
}

/// `SelectSpawnPoint`: selects a non-telefragging deathmatch spawn point
/// maximally far from `avoid_point` and any `occupied_player_origins`, applies
/// the `+9` Z clearance shift, and falls back cleanly if all spots are blocked
/// or missing.
pub fn select_spawn_point(
    spots: &[SpawnPoint],
    avoid_point: [f32; 3],
    occupied_player_origins: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    let mut reference_points = Vec::with_capacity(occupied_player_origins.len() + 1);
    reference_points.push(avoid_point);
    reference_points.extend_from_slice(occupied_player_origins);
    select_ranked_furthest_spot(spots, &reference_points, occupied_player_origins, prng_seed)
}

/// `SelectInitialSpawnPoint`: selects the first deathmatch spawn point with
/// `spawnflags & 1` (`initial`) if it would not telefrag an occupied player,
/// applying the `+9` Z shift; otherwise falls back to
/// [`select_random_furthest_spawn_point`].
pub fn select_initial_spawn_point(
    spots: &[SpawnPoint],
    occupied_player_origins: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    if let Some(spot) = spots.iter().find(|s| s.is_deathmatch() && s.is_initial())
        && !spot_would_telefrag(spot.origin, occupied_player_origins)
    {
        return Some(spot.shifted_up());
    }
    select_random_furthest_spawn_point(spots, occupied_player_origins, prng_seed)
}

/// `SelectSpectatorSpawnPoint`: selects the map's `info_player_intermission`
/// viewpoint (without a `+9` Z shift), or falls back to [`select_spawn_point`]
/// when the map has no intermission entity.
pub fn select_spectator_spawn_point(
    spots: &[SpawnPoint],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    if let Some(intermission) = spots.iter().find(|s| s.is_intermission()) {
        return Some(intermission.clone());
    }
    select_spawn_point(spots, [0.0, 0.0, 0.0], &[], prng_seed)
}

/// Parsed client userinfo fields from `ClientUserinfoChanged`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientUserInfo {
    /// Cleaned display name (`netname`, max 35 chars, defaults to `"UnnamedPlayer"`).
    pub name: String,
    /// Player body model/skin path (defaults to `"sarge"`).
    pub model: String,
    /// Player head model/skin path (defaults to `model`).
    pub head_model: String,
    /// Validated handicap / max health in `1..=100` (defaults to `100`).
    pub handicap: i32,
    /// Primary rail/effect color string (defaults to `"4"`).
    pub color1: String,
    /// Secondary rail/effect color string (defaults to `"5"`).
    pub color2: String,
    /// Team overlay task (`0` = none, `1` = offense, `2` = defense).
    pub team_task: i32,
    /// Whether this client is marked as team leader.
    pub team_leader: bool,
    /// Whether this client is a bot.
    pub is_bot: bool,
}

impl Default for ClientUserInfo {
    fn default() -> Self {
        Self {
            name: DEFAULT_PLAYER_NAME.to_owned(),
            model: DEFAULT_MODEL.to_owned(),
            head_model: DEFAULT_MODEL.to_owned(),
            handicap: DEFAULT_HANDICAP,
            color1: DEFAULT_COLOR1.to_owned(),
            color2: DEFAULT_COLOR2.to_owned(),
            team_task: 0,
            team_leader: false,
            is_bot: false,
        }
    }
}

/// `Info_Validate` check for a client userinfo string.
#[must_use]
pub fn is_valid_userinfo(userinfo: &str) -> bool {
    info_validate(userinfo.as_bytes())
}

const fn color_index(byte: u8) -> u8 {
    byte.wrapping_sub(b'0') & 0x07
}

/// `ClientCleanName`: strips leading spaces, limits consecutive spaces to 3,
/// strips black color codes (`ColorIndex(c) == 0`), truncates to
/// `MAX_NETNAME - 1` bytes, and substitutes `"UnnamedPlayer"` when no visible
/// characters remain.
#[must_use]
pub fn clean_client_name(input: &str) -> String {
    let bytes = input.as_bytes();
    let max_len = MAX_NETNAME - 1;
    let mut out = Vec::with_capacity(max_len);
    let mut colorless_len: i32 = 0;
    let mut spaces: i32 = 0;

    let mut idx = 0;
    while idx < bytes.len() && bytes[idx] == b' ' {
        idx += 1;
    }

    for &b in &bytes[idx..] {
        if out.len() >= max_len || b == 0 {
            break;
        }
        if b == b' ' {
            if spaces > 2 {
                continue;
            }
            spaces += 1;
            out.push(b);
        } else if out.last().copied() == Some(Q_COLOR_ESCAPE) {
            let pair = [Q_COLOR_ESCAPE, b];
            if q_is_color_string(Some(&pair)) {
                colorless_len -= 1;
                if color_index(b) == 0 {
                    // Disallow color black in names to prevent hiding against dark walls.
                    out.pop();
                    continue;
                }
                out.push(b);
            } else {
                spaces = 0;
                colorless_len += 1;
                out.push(b);
            }
        } else {
            spaces = 0;
            colorless_len += 1;
            out.push(b);
        }
    }

    if out.is_empty() || colorless_len == 0 {
        return DEFAULT_PLAYER_NAME.to_owned();
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn c_atoi(s: &str) -> i32 {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let mut acc: i32 = 0;
    for byte in rest.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        let digit = i32::from(byte - b'0');
        acc = acc.saturating_mul(10);
        if neg {
            acc = acc.saturating_sub(digit);
        } else {
            acc = acc.saturating_add(digit);
        }
    }
    acc
}

fn info_str(userinfo: &[u8], key: &str) -> String {
    let raw = info_value_for_key(userinfo, key.as_bytes()).unwrap_or_default();
    String::from_utf8_lossy(&raw).into_owned()
}

const fn normalize_handicap(raw: i32) -> i32 {
    if raw < 1 || raw > DEFAULT_HANDICAP {
        DEFAULT_HANDICAP
    } else {
        raw
    }
}

/// `ClientUserinfoChanged`: parses a Q3 backslash-delimited userinfo string
/// into [`ClientUserInfo`], applying C validation, name cleaning, team-model
/// lookup, handicap validation (`1..=100`, defaulting to `100`), and default
/// fallbacks.
#[must_use]
pub fn parse_client_userinfo(userinfo: &str, gametype: i32) -> ClientUserInfo {
    let sanitized = if info_validate(userinfo.as_bytes()) {
        userinfo
    } else {
        "\\name\\badinfo"
    };
    let bytes = sanitized.as_bytes();

    let name = clean_client_name(&info_str(bytes, "name"));
    let handicap = normalize_handicap(c_atoi(&info_str(bytes, "handicap")));

    let raw_model = if gametype >= GT_TEAM {
        let team_model = info_str(bytes, "team_model");
        if team_model.is_empty() {
            info_str(bytes, "model")
        } else {
            team_model
        }
    } else {
        info_str(bytes, "model")
    };
    let model = if raw_model.is_empty() {
        DEFAULT_MODEL.to_owned()
    } else {
        raw_model
    };

    let raw_head_model = if gametype >= GT_TEAM {
        let team_head = info_str(bytes, "team_headmodel");
        if team_head.is_empty() {
            info_str(bytes, "headmodel")
        } else {
            team_head
        }
    } else {
        info_str(bytes, "headmodel")
    };
    let head_model = if raw_head_model.is_empty() {
        model.clone()
    } else {
        raw_head_model
    };

    let raw_c1 = info_str(bytes, "color1");
    let color1 = if raw_c1.is_empty() {
        DEFAULT_COLOR1.to_owned()
    } else {
        raw_c1
    };

    let raw_c2 = info_str(bytes, "color2");
    let color2 = if raw_c2.is_empty() {
        DEFAULT_COLOR2.to_owned()
    } else {
        raw_c2
    };

    let team_task = c_atoi(&info_str(bytes, "teamtask"));
    let team_leader_raw = {
        let tl = info_str(bytes, "tl");
        if tl.is_empty() {
            info_str(bytes, "teamleader")
        } else {
            tl
        }
    };
    let team_leader = c_atoi(&team_leader_raw) != 0;

    let is_bot = !info_str(bytes, "skill").is_empty()
        || !info_str(bytes, "characterfile").is_empty()
        || c_atoi(&info_str(bytes, "isbot")) != 0
        || c_atoi(&info_str(bytes, "bot")) != 0;

    ClientUserInfo {
        name,
        model,
        head_model,
        handicap,
        color1,
        color2,
        team_task,
        team_leader,
        is_bot,
    }
}

/// Returns the configstring slot index `CS_PLAYERS + client_num`.
#[must_use]
pub const fn player_configstring_index(client_num: i32) -> i32 {
    CS_PLAYERS + client_num
}

/// Builds the `CS_PLAYERS + client_num` configstring (`n\<name>\t\<team>\...`)
/// matching `ClientUserinfoChanged` in `code/game/g_client.c`.
#[must_use]
pub fn build_player_configstring(
    userinfo: &ClientUserInfo,
    team: i32,
    wins: i32,
    losses: i32,
) -> String {
    let tl = i32::from(userinfo.team_leader);
    let hc = normalize_handicap(userinfo.handicap);
    if userinfo.is_bot {
        format!(
            "n\\{}\\t\\{}\\model\\{}\\hmodel\\{}\\c1\\{}\\c2\\{}\\hc\\{}\\w\\{}\\l\\{}\\skill\\1\\tt\\{}\\tl\\{}",
            userinfo.name,
            team,
            userinfo.model,
            userinfo.head_model,
            userinfo.color1,
            userinfo.color2,
            hc,
            wins,
            losses,
            userinfo.team_task,
            tl,
        )
    } else {
        format!(
            "n\\{}\\t\\{}\\model\\{}\\hmodel\\{}\\g_redteam\\\\g_blueteam\\\\c1\\{}\\c2\\{}\\hc\\{}\\w\\{}\\l\\{}\\tt\\{}\\tl\\{}",
            userinfo.name,
            team,
            userinfo.model,
            userinfo.head_model,
            userinfo.color1,
            userinfo.color2,
            hc,
            wins,
            losses,
            userinfo.team_task,
            tl,
        )
    }
}

/// C `ANGLE2SHORT` macro: encodes a degree angle into the 16-bit Q3 wire
/// representation masked to `0..=65535`.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C macro ANGLE2SHORT((int)((x)*65536/360) & 65535)"
)]
pub fn angle_to_short(angle: f32) -> i32 {
    ((angle * 65536.0_f32 / 360.0_f32) as i32) & 65535
}

/// `SetClientViewAngle`: updates `ps.delta_angles` relative to `cmd_angles`
/// and sets `ps.viewangles` to `angle`.
pub fn set_client_view_angle(ps: &mut PlayerState, cmd_angles: [i32; 3], angle: [f32; 3]) {
    for i in 0..3 {
        let cmd_angle = angle_to_short(angle[i]);
        ps.delta_angles[i] = cmd_angle.wrapping_sub(cmd_angles[i]);
    }
    ps.viewangles = angle;
}

/// `ClientSpawn`: initializes a fresh [`PlayerState`] at `spot` for a newly
/// spawned client.
///
/// Sets initial health to `handicap + 25` (`125` by default), grants
/// `WP_GAUNTLET | WP_MACHINEGUN`, sets starting machinegun ammo to `100` (`50`
/// in `GT_TEAM`), sets `gravity = 800`, `speed = 320`, `viewheight = 26`,
/// initializes `delta_angles` and `viewangles` from `spot.angles`, and toggles
/// `EF_TELEPORT_BIT`.
#[must_use]
pub fn client_spawn(
    client_num: i32,
    userinfo: &ClientUserInfo,
    team: i32,
    gametype: i32,
    spot: &SpawnPoint,
    server_time: i32,
) -> PlayerState {
    let mut ps = PlayerState {
        command_time: server_time,
        pm_type: if team == TEAM_SPECTATOR {
            PM_SPECTATOR
        } else {
            PM_NORMAL
        },
        pm_flags: PMF_RESPAWNED | PMF_TIME_KNOCKBACK,
        pm_time: RESPAWN_PM_TIME_MS,
        origin: spot.origin,
        velocity: [0.0; 3],
        gravity: DEFAULT_GRAVITY_INT,
        speed: DEFAULT_PLAYER_SPEED,
        ground_entity_num: ENTITYNUM_NONE,
        torso_anim: TORSO_STAND,
        legs_anim: LEGS_IDLE,
        e_flags: EF_TELEPORT_BIT,
        client_num,
        viewheight: DEFAULT_VIEWHEIGHT_INT,
        weapon: if team == TEAM_SPECTATOR {
            i32::try_from(WP_NONE).unwrap_or(0)
        } else {
            i32::try_from(WP_MACHINEGUN).unwrap_or(2)
        },
        weaponstate: WEAPON_READY,
        ..PlayerState::default()
    };

    let max_health = normalize_handicap(userinfo.handicap);
    ps.stats[STAT_MAX_HEALTH] = max_health;
    ps.stats[STAT_HEALTH] = max_health + SPAWN_HEALTH_BONUS;
    ps.stats[STAT_WEAPONS] = (1_i32 << WP_MACHINEGUN) | (1_i32 << WP_GAUNTLET);

    ps.ammo[WP_MACHINEGUN] = if gametype == GT_TEAM {
        MACHINEGUN_AMMO_TEAM
    } else {
        MACHINEGUN_AMMO_FFA
    };
    ps.ammo[WP_GAUNTLET] = -1;
    ps.ammo[WP_GRAPPLING_HOOK] = -1;

    ps.persistant[PERS_SPAWN_COUNT] = 1;
    ps.persistant[PERS_TEAM] = team;

    set_client_view_angle(&mut ps, [0; 3], spot.angles);
    ps
}

/// `ClientRespawn`: respawns a client from `previous`, preserving persistent
/// scoreboard stats, `ping`, `event_sequence`, and `EF_VOTED | EF_TEAMVOTED`,
/// incrementing `PERS_SPAWN_COUNT`, and toggling `EF_TELEPORT_BIT`.
#[must_use]
pub fn client_respawn(
    previous: &PlayerState,
    client_num: i32,
    userinfo: &ClientUserInfo,
    team: i32,
    gametype: i32,
    spot: &SpawnPoint,
    server_time: i32,
) -> PlayerState {
    let mut ps = client_spawn(client_num, userinfo, team, gametype, spot, server_time);
    ps.persistant = previous.persistant;
    ps.persistant[PERS_SPAWN_COUNT] = previous.persistant[PERS_SPAWN_COUNT].wrapping_add(1);
    ps.persistant[PERS_TEAM] = team;
    ps.e_flags = (previous.e_flags & PRESERVED_SPAWN_EFLAGS) ^ EF_TELEPORT_BIT;
    ps.ping = previous.ping;
    ps.event_sequence = previous.event_sequence;
    ps
}

/// `PickTeam`: chooses the team with fewer players, breaking ties in favor of
/// the team with the lower score (and `TEAM_BLUE` if both counts and scores are
/// equal, matching `code/game/g_client.c`).
#[must_use]
pub const fn pick_team(
    red_count: usize,
    blue_count: usize,
    red_score: i32,
    blue_score: i32,
) -> i32 {
    if blue_count > red_count {
        return TEAM_RED;
    }
    if red_count > blue_count {
        return TEAM_BLUE;
    }
    if blue_score > red_score {
        return TEAM_RED;
    }
    TEAM_BLUE
}
