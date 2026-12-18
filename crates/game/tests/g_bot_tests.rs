//! Unit and real-asset integration tests for `g_bot` (`code/game/g_bot.c` and
//! `code/game/g_arenas.c`).

use std::path::Path;

use ioq3_game::bg_public::{
    GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT, RANK_TIED_FLAG, TEAM_BLUE, TEAM_FREE,
    TEAM_RED, TEAM_SPECTATOR,
};
use ioq3_game::g_bot::{
    ArenaInfo, ArenaRoster, BOT_BEGIN_DELAY_BASE, BOT_BEGIN_DELAY_INCREMENT, BOT_SPAWN_QUEUE_DEPTH,
    BotClientSlot, BotRoster, BotSpawnQueue, ClientConnection, ClientKind, DEFAULT_BOT_MODEL,
    DEFAULT_BOT_SKILL, MAX_BOT_SKILL, MIN_BOT_SKILL, MinimumPlayersAction, TRAINING_DELAY_BONUS,
    TournamentPlayerStats, TournamentRankEntry, check_minimum_players, check_minimum_players_ffa,
    check_minimum_players_for_team, check_minimum_players_team_game,
    check_minimum_players_tournament, clamp_bot_skill, compute_victory_pads, count_bot_players,
    count_bot_players_by_name, count_human_players, format_add_random_bot_cmd,
    format_tournament_postgame, info_value, parse_info_blocks, parse_info_blocks_limited,
    plan_add_bot, plan_add_random_bot, plan_arena_bots, player_intro_sound_path,
    remove_random_bot_client, team_to_addbot_str,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_shared::MAX_INFO_STRING;

#[test]
fn parse_info_blocks_handles_comments_quotes_multi_blocks_and_nulls() {
    let text = r#"
    // Leading line comment
    {
        name        Sarge // inline comment
        model       "sarge/default"
        aifile      bots/sarge_c.c
        arenaLord   1
    }

    /* Block comment
       spanning multiple lines */
    {
        name        Anarki
        funname     ^1A^2n^3a^4r^5k^6i
        longdesc    "Hero's Keep & Arena"
        emptykey
        model       "anarki"
        model       "anarki/blue"
        aifile      "bots/anarki_c.c"
    }
    "#;

    let blocks = parse_info_blocks(text);
    assert_eq!(blocks.len(), 2, "expected two parsed info blocks");

    assert_eq!(
        info_value(&blocks[0], "name").as_deref(),
        Some("Sarge"),
        "block 0 name"
    );
    assert_eq!(
        info_value(&blocks[0], "model").as_deref(),
        Some("sarge/default"),
        "block 0 quoted model"
    );
    assert_eq!(
        info_value(&blocks[0], "aifile").as_deref(),
        Some("bots/sarge_c.c"),
        "block 0 aifile"
    );
    assert_eq!(
        info_value(&blocks[0], "arenalord").as_deref(),
        Some("1"),
        "case-insensitive info lookup"
    );

    assert_eq!(
        info_value(&blocks[1], "funname").as_deref(),
        Some("^1A^2n^3a^4r^5k^6i"),
        "block 1 colorized funname"
    );
    assert_eq!(
        info_value(&blocks[1], "longdesc").as_deref(),
        Some("Hero's Keep & Arena"),
        "block 1 quoted value with spaces and apostrophe"
    );
    assert_eq!(
        info_value(&blocks[1], "emptykey").as_deref(),
        Some("<NULL>"),
        "missing same-line value becomes <NULL>"
    );
    assert_eq!(
        info_value(&blocks[1], "model").as_deref(),
        Some("anarki/blue"),
        "duplicate key keeps latest value"
    );

    let limited = parse_info_blocks_limited(text, 1);
    assert_eq!(limited.len(), 1, "limited parser respects max block count");
}

#[test]
fn parse_info_blocks_enforces_max_info_string_and_stops_on_bad_token() {
    let big_val = "x".repeat(400);
    let oversized = format!(
        "{{ k1 \"{big_val}\" k2 \"{big_val}\" k3 \"{big_val}\" k4 \"fits\" }}\n\
         garbage_without_brace\n\
         {{ name Skipped }}"
    );

    let blocks = parse_info_blocks(&oversized);
    assert_eq!(
        blocks.len(),
        1,
        "parser stops cleanly upon encountering unexpected token outside braces"
    );
    assert!(
        blocks[0].len() < MAX_INFO_STRING,
        "info string length {} must remain strictly below MAX_INFO_STRING ({MAX_INFO_STRING})",
        blocks[0].len()
    );
    assert_eq!(
        info_value(&blocks[0], "k1").as_deref(),
        Some(big_val.as_str()),
        "first key retained"
    );
    assert_eq!(
        info_value(&blocks[0], "k2").as_deref(),
        Some(big_val.as_str()),
        "second key retained"
    );
    assert_eq!(
        info_value(&blocks[0], "k3"),
        None,
        "oversized third key rejected to stay within MAX_INFO_STRING"
    );
    assert_eq!(
        info_value(&blocks[0], "k4").as_deref(),
        Some("fits"),
        "subsequent small key still fits inside MAX_INFO_STRING"
    );
}

#[test]
fn bot_roster_lookup_and_random_selection() {
    let text = r"
    {
        name        Sarge
        model       sarge
        aifile      bots/sarge_c.c
        arenaLord   1
    }
    {
        name        Anarki
        funname     ^1A^2n^3a^4r^5k^6i
        model       anarki
        aifile      bots/anarki_c.c
    }
    {
        name        Visor
        model       visor
        aifile      bots/visor_c.c
    }
    ";

    let roster = BotRoster::load_from_text(text);
    assert_eq!(roster.len(), 3, "three bots loaded");
    assert!(!roster.is_empty(), "roster is non-empty");

    let sarge = roster
        .by_name("SARGE")
        .expect("case-insensitive lookup for Sarge");
    assert_eq!(sarge.name, "Sarge", "canonical name");
    assert_eq!(sarge.funname, None, "Sarge has no funname");
    assert_eq!(sarge.display_name(), "Sarge", "display_name falls back");
    assert!(sarge.is_arena_lord(), "Sarge is arenaLord");

    let anarki = roster.by_number(1).expect("index 1 is Anarki");
    assert_eq!(
        anarki.display_name(),
        "^1A^2n^3a^4r^5k^6i",
        "Anarki uses funname as display_name"
    );
    assert!(!anarki.is_arena_lord(), "Anarki not marked arenaLord here");
    assert!(roster.by_number(99).is_none(), "out-of-bounds bot index");
    assert_eq!(roster.iter().count(), 3, "iter yields all 3 bots");

    // Sarge and Anarki are active -> random selection MUST pick Visor (index 2).
    let mut seed = 42;
    let active = ["Sarge", "^1A^2n^3a^4r^5k^6i"];
    let idx = roster.select_random_bot_index(&active, &mut seed);
    assert_eq!(idx, Some(2), "least-used bot (Visor) must be selected");

    let random_spec = plan_add_random_bot(&roster, &active, 3.0, "blue", 500, &mut seed)
        .expect("random bot spec planned");
    assert_eq!(random_spec.name, "Visor", "planned random bot is Visor");
    assert_eq!(random_spec.team, "blue", "team propagated");
    assert_eq!(random_spec.delay_ms, 500, "delay propagated");
}

const SAMPLE_BOTS_SCRIPT: &str = r"
{
    name        Sarge
    model       sarge
    aifile      bots/sarge_c.c
}
{
    name        Anarki
    funname     ^1A^2n^3a^4r^5k^6i
    model       anarki
    headmodel   anarki/red
    gender      male
    color1      2
    color2      6
    aifile      bots/anarki_c.c
}
{
    name        NoModelBot
    aifile      bots/default_c.c
}
{
    name        BrokenBot
    model       visor
}
";

#[test]
fn plan_add_bot_clamps_skill_and_sets_handicap_brackets() {
    let roster = BotRoster::load_from_text(SAMPLE_BOTS_SCRIPT);

    assert!(
        (clamp_bot_skill(-5.0) - MIN_BOT_SKILL).abs() < 1e-6,
        "skill below 1.0 clamps to 1.0"
    );
    assert!(
        (clamp_bot_skill(99.0) - MAX_BOT_SKILL).abs() < 1e-6,
        "skill above 5.0 clamps to 5.0"
    );
    assert!(
        (clamp_bot_skill(f32::NAN) - DEFAULT_BOT_SKILL).abs() < 1e-6,
        "NaN skill defaults to 4.0"
    );

    let sarge_low = plan_add_bot(&roster, "sarge", 0.2, "", 2000, None).expect("plan Sarge");
    assert_eq!(sarge_low.name, "Sarge", "canonical name");
    assert!((sarge_low.skill - 1.0).abs() < 1e-6, "skill clamped to 1.0");
    assert_eq!(sarge_low.team, "free", "empty team defaults to free");
    assert_eq!(sarge_low.delay_ms, 2000, "delay_ms preserved");
    assert_eq!(
        info_value(&sarge_low.userinfo, "skill").as_deref(),
        Some("1.00"),
        "userinfo skill formatted %.2f"
    );
    assert_eq!(
        info_value(&sarge_low.userinfo, "handicap").as_deref(),
        Some("50"),
        "skill 1..2 handicap is 50"
    );

    let mid2 = plan_add_bot(&roster, "Sarge", 2.5, "red", 0, None).expect("skill 2.5");
    assert_eq!(
        info_value(&mid2.userinfo, "handicap").as_deref(),
        Some("70"),
        "skill 2..3 handicap is 70"
    );

    let mid3 = plan_add_bot(&roster, "Sarge", 3.5, "red", 0, None).expect("skill 3.5");
    assert_eq!(
        info_value(&mid3.userinfo, "handicap").as_deref(),
        Some("90"),
        "skill 3..4 handicap is 90"
    );

    let high = plan_add_bot(&roster, "Sarge", 9.0, "blue", 0, None).expect("skill 9.0");
    assert!((high.skill - 5.0).abs() < 1e-6, "skill clamped to 5.0");
    assert_eq!(
        info_value(&high.userinfo, "handicap"),
        None,
        "skill >= 4.0 omits handicap"
    );
}

#[test]
fn plan_add_bot_builds_complete_userinfo_and_handles_overrides() {
    let roster = BotRoster::load_from_text(SAMPLE_BOTS_SCRIPT);

    let sarge = plan_add_bot(&roster, "sarge", 4.0, "", 0, None).expect("plan Sarge");
    for (key, expected) in [
        ("name", "Sarge"),
        ("model", "sarge"),
        ("team_model", "sarge"),
        ("headmodel", "sarge"),
        ("team_headmodel", "sarge"),
        ("sex", "male"),
        ("color1", "4"),
        ("color2", "5"),
        ("characterfile", "bots/sarge_c.c"),
        ("rate", "25000"),
        ("snaps", "20"),
        ("teamoverlay", "0"),
    ] {
        assert_eq!(
            info_value(&sarge.userinfo, key).as_deref(),
            Some(expected),
            "userinfo key '{key}'"
        );
    }

    let anarki =
        plan_add_bot(&roster, "anarki", 5.0, "blue", 0, Some("BotAlias")).expect("plan Anarki");
    assert_eq!(
        info_value(&anarki.userinfo, "name").as_deref(),
        Some("BotAlias"),
        "alt_name overrides funname"
    );
    assert_eq!(
        info_value(&anarki.userinfo, "headmodel").as_deref(),
        Some("anarki/red"),
        "explicit headmodel preserved"
    );
    assert_eq!(
        info_value(&anarki.userinfo, "color1").as_deref(),
        Some("2"),
        "explicit color1"
    );
    assert_eq!(
        info_value(&anarki.userinfo, "color2").as_deref(),
        Some("6"),
        "explicit color2"
    );

    let anarki_fun =
        plan_add_bot(&roster, "Anarki", 4.0, "free", 0, Some("")).expect("empty alt_name");
    assert_eq!(anarki_fun.alt_name, None, "empty alt_name normalized");
    assert_eq!(
        info_value(&anarki_fun.userinfo, "name").as_deref(),
        Some("^1A^2n^3a^4r^5k^6i"),
        "funname used when alt_name is empty"
    );

    let fallback = plan_add_bot(&roster, "NoModelBot", 4.0, "free", 0, None).expect("fallback");
    assert_eq!(
        info_value(&fallback.userinfo, "model").as_deref(),
        Some(DEFAULT_BOT_MODEL),
        "missing model defaults to visor/default"
    );

    assert!(
        plan_add_bot(&roster, "DoesNotExist", 4.0, "free", 0, None).is_none(),
        "unknown bot returns None"
    );
    assert!(
        plan_add_bot(&roster, "BrokenBot", 4.0, "free", 0, None).is_none(),
        "bot missing aifile returns None"
    );
}

#[test]
fn arena_roster_tiers_gametypes_and_progression() {
    let text = r#"
    { map "m1" bots "sarge" longname "Map 1" fraglimit 10 type "single ffa" }
    { map "m2" bots "visor" longname "Map 2" fraglimit 10 type "single ffa" }
    { map "m3" bots "klesk" longname "Map 3" fraglimit 15 type "single ffa" }
    { map "t1" bots "sarge" longname "Boss 1" fraglimit 10 type "single ffa tourney" }
    { map "m4" bots "visor" longname "Map 4" fraglimit 20 type "single ffa team" }
    { map "m5" bots "klesk" longname "Map 5" fraglimit 20 type "single ffa" }
    { map "m6" bots "sarge" longname "Map 6" type "single ffa" }
    { map "t2" bots "xaero" longname "Boss 2" timelimit 15 type "single tourney" }
    { map "extra_sp" bots "sarge" longname "Trailing SP" type "single" }
    { map "train0" bots "crash" longname "Training" special "Training" fraglimit 5 type "single" }
    { map "final0" bots "xaero" longname "Final" special "Final" fraglimit 10 type "single ffa" }
    { map "ctf1" longname "Flag Arena" type "ctf" }
    { map "notype" longname "Default FFA" }
    "#;

    let roster = ArenaRoster::load_from_text(text);
    assert_eq!(roster.len(), 13, "all 13 arenas loaded");

    // 9 regular SP arenas -> 2 complete tiers of 4 (1 trailing arena ignored, matching Q3A).
    let tiers = roster.single_player_tiers();
    assert_eq!(tiers.len(), 2, "two complete 4-arena tiers");
    assert_eq!(tiers[0].len(), 4, "tier 0 has 4 arenas");
    assert_eq!(tiers[1].len(), 4, "tier 1 has 4 arenas");
    assert_eq!(tiers[0][3].map, "t1", "tier 0 ends with t1");
    assert_eq!(tiers[1][3].map, "t2", "tier 1 ends with t2");

    // Special arenas resolved separately.
    let training = roster.special_arena("training").expect("training arena");
    assert_eq!(training.map, "train0", "training map");
    assert_eq!(
        training.single_player_base_delay(),
        BOT_BEGIN_DELAY_BASE + TRAINING_DELAY_BONUS,
        "training arena gets +10s base delay"
    );
    assert_eq!(
        roster.special_arena("FINAL").map(|a| a.map.as_str()),
        Some("final0"),
        "final special arena lookup is case-insensitive"
    );

    // Limits default to (10, 0) when both omitted.
    let m6 = roster.by_map("M6").expect("case-insensitive map lookup");
    assert_eq!(
        m6.single_player_limits(),
        (10, 0),
        "missing fraglimit & timelimit defaults to (10, 0)"
    );
    let t2 = roster.by_map("t2").expect("t2 present");
    assert_eq!(
        t2.single_player_limits(),
        (0, 15),
        "timelimit-only arena preserves (0, 15)"
    );

    // Gametype checks & default FFA when type omitted.
    assert!(roster.supports_gametype("ctf1", "CTF"), "ctf1 supports CTF");
    assert!(
        !roster.supports_gametype("ctf1", "ffa"),
        "ctf1 does not support FFA"
    );
    assert!(
        roster.supports_gametype("notype", "ffa"),
        "omitted type defaults to ffa"
    );
    assert_eq!(
        roster.for_gametype("ctf").len(),
        1,
        "one CTF arena in synthetic roster"
    );
    let t1 = roster.by_map("t1").expect("t1");
    let expected_bits = (1_u32 << GT_SINGLE_PLAYER.unsigned_abs())
        | (1_u32 << GT_FFA.unsigned_abs())
        | (1_u32 << GT_TOURNAMENT.unsigned_abs());
    assert_eq!(t1.gametype_bits(), expected_bits, "GametypeBits bitmask");

    let ctf_bits = roster.by_map("ctf1").expect("ctf1").gametype_bits();
    assert_eq!(ctf_bits, 1_u32 << GT_CTF.unsigned_abs(), "CTF bitmask");
    let team_bits = roster.by_map("m4").expect("m4").gametype_bits();
    assert_ne!(team_bits & (1_u32 << GT_TEAM.unsigned_abs()), 0, "team bit");

    // Tier progression checks (`UI_TierCompleted`).
    let incomplete = [1, 1, 2, 1, 0, 0, 0, 0];
    assert_eq!(
        roster.tier_completed(0, &incomplete),
        None,
        "tier 0 incomplete when level 2 rank != 1"
    );
    let complete_t0 = [1, 1, 1, 1, 0, 0, 0, 0];
    assert_eq!(
        roster.tier_completed(3, &complete_t0),
        Some(1),
        "completing all 4 levels in tier 0 unlocks tier 1 video"
    );
    assert_eq!(
        roster.tier_completed(8, &complete_t0),
        Some(0),
        "winning training special arena returns tier 0"
    );
    assert_eq!(
        roster.tier_completed(9, &complete_t0),
        Some(3),
        "winning final special arena returns num_tiers + 1"
    );
}

#[test]
fn check_minimum_players_covers_ffa_team_and_tournament() {
    // min_players == 0 disables bot balancing.
    assert_eq!(
        check_minimum_players(0, 0, 0),
        MinimumPlayersAction::None,
        "disabled when min_players == 0"
    );

    // Below minimum -> add bot.
    assert_eq!(
        check_minimum_players(4, 1, 2),
        MinimumPlayersAction::AddBot { team: TEAM_FREE },
        "total 3 < 4 adds bot"
    );

    // Exact match -> no-op.
    assert_eq!(
        check_minimum_players(4, 2, 2),
        MinimumPlayersAction::None,
        "total 4 == 4 does nothing"
    );

    // Above minimum with bots -> remove bot.
    assert_eq!(
        check_minimum_players(4, 3, 2),
        MinimumPlayersAction::RemoveBot { team: TEAM_FREE },
        "total 5 > 4 with bots removes bot"
    );

    // Above minimum with zero bots -> never kicks humans.
    assert_eq!(
        check_minimum_players(4, 6, 0),
        MinimumPlayersAction::None,
        "only humans above min_players does nothing"
    );

    // Explicit team check.
    assert_eq!(
        check_minimum_players_for_team(3, 1, 1, TEAM_RED),
        MinimumPlayersAction::AddBot { team: TEAM_RED },
        "red team needs bot"
    );

    // FFA caps min_players to max_clients - 1.
    assert_eq!(
        check_minimum_players_ffa(8, 8, 7, 0),
        MinimumPlayersAction::None,
        "min_players 8 with max_clients 8 caps to 7"
    );

    // Team game caps to max_clients/2 - 1 and balances Red & Blue independently.
    let (red_act, blue_act) = check_minimum_players_team_game(4, 16, 1, 2, 3, 2);
    assert_eq!(
        red_act,
        MinimumPlayersAction::AddBot { team: TEAM_RED },
        "red 3 < 4 adds red bot"
    );
    assert_eq!(
        blue_act,
        MinimumPlayersAction::RemoveBot { team: TEAM_BLUE },
        "blue 5 > 4 removes blue bot"
    );

    // Tournament removes spectator bots before active bots.
    assert_eq!(
        check_minimum_players_tournament(2, 8, 1, 1, 1),
        MinimumPlayersAction::RemoveBot {
            team: TEAM_SPECTATOR
        },
        "tournament prefers removing spectator bot"
    );
    assert_eq!(
        check_minimum_players_tournament(2, 8, 2, 1, 0),
        MinimumPlayersAction::RemoveBot { team: TEAM_FREE },
        "tournament removes active bot when no spectator bots exist"
    );
}

#[test]
fn bot_spawn_queue_client_counts_and_intro_sounds() {
    let mut queue = BotSpawnQueue::new();
    assert_eq!(queue.pending_count(), 0, "starts empty");
    assert_eq!(
        queue.enqueue(0, 1000, 0),
        Some(0),
        "zero delay spawns immediately"
    );
    assert_eq!(queue.enqueue(1, 1000, 2000), None, "bot 1 queued at 3000");
    assert_eq!(queue.enqueue(2, 1000, 3500), None, "bot 2 queued at 4500");
    assert_eq!(queue.pending_count(), 2, "two bots pending");

    queue.remove(1);
    assert_eq!(queue.pending_count(), 1, "bot 1 removed on disconnect");
    assert!(
        queue.poll_ready(3000).is_empty(),
        "removed bot 1 does not spawn at 3000"
    );
    assert_eq!(
        queue.poll_ready(4500),
        vec![2],
        "bot 2 spawns at level_time 4500"
    );
    assert_eq!(queue.pending_count(), 0, "queue drained");

    // Fill queue to capacity and confirm overflow triggers immediate spawn.
    for i in 0..BOT_SPAWN_QUEUE_DEPTH {
        let client_num = i32::try_from(i).expect("depth fits i32");
        assert_eq!(
            queue.enqueue(client_num, 1000, 5000),
            None,
            "slot {i} accepted"
        );
    }
    assert_eq!(
        queue.enqueue(99, 1000, 5000),
        Some(99),
        "full queue returns client for immediate spawn"
    );

    // Client counting & removal.
    let clients = [
        BotClientSlot {
            connection: ClientConnection::Connected,
            kind: ClientKind::Human,
            team: TEAM_RED,
            netname: "Player1".to_owned(),
        },
        BotClientSlot {
            connection: ClientConnection::Connecting,
            kind: ClientKind::Bot,
            team: TEAM_RED,
            netname: "Sarge".to_owned(),
        },
        BotClientSlot {
            connection: ClientConnection::Connected,
            kind: ClientKind::Bot,
            team: TEAM_BLUE,
            netname: "Visor".to_owned(),
        },
    ];
    assert_eq!(
        count_human_players(&clients, Some(TEAM_RED)),
        1,
        "one connected red human"
    );
    assert_eq!(
        count_bot_players(&clients, None),
        2,
        "connecting + connected bots counted"
    );
    assert_eq!(
        count_bot_players_by_name(&clients, Some("sarge"), Some(TEAM_RED)),
        1,
        "case-insensitive bot count by name"
    );
    assert_eq!(
        remove_random_bot_client(&clients, None),
        Some(2),
        "only CON_CONNECTED bots are eligible for kick"
    );

    // Helper formatting & intro sound paths.
    assert_eq!(team_to_addbot_str(TEAM_RED), "red", "red team str");
    assert_eq!(team_to_addbot_str(TEAM_BLUE), "blue", "blue team str");
    assert_eq!(team_to_addbot_str(TEAM_FREE), "free", "free team str");
    assert_eq!(
        format_add_random_bot_cmd(4.0, TEAM_RED),
        "addbot random 4.00 red 0\n",
        "addbot random command format"
    );
    assert_eq!(
        player_intro_sound_path("visor/default"),
        "sound/player/announce/visor.wav",
        "default skin announces model"
    );
    assert_eq!(
        player_intro_sound_path("major/daemia"),
        "sound/player/announce/daemia.wav",
        "named skin announces skin"
    );
    assert_eq!(
        player_intro_sound_path("sarge"),
        "sound/player/announce/sarge.wav",
        "model without skin announces model"
    );
}

#[test]
fn tournament_postgame_and_victory_pads_match_g_arenas() {
    let ranked = [
        TournamentRankEntry {
            client_num: 0,
            rank: 0,
            score: 20,
        },
        TournamentRankEntry {
            client_num: 1,
            rank: 1 | RANK_TIED_FLAG,
            score: 12,
        },
        TournamentRankEntry {
            client_num: 2,
            rank: 1 | RANK_TIED_FLAG,
            score: 12,
        },
    ];

    let stats = TournamentPlayerStats {
        client_num: 0,
        team: TEAM_FREE,
        accuracy_shots: 40,
        accuracy_hits: 20,
        impressive: 2,
        excellent: 1,
        gauntlet: 3,
        score: 20,
        rank: 0,
        killed: 0,
    };
    let cmd = format_tournament_postgame(stats, &ranked);
    assert_eq!(
        cmd,
        format!(
            "postgame 3 0 50 2 1 3 20 1 0 0 20 1 {} 12 2 {} 12",
            1 | RANK_TIED_FLAG,
            1 | RANK_TIED_FLAG
        ),
        "perfect winner postgame command"
    );

    let spec_stats = TournamentPlayerStats {
        client_num: 0,
        team: TEAM_SPECTATOR,
        ..TournamentPlayerStats::default()
    };
    let spec_cmd = format_tournament_postgame(spec_stats, &ranked[..1]);
    assert_eq!(
        spec_cmd, "postgame 1 0 0 0 0 0 0 0 0 0 20",
        "spectator postgame command zeroes awards"
    );

    let layout = compute_victory_pads([0.0, 0.0, 100.0], [0.0, 0.0, 0.0], 80.0, 70.0, &ranked);
    assert!(
        (layout.podium_origin[0] - 80.0).abs() < 1e-4,
        "podium X placed 80u forward along +X"
    );
    assert!(
        (layout.podium_origin[2] - 30.0).abs() < 1e-4,
        "podium Z dropped by 70u from 100 to 30"
    );
    assert_eq!(layout.slots.len(), 3, "three victory pads populated");
    assert_eq!(layout.slots[0].place, 0, "1st place index");
    assert_eq!(
        layout.slots[1].place, 1,
        "RANK_TIED_FLAG masked off place index"
    );
    assert!(
        (layout.slots[0].origin[2] - (30.0 + 74.0)).abs() < 1e-4,
        "1st place stands 74u above podium"
    );
    assert!(
        layout.slots[0].angles[0].abs() < 1e-6 && layout.slots[0].angles[2].abs() < 1e-6,
        "victory pad pitch and roll are zeroed"
    );
}

fn open_q3a_paks() -> Option<PakSet> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    PakSet::open(basedir).ok()
}

#[test]
fn asset_real_q3a_bots_load_and_plan_valid_userinfo() {
    let Some(paks) = open_q3a_paks() else {
        return;
    };

    let bots = BotRoster::load_from_pak_set(&paks).expect("load real Q3A bot roster");
    assert!(
        bots.len() >= 32,
        "expected at least 32 official Q3A bots, got {}",
        bots.len()
    );

    for expected_name in [
        "Sarge", "Visor", "Anarki", "Xaero", "Klesk", "Major", "Crash", "Hunter", "Uriel", "Orbb",
        "Slash", "Sorlag", "Ranger", "Doom", "Bones", "TankJr", "Grunt",
    ] {
        let bot = bots
            .by_name(expected_name)
            .unwrap_or_else(|| panic!("expected real bot '{expected_name}' in roster"));
        assert!(
            !bot.model.is_empty(),
            "bot '{}' must have non-empty model",
            bot.name
        );
        assert!(
            bot.aifile.starts_with("bots/") && bot.aifile.ends_with("_c.c"),
            "bot '{}' has unexpected aifile '{}'",
            bot.name,
            bot.aifile
        );
        let lower = expected_name.to_ascii_lowercase();
        assert!(
            bots.by_name(&lower).is_some(),
            "case-insensitive lookup for '{lower}'"
        );
    }

    let anarki = bots.by_name("Anarki").expect("Anarki present");
    assert_eq!(
        anarki.funname.as_deref(),
        Some("^1A^2n^3a^4r^5k^6i"),
        "Anarki colorized funname preserved"
    );

    for bot in &bots {
        assert!(!bot.name.is_empty(), "every bot has a name");
        assert!(!bot.model.is_empty(), "bot {} has a model", bot.name);
        assert!(!bot.aifile.is_empty(), "bot {} has an aifile", bot.name);
        let spec = plan_add_bot(&bots, &bot.name, 4.0, "free", 0, None)
            .unwrap_or_else(|| panic!("plan_add_bot failed for '{}'", bot.name));
        assert_eq!(
            info_value(&spec.userinfo, "characterfile").as_deref(),
            Some(bot.aifile.as_str()),
            "bot {} characterfile matches aifile",
            bot.name
        );
        assert_eq!(
            info_value(&spec.userinfo, "model").as_deref(),
            Some(bot.model.as_str()),
            "bot {} model in userinfo",
            bot.name
        );
    }
}

#[test]
fn asset_real_q3a_arenas_load_and_match_metadata() {
    let Some(paks) = open_q3a_paks() else {
        return;
    };

    let arenas = ArenaRoster::load_from_pak_set(&paks).expect("load real Q3A arena roster");
    assert!(
        arenas.len() >= 30,
        "expected at least 30 real Q3A arenas, got {}",
        arenas.len()
    );

    let arena_gate = arenas.by_map("q3dm1").expect("q3dm1 present");
    assert_eq!(arena_gate.longname, "Arena Gate", "q3dm1 longname");
    assert_eq!(arena_gate.bots, vec!["ranger"], "q3dm1 bots");
    assert_eq!(arena_gate.fraglimit, Some(10), "q3dm1 fraglimit");
    assert!(arena_gate.supports_gametype("single"), "q3dm1 single");
    assert!(arena_gate.supports_gametype("ffa"), "q3dm1 ffa");
    assert!(arena_gate.supports_gametype("tourney"), "q3dm1 tourney");

    let temple = arenas.by_map("Q3DM7").expect("q3dm7 case-insensitive");
    assert_eq!(temple.longname, "Temple of Retribution", "q3dm7 longname");
    assert_eq!(
        temple.bots,
        vec!["daemia", "wrack", "grunt", "slash"],
        "q3dm7 bots"
    );
    assert_eq!(temple.fraglimit, Some(20), "q3dm7 fraglimit");
    assert!(temple.supports_gametype("team"), "q3dm7 supports team");

    let longest_yard = arenas.by_map("q3dm17").expect("q3dm17 present");
    assert_eq!(longest_yard.longname, "The Longest Yard", "q3dm17 longname");
    assert_eq!(
        longest_yard.bots,
        vec!["major", "sorlag", "doom"],
        "q3dm17 bots"
    );
    assert_eq!(longest_yard.fraglimit, Some(20), "q3dm17 fraglimit");
    assert!(longest_yard.supports_gametype("ffa"), "q3dm17 ffa");

    let powerstation = arenas.by_map("q3tourney1").expect("q3tourney1 present");
    assert_eq!(
        powerstation.longname, "Powerstation 0218",
        "q3tourney1 longname"
    );
    assert_eq!(powerstation.bots, vec!["sarge"], "q3tourney1 bots");
    assert!(powerstation.supports_gametype("tourney"), "q3tourney1");

    let dueling_keeps = arenas.by_map("q3ctf1").expect("q3ctf1 present");
    assert_eq!(dueling_keeps.longname, "Dueling Keeps", "q3ctf1 longname");
    assert!(dueling_keeps.supports_gametype("ctf"), "q3ctf1 ctf");
    assert!(!dueling_keeps.supports_gametype("single"), "q3ctf1 not sp");

    assert!(
        arenas.by_map("q3tourney6_ctf").is_some(),
        "scripts/q3tourney6_ctf.arena loaded"
    );
    assert!(
        arenas.by_map("pro-q3dm6").is_some(),
        "scripts/promaps.arena loaded"
    );
}

#[test]
fn asset_real_q3a_single_player_tiers_and_arena_bots() {
    let Some(paks) = open_q3a_paks() else {
        return;
    };

    let bots = BotRoster::load_from_pak_set(&paks).expect("load real Q3A bot roster");
    let arenas = ArenaRoster::load_from_pak_set(&paks).expect("load real Q3A arena roster");

    let tiers = arenas.single_player_tiers();
    assert_eq!(tiers.len(), 6, "Q3A SP ladder has 6 regular 4-map tiers");
    for (tier_idx, tier) in tiers.iter().enumerate() {
        assert_eq!(tier.len(), 4, "tier {tier_idx} has 4 arenas");
    }
    assert_eq!(tiers[0][0].map, "q3dm1", "tier 1 starts with q3dm1");
    assert_eq!(tiers[0][3].map, "q3tourney1", "tier 1 boss is q3tourney1");
    assert_eq!(tiers[5][1].map, "q3dm17", "tier 6 contains q3dm17");

    let training: &ArenaInfo = arenas.special_arena("training").expect("q3dm0 training");
    assert_eq!(training.map, "q3dm0", "training map is q3dm0");
    assert_eq!(training.bots, vec!["crash"], "training bot is Crash");

    let final_arena = arenas.special_arena("final").expect("q3tourney6 final");
    assert_eq!(final_arena.map, "q3tourney6", "final map is q3tourney6");
    assert_eq!(final_arena.bots, vec!["xaero"], "final boss is Xaero");

    for tier in &tiers {
        for arena in tier {
            let planned = plan_arena_bots(&bots, arena, 3.0);
            assert_eq!(
                planned.len(),
                arena.bots.len(),
                "every bot in arena '{}' resolves in BotRoster",
                arena.map
            );
            for (idx, spec) in planned.iter().enumerate() {
                let offset = i32::try_from(idx).expect("small bot count");
                let expected_delay = BOT_BEGIN_DELAY_BASE + offset * BOT_BEGIN_DELAY_INCREMENT;
                assert_eq!(
                    spec.delay_ms, expected_delay,
                    "staggered delay for bot {} in {}",
                    spec.name, arena.map
                );
            }
        }
    }
}
