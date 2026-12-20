//! Authentic Quake III Arena `CG_PlaceString` and `CG_Obituary` (`code/cgame/cg_event.c`).

use ioq3_game::bg_pmove::ENTITYNUM_WORLD;
use ioq3_game::bg_public::{
    EV_OBITUARY, GT_TEAM, MOD_BFG, MOD_BFG_SPLASH, MOD_CRUSH, MOD_FALLING, MOD_GAUNTLET,
    MOD_GRAPPLE, MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_LAVA, MOD_LIGHTNING, MOD_MACHINEGUN,
    MOD_PLASMA, MOD_PLASMA_SPLASH, MOD_RAILGUN, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_SHOTGUN,
    MOD_SLIME, MOD_SUICIDE, MOD_TARGET_LASER, MOD_TELEFRAG, MOD_TRIGGER_HURT, MOD_WATER,
    RANK_TIED_FLAG,
};
use ioq3_game::missionpack::{
    MOD_CHAINGUN, MOD_JUICED, MOD_KAMIKAZE, MOD_NAIL, MOD_PROXIMITY_MINE,
};
use ioq3_qcommon::q_shared::info_value_for_key;

use crate::cg_snapshot::{CS_PLAYERS, ConfigStringTable, MAX_CLIENTS};

/// Event number for player death / frag broadcasts (`EV_OBITUARY = 60`).
pub const OBITUARY_EVENT_ID: i32 = EV_OBITUARY;

/// Grammatical gender used by `CG_Obituary` self-frag messages (`gender_t`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObituaryGender {
    /// Male character (`"himself"` / `"his"`).
    Male,
    /// Female character (`"herself"` / `"her"`).
    Female,
    /// Neuter / robotic character (`"itself"` / `"its"`).
    Neuter,
}

/// Inputs required to evaluate an `EV_OBITUARY` event (`CG_Obituary`).
#[derive(Clone, Copy, Debug)]
pub struct ObituaryContext<'a> {
    /// Victim client slot (`ent->otherEntityNum`).
    pub target: i32,
    /// Attacker client slot or `ENTITYNUM_WORLD` (`ent->otherEntityNum2`).
    pub attacker: i32,
    /// Means-of-death code (`ent->eventParm`, `MOD_*`).
    pub mod_id: i32,
    /// Local player's client slot (`cg.snap->ps.clientNum`), if a snapshot is active.
    pub local_client_num: Option<i32>,
    /// Local player's 0-based `PERS_RANK` (may include `RANK_TIED_FLAG`).
    pub local_raw_rank: i32,
    /// Local player's `PERS_SCORE`.
    pub local_score: i32,
    /// Current server gametype (`cgs.gametype`).
    pub gametype: i32,
    /// Live configstring table (`CS_PLAYERS + slot`).
    pub configstrings: &'a ConfigStringTable,
}

/// Outputs produced by [`evaluate_obituary`] (`CG_Obituary`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObituaryOutcome {
    /// Console / top-left HUD notification line (without trailing `\n`).
    pub console_line: String,
    /// Optional center-screen `"You fragged ..."` banner for the local attacker.
    pub center_print: Option<String>,
    /// Optional killer name (`"<attacker>^7"`) when the local player was fragged by another client.
    pub killer_name: Option<String>,
}

/// Format a 1-based placement string (`rank = ps.persistant[PERS_RANK] + 1`) matching
/// `CG_PlaceString` in `code/cgame/cg_event.c`.
///
/// Preserves the `RANK_TIED_FLAG` (`0x4000`) prefix `"Tied for "` and Q3A rank color escapes
/// (`^41st^7`, `^12nd^7`, `^33rd^7`).
#[must_use]
pub fn cg_place_string(mut rank: i32) -> String {
    let tied_prefix = if (rank & RANK_TIED_FLAG) != 0 {
        rank &= !RANK_TIED_FLAG;
        "Tied for "
    } else {
        ""
    };

    let ordinal = match rank {
        1 => "^41st^7".to_owned(),
        2 => "^12nd^7".to_owned(),
        3 => "^33rd^7".to_owned(),
        11 => "11th".to_owned(),
        12 => "12th".to_owned(),
        13 => "13th".to_owned(),
        r if r % 10 == 1 => format!("{r}st"),
        r if r % 10 == 2 => format!("{r}nd"),
        r if r % 10 == 3 => format!("{r}rd"),
        r => format!("{r}th"),
    };

    format!("{tied_prefix}{ordinal}")
}

/// Build the authentic `"You fragged ..."` center-print string for a local frag.
#[must_use]
pub fn format_frag_center_print(
    target_name_with_reset: &str,
    gametype: i32,
    local_raw_rank: i32,
    local_score: i32,
) -> String {
    if gametype < GT_TEAM {
        let place = cg_place_string(local_raw_rank.wrapping_add(1));
        format!("You fragged {target_name_with_reset}\n{place} place with {local_score}")
    } else {
        format!("You fragged {target_name_with_reset}")
    }
}

/// Infer [`ObituaryGender`] from a `CS_PLAYERS` info string (`sex` key or known female/neuter models).
#[must_use]
pub fn infer_player_gender(player_info: &str) -> ObituaryGender {
    let sex = info_value_for_key(player_info.as_bytes(), b"sex").unwrap_or_default();
    if let Some(&first) = sex.first() {
        match first.to_ascii_lowercase() {
            b'f' => return ObituaryGender::Female,
            b'n' => return ObituaryGender::Neuter,
            b'm' => return ObituaryGender::Male,
            _ => {}
        }
    }
    let model_bytes = info_value_for_key(player_info.as_bytes(), b"model").unwrap_or_default();
    let model_str = String::from_utf8_lossy(&model_bytes);
    let base_model = model_str
        .split('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base_model.as_str() {
        "major" | "daemia" | "hunter" | "janet" | "lucy" | "mynx" | "slash" | "sorlag"
        | "crash" | "angelyss" => ObituaryGender::Female,
        "orbb" | "tankjr" => ObituaryGender::Neuter,
        _ => ObituaryGender::Male,
    }
}

fn extract_player_name(info: &str) -> String {
    let raw = info_value_for_key(info.as_bytes(), b"n").unwrap_or_default();
    let mut s = String::from_utf8_lossy(&raw).into_owned();
    if s.chars().count() > 30 {
        s = s.chars().take(30).collect();
    }
    format!("{s}^7")
}

fn world_hazard_message(mod_id: i32) -> Option<&'static str> {
    match mod_id {
        MOD_SUICIDE => Some("suicides"),
        MOD_FALLING => Some("cratered"),
        MOD_CRUSH => Some("was squished"),
        MOD_WATER => Some("sank like a rock"),
        MOD_SLIME => Some("melted"),
        MOD_LAVA => Some("does a back flip into the lava"),
        MOD_TARGET_LASER => Some("saw the light"),
        MOD_TRIGGER_HURT => Some("was in the wrong place"),
        _ => None,
    }
}

fn self_kill_message(mod_id: i32, gender: ObituaryGender) -> &'static str {
    match mod_id {
        MOD_KAMIKAZE => "goes out with a bang",
        MOD_GRENADE_SPLASH => match gender {
            ObituaryGender::Female => "tripped on her own grenade",
            ObituaryGender::Neuter => "tripped on its own grenade",
            ObituaryGender::Male => "tripped on his own grenade",
        },
        MOD_ROCKET_SPLASH => match gender {
            ObituaryGender::Female => "blew herself up",
            ObituaryGender::Neuter => "blew itself up",
            ObituaryGender::Male => "blew himself up",
        },
        MOD_PLASMA_SPLASH => match gender {
            ObituaryGender::Female => "melted herself",
            ObituaryGender::Neuter => "melted itself",
            ObituaryGender::Male => "melted himself",
        },
        MOD_BFG_SPLASH => "should have used a smaller gun",
        MOD_PROXIMITY_MINE => match gender {
            ObituaryGender::Female => "found her prox mine",
            ObituaryGender::Neuter => "found its prox mine",
            ObituaryGender::Male => "found his prox mine",
        },
        _ => match gender {
            ObituaryGender::Female => "killed herself",
            ObituaryGender::Neuter => "killed itself",
            ObituaryGender::Male => "killed himself",
        },
    }
}

fn two_player_kill_verb(mod_id: i32) -> (&'static str, &'static str) {
    match mod_id {
        MOD_GRAPPLE => ("was caught by", ""),
        MOD_GAUNTLET => ("was pummeled by", ""),
        MOD_MACHINEGUN => ("was machinegunned by", ""),
        MOD_SHOTGUN => ("was gunned down by", ""),
        MOD_GRENADE => ("ate", "'s grenade"),
        MOD_GRENADE_SPLASH => ("was shredded by", "'s shrapnel"),
        MOD_ROCKET => ("ate", "'s rocket"),
        MOD_ROCKET_SPLASH => ("almost dodged", "'s rocket"),
        MOD_PLASMA | MOD_PLASMA_SPLASH => ("was melted by", "'s plasmagun"),
        MOD_RAILGUN => ("was railed by", ""),
        MOD_LIGHTNING => ("was electrocuted by", ""),
        MOD_BFG | MOD_BFG_SPLASH => ("was blasted by", "'s BFG"),
        MOD_NAIL => ("was nailed by", ""),
        MOD_CHAINGUN => ("got lead poisoning from", "'s Chaingun"),
        MOD_PROXIMITY_MINE => ("was too close to", "'s Prox Mine"),
        MOD_KAMIKAZE => ("falls to", "'s Kamikaze blast"),
        MOD_JUICED => ("was juiced by", ""),
        MOD_TELEFRAG => ("tried to invade", "'s personal space"),
        _ => ("was killed by", ""),
    }
}

/// Evaluate an `EV_OBITUARY` event (`CG_Obituary` in `code/cgame/cg_event.c`).
#[must_use]
pub fn evaluate_obituary(ctx: &ObituaryContext<'_>) -> Option<ObituaryOutcome> {
    let max_clients_i32 = i32::try_from(MAX_CLIENTS).unwrap_or(64);
    if ctx.target < 0 || ctx.target >= max_clients_i32 {
        return None;
    }
    let target_slot = usize::try_from(ctx.target).ok()?;
    let target_info = ctx.configstrings.get(CS_PLAYERS + target_slot)?;
    if target_info.is_empty() {
        return None;
    }
    let target_name = extract_player_name(target_info);

    let single_msg = if ctx.attacker == ctx.target {
        Some(self_kill_message(
            ctx.mod_id,
            infer_player_gender(target_info),
        ))
    } else {
        world_hazard_message(ctx.mod_id)
    };

    if let Some(msg) = single_msg {
        return Some(ObituaryOutcome {
            console_line: format!("{target_name} {msg}."),
            center_print: None,
            killer_name: None,
        });
    }

    let center_print = if ctx.local_client_num == Some(ctx.attacker) {
        Some(format_frag_center_print(
            &target_name,
            ctx.gametype,
            ctx.local_raw_rank,
            ctx.local_score,
        ))
    } else {
        None
    };

    let (eff_attacker, attacker_name) = if ctx.attacker >= 0 && ctx.attacker < max_clients_i32 {
        let att_slot = usize::try_from(ctx.attacker).unwrap_or(0);
        let att_info = ctx
            .configstrings
            .get(CS_PLAYERS + att_slot)
            .unwrap_or_default();
        if att_info.is_empty() {
            (ENTITYNUM_WORLD, "noname".to_owned())
        } else {
            (ctx.attacker, extract_player_name(att_info))
        }
    } else {
        (ENTITYNUM_WORLD, "noname".to_owned())
    };

    let killer_name = if eff_attacker != ENTITYNUM_WORLD && ctx.local_client_num == Some(ctx.target)
    {
        Some(attacker_name.clone())
    } else {
        None
    };

    let console_line = if eff_attacker == ENTITYNUM_WORLD {
        format!("{target_name} died.")
    } else {
        let (verb, suffix) = two_player_kill_verb(ctx.mod_id);
        format!("{target_name} {verb} {attacker_name}{suffix}")
    };

    Some(ObituaryOutcome {
        console_line,
        center_print,
        killer_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_string_formats_colors_ties_and_ordinals() {
        assert_eq!(cg_place_string(1), "^41st^7", "1st blue");
        assert_eq!(cg_place_string(2), "^12nd^7", "2nd red");
        assert_eq!(cg_place_string(3), "^33rd^7", "3rd yellow");
        assert_eq!(cg_place_string(4), "4th", "4th plain");
        assert_eq!(cg_place_string(11), "11th", "11th exception");
        assert_eq!(cg_place_string(21), "21st", "21st");
        assert_eq!(
            cg_place_string(1 | RANK_TIED_FLAG),
            "Tied for ^41st^7",
            "tied 1st"
        );
    }

    #[test]
    fn obituary_produces_frag_banner_console_line_and_killer_name() {
        let mut cs = ConfigStringTable::new();
        let _ = cs.update(CS_PLAYERS, "n\\Kernel64\\t\\0\\model\\sarge");
        let _ = cs.update(CS_PLAYERS + 1, "n\\Orbb\\t\\0\\model\\orbb");

        let attacker_view = evaluate_obituary(&ObituaryContext {
            target: 1,
            attacker: 0,
            mod_id: MOD_RAILGUN,
            local_client_num: Some(0),
            local_raw_rank: 0,
            local_score: 5,
            gametype: 0,
            configstrings: &cs,
        })
        .expect("valid obituary");
        assert_eq!(
            attacker_view.center_print.as_deref(),
            Some("You fragged Orbb^7\n^41st^7 place with 5"),
            "FFA frag centerprint"
        );
        assert_eq!(
            attacker_view.console_line, "Orbb^7 was railed by Kernel64^7",
            "railgun obituary line"
        );
        assert_eq!(attacker_view.killer_name, None, "attacker not killed");

        let victim_view = evaluate_obituary(&ObituaryContext {
            target: 1,
            attacker: 0,
            mod_id: MOD_ROCKET_SPLASH,
            local_client_num: Some(1),
            local_raw_rank: 1,
            local_score: 2,
            gametype: 0,
            configstrings: &cs,
        })
        .expect("victim obituary");
        assert_eq!(victim_view.center_print, None, "victim gets no frag banner");
        assert_eq!(
            victim_view.killer_name.as_deref(),
            Some("Kernel64^7"),
            "victim records killer_name"
        );

        let self_frag = evaluate_obituary(&ObituaryContext {
            target: 1,
            attacker: 1,
            mod_id: MOD_ROCKET_SPLASH,
            local_client_num: Some(1),
            local_raw_rank: 0,
            local_score: -1,
            gametype: 0,
            configstrings: &cs,
        })
        .expect("self obituary");
        assert_eq!(
            self_frag.console_line, "Orbb^7 blew itself up.",
            "neuter gender self-rocket"
        );
        assert_eq!(self_frag.center_print, None, "self frag never shows banner");
    }
}
