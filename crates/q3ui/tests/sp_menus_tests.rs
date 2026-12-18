use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ioq3_q3ui::menus::{GameType, ItemState, MenuAction, MenuInputKey, MenuSound};
use ioq3_q3ui::qmenu::QMF_GRAYED;
use ioq3_q3ui::sp_menus::{
    ARENAS_PER_TIER, ActiveBotEntry, AddBotsMenuState, ArenaMedal, BASE_GAME_DESCRIPTION,
    BASE_GAME_DIR, BOTS_PER_PAGE, BotEntry, BotRole, BotTeam, DemoListEntry, DemosMenuState,
    ID_JOINBLUE, ID_JOINGAME, ID_JOINRED, ID_SPECTATE, ModEntry, ModsMenuState, NIGHTMARE_SOUND,
    RemoveBotsMenuState, SILENCE_SOUND, SpAwardCounts, SpLevelMenuState, SpPostgamePhase,
    SpPostgameState, SpSkillLevel, SpSkillMenuState, SpTier, TeamMenuChoice, TeamSelectMenuState,
    format_sp_scores_cvar, parse_bots_script, parse_sp_scores_cvar, record_arena_result,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

const REAL_PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";

const SYNTHETIC_SP_ARENAS: &[u8] = br#"
{
    map "q3dm1"
    bots "ranger"
    longname "Arena Gate"
    fraglimit 10
    type "single ffa tourney"
}
{
    map "q3dm2"
    bots "phobos"
    longname "House Of Pain"
    fraglimit 10
    type "single ffa tourney"
}
{
    map "q3dm3"
    bots "mynx orbb"
    longname "Arena Of Death"
    fraglimit 15
    type "single ffa"
}
{
    map "q3tourney1"
    bots "sarge"
    longname "Powerstation 0218"
    fraglimit 10
    type "single ffa tourney"
}
{
    map "q3dm4"
    bots "orbb bitterman grunt"
    longname "The Place Of Many Deaths"
    fraglimit 20
    type "single ffa"
}
{
    map "q3dm5"
    bots "hossman daemia"
    longname "The Forgotten Place"
    fraglimit 15
    type "single ffa"
}
{
    map "q3dm6"
    bots "orbb hossman daemia"
    longname "The Camping Grounds"
    fraglimit 20
    type "single ffa team"
}
{
    map "q3tourney2"
    bots "hunter"
    longname "The Proving Grounds"
    fraglimit 10
    type "single ffa tourney"
}
{
    map "q3dm0"
    bots "crash"
    longname "Introduction"
    special "Training"
    fraglimit 5
    type "single"
}
{
    map "q3tourney6"
    bots "xaero"
    longname "The Very End Of You"
    special "Final"
    fraglimit 10
    type "single ffa tourney"
}
{
    map "q3ctf1"
    longname "Dueling Keeps"
    type "ctf"
}
"#;

const SYNTHETIC_BOTS: &[u8] = br"
{
    name Xaero
    model xaero
    aifile bots/xaero_c.c
    arenaLord 1
}
{
    name Sarge
    model sarge
    aifile bots/sarge_c.c
    arenaLord 1
}
{
    name Visor
    model visor
    aifile bots/visor_c.c
}
{
    name Anarki
    funname ^1A^2n^3a^4r^5k^6i
    model anarki
    aifile bots/anarki_c.c
    arenaLord 1
}
{
    name Crash
    model crash
    aifile bots/crash_c.c
}
{
    name Ranger
    model ranger
    aifile bots/ranger_c.c
}
{
    name Orbb
    model orbb
    aifile bots/orbb_c.c
}
{
    name Grunt
    model grunt
    aifile bots/grunt_c.c
}
{
    name Slash
    model slash
    aifile bots/slash_c.c
}
";

fn open_real_pak_set() -> Option<PakSet> {
    let archive_path = Path::new(REAL_PAK0_PATH);
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !archive_path.exists() || !basedir.exists() {
        eprintln!(
            "skipping real pak0.pk3 test: {} not present",
            archive_path.display()
        );
        return None;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open PakSet at {}", basedir.display());
    };
    Some(paks)
}

// =============================================================================
// 1. Single-Player Scores, Medals, Skill, Awards & Tier Progression
// =============================================================================

#[test]
fn sp_skill_level_labels_cvar_mapping_and_cycling() {
    assert_eq!(
        SpSkillLevel::ICanWin.label(),
        "I Can Win",
        "skill 1 label should match ui_spskill.c"
    );
    assert_eq!(
        SpSkillLevel::BringItOn.label(),
        "Bring It On",
        "skill 2 label should match ui_spskill.c"
    );
    assert_eq!(
        SpSkillLevel::HurtMePlenty.label(),
        "Hurt Me Plenty",
        "skill 3 label should match ui_spskill.c"
    );
    assert_eq!(
        SpSkillLevel::Hardcore.label(),
        "Hardcore",
        "skill 4 label should match ui_spskill.c"
    );
    assert_eq!(
        SpSkillLevel::Nightmare.label(),
        "NIGHTMARE!",
        "skill 5 label should match ui_spskill.c"
    );

    for (idx, skill) in SpSkillLevel::ALL.iter().enumerate() {
        let Ok(expected) = i32::try_from(idx + 1) else {
            panic!("skill index fits in i32");
        };
        assert_eq!(
            skill.cvar_value(),
            expected,
            "skill cvar_value must equal 1..=5"
        );
        assert_eq!(
            SpSkillLevel::from_cvar(expected),
            Some(*skill),
            "from_cvar must round-trip valid skill levels"
        );
        assert_eq!(
            skill.scores_cvar_name(),
            format!("g_spScores{expected}"),
            "scores_cvar_name must match g_spScores1..5"
        );
        assert_eq!(
            skill.completion_shader(),
            format!("menu/art/level_complete{expected}"),
            "completion_shader must match ART_MAP_COMPLETE1..5"
        );
    }

    assert_eq!(
        SpSkillLevel::from_cvar(0),
        None,
        "skill 0 is out of range for from_cvar"
    );
    assert_eq!(
        SpSkillLevel::from_cvar(6),
        None,
        "skill 6 is out of range for from_cvar"
    );
    assert_eq!(
        SpSkillLevel::from_cvar_clamped(-3),
        SpSkillLevel::ICanWin,
        "negative skill clamps to ICanWin"
    );
    assert_eq!(
        SpSkillLevel::from_cvar_clamped(99),
        SpSkillLevel::Nightmare,
        "oversized skill clamps to Nightmare"
    );
    assert_eq!(
        SpSkillLevel::from_cvar_or_default(0),
        SpSkillLevel::BringItOn,
        "out-of-range skill falls back to BringItOn"
    );
    assert_eq!(
        SpSkillLevel::Nightmare.next(),
        SpSkillLevel::ICanWin,
        "next wraps from Nightmare to ICanWin"
    );
    assert_eq!(
        SpSkillLevel::ICanWin.prev(),
        SpSkillLevel::Nightmare,
        "prev wraps from ICanWin to Nightmare"
    );
}

#[test]
fn sp_scores_cvar_parse_format_and_medal_progression() {
    assert_eq!(
        parse_sp_scores_cvar(""),
        Vec::new(),
        "empty cvar yields no score entries"
    );
    assert_eq!(
        parse_sp_scores_cvar("\\l2\\3\\l0\\1\\l1\\2\\lbad\\1\\l3\\0\\l4\\9\\x5\\1\\L10\\4"),
        vec![(0, 1), (1, 2), (2, 3), (10, 4)],
        "parser extracts valid l<num> keys with ranks 1..=8 sorted by arena index"
    );
    assert_eq!(
        parse_sp_scores_cvar("l0\\2\\l0\\1"),
        vec![(0, 1)],
        "parser accepts missing leading backslash and deduplicates keys keeping last"
    );

    let formatted = format_sp_scores_cvar(&[(4, 2), (0, 1), (1, 3), (9, 0), (10, 9)]);
    assert_eq!(
        formatted, "\\l0\\1\\l1\\3\\l4\\2",
        "formatter emits sorted valid entries and drops invalid ranks"
    );
    assert_eq!(
        parse_sp_scores_cvar(&formatted),
        vec![(0, 1), (1, 3), (4, 2)],
        "parse and format round-trip identically"
    );

    let mut scores = Vec::new();
    assert_eq!(
        record_arena_result(&mut scores, 0, 9),
        ArenaMedal::None,
        "out-of-range rank 9 is ignored"
    );
    assert!(scores.is_empty(), "invalid rank must not mutate scores");

    assert_eq!(
        record_arena_result(&mut scores, 0, 4),
        ArenaMedal::None,
        "4th place earns no podium medal"
    );
    assert_eq!(scores, vec![(0, 4)], "4th place is recorded in scores");

    assert_eq!(
        record_arena_result(&mut scores, 0, 3),
        ArenaMedal::Bronze,
        "3rd place upgrades arena to Bronze"
    );
    assert_eq!(
        record_arena_result(&mut scores, 0, 2),
        ArenaMedal::Silver,
        "2nd place upgrades arena to Silver"
    );
    assert_eq!(
        record_arena_result(&mut scores, 0, 1),
        ArenaMedal::Gold,
        "1st place upgrades arena to Gold"
    );
    assert_eq!(
        record_arena_result(&mut scores, 0, 3),
        ArenaMedal::Gold,
        "worse subsequent finish must never regress Gold medal"
    );
    assert_eq!(
        scores,
        vec![(0, 1)],
        "best rank 1 must be preserved after worse finish"
    );
    assert_eq!(
        format_sp_scores_cvar(&scores),
        "\\l0\\1",
        "recorded scores serialize to exact Q3A info string"
    );
}

#[test]
fn sp_level_menu_initial_state_and_locked_tier_guard() {
    let mut menu = SpLevelMenuState::from_arenas_script(SYNTHETIC_SP_ARENAS);

    assert_eq!(
        menu.tier_count(),
        2,
        "synthetic arenas define 2 standard 4-map tiers"
    );
    assert_eq!(
        menu.all_tiers(),
        vec![
            SpTier::Training,
            SpTier::Tier(1),
            SpTier::Tier(2),
            SpTier::Final
        ],
        "tier list includes Training, Tier 1..2, and Final"
    );
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Training,
        "new campaign starts unlocked only at Training"
    );
    assert_eq!(
        menu.selected_tier(),
        SpTier::Training,
        "initial selection begins on Training"
    );
    assert_eq!(
        menu.build_sp_launch_command(),
        Some("spmap q3dm0\n".to_string()),
        "Training launches q3dm0 via spmap"
    );
    assert_eq!(
        menu.sp_selection_cvar(),
        Some(-4),
        "Training sets ui_spSelection to -4"
    );

    let Some(training_num) = menu.training_arena().map(|a| a.arena_num) else {
        panic!("synthetic arenas include training arena");
    };
    assert_eq!(
        training_num, 8,
        "training arena num follows 8 regular SP arenas"
    );

    // Viewing a locked tier is allowed, but launching is blocked (`ACCESS DENIED`).
    assert_eq!(
        menu.next_tier(),
        MenuSound::Move,
        "right arrow moves into locked Tier 1 for preview"
    );
    assert_eq!(
        menu.selected_tier(),
        SpTier::Tier(1),
        "selected tier updates to Tier 1"
    );
    assert!(
        !menu.is_tier_unlocked(SpTier::Tier(1)),
        "Tier 1 remains locked before winning Training"
    );
    assert_eq!(
        menu.build_sp_launch_command(),
        None,
        "locked tier must refuse to emit spmap command"
    );
    assert_eq!(
        menu.launch(),
        MenuAction::PlaySound(MenuSound::Buzz),
        "attempting to launch locked tier plays buzz"
    );

    // 2nd place on Training earns Silver but does NOT unlock Tier 1.
    assert_eq!(
        menu.record_result(SpSkillLevel::BringItOn, training_num, 2),
        ArenaMedal::Silver,
        "2nd place on Training earns Silver"
    );
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Training,
        "Silver on Training does not unlock Tier 1"
    );
}

#[test]
fn sp_level_menu_tier_unlocking_and_cvar_progression() {
    let mut menu = SpLevelMenuState::from_arenas_script(SYNTHETIC_SP_ARENAS);
    let Some(training_num) = menu.training_arena().map(|a| a.arena_num) else {
        panic!("synthetic arenas include training arena");
    };

    // 1st place on Training unlocks Tier 1.
    assert_eq!(
        menu.record_result(SpSkillLevel::BringItOn, training_num, 1),
        ArenaMedal::Gold,
        "1st place on Training earns Gold"
    );
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Tier(1),
        "Gold on Training unlocks Tier 1"
    );
    assert_eq!(
        menu.tier_completed(training_num),
        Some(0),
        "completing Training reports tier 0"
    );
    assert_eq!(
        menu.select_tier(SpTier::Tier(1)),
        MenuSound::Move,
        "moving to unlocked Tier 1 succeeds"
    );
    assert_eq!(
        menu.select_arena(3),
        MenuSound::Move,
        "selecting slot 3 in Tier 1 succeeds"
    );
    assert_eq!(
        menu.build_sp_launch_command(),
        Some("spmap q3tourney1\n".to_string()),
        "Tier 1 slot 3 launches q3tourney1"
    );

    // Beat 3 of 4 maps in Tier 1 -> Tier 2 still locked; 4th unlocks Tier 2.
    for arena_num in 0..3 {
        let _ = menu.record_result(SpSkillLevel::BringItOn, arena_num, 1);
    }
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Tier(1),
        "Tier 2 remains locked until all 4 maps of Tier 1 are won"
    );
    assert_eq!(
        menu.tier_completed(0),
        None,
        "incomplete Tier 1 does not report completion"
    );
    let _ = menu.record_result(SpSkillLevel::Hardcore, 3, 1);
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Tier(2),
        "winning all 4 maps in Tier 1 unlocks Tier 2"
    );
    assert_eq!(
        menu.tier_completed(3),
        Some(1),
        "completing Tier 1 reports tier 1"
    );

    // Load Tier 2 victories via cvar string -> unlocks Final.
    menu.load_scores_cvar(SpSkillLevel::HurtMePlenty, "\\l4\\1\\l5\\1\\l6\\1\\l7\\1");
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Final,
        "winning all standard tiers unlocks Final"
    );
    assert_eq!(
        menu.select_tier(SpTier::Final),
        MenuSound::Move,
        "selecting Final tier succeeds"
    );
    assert_eq!(
        menu.build_sp_launch_command(),
        Some("spmap q3tourney6\n".to_string()),
        "Final tier launches q3tourney6"
    );
    assert_eq!(
        menu.sp_selection_cvar(),
        Some(8),
        "Final tier sets ui_spSelection to num_tiers * ARENAS_PER_TIER"
    );
}

#[test]
fn sp_level_menu_cross_skill_scores_reset_and_unlock_all() {
    let mut menu = SpLevelMenuState::from_arenas_script(SYNTHETIC_SP_ARENAS);

    // Verify UI_GetBestScore cross-skill tie-break rules.
    let _ = menu.record_result(SpSkillLevel::BringItOn, 0, 1);
    let _ = menu.record_result(SpSkillLevel::Nightmare, 0, 1);
    assert_eq!(
        menu.best_score(0),
        Some((1, SpSkillLevel::Nightmare)),
        "equal best rank at higher skill updates best skill badge"
    );
    let _ = menu.record_result(SpSkillLevel::BringItOn, 1, 1);
    let _ = menu.record_result(SpSkillLevel::Nightmare, 1, 2);
    assert_eq!(
        menu.best_score(1),
        Some((1, SpSkillLevel::BringItOn)),
        "better rank on lower skill beats worse rank on higher skill"
    );

    menu.reset_progress();
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Training,
        "reset_progress locks campaign back to Training"
    );
    assert_eq!(
        menu.scores_cvar(SpSkillLevel::BringItOn),
        "",
        "reset_progress clears score cvars"
    );

    menu.unlock_all();
    assert_eq!(
        menu.tier_unlocked(),
        SpTier::Final,
        "unlock_all unlocks through Final tier"
    );
}

#[test]
fn sp_skill_menu_and_award_counts_round_trip() {
    let mut skill_menu = SpSkillMenuState::new("q3dm17", SpSkillLevel::BringItOn);
    assert_eq!(
        skill_menu.select_skill(SpSkillLevel::Hardcore),
        SILENCE_SOUND,
        "non-nightmare selection plays silence sound"
    );
    assert_eq!(
        skill_menu.skill_cvar_command(),
        "set g_spSkill 4\n",
        "skill cvar command reflects Hardcore (4)"
    );
    assert_eq!(
        skill_menu.select_skill(SpSkillLevel::Nightmare),
        NIGHTMARE_SOUND,
        "Nightmare selection plays nightmare announcer sound"
    );
    assert_eq!(
        skill_menu.fight_command(),
        "spmap q3dm17\n",
        "fight button launches target arena with spmap"
    );
    assert_eq!(
        skill_menu.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape pops skill menu"
    );

    let mut awards = SpAwardCounts::parse_cvar("\\a0\\1\\a1\\3\\a2\\2\\a3\\4\\a5\\1");
    assert_eq!(
        awards,
        SpAwardCounts {
            accuracy: 1,
            impressive: 3,
            excellent: 2,
            gauntlet: 4,
            perfect: 1,
        },
        "g_spAwards parses all five tracked award fields"
    );
    awards.record_match_awards(49, 2, 0, 1, 0);
    assert_eq!(
        awards.accuracy, 1,
        "accuracy below 50% does not increment accuracy award"
    );
    assert_eq!(awards.impressive, 5, "impressive count accumulates");
    assert_eq!(awards.gauntlet, 5, "gauntlet count accumulates");
    awards.record_match_awards(50, 0, 1, 0, 1);
    assert_eq!(
        awards.accuracy, 2,
        "accuracy >= 50% increments accuracy award by 1"
    );
    assert_eq!(awards.excellent, 3, "excellent count accumulates");
    assert_eq!(awards.perfect, 2, "perfect match increments perfect count");
    assert_eq!(
        SpAwardCounts::parse_cvar(&awards.format_cvar()),
        awards,
        "g_spAwards formatting round-trips cleanly"
    );
}

#[test]
fn sp_postgame_phases_and_cinematic_commands() {
    let mut postgame = SpPostgameState::new(3, 1, Some(1), 7);
    assert_eq!(
        postgame.phase(),
        SpPostgamePhase::Podium,
        "postgame starts in Podium phase"
    );
    assert_eq!(
        postgame.medal(),
        ArenaMedal::Gold,
        "1st place yields Gold medal"
    );
    assert_eq!(
        postgame.advance_phase(),
        Some("abort_podium\n"),
        "skipping Podium emits abort_podium command"
    );
    assert_eq!(
        postgame.phase(),
        SpPostgamePhase::Awards,
        "second phase is Awards"
    );
    assert_eq!(
        postgame.advance_phase(),
        None,
        "skipping Awards emits no command"
    );
    assert_eq!(
        postgame.phase(),
        SpPostgamePhase::Complete,
        "final phase is Complete"
    );
    assert_eq!(
        SpPostgameState::again_command(),
        "map_restart 0\n",
        "Replay emits map_restart 0"
    );
    assert_eq!(
        SpPostgameState::menu_command(),
        "disconnect; levelselect\n",
        "Menu emits disconnect; levelselect"
    );
    assert_eq!(
        postgame.cinematic_command(),
        Some("disconnect; cinematic tier2.RoQ\n".to_string()),
        "tier 1 completion triggers tier2.RoQ cinematic"
    );

    let final_postgame = SpPostgameState::new(25, 1, Some(7), 7);
    assert_eq!(
        final_postgame.cinematic_command(),
        Some("disconnect; cinematic end.RoQ\n".to_string()),
        "final tier completion triggers end.RoQ cinematic"
    );
}

// =============================================================================
// 2. Demos Browser (`ui_demo2.c`)
// =============================================================================

#[test]
fn demos_menu_parses_sorts_navigates_and_emits_play_command() {
    let mut demos = DemosMenuState::from_filenames(&[
        "demos/zebra.dm_68",
        "demos/four.dm_66",
        "demos/FOUR.DM_68",
        "demos/alpha.dm_68",
        "demos/legacy.dm3",
        "demos/readme.txt",
        "demos/bad.dm_abc",
        "demos/.dm_68",
        "demos/alpha.dm_68",
    ]);

    assert_eq!(
        demos.len(),
        4,
        "non-.dm_<digits> files and duplicates must be filtered out"
    );
    let filenames: Vec<&str> = demos
        .entries()
        .iter()
        .map(|entry| entry.filename.as_str())
        .collect();
    assert_eq!(
        filenames,
        vec!["alpha.dm_68", "four.dm_66", "FOUR.DM_68", "zebra.dm_68"],
        "demos must be sorted deterministically by name then numeric protocol"
    );
    assert_eq!(
        demos.play_command(),
        Some("demo \"alpha\"\n".to_string()),
        "initial selection plays alpha"
    );

    assert_eq!(
        demos.select_by_name("four"),
        Some(2),
        "select_by_name prefers highest numeric protocol when display names collide"
    );
    assert_eq!(
        demos.selected(),
        Some(&DemoListEntry {
            filename: "FOUR.DM_68".to_string(),
            display_name: "FOUR".to_string(),
            protocol: "68".to_string(),
        }),
        "selected entry reflects parsed filename, display_name, and protocol"
    );
    assert_eq!(
        demos.play_command(),
        Some("demo \"FOUR\"\n".to_string()),
        "play_command wraps display_name in quotes"
    );

    assert_eq!(
        demos.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down advances to zebra"
    );
    assert_eq!(
        demos.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Buzz),
        "Down at end of list buzzes"
    );
    assert_eq!(
        demos.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("demo \"zebra\"\n".to_string()),
        "Enter executes demo command for selected entry"
    );
    assert_eq!(
        demos.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape pops demos menu"
    );

    let empty = DemosMenuState::default();
    assert!(empty.is_empty(), "default demos list is empty");
    assert_eq!(
        empty.play_command(),
        None,
        "empty demos browser emits no play command"
    );
    assert_eq!(
        empty.play(),
        MenuAction::PlaySound(MenuSound::Buzz),
        "playing with no demos buzzes"
    );
}

// =============================================================================
// 3. Mods Browser (`ui_mods.c`)
// =============================================================================

#[test]
fn mods_menu_always_pins_baseq3_first_and_emits_fs_game_command() {
    let mut mods = ModsMenuState::new(vec![
        ModEntry {
            dir_name: "osp".to_string(),
            description: "OSP Tourney DM".to_string(),
        },
        ModEntry {
            dir_name: "baseq3".to_string(),
            description: "Duplicate Base".to_string(),
        },
        ModEntry {
            dir_name: "cpma".to_string(),
            description: "Challenge ProMode Arena".to_string(),
        },
        ModEntry {
            dir_name: "missionpack".to_string(),
            description: "Quake III: Team Arena".to_string(),
        },
    ]);

    assert_eq!(mods.len(), 4, "baseq3 plus 3 deduplicated extra mods");
    assert_eq!(
        mods.entries().first(),
        Some(&ModEntry {
            dir_name: BASE_GAME_DIR.to_string(),
            description: BASE_GAME_DESCRIPTION.to_string(),
        }),
        "baseq3 / Quake III Arena must always be entry 0"
    );
    assert_eq!(
        mods.load_mod_command(),
        "set fs_game baseq3; vid_restart\n",
        "baseq3 emits set fs_game baseq3; vid_restart"
    );

    let dirs: Vec<&str> = mods.entries().iter().map(|m| m.dir_name.as_str()).collect();
    assert_eq!(
        dirs,
        vec!["baseq3", "cpma", "missionpack", "osp"],
        "extra mods are sorted alphabetically after baseq3"
    );

    assert_eq!(
        mods.select_by_dir("missionpack"),
        Some(2),
        "select_by_dir locates missionpack"
    );
    assert_eq!(
        mods.load_mod_command(),
        "set fs_game missionpack; vid_restart\n",
        "missionpack emits set fs_game missionpack; vid_restart"
    );
    assert_eq!(
        mods.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("set fs_game missionpack; vid_restart\n".to_string()),
        "Enter activates selected mod"
    );
    assert_eq!(
        mods.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape pops mods menu"
    );
}

#[test]
fn mods_menu_scans_install_dir_description_and_pk3s() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!("ioq3_mods_test_{unique}"));
    let _ = fs::remove_dir_all(&root);

    let baseq3_dir = root.join("baseq3");
    let ta_dir = root.join("missionpack");
    let raw_pk3_dir = root.join("cpma");
    let empty_dir = root.join("ignored_empty");

    let setup_ok = fs::create_dir_all(&baseq3_dir).is_ok()
        && fs::create_dir_all(&ta_dir).is_ok()
        && fs::create_dir_all(&raw_pk3_dir).is_ok()
        && fs::create_dir_all(&empty_dir).is_ok()
        && fs::write(ta_dir.join("description.txt"), "Quake III: Team Arena\n").is_ok()
        && fs::write(raw_pk3_dir.join("z-cpma-pak.pk3"), b"PK").is_ok();
    assert!(setup_ok, "temporary mod directories must be created");

    let mods = ModsMenuState::from_install_dir(&root);
    let _ = fs::remove_dir_all(&root);

    assert_eq!(
        mods.entries(),
        &[
            ModEntry::baseq3(),
            ModEntry {
                dir_name: "cpma".to_string(),
                description: "cpma".to_string(),
            },
            ModEntry {
                dir_name: "missionpack".to_string(),
                description: "Quake III: Team Arena".to_string(),
            },
        ],
        "install dir scanner discovers baseq3, description.txt mods, and pk3-only mods"
    );
}

// =============================================================================
// 4. Team Selection (`ui_team.c`)
// =============================================================================

#[test]
fn team_select_menu_individual_modes_enable_join_game_and_spectate() {
    let mut ffa = TeamSelectMenuState::new(GameType::FreeForAll);
    assert_eq!(
        ffa.item_state(TeamMenuChoice::JoinRed),
        ItemState::Grayed,
        "JoinRed is grayed in FFA"
    );
    assert_eq!(
        ffa.item_state(TeamMenuChoice::JoinBlue),
        ItemState::Grayed,
        "JoinBlue is grayed in FFA"
    );
    assert_eq!(
        ffa.item_state(TeamMenuChoice::JoinGame),
        ItemState::Enabled,
        "JoinGame is enabled in FFA"
    );
    assert_eq!(
        ffa.item_state(TeamMenuChoice::Spectate),
        ItemState::Enabled,
        "Spectate is enabled in FFA"
    );
    assert_eq!(
        ffa.selected(),
        TeamMenuChoice::JoinGame,
        "initial FFA selection lands on first enabled item (JoinGame)"
    );
    assert_eq!(
        ffa.command_for(TeamMenuChoice::JoinRed),
        None,
        "disabled JoinRed emits no command in FFA"
    );
    assert_eq!(
        ffa.select(TeamMenuChoice::JoinBlue),
        MenuSound::Buzz,
        "selecting grayed JoinBlue buzzes in FFA"
    );
    assert_eq!(
        ffa.selected_command(),
        Some("cmd team free\n"),
        "JoinGame emits cmd team free"
    );
    assert_eq!(
        ffa.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down steps from JoinGame to Spectate"
    );
    assert_eq!(
        ffa.activate_selected(),
        MenuAction::ExecCommand("cmd team spectator\n".to_string()),
        "Spectate emits cmd team spectator"
    );
    assert_eq!(
        ffa.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down wraps around skipping grayed Red/Blue back to JoinGame"
    );
    assert_eq!(
        ffa.selected(),
        TeamMenuChoice::JoinGame,
        "wrap-around returns to JoinGame"
    );

    let tourney = TeamSelectMenuState::new(GameType::Tournament);
    assert!(
        !tourney.is_enabled(TeamMenuChoice::JoinRed)
            && !tourney.is_enabled(TeamMenuChoice::JoinBlue)
            && tourney.is_enabled(TeamMenuChoice::JoinGame)
            && tourney.is_enabled(TeamMenuChoice::Spectate),
        "Tournament enables JoinGame and Spectate only"
    );
    let sp = TeamSelectMenuState::from_gametype_cvar(2);
    assert!(
        !sp.is_enabled(TeamMenuChoice::JoinRed) && sp.is_enabled(TeamMenuChoice::JoinGame),
        "GT_SINGLE_PLAYER (2) disables Red/Blue and enables JoinGame"
    );
}

#[test]
fn team_select_menu_team_modes_enable_red_blue_and_spectate() {
    let mut ctf = TeamSelectMenuState::from_server_info(b"\\g_gametype\\4\\mapname\\q3ctf1");
    assert!(
        ctf.is_enabled(TeamMenuChoice::JoinRed)
            && ctf.is_enabled(TeamMenuChoice::JoinBlue)
            && !ctf.is_enabled(TeamMenuChoice::JoinGame)
            && ctf.is_enabled(TeamMenuChoice::Spectate),
        "CTF enables Red, Blue, and Spectate while graying JoinGame"
    );
    assert_eq!(
        ctf.selected_command(),
        Some("cmd team red\n"),
        "initial CTF selection emits cmd team red"
    );
    assert_eq!(
        ctf.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down moves to JoinBlue"
    );
    assert_eq!(
        ctf.selected_command(),
        Some("cmd team blue\n"),
        "JoinBlue emits cmd team blue"
    );
    assert_eq!(
        ctf.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down skips grayed JoinGame to Spectate"
    );
    assert_eq!(
        ctf.selected(),
        TeamMenuChoice::Spectate,
        "cursor skips grayed JoinGame"
    );
    assert_eq!(
        ctf.command_for(TeamMenuChoice::JoinGame),
        None,
        "grayed JoinGame emits no command in CTF"
    );

    let tdm = TeamSelectMenuState::new(GameType::TeamDeathmatch);
    assert!(
        tdm.is_enabled(TeamMenuChoice::JoinRed) && tdm.is_enabled(TeamMenuChoice::JoinBlue),
        "TDM enables Red and Blue"
    );

    let fw = ctf.to_menu_framework();
    assert_eq!(fw.items.len(), 4, "team MenuFramework has 4 items");
    assert_eq!(fw.items[0].common.id, ID_JOINRED, "slot 0 is ID_JOINRED");
    assert_eq!(fw.items[1].common.id, ID_JOINBLUE, "slot 1 is ID_JOINBLUE");
    assert_eq!(fw.items[2].common.id, ID_JOINGAME, "slot 2 is ID_JOINGAME");
    assert_eq!(fw.items[3].common.id, ID_SPECTATE, "slot 3 is ID_SPECTATE");
    assert_ne!(
        fw.items[2].common.flags & QMF_GRAYED,
        0,
        "JoinGame has QMF_GRAYED in CTF MenuFramework"
    );
}

// =============================================================================
// 5. Add / Remove Bot Menus (`ui_addbots.c`, `ui_removebots.c`)
// =============================================================================

#[test]
fn add_bots_menu_pagination_team_rules_and_commands() {
    let bots = parse_bots_script(SYNTHETIC_BOTS);
    assert_eq!(bots.len(), 9, "synthetic bots.txt parses 9 bots");

    // FFA mode: team locked to Free.
    let mut ffa_bots = AddBotsMenuState::from_bots_script(SYNTHETIC_BOTS, GameType::FreeForAll);
    assert_eq!(ffa_bots.len(), 9, "9 sorted bots loaded");
    assert_eq!(
        ffa_bots.page_count(),
        2,
        "9 bots at 7 per page span 2 pages"
    );
    assert_eq!(
        ffa_bots.visible_bots().len(),
        BOTS_PER_PAGE,
        "first page shows 7 bots"
    );
    assert_eq!(
        ffa_bots.selected_bot().map(|b| b.name.as_str()),
        Some("Anarki"),
        "alphabetical sort places Anarki first"
    );
    assert_eq!(
        ffa_bots.selected_bot().map(|b| b.role),
        Some(BotRole::ArenaLord),
        "Anarki arenaLord tag parses as BotRole::ArenaLord"
    );
    assert_eq!(
        ffa_bots.team(),
        BotTeam::Free,
        "FFA defaults bot team to Free"
    );
    assert_eq!(
        ffa_bots.set_team(BotTeam::Blue),
        MenuSound::Buzz,
        "FFA rejects Blue team selection"
    );
    assert_eq!(
        ffa_bots.cycle_team(),
        MenuSound::Buzz,
        "FFA team cycle buzzes because team selector is grayed"
    );
    assert_eq!(
        ffa_bots.add_bot_command(),
        Some("addbot Anarki 2 free 0\n".to_string()),
        "FFA addbot uses skill 2 and free team with 0 delay"
    );

    // Page navigation to page 1 (2 remaining bots: Visor, Xaero).
    assert_eq!(
        ffa_bots.next_page(),
        MenuSound::Move,
        "next_page advances to page 1"
    );
    assert_eq!(ffa_bots.current_page(), 1, "current page is 1");
    let page1_names: Vec<&str> = ffa_bots
        .visible_bots()
        .iter()
        .map(|b| b.name.as_str())
        .collect();
    assert_eq!(
        page1_names,
        vec!["Visor", "Xaero"],
        "second page shows remaining 2 sorted bots"
    );

    // Switch to TDM -> team snaps to Red and allows Blue.
    ffa_bots.set_gametype(GameType::TeamDeathmatch);
    assert_eq!(
        ffa_bots.team(),
        BotTeam::Red,
        "switching to TDM snaps Free team to Red"
    );
    assert_eq!(
        ffa_bots.cycle_team(),
        MenuSound::Move,
        "cycling team toggles Red to Blue"
    );
    assert_eq!(ffa_bots.team(), BotTeam::Blue, "team is now Blue");
    assert_eq!(
        ffa_bots.select_bot_by_name("sarge"),
        Some(5),
        "select_bot_by_name matches Sarge case-insensitively"
    );
    ffa_bots.set_skill(SpSkillLevel::Hardcore);
    assert_eq!(
        ffa_bots.add_bot_command(),
        Some("addbot Sarge 4 blue 0\n".to_string()),
        "TDM addbot emits addbot Sarge 4 blue 0"
    );
    assert_eq!(
        ffa_bots.add_bot_command_with_delay(1500),
        Some("addbot Sarge 4 blue 1500\n".to_string()),
        "staggered addbot supports custom delay"
    );

    // Empty bot roster returns None cleanly.
    let empty = AddBotsMenuState::new(Vec::<BotEntry>::new(), GameType::FreeForAll);
    assert!(empty.is_empty(), "empty AddBotsMenuState reports empty");
    assert_eq!(
        empty.add_bot_command(),
        None,
        "empty AddBotsMenuState emits no command"
    );
}

#[test]
fn remove_bots_menu_filters_configstrings_paginates_and_emits_clientkick() {
    let players: Vec<(usize, &[u8])> = vec![
        (0, b"\\n\\^2HumanPlayer\\t\\0"),
        (1, b"\\n\\^1Sarge\\skill\\4\\t\\1"),
        (2, b"\\n\\Visor\\skill\\3\\t\\2"),
        (3, b"\\n\\^3Xaero\\skill\\5\\t\\1"),
        (4, b"\\n\\Anarki\\skill\\4\\t\\2"),
        (5, b"\\n\\Slash\\skill\\3\\t\\1"),
        (6, b"\\n\\Klesk\\skill\\4\\t\\2"),
        (7, b"\\n\\Orbb\\skill\\2\\t\\1"),
        (8, b"\\n\\Doom\\skill\\4\\t\\2"),
    ];

    let mut menu = RemoveBotsMenuState::from_player_configstrings(&players);
    assert_eq!(
        menu.len(),
        8,
        "human client without skill key must be filtered out"
    );
    assert_eq!(
        menu.bots().first(),
        Some(&ActiveBotEntry {
            client_num: 1,
            name: "Sarge".to_string(),
        }),
        "color codes are stripped from bot names"
    );
    assert_eq!(
        menu.visible_bots().len(),
        BOTS_PER_PAGE,
        "first page shows 7 active bots"
    );
    assert_eq!(
        menu.kick_command(),
        Some("clientkick 1\n".to_string()),
        "initial selection kicks client 1"
    );

    assert_eq!(
        menu.select_by_client_num(8),
        Some(7),
        "selecting client 8 jumps to page 1"
    );
    assert_eq!(menu.current_page(), 1, "client 8 is on page 1");
    assert_eq!(
        menu.kick_command(),
        Some("clientkick 8\n".to_string()),
        "kick_command emits clientkick 8"
    );
    assert_eq!(
        menu.remove_selected(),
        Some("clientkick 8\n".to_string()),
        "remove_selected emits clientkick 8 and shrinks list"
    );
    assert_eq!(menu.len(), 7, "bot count drops to 7 after removal");
    assert_eq!(
        menu.current_page(),
        0,
        "removing sole bot on page 1 clamps back to page 0"
    );
    assert_eq!(
        menu.select_by_name("xaero"),
        Some(2),
        "select_by_name matches cleaned bot name case-insensitively"
    );
    assert_eq!(
        menu.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("clientkick 3\n".to_string()),
        "Enter emits clientkick 3 for Xaero"
    );

    let empty = RemoveBotsMenuState::default();
    assert_eq!(
        empty.kick_command(),
        None,
        "empty RemoveBotsMenuState emits no kick command"
    );
}

// =============================================================================
// 6. Real Quake III Arena pak0.pk3 / baseq3 Asset Tests
// =============================================================================

#[test]
fn real_pak_sp_level_menu_loads_training_six_tiers_and_final() {
    let Some(paks) = open_real_pak_set() else {
        return;
    };

    let sp = SpLevelMenuState::from_pak_set(&paks);
    let Some(training) = sp.training_arena() else {
        panic!("real arenas.txt must contain training arena q3dm0");
    };
    assert_eq!(
        training.entry.map, "q3dm0",
        "training arena map must be q3dm0"
    );
    assert_eq!(
        training.entry.longname, "Introduction",
        "training arena longname must be Introduction"
    );
    assert_eq!(
        training.arena_num, 24,
        "training arena num follows 24 regular single-player maps"
    );

    assert_eq!(
        sp.tier_count(),
        6,
        "real Quake III Arena campaign has 6 standard tiers"
    );
    for tier_num in 1..=6 {
        assert_eq!(
            sp.tier_arenas(SpTier::Tier(tier_num)).len(),
            ARENAS_PER_TIER,
            "tier {tier_num} must contain exactly 4 maps"
        );
    }

    let tier1_maps: Vec<&str> = sp
        .tier_arenas(SpTier::Tier(1))
        .iter()
        .map(|a| a.entry.map.as_str())
        .collect();
    assert_eq!(
        tier1_maps,
        vec!["q3dm1", "q3dm2", "q3dm3", "q3tourney1"],
        "Tier 1 must contain q3dm1, q3dm2, q3dm3, q3tourney1"
    );

    let tier6_maps: Vec<&str> = sp
        .tier_arenas(SpTier::Tier(6))
        .iter()
        .map(|a| a.entry.map.as_str())
        .collect();
    assert_eq!(
        tier6_maps,
        vec!["q3dm16", "q3dm17", "q3dm18", "q3dm19"],
        "Tier 6 must contain q3dm16, q3dm17, q3dm18, q3dm19"
    );

    let Some(final_arena) = sp.final_arena() else {
        panic!("real arenas.txt must contain final arena q3tourney6");
    };
    assert_eq!(
        final_arena.entry.map, "q3tourney6",
        "final arena map must be q3tourney6"
    );
    assert_eq!(
        final_arena.entry.longname, "The Very End Of You",
        "final arena longname must match arenas.txt"
    );
    assert_eq!(final_arena.arena_num, 25, "final arena num must be 25");
}

#[test]
fn real_pak_sp_level_menu_emits_spmap_across_unlocked_tiers() {
    let Some(paks) = open_real_pak_set() else {
        return;
    };

    let mut sp = SpLevelMenuState::from_pak_set(&paks);
    assert_eq!(
        sp.build_sp_launch_command(),
        Some("spmap q3dm0\n".to_string()),
        "initial unlocked training emits spmap q3dm0"
    );

    let _ = sp.record_result(SpSkillLevel::BringItOn, 24, 1);
    assert_eq!(
        sp.tier_unlocked(),
        SpTier::Tier(1),
        "beating q3dm0 unlocks Tier 1"
    );
    assert_eq!(
        sp.select_tier(SpTier::Tier(1)),
        MenuSound::Move,
        "moving to unlocked Tier 1 succeeds"
    );
    assert_eq!(
        sp.select_arena(3),
        MenuSound::Move,
        "selecting slot 3 (q3tourney1) succeeds"
    );
    assert_eq!(
        sp.build_sp_launch_command(),
        Some("spmap q3tourney1\n".to_string()),
        "Tier 1 slot 3 emits spmap q3tourney1"
    );

    sp.unlock_all();
    assert_eq!(
        sp.select_tier(SpTier::Final),
        MenuSound::Move,
        "Final tier selectable after unlock_all"
    );
    assert_eq!(
        sp.build_sp_launch_command(),
        Some("spmap q3tourney6\n".to_string()),
        "Final tier emits spmap q3tourney6"
    );
}

#[test]
fn real_pak_demos_menu_discovers_four_dm_68_and_emits_demo_command() {
    let Some(paks) = open_real_pak_set() else {
        return;
    };

    let mut demos = DemosMenuState::from_pak_set(&paks);
    assert!(
        !demos.is_empty(),
        "real baseq3 pak set must contain at least one .dm_* demo"
    );
    assert!(
        demos
            .entries()
            .iter()
            .any(|entry| entry.filename.eq_ignore_ascii_case("four.dm_68")
                && entry.display_name.eq_ignore_ascii_case("four")
                && entry.protocol == "68"),
        "real baseq3 pak set must discover demos/four.dm_68"
    );

    let selected = demos.select_by_name("four.dm_68");
    assert!(selected.is_some(), "four.dm_68 must be selectable by name");
    assert_eq!(
        demos.play_command(),
        Some("demo \"four\"\n".to_string()),
        "four.dm_68 emits demo \"four\""
    );

    let proto68 = DemosMenuState::from_pak_set_for_protocol(&paks, 68);
    assert!(
        proto68
            .entries()
            .iter()
            .any(|entry| entry.filename.eq_ignore_ascii_case("four.dm_68")),
        "protocol-68 filter discovers four.dm_68"
    );
}

#[test]
fn real_pak_add_bots_loads_bots_txt_and_emits_addbot_command() {
    let Some(paks) = open_real_pak_set() else {
        return;
    };

    let mut bots = AddBotsMenuState::from_pak_set(&paks, GameType::CaptureTheFlag);
    assert!(
        bots.len() >= 32,
        "real scripts/bots.txt must load at least 32 Quake III bots"
    );
    for expected in ["Sarge", "Visor", "Xaero", "Crash", "Anarki", "Orbb"] {
        assert!(
            bots.bots()
                .iter()
                .any(|bot| bot.name.eq_ignore_ascii_case(expected)),
            "real scripts/bots.txt must include bot {expected}"
        );
    }

    assert!(
        bots.select_bot_by_name("Sarge").is_some(),
        "Sarge must be selectable from real bots.txt"
    );
    bots.set_skill(SpSkillLevel::Hardcore);
    assert_eq!(
        bots.set_team(BotTeam::Blue),
        MenuSound::Move,
        "Blue team is selectable in Capture the Flag"
    );
    assert_eq!(
        bots.add_bot_command(),
        Some("addbot Sarge 4 blue 0\n".to_string()),
        "AddBotsMenuState emits exact addbot command for Sarge skill 4 blue"
    );
}

// =============================================================================
// 7. Additional Edge-Case & Navigation Coverage
// =============================================================================

#[test]
fn sp_level_menu_edge_cases_truncation_lookup_and_key_navigation() {
    // Empty arena script produces safe empty state.
    let empty = SpLevelMenuState::from_arenas_script(b"");
    assert_eq!(empty.tier_count(), 0, "empty script has 0 tiers");
    assert_eq!(empty.training_arena(), None, "empty script has no training");
    assert_eq!(empty.final_arena(), None, "empty script has no final");
    assert_eq!(
        empty.build_sp_launch_command(),
        None,
        "empty state emits no spmap command"
    );
    assert!(
        empty.tier_arenas(SpTier::Tier(0)).is_empty(),
        "0-based tier query safely returns empty slice"
    );

    // 5 regular SP maps -> trailing 1 map ignored to stay divisible by ARENAS_PER_TIER (4).
    let five_maps = br#"
        { map "m1" longname "One" type "single" }
        { map "m2" longname "Two" type "single" }
        { map "m3" longname "Three" type "single" }
        { map "m4" longname "Four" type "single" }
        { map "m5" longname "Five" type "single" }
    "#;
    let mut sp = SpLevelMenuState::from_arenas_script(five_maps);
    assert_eq!(
        sp.tier_count(),
        1,
        "5 regular SP maps truncate to 1 full tier of 4 maps"
    );
    assert_eq!(
        sp.tier_unlocked(),
        SpTier::Tier(1),
        "campaign without Training starts unlocked at Tier 1"
    );
    assert_eq!(
        sp.arena_by_map("M3").map(|a| a.arena_num),
        Some(2),
        "arena_by_map matches case-insensitively"
    );
    assert_eq!(
        sp.arena_by_number(2).map(|a| a.entry.map.as_str()),
        Some("m3"),
        "arena_by_number resolves level index 2"
    );
    assert_eq!(
        sp.arena_by_map("m5"),
        None,
        "trailing non-multiple-of-4 map is ignored"
    );
    assert_eq!(
        SpTier::Training.label(),
        "Training",
        "Training tier label is Training"
    );
    assert_eq!(SpTier::Tier(1).label(), "Tier 1", "Tier(1) label is Tier 1");
    assert_eq!(SpTier::Final.label(), "Final", "Final label is Final");

    // Keyboard navigation within Tier 1.
    assert_eq!(
        sp.handle_key(MenuInputKey::Up),
        MenuAction::PlaySound(MenuSound::Buzz),
        "Up at slot 0 buzzes"
    );
    assert_eq!(
        sp.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down moves from slot 0 to slot 1"
    );
    assert_eq!(
        sp.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("spmap m2\n".to_string()),
        "Enter launches selected unlocked map m2"
    );
    assert_eq!(
        sp.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape pops SP level menu"
    );
}

#[test]
fn mods_menu_truncates_long_names_caps_at_max_mods_and_defaults_to_baseq3() {
    let default_mods = ModsMenuState::default();
    assert_eq!(default_mods.len(), 1, "default mods menu has only baseq3");
    assert_eq!(
        default_mods.load_mod_command(),
        "set fs_game baseq3; vid_restart\n",
        "default mods menu loads baseq3"
    );

    let mut extra = Vec::new();
    for i in 0..80 {
        extra.push(ModEntry {
            dir_name: format!("mod_{i:02}_verylongdirectoryname"),
            description: String::new(),
        });
    }
    let mods = ModsMenuState::new(extra);
    assert_eq!(mods.len(), 64, "mods list is capped at MAX_MODS (64)");
    let Some(second) = mods.entries().get(1) else {
        panic!("second mod entry must exist");
    };
    assert_eq!(
        second.dir_name.len(),
        15,
        "mod directory names are truncated to 15 chars matching ui_mods.c"
    );
    assert_eq!(
        second.description, second.dir_name,
        "empty mod description falls back to dir_name"
    );
}

#[test]
fn bots_menus_handle_window_scrolling_and_full_removal() {
    let mut add = AddBotsMenuState::from_bots_script(SYNTHETIC_BOTS, GameType::TeamDeathmatch);
    // Navigate Down across all 9 bots using keyboard scrolling.
    for _ in 0..8 {
        assert_eq!(
            add.handle_key(MenuInputKey::Down),
            MenuAction::PlaySound(MenuSound::Move),
            "Down moves through visible slots and scrolls window"
        );
    }
    assert_eq!(
        add.selected_bot().map(|b| b.name.as_str()),
        Some("Xaero"),
        "8 Down steps land on 9th sorted bot Xaero"
    );
    assert_eq!(
        add.base_index(),
        2,
        "scrolling down 2 rows past 7-bot window sets base_index to 2"
    );
    assert_eq!(
        add.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Buzz),
        "Down at bottom of bot list buzzes"
    );

    let mut remove = RemoveBotsMenuState::new(vec![
        ActiveBotEntry {
            client_num: 2,
            name: "Sarge".to_string(),
        },
        ActiveBotEntry {
            client_num: 5,
            name: "Visor".to_string(),
        },
    ]);
    assert_eq!(
        remove.remove_selected(),
        Some("clientkick 2\n".to_string()),
        "removing first bot emits clientkick 2"
    );
    assert_eq!(
        remove.remove_selected(),
        Some("clientkick 5\n".to_string()),
        "removing last bot emits clientkick 5"
    );
    assert!(
        remove.is_empty(),
        "removing all active bots leaves list empty"
    );
    assert_eq!(
        remove.remove_selected(),
        None,
        "removing from empty list returns None"
    );
}
