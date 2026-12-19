//! Entity lump parser and spawner ported from `code/game/g_spawn.c`.

use crate::bg_misc::bg_itemlist;
use crate::bg_public::{
    ET_ITEM, ET_PUSH_TRIGGER, ET_TELEPORT_TRIGGER, GT_1FCTF, GT_CTF, GT_FFA, GT_MAX_GAME_TYPE,
    GT_SINGLE_PLAYER, GT_TEAM, IT_POWERUP,
};
use crate::g_mover::{init_func_bobbing, init_func_door, init_func_plat, init_func_rotating};
use crate::g_trigger::{TRIGGER_HURT_DEFAULT_DAMAGE, init_target_push, init_trigger_multiple};
use crate::g_utils::{GEntity, set_origin};

const FL_NO_BOTS: i32 = 0x0000_2000;
const FL_NO_HUMANS: i32 = 0x0000_4000;

/// Authentic Quake III Arena gametype names indexed by `GT_*`
/// (`gametypeNames[]` in `G_SpawnGEntityFromSpawnVars`, `code/game/g_spawn.c`).
const GAMETYPE_NAMES: [&str; 8] = [
    "ffa",
    "tournament",
    "single",
    "team",
    "ctf",
    "oneflag",
    "obelisk",
    "harvester",
];

/// Key-value map of spawn variables for a single map entity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnVars {
    pairs: Vec<(String, String)>,
}

impl SpawnVars {
    /// Creates an empty `SpawnVars` map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a key-value pair.
    pub fn insert(&mut self, key: String, value: String) {
        self.pairs.push((key, value));
    }

    /// Looks up a key case-insensitively (`Q_stricmp`).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Returns all key-value pairs in insertion order.
    #[must_use]
    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }

    /// Number of key-value pairs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// Returns `true` if there are no key-value pairs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

fn next_entity_token(bytes: &[u8], cursor: &mut usize) -> Option<String> {
    let len = bytes.len();

    // Skip whitespace and comments (// or /* ... */), matching COM_ParseExt.
    loop {
        while *cursor < len && bytes[*cursor] <= b' ' {
            *cursor += 1;
        }
        if *cursor >= len {
            return None;
        }
        if *cursor + 1 < len && bytes[*cursor] == b'/' && bytes[*cursor + 1] == b'/' {
            *cursor += 2;
            while *cursor < len && bytes[*cursor] != b'\n' {
                *cursor += 1;
            }
            continue;
        }
        if *cursor + 1 < len && bytes[*cursor] == b'/' && bytes[*cursor + 1] == b'*' {
            *cursor += 2;
            while *cursor + 1 < len && !(bytes[*cursor] == b'*' && bytes[*cursor + 1] == b'/') {
                *cursor += 1;
            }
            if *cursor + 1 < len {
                *cursor += 2;
            } else {
                *cursor = len;
            }
            continue;
        }
        break;
    }

    // Quoted string token.
    if bytes[*cursor] == b'"' {
        *cursor += 1;
        let start = *cursor;
        while *cursor < len && bytes[*cursor] != b'"' {
            *cursor += 1;
        }
        let end = *cursor;
        if *cursor < len && bytes[*cursor] == b'"' {
            *cursor += 1;
        }
        return Some(String::from_utf8_lossy(&bytes[start..end]).into_owned());
    }

    // Unquoted token.
    let start = *cursor;
    while *cursor < len && bytes[*cursor] > b' ' {
        *cursor += 1;
    }
    Some(String::from_utf8_lossy(&bytes[start..*cursor]).into_owned())
}

/// Parses a Quake 3 BSP entity lump string into a list of [`SpawnVars`].
#[must_use]
pub fn parse_entity_lump(entity_string: &str) -> Vec<SpawnVars> {
    let bytes = entity_string.as_bytes();
    let mut cursor = 0;
    let mut result = Vec::new();

    while let Some(tok) = next_entity_token(bytes, &mut cursor) {
        if tok != "{" {
            break;
        }
        let mut vars = SpawnVars::new();
        while let Some(key) = next_entity_token(bytes, &mut cursor) {
            if key == "}" {
                break;
            }
            let Some(val) = next_entity_token(bytes, &mut cursor) else {
                return result;
            };
            if val == "}" {
                return result;
            }
            vars.insert(key, val);
        }
        result.push(vars);
    }

    result
}

/// `G_SpawnString`: looks up `key` in `vars`, returning `(value, true)` if
/// present or `(default, false)` if absent.
#[must_use]
pub fn spawn_string<'a>(vars: &'a SpawnVars, key: &str, default: &'a str) -> (&'a str, bool) {
    match vars.get(key) {
        Some(value) => (value, true),
        None => (default, false),
    }
}

fn parse_c_float(s: &str) -> f32 {
    s.trim().parse::<f32>().unwrap_or(0.0)
}

fn parse_c_int(s: &str) -> i32 {
    s.trim().parse::<i32>().unwrap_or(0)
}

fn parse_c_vector(s: &str) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (slot, part) in out.iter_mut().zip(s.split_ascii_whitespace()) {
        *slot = part.parse::<f32>().unwrap_or(0.0);
    }
    out
}

/// `G_SpawnFloat`: parses a float spawn variable, or `default` if absent.
#[must_use]
pub fn spawn_float(vars: &SpawnVars, key: &str, default: &str) -> (f32, bool) {
    let (s, present) = spawn_string(vars, key, default);
    (parse_c_float(s), present)
}

/// `G_SpawnInt`: parses an integer spawn variable, or `default` if absent.
#[must_use]
pub fn spawn_int(vars: &SpawnVars, key: &str, default: &str) -> (i32, bool) {
    let (s, present) = spawn_string(vars, key, default);
    (parse_c_int(s), present)
}

/// `G_SpawnVector`: parses a 3D vector spawn variable, or `default` if absent.
#[must_use]
pub fn spawn_vector(vars: &SpawnVars, key: &str, default: &str) -> ([f32; 3], bool) {
    let (s, present) = spawn_string(vars, key, default);
    (parse_c_vector(s), present)
}

/// `G_NewString`: translates `\n` escape sequences to newline characters.
fn decode_spawn_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'n') {
            chars.next();
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn apply_spawn_fields(vars: &SpawnVars, ent: &mut GEntity) {
    for (key, value) in vars.pairs() {
        if key.eq_ignore_ascii_case("classname") {
            ent.classname = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("origin") {
            ent.origin = parse_c_vector(value);
        } else if key.eq_ignore_ascii_case("model") {
            ent.model = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("model2") {
            ent.model2 = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("spawnflags") {
            ent.spawnflags = parse_c_int(value);
        } else if key.eq_ignore_ascii_case("speed") {
            ent.speed = parse_c_float(value);
        } else if key.eq_ignore_ascii_case("target") {
            ent.target = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("targetname") {
            ent.targetname = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("message") {
            ent.message = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("team") {
            ent.team = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("wait") {
            ent.wait = parse_c_float(value);
        } else if key.eq_ignore_ascii_case("random") {
            ent.random = parse_c_float(value);
        } else if key.eq_ignore_ascii_case("count") {
            ent.count = parse_c_int(value);
        } else if key.eq_ignore_ascii_case("health") {
            ent.health = parse_c_int(value);
        } else if key.eq_ignore_ascii_case("dmg") {
            ent.damage = parse_c_int(value);
        } else if key.eq_ignore_ascii_case("angles") {
            ent.angles = parse_c_vector(value);
        } else if key.eq_ignore_ascii_case("angle") {
            ent.angles = [0.0, parse_c_float(value), 0.0];
        } else if key.eq_ignore_ascii_case("targetShaderName") {
            ent.target_shader_name = decode_spawn_string(value);
        } else if key.eq_ignore_ascii_case("targetShaderNewName") {
            ent.target_shader_new_name = decode_spawn_string(value);
        }
    }

    ent.s.origin = ent.origin;
    ent.s.pos.tr_base = ent.origin;
    ent.current_origin = ent.origin;
    ent.s.angles = ent.angles;
    ent.s.apos.tr_base = ent.angles;
    ent.current_angles = ent.angles;
}

fn spawn_player_spot(ent: &mut GEntity, vars: &SpawnVars) {
    let (nobots, _) = spawn_int(vars, "nobots", "0");
    if nobots != 0 {
        ent.flags |= FL_NO_BOTS;
    }
    let (nohumans, _) = spawn_int(vars, "nohumans", "0");
    if nohumans != 0 {
        ent.flags |= FL_NO_HUMANS;
    }
}

fn call_spawn(ent: &mut GEntity, vars: &SpawnVars) -> bool {
    if ent.classname.is_empty() {
        return false;
    }

    for (idx, item) in bg_itemlist().iter().enumerate().skip(1) {
        if item.classname == ent.classname {
            let (random, _) = spawn_float(vars, "random", "0");
            let (wait, _) = spawn_float(vars, "wait", "0");
            ent.random = random;
            ent.wait = wait;
            ent.item_index = Some(idx);
            ent.physics_bounce = 0.50;
            ent.s.e_type = ET_ITEM;
            ent.s.modelindex = i32::try_from(idx).unwrap_or(0);
            if item.gi_type == IT_POWERUP {
                let (noglobalsound, _) = spawn_float(vars, "noglobalsound", "0");
                ent.speed = noglobalsound;
            }
            return true;
        }
    }

    match ent.classname.as_str() {
        "worldspawn" | "info_player_intermission" | "trigger_always" => true,
        "info_player_start" => {
            "info_player_deathmatch".clone_into(&mut ent.classname);
            spawn_player_spot(ent, vars);
            true
        }
        "info_player_deathmatch" => {
            spawn_player_spot(ent, vars);
            true
        }
        "trigger_push" => {
            ent.s.e_type = ET_PUSH_TRIGGER;
            true
        }
        "trigger_teleport" => {
            ent.s.e_type = ET_TELEPORT_TRIGGER;
            true
        }
        "trigger_hurt" => {
            if ent.damage == 0 {
                ent.damage = TRIGGER_HURT_DEFAULT_DAMAGE;
            }
            true
        }
        "trigger_multiple" => {
            init_trigger_multiple(ent, vars, None);
            true
        }
        "target_push" => {
            set_origin(ent, ent.origin);
            init_target_push(ent, 0);
            true
        }
        "target_position"
        | "info_notnull"
        | "info_camp"
        | "target_location"
        | "misc_teleporter_dest"
        | "target_teleporter" => {
            set_origin(ent, ent.origin);
            true
        }
        "func_plat" => {
            init_func_plat(ent, vars);
            true
        }
        "func_door" => {
            init_func_door(ent, vars);
            true
        }
        "func_bobbing" => {
            init_func_bobbing(ent, vars);
            true
        }
        "func_rotating" => {
            init_func_rotating(ent);
            true
        }
        _ => false,
    }
}

/// Returns `true` if the entity described by `vars` should spawn in `gametype`,
/// matching `G_SpawnGEntityFromSpawnVars` (`code/game/g_spawn.c`) and CTF flag
/// item filtering (`team_CTF_redflag` / `team_CTF_blueflag` only in `GT_CTF`).
///
/// Filtering rules:
/// 1. `worldspawn` always spawns (`SP_worldspawn` runs before `G_SpawnGEntityFromSpawnVars`).
/// 2. CTF flag items (`team_CTF_redflag`, `team_CTF_blueflag`, `team_CTF_neutralflag`)
///    only spawn in `GT_CTF` (`gametype == 4`), not in FFA, tournament, single-player, or TDM.
/// 3. In `GT_SINGLE_PLAYER`, skip if `"notsingle"` is non-zero.
/// 4. In team gametypes (`gametype >= GT_TEAM`), skip if `"notteam"` is non-zero;
///    otherwise (`GT_FFA`, `GT_TOURNAMENT`, `GT_SINGLE_PLAYER`), skip if `"notfree"` is non-zero.
/// 5. In base Q3A, skip if `"notq3a"` is non-zero.
/// 6. If `"gametype"` is present and non-empty and `gametype` is in `GT_FFA..GT_MAX_GAME_TYPE`,
///    skip unless the current gametype name appears as a substring (`strstr(value, gametypeName)`).
#[must_use]
pub fn should_spawn_entity_for_gametype(vars: &SpawnVars, gametype: i32) -> bool {
    if let Some(classname) = vars.get("classname") {
        if classname.eq_ignore_ascii_case("worldspawn") {
            return true;
        }
        if (classname.eq_ignore_ascii_case("team_CTF_redflag")
            || classname.eq_ignore_ascii_case("team_CTF_blueflag")
            || classname.eq_ignore_ascii_case("team_CTF_neutralflag"))
            && gametype != GT_CTF
            && gametype != GT_1FCTF
        {
            return false;
        }
    }

    // check for "notsingle" flag
    if gametype == GT_SINGLE_PLAYER {
        let (not_single, _) = spawn_int(vars, "notsingle", "0");
        if not_single != 0 {
            return false;
        }
    }

    // check for "notteam" / "notfree" flag
    if gametype >= GT_TEAM {
        let (not_team, _) = spawn_int(vars, "notteam", "0");
        if not_team != 0 {
            return false;
        }
    } else {
        let (not_free, _) = spawn_int(vars, "notfree", "0");
        if not_free != 0 {
            return false;
        }
    }

    // base Q3A (non-missionpack): check for "notq3a" flag (Team Arena modes 5..7 allow them)
    if gametype < GT_1FCTF {
        let (not_q3a, _) = spawn_int(vars, "notq3a", "0");
        if not_q3a != 0 {
            return false;
        }
    }

    // check for explicit "gametype" allowlist (space-delimited list; Q3A uses `strstr`)
    if let Some(value) = vars.get("gametype") {
        let trimmed = value.trim();
        if !trimmed.is_empty()
            && (GT_FFA..GT_MAX_GAME_TYPE).contains(&gametype)
            && let Ok(idx) = usize::try_from(gametype)
            && let Some(&gametype_name) = GAMETYPE_NAMES.get(idx)
            && !trimmed.to_ascii_lowercase().contains(gametype_name)
        {
            return false;
        }
    }

    true
}

/// Parses `entity_string` and spawns all recognized entities allowed for `gametype`
/// (`worldspawn`, `info_player_*`, `info_notnull`, `info_camp`, `trigger_push`,
/// `trigger_teleport`, `trigger_hurt`, `trigger_multiple`, `trigger_always`,
/// `target_position`, `target_location`, `target_teleporter`, `target_push`,
/// `misc_teleporter_dest`, `func_plat`, `func_door`, `func_bobbing`,
/// `func_rotating`, and `bg_misc::bg_itemlist()` items).
#[must_use]
pub fn spawn_map_entities_for_gametype(entity_string: &str, gametype: i32) -> Vec<GEntity> {
    let parsed = parse_entity_lump(entity_string);
    let mut entities = Vec::new();

    for vars in parsed {
        if !should_spawn_entity_for_gametype(&vars, gametype) {
            continue;
        }
        let mut ent = GEntity {
            inuse: true,
            ..GEntity::default()
        };
        apply_spawn_fields(&vars, &mut ent);
        if call_spawn(&mut ent, &vars) {
            ent.s.number = i32::try_from(entities.len()).unwrap_or(0);
            entities.push(ent);
        }
    }

    entities
}

/// Parses `entity_string` and spawns all recognized entities for the default
/// Free-For-All (`GT_FFA`) gametype.
#[must_use]
pub fn spawn_map_entities(entity_string: &str) -> Vec<GEntity> {
    spawn_map_entities_for_gametype(entity_string, GT_FFA)
}
