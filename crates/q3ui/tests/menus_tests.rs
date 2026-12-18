use std::path::Path;

use ioq3_q3ui::gameinfo::{MAX_ARENAS, UiMemoryPool};
use ioq3_q3ui::menus::{
    ArenaEntry, ArenaList, BotAvailability, BotSkill, ConfirmChoice, ConfirmMenuState,
    ConnectionState, DemoMode, GameType, ID_CINEMATICS, ID_CONFIRM_NO, ID_DEMOS, ID_EXIT, ID_MODS,
    ID_MULTIPLAYER, ID_SETUP, ID_SINGLEPLAYER, ID_TEAMARENA, InGameMenuItemId, InGameMenuState,
    ItemState, MAIN_MENU_START_Y, MAIN_MENU_VERTICAL_SPACING, MAX_CAPTURE_LIMIT, MAX_MAPSPERPAGE,
    MAX_MENUDEPTH, MAX_SERVER_LIMIT, MainEscapePolicy, MainMenuItemId, MainMenuState, MenuAction,
    MenuId, MenuInputKey, MenuSound, MenuStack, MenuStackError, ServerBrowserState,
    ServerGameTypeFilter, ServerHosting, ServerListEntry, ServerSortKey, ServerSource,
    ServerVisibility, StartServerFocus, StartServerMenuState, TeamArenaPresence, gametype_bits,
};
use ioq3_q3ui::qmenu::{
    K_DOWNARROW, K_ENTER, K_ESCAPE, K_LEFTARROW, K_MOUSE1, K_RIGHTARROW, K_TAB, K_UPARROW,
    MENU_BUZZ_SOUND, MENU_IN_SOUND, MENU_MOVE_SOUND, MENU_OUT_SOUND,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

const SYNTHETIC_ARENAS: &[u8] = br#"
    {
        map "q3dm1"
        longname "Arena Gate"
        bots "ranger"
        fraglimit 10
        type "single ffa tourney"
    }
    {
        map "q3dm2"
        longname "House Of Pain"
        type "single ffa"
    }
    {
        map "q3dm3"
        longname "Arena Of Death"
        type "single ffa"
    }
    {
        map "q3dm4"
        longname "The Place Of Many Deaths"
        type "single ffa"
    }
    {
        map "q3dm17"
        longname "The Longest Yard"
        bots "major sorlag doom"
        fraglimit 20
        type "single ffa"
    }
    {
        map "q3dm0"
        longname "Introduction"
        special "Training"
        type "single"
    }
    {
        map "q3ctf1"
        longname "Dueling Keeps"
        type "ctf"
    }
    {
        map "q3ctf2"
        longname "Troubled Waters"
        type "ctf"
    }
"#;

fn load_real_arenas_txt() -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!(
            "skipping real pak0.pk3 arenas.txt test: {} not present",
            basedir.display()
        );
        return None;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open PakSet at {}", basedir.display());
    };
    let Ok(Some(bytes)) = paks.read_file("scripts/arenas.txt") else {
        panic!("scripts/arenas.txt missing in {}", basedir.display());
    };
    Some(bytes)
}

fn sample_servers() -> Vec<ServerListEntry> {
    vec![
        ServerListEntry {
            address: "198.51.100.10:27960".to_string(),
            hostname: "Zulu Fraghouse".to_string(),
            mapname: "q3dm17".to_string(),
            num_clients: 8,
            max_clients: 8,
            ping_ms: 45,
            gametype: GameType::FreeForAll,
            min_ping: 0,
            max_ping: 0,
        },
        ServerListEntry {
            address: "198.51.100.20:27960".to_string(),
            hostname: "alpha Arena".to_string(),
            mapname: "q3ctf1".to_string(),
            num_clients: 0,
            max_clients: 16,
            ping_ms: 45,
            gametype: GameType::CaptureTheFlag,
            min_ping: 0,
            max_ping: 0,
        },
        ServerListEntry {
            address: "198.51.100.30:27960".to_string(),
            hostname: "Bravo Duel".to_string(),
            mapname: "q3tourney4".to_string(),
            num_clients: 1,
            max_clients: 2,
            ping_ms: 22,
            gametype: GameType::Tournament,
            min_ping: 0,
            max_ping: 0,
        },
        ServerListEntry::from_info_string(
            "198.51.100.40:27960",
            b"\\hostname\\^1Charlie ^7TDM\\mapname\\q3dm6\\clients\\6\\sv_maxclients\\12\\gametype\\3",
            80,
        ),
    ]
}

#[test]
fn menu_stack_push_pop_dedup_and_max_depth() {
    let mut stack = MenuStack::new();
    assert_eq!(stack.depth(), 0, "fresh stack should be empty");
    assert_eq!(stack.active_menu(), None, "empty stack has no active menu");
    assert!(!stack.is_fullscreen(), "empty stack is not fullscreen");
    assert_eq!(stack.pop(), None, "popping empty stack returns None");

    let eight = [
        MenuId::Main,
        MenuId::SinglePlayer,
        MenuId::StartServer,
        MenuId::ServerBrowser,
        MenuId::Setup,
        MenuId::Demos,
        MenuId::Cinematics,
        MenuId::Mods,
    ];
    assert_eq!(eight.len(), MAX_MENUDEPTH, "fixture matches MAX_MENUDEPTH");

    for (idx, menu) in eight.iter().copied().enumerate() {
        assert_eq!(
            stack.push(menu),
            Ok(()),
            "pushing menu {menu:?} at depth {idx} should succeed"
        );
        assert_eq!(stack.depth(), idx + 1, "stack depth after pushing {menu:?}");
        assert_eq!(
            stack.active_menu(),
            Some(menu),
            "active menu should be newly pushed {menu:?}"
        );
    }

    assert_eq!(
        stack.push(MenuId::ConfirmQuit),
        Err(MenuStackError::Overflow),
        "pushing 9th distinct menu must overflow MAX_MENUDEPTH"
    );
    assert_eq!(
        stack.depth(),
        MAX_MENUDEPTH,
        "overflow must leave stack depth unchanged"
    );
    assert_eq!(
        stack.active_menu(),
        Some(MenuId::Mods),
        "overflow must preserve previous active menu"
    );

    assert_eq!(
        stack.push(MenuId::StartServer),
        Ok(()),
        "re-pushing stacked menu should unwind without overflowing"
    );
    assert_eq!(
        stack.entries(),
        &[MenuId::Main, MenuId::SinglePlayer, MenuId::StartServer],
        "stack should unwind to the re-pushed entry"
    );

    assert_eq!(
        stack.pop(),
        Some(MenuId::StartServer),
        "first pop should return top menu"
    );
    assert_eq!(
        stack.active_menu(),
        Some(MenuId::SinglePlayer),
        "previous menu becomes active after pop"
    );

    stack.force_off();
    assert_eq!(stack.depth(), 0, "force_off clears the entire stack");
    assert_eq!(stack.active_menu(), None, "force_off clears active menu");
}

#[test]
fn menu_stack_fullscreen_semantics() {
    let mut disconnected = MenuStack::with_connection(ConnectionState::Disconnected);
    assert!(
        !disconnected.is_fullscreen(),
        "empty disconnected stack is not fullscreen"
    );

    for fullscreen_menu in [
        MenuId::Main,
        MenuId::SinglePlayer,
        MenuId::StartServer,
        MenuId::ServerBrowser,
        MenuId::Setup,
        MenuId::Demos,
        MenuId::ConfirmQuit,
        MenuId::ConfirmDisconnect,
    ] {
        disconnected.force_off();
        assert_eq!(
            disconnected.push(fullscreen_menu),
            Ok(()),
            "pushing {fullscreen_menu:?} should succeed"
        );
        assert!(
            disconnected.is_fullscreen(),
            "{fullscreen_menu:?} should be fullscreen when disconnected"
        );
    }

    let mut connected = MenuStack::with_connection(ConnectionState::Connected);
    for overlay_menu in [
        MenuId::InGame,
        MenuId::TeamSelect,
        MenuId::AddBots,
        MenuId::ConfirmQuit,
        MenuId::ConfirmDisconnect,
    ] {
        connected.force_off();
        assert_eq!(
            connected.push(overlay_menu),
            Ok(()),
            "pushing {overlay_menu:?} should succeed"
        );
        assert!(
            !connected.is_fullscreen(),
            "{overlay_menu:?} should be non-fullscreen overlay when connected"
        );
    }

    connected.force_off();
    assert_eq!(
        connected.push(MenuId::Setup),
        Ok(()),
        "pushing Setup while connected should succeed"
    );
    assert!(
        connected.is_fullscreen(),
        "Setup remains fullscreen even when connected"
    );
}

#[test]
fn menu_stack_escape_on_main_disconnected() {
    let mut stay_stack = MenuStack::with_connection(ConnectionState::Disconnected)
        .with_main_escape_policy(MainEscapePolicy::StayOnMain);
    assert_eq!(
        stay_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Push(MenuId::Main),
        "Escape on empty disconnected stack brings up Main"
    );
    assert_eq!(
        stay_stack.handle_key(MenuInputKey::Escape),
        MenuAction::None,
        "Escape on Main while disconnected (StayOnMain) must not leave Main"
    );
    assert_eq!(
        stay_stack.active_menu(),
        Some(MenuId::Main),
        "Main remains active after Escape"
    );
    assert_eq!(
        stay_stack.apply_action(MenuAction::Pop),
        MenuAction::None,
        "apply_action(Pop) guards against dismissing disconnected Main"
    );

    assert_eq!(
        stay_stack.push(MenuId::Setup),
        Ok(()),
        "push Setup over Main"
    );
    assert_eq!(
        stay_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape on Setup pops back to Main"
    );
    assert_eq!(
        stay_stack.active_menu(),
        Some(MenuId::Main),
        "Main is restored after popping Setup"
    );

    let mut prompt_stack = MenuStack::with_connection(ConnectionState::Disconnected)
        .with_main_escape_policy(MainEscapePolicy::PromptQuit);
    assert_eq!(
        prompt_stack.push(MenuId::Main),
        Ok(()),
        "push Main onto prompt stack"
    );
    assert_eq!(
        prompt_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Push(MenuId::ConfirmQuit),
        "Escape on Main with PromptQuit opens ConfirmQuit"
    );
    assert_eq!(
        prompt_stack.entries(),
        &[MenuId::Main, MenuId::ConfirmQuit],
        "ConfirmQuit is stacked above Main"
    );
    assert_eq!(
        prompt_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape on ConfirmQuit cancels back to Main"
    );
    assert_eq!(
        prompt_stack.entries(),
        &[MenuId::Main],
        "Main remains active after cancelling ConfirmQuit"
    );
}

#[test]
fn menu_stack_escape_on_ingame_connected() {
    let mut ingame_stack = MenuStack::with_connection(ConnectionState::Connected);
    assert_eq!(
        ingame_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Push(MenuId::InGame),
        "Escape while connected with no menu opens InGame"
    );
    assert_eq!(
        ingame_stack.push(MenuId::ConfirmQuit),
        Ok(()),
        "push ConfirmQuit over InGame"
    );
    assert_eq!(
        ingame_stack.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape on ConfirmQuit returns to InGame"
    );
    assert_eq!(
        ingame_stack.active_menu(),
        Some(MenuId::InGame),
        "InGame is active again"
    );
    assert_eq!(
        ingame_stack.handle_key(MenuInputKey::Escape),
        MenuAction::ForceOff,
        "Escape on InGame clears the menu and resumes play"
    );
    assert_eq!(
        ingame_stack.active_menu(),
        None,
        "stack is empty after dismissing InGame"
    );
}

#[test]
fn main_menu_standard_items_layout_and_navigation() {
    let mut menu = MainMenuState::new();
    let expected = [
        (
            MainMenuItemId::SinglePlayer,
            ID_SINGLEPLAYER,
            "SINGLE PLAYER",
            MenuAction::Push(MenuId::SinglePlayer),
        ),
        (
            MainMenuItemId::Multiplayer,
            ID_MULTIPLAYER,
            "MULTIPLAYER",
            MenuAction::Push(MenuId::ServerBrowser),
        ),
        (
            MainMenuItemId::Setup,
            ID_SETUP,
            "SETUP",
            MenuAction::Push(MenuId::Setup),
        ),
        (
            MainMenuItemId::Demos,
            ID_DEMOS,
            "DEMOS",
            MenuAction::Push(MenuId::Demos),
        ),
        (
            MainMenuItemId::Cinematics,
            ID_CINEMATICS,
            "CINEMATICS",
            MenuAction::Push(MenuId::Cinematics),
        ),
        (
            MainMenuItemId::Mods,
            ID_MODS,
            "MODS",
            MenuAction::Push(MenuId::Mods),
        ),
        (
            MainMenuItemId::Exit,
            ID_EXIT,
            "EXIT",
            MenuAction::Push(MenuId::ConfirmQuit),
        ),
    ];

    assert_eq!(
        menu.items().len(),
        expected.len(),
        "standard Q3A main menu has 7 entries"
    );

    for (idx, (item_id, raw_id, label, expected_action)) in expected.iter().enumerate() {
        let entry = &menu.items()[idx];
        let expected_y =
            MAIN_MENU_START_Y + i32::try_from(idx).unwrap_or(0) * MAIN_MENU_VERTICAL_SPACING;
        assert_eq!(entry.item, *item_id, "item variant at slot {idx}");
        assert_eq!(entry.item.id(), *raw_id, "C ID at slot {idx}");
        assert_eq!(entry.label, *label, "label at slot {idx}");
        assert_eq!(entry.x, 320, "centered X at slot {idx}");
        assert_eq!(
            entry.y, expected_y,
            "vertical spacing matches MAIN_MENU_VERTICAL_SPACING at slot {idx}"
        );
        assert_eq!(menu.cursor(), idx, "cursor should point at slot {idx}");
        assert_eq!(
            menu.handle_key(MenuInputKey::Enter),
            *expected_action,
            "Enter on {label} should dispatch expected action"
        );
        assert_eq!(
            menu.handle_key(MenuInputKey::Mouse1),
            *expected_action,
            "Mouse1 on {label} should dispatch expected action"
        );
        assert_eq!(
            menu.handle_key(MenuInputKey::Down),
            MenuAction::PlaySound(MenuSound::Move),
            "Down moves cursor from slot {idx}"
        );
    }

    assert_eq!(
        menu.cursor(),
        0,
        "Down wraps from Exit back to SinglePlayer"
    );
    assert_eq!(
        menu.handle_key(MenuInputKey::Up),
        MenuAction::PlaySound(MenuSound::Move),
        "Up from index 0 wraps to last item"
    );
    assert_eq!(
        menu.selected_item().map(|e| e.item),
        Some(MainMenuItemId::Exit),
        "Up wrap lands on Exit"
    );
    assert_eq!(
        menu.handle_key(MenuInputKey::Escape),
        MenuAction::None,
        "Escape inside MainMenuState does not pop Main"
    );
}

#[test]
fn main_menu_demo_team_arena_and_framework() {
    let menu = MainMenuState::new();
    let framework = menu.to_menu_framework();
    assert!(framework.fullscreen, "main menu framework is fullscreen");
    assert!(framework.show_logo, "main menu framework shows Q3A logo");
    assert!(framework.wrap_around, "main menu framework wraps around");
    assert_eq!(
        framework.items.len(),
        7,
        "framework mirrors all 7 standard main menu items"
    );

    let demo_menu = MainMenuState::with_options(DemoMode::Demo, TeamArenaPresence::Present);
    assert!(
        demo_menu
            .items()
            .iter()
            .all(|e| e.item != MainMenuItemId::Mods && e.item != MainMenuItemId::TeamArena),
        "demo build omits Mods and Team Arena"
    );

    let mut ta_menu = MainMenuState::with_options(DemoMode::Full, TeamArenaPresence::Present);
    assert_eq!(
        ta_menu.select_by_id(MainMenuItemId::TeamArena),
        Some(MenuSound::Move),
        "Team Arena entry should be selectable when present"
    );
    assert_eq!(
        ta_menu.selected_item().map(|e| e.item.id()),
        Some(ID_TEAMARENA),
        "Team Arena ID matches ID_TEAMARENA"
    );
    assert_eq!(
        ta_menu.activate_selected(),
        MenuAction::ExecCommand("set fs_game missionpack; vid_restart;\n".to_string()),
        "Team Arena launches missionpack vid_restart command"
    );
}

#[test]
fn ingame_menu_resume_restart_and_leave_arena() {
    let mut stack = MenuStack::with_connection(ConnectionState::Connected);
    assert_eq!(
        stack.push(MenuId::InGame),
        Ok(()),
        "open InGame menu while connected"
    );
    assert!(!stack.is_fullscreen(), "InGame menu is an overlay");

    let mut ingame = InGameMenuState::new();
    assert_eq!(
        ingame.selected_item().map(|e| e.item),
        Some(InGameMenuItemId::ResumeGame),
        "initial selection starts at Resume Game"
    );

    let resume_action = ingame.handle_key(MenuInputKey::Enter);
    assert_eq!(
        resume_action,
        MenuAction::ForceOff,
        "Resume Game emits ForceOff"
    );
    assert_eq!(
        stack.apply_action(resume_action),
        MenuAction::ForceOff,
        "applying ForceOff clears stack"
    );
    assert_eq!(
        stack.active_menu(),
        None,
        "stack is empty after Resume Game"
    );

    let checks = [
        (
            InGameMenuItemId::Team,
            MenuAction::Push(MenuId::TeamSelect),
            "Team item pushes TeamSelect",
        ),
        (
            InGameMenuItemId::Setup,
            MenuAction::Push(MenuId::Setup),
            "Setup item pushes Setup",
        ),
        (
            InGameMenuItemId::AddBots,
            MenuAction::Push(MenuId::AddBots),
            "Add Bots item pushes AddBots",
        ),
        (
            InGameMenuItemId::RestartArena,
            MenuAction::ExecCommand("map_restart 0\n".to_string()),
            "Restart Arena emits map_restart 0",
        ),
        (
            InGameMenuItemId::LeaveArena,
            MenuAction::ExecCommand("disconnect\n".to_string()),
            "Leave Arena emits disconnect",
        ),
    ];

    for (item, expected_action, msg) in checks {
        assert_eq!(
            ingame.select_by_id(item),
            Some(MenuSound::Move),
            "selecting {item:?}"
        );
        assert_eq!(
            ingame.handle_key(MenuInputKey::Enter),
            expected_action,
            "{msg}"
        );
    }
}

#[test]
fn ingame_menu_exit_to_confirm_quit_yes_flow() {
    let mut stack = MenuStack::with_connection(ConnectionState::Connected);
    assert_eq!(stack.push(MenuId::InGame), Ok(()), "open InGame menu");

    let mut ingame = InGameMenuState::new();
    assert_eq!(
        ingame.select_by_id(InGameMenuItemId::ExitGame),
        Some(MenuSound::Move),
        "select Exit Game"
    );
    let exit_action = ingame.handle_key(MenuInputKey::Enter);
    assert_eq!(
        exit_action,
        MenuAction::Push(MenuId::ConfirmQuit),
        "Exit Game pushes ConfirmQuit"
    );
    assert_eq!(
        stack.apply_action(exit_action),
        MenuAction::Push(MenuId::ConfirmQuit),
        "ConfirmQuit pushed onto stack"
    );
    assert_eq!(
        stack.entries(),
        &[MenuId::InGame, MenuId::ConfirmQuit],
        "ConfirmQuit sits atop InGame"
    );
    assert!(
        !stack.is_fullscreen(),
        "ConfirmQuit over InGame remains non-fullscreen"
    );

    let mut confirm = ConfirmMenuState::exit_game(stack.connection());
    assert_eq!(confirm.question(), "EXIT GAME?", "prompt text matches Q3A");
    assert_eq!(
        confirm.selected(),
        ConfirmChoice::No,
        "ConfirmQuit defaults cursor to NO"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Left),
        MenuAction::PlaySound(MenuSound::Move),
        "Left toggles ConfirmQuit from NO to YES"
    );
    assert_eq!(
        confirm.selected(),
        ConfirmChoice::Yes,
        "YES is now selected"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("quit\n".to_string()),
        "confirming YES emits quit command"
    );
}

#[test]
fn ingame_menu_remote_client_grays_and_skips_host_only_items() {
    let mut remote =
        InGameMenuState::with_context(ServerHosting::RemoteClient, BotAvailability::Enabled);
    let grayed: Vec<InGameMenuItemId> = remote
        .items()
        .iter()
        .filter(|e| e.state == ItemState::Grayed)
        .map(|e| e.item)
        .collect();
    assert_eq!(
        grayed,
        vec![InGameMenuItemId::AddBots, InGameMenuItemId::RestartArena],
        "remote client grays out Add Bots and Restart Arena"
    );
    assert_eq!(
        remote.select_by_id(InGameMenuItemId::RestartArena),
        None,
        "grayed item cannot be selected directly"
    );

    assert_eq!(
        remote.select_by_id(InGameMenuItemId::Setup),
        Some(MenuSound::Move),
        "focus Setup"
    );
    assert_eq!(
        remote.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down from Setup advances past grayed items"
    );
    assert_eq!(
        remote.selected_item().map(|e| e.item),
        Some(InGameMenuItemId::LeaveArena),
        "cursor skips AddBots and RestartArena to reach LeaveArena"
    );
    assert_eq!(
        remote.handle_key(MenuInputKey::Up),
        MenuAction::PlaySound(MenuSound::Move),
        "Up from LeaveArena skips grayed items back to Setup"
    );
    assert_eq!(
        remote.selected_item().map(|e| e.item),
        Some(InGameMenuItemId::Setup),
        "Up lands back on Setup"
    );

    let framework = remote.to_menu_framework();
    assert!(!framework.fullscreen, "in-game framework is not fullscreen");
    assert_eq!(framework.items.len(), 7, "in-game framework has 7 items");
}

#[test]
fn confirm_menu_keys_shortcuts_and_defaults() {
    let mut confirm = ConfirmMenuState::exit_game(ConnectionState::Disconnected);
    assert!(
        confirm.is_fullscreen(),
        "disconnected confirm menu is fullscreen"
    );
    assert_eq!(
        confirm.selected(),
        ConfirmChoice::No,
        "default choice is NO"
    );
    assert!(
        confirm.slash_x() > 250 && confirm.slash_x() < 390,
        "slash X coordinate should sit near virtual screen center"
    );

    assert_eq!(
        confirm.handle_key(MenuInputKey::Enter),
        MenuAction::Pop,
        "Enter on default NO emits Pop"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Right),
        MenuAction::PlaySound(MenuSound::Move),
        "Right toggles selection"
    );
    assert_eq!(confirm.selected(), ConfirmChoice::Yes, "toggled to YES");
    assert_eq!(
        confirm.handle_key(MenuInputKey::Left),
        MenuAction::PlaySound(MenuSound::Move),
        "Left toggles selection back"
    );
    assert_eq!(confirm.selected(), ConfirmChoice::No, "toggled back to NO");

    assert_eq!(
        confirm.handle_key(MenuInputKey::Char('y')),
        MenuAction::ExecCommand("quit\n".to_string()),
        "lowercase 'y' confirms quit"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Char('Y')),
        MenuAction::ExecCommand("quit\n".to_string()),
        "uppercase 'Y' confirms quit"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Char('n')),
        MenuAction::Pop,
        "lowercase 'n' cancels dialog"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Char('N')),
        MenuAction::Pop,
        "uppercase 'N' cancels dialog"
    );
    assert_eq!(
        confirm.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape cancels dialog"
    );

    let framework = confirm.to_menu_framework();
    assert_eq!(
        framework.item_at_cursor().map(|i| i.common.id),
        Some(ID_CONFIRM_NO),
        "framework cursor matches selected NO choice"
    );

    let mut disc = ConfirmMenuState::disconnect(ConnectionState::Connected);
    assert!(!disc.is_fullscreen(), "connected confirm is overlay");
    assert_eq!(
        disc.handle_key(MenuInputKey::Char('Y')),
        MenuAction::ExecCommand("disconnect\n".to_string()),
        "disconnect confirm emits disconnect command"
    );
}

#[test]
fn start_server_synthetic_pagination_and_selection() {
    let mut menu = StartServerMenuState::from_arenas_script(SYNTHETIC_ARENAS);
    assert_eq!(
        menu.gametype(),
        GameType::FreeForAll,
        "initial gametype is Free For All"
    );
    assert_eq!(
        menu.filtered_count(),
        6,
        "FFA matches ffa and single-tagged arenas"
    );
    assert_eq!(
        menu.max_pages(),
        2,
        "6 maps across MAX_MAPSPERPAGE=4 yields 2 pages"
    );
    assert_eq!(
        menu.current_page_maps().len(),
        MAX_MAPSPERPAGE,
        "first page has 4 maps"
    );
    assert_eq!(
        menu.prev_page(),
        MenuSound::Buzz,
        "prev_page at page 0 buzzes"
    );
    assert_eq!(
        menu.next_page(),
        MenuSound::Move,
        "next_page advances to page 1"
    );
    assert_eq!(menu.page(), 1, "current page is 1");
    assert_eq!(
        menu.current_page_maps()
            .iter()
            .map(|a| a.map.as_str())
            .collect::<Vec<_>>(),
        vec!["q3dm17", "q3dm0"],
        "page 1 lists remaining 2 FFA maps"
    );
    assert_eq!(
        menu.next_page(),
        MenuSound::Buzz,
        "next_page past final page buzzes"
    );

    assert_eq!(
        menu.select_page_slot(0),
        MenuSound::Move,
        "slot 0 on page 1 selects q3dm17"
    );
    assert_eq!(
        menu.selected_map().map(|a| a.map.as_str()),
        Some("q3dm17"),
        "selected map is q3dm17"
    );
    assert_eq!(
        menu.select_page_slot(3),
        MenuSound::Buzz,
        "out-of-range slot on partial last page buzzes"
    );
}

#[test]
fn start_server_limits_skill_ctf_and_empty_list() {
    let mut menu = StartServerMenuState::from_arenas_script(SYNTHETIC_ARENAS);
    assert!(
        menu.select_map_by_name("q3dm17").is_some(),
        "select q3dm17 by name"
    );

    menu.set_fraglimit(5000);
    assert_eq!(
        menu.fraglimit(),
        MAX_SERVER_LIMIT,
        "fraglimit clamps to MAX_SERVER_LIMIT"
    );
    menu.set_fraglimit(25);
    menu.set_timelimit(15);
    menu.set_capturelimit(500);
    assert_eq!(
        menu.capturelimit(),
        MAX_CAPTURE_LIMIT,
        "capturelimit clamps to MAX_CAPTURE_LIMIT"
    );
    menu.set_focus(StartServerFocus::BotSkill);
    assert_eq!(
        menu.handle_key(MenuInputKey::Right),
        MenuAction::PlaySound(MenuSound::Move),
        "Right advances bot skill from BringItOn to HurtMePlenty"
    );
    assert_eq!(
        menu.bot_skill(),
        BotSkill::HurtMePlenty,
        "bot skill updated to HurtMePlenty"
    );

    menu.set_focus(StartServerFocus::Start);
    assert_eq!(
        menu.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand(
            "g_gametype 0; fraglimit 25; timelimit 15; g_spSkill 3; map q3dm17\n".to_string()
        ),
        "Start button emits exact FFA launch command"
    );

    menu.set_gametype(GameType::CaptureTheFlag);
    assert_eq!(menu.page(), 0, "gametype change resets page to 0");
    assert_eq!(
        menu.filtered_maps()
            .iter()
            .map(|a| a.map.as_str())
            .collect::<Vec<_>>(),
        vec!["q3ctf1", "q3ctf2"],
        "CTF lists only CTF arenas"
    );
    assert_eq!(
        menu.build_launch_command(),
        Some(
            "g_gametype 4; fraglimit 25; capturelimit 100; timelimit 15; g_spSkill 3; map q3ctf1\n"
                .to_string()
        ),
        "CTF launch command sets g_gametype 4 and capturelimit"
    );

    let empty = StartServerMenuState::new(ArenaList::new());
    assert_eq!(empty.max_pages(), 0, "empty arena list has 0 pages");
    assert_eq!(
        empty.build_launch_command(),
        None,
        "empty arena list has no launch command"
    );
    assert_eq!(
        empty.launch(),
        MenuAction::PlaySound(MenuSound::Buzz),
        "launching without maps plays buzz sound"
    );

    assert_eq!(
        gametype_bits("SINGLE  FFA   Team"),
        GameType::FreeForAll.match_bits() | GameType::TeamDeathmatch.match_bits(),
        "gametype_bits parses case-insensitively with irregular whitespace"
    );
}

#[test]
fn start_server_real_pak0_ffa_pagination_and_q3dm17_launch() {
    let Some(arenas_bytes) = load_real_arenas_txt() else {
        return;
    };

    let mut pool = UiMemoryPool::new();
    let parsed_count = pool.ui_parse_infos(&arenas_bytes, MAX_ARENAS);
    assert!(
        parsed_count >= 30,
        "pak0.pk3 scripts/arenas.txt has at least 30 arenas (got {parsed_count})"
    );
    let from_pool = StartServerMenuState::from_memory_pool(&pool);
    let mut menu = StartServerMenuState::from_arenas_script(&arenas_bytes);
    assert_eq!(
        menu, from_pool,
        "from_arenas_script and from_memory_pool must produce identical state"
    );

    let ffa_maps: Vec<String> = menu.filtered_maps().iter().map(|a| a.map.clone()).collect();
    assert!(
        ffa_maps.len() >= 26,
        "expected at least 26 FFA/single arenas in pak0.pk3, got {}",
        ffa_maps.len()
    );
    assert!(
        ffa_maps.iter().any(|m| m.eq_ignore_ascii_case("q3dm17")),
        "FFA list should contain q3dm17"
    );
    assert!(
        ffa_maps.iter().any(|m| m.eq_ignore_ascii_case("q3dm0")),
        "FFA list should include single-tagged q3dm0"
    );
    assert!(
        !ffa_maps.iter().any(|m| m.eq_ignore_ascii_case("q3ctf1")),
        "FFA list must not include CTF-only q3ctf1"
    );

    let expected_pages = ffa_maps.len().div_ceil(MAX_MAPSPERPAGE);
    assert_eq!(
        menu.max_pages(),
        expected_pages,
        "FFA page count should be ceil(num_maps / 4)"
    );
    let mut visited = Vec::new();
    for page_idx in 0..expected_pages {
        assert_eq!(menu.page(), page_idx, "expected current page {page_idx}");
        let page_maps = menu.current_page_maps();
        if page_idx + 1 < expected_pages {
            assert_eq!(
                page_maps.len(),
                MAX_MAPSPERPAGE,
                "non-final page {page_idx} must contain 4 maps"
            );
            visited.extend(page_maps.into_iter().map(|a| a.map.clone()));
            assert_eq!(menu.next_page(), MenuSound::Move, "advance page {page_idx}");
        } else {
            assert!(
                !page_maps.is_empty() && page_maps.len() <= MAX_MAPSPERPAGE,
                "final page {page_idx} must contain 1..=4 maps"
            );
            visited.extend(page_maps.into_iter().map(|a| a.map.clone()));
            assert_eq!(
                menu.next_page(),
                MenuSound::Buzz,
                "advancing past final page buzzes"
            );
        }
    }
    assert_eq!(
        visited, ffa_maps,
        "paginating through all pages covers every filtered map in order"
    );

    let Some(dm17_idx) = menu.select_map_by_name("q3dm17") else {
        panic!("q3dm17 must be present in FFA arenas");
    };
    assert_eq!(
        menu.page(),
        dm17_idx / MAX_MAPSPERPAGE,
        "selecting q3dm17 jumps to its page"
    );
    assert_eq!(
        menu.selected_map().map(|a| a.longname.as_str()),
        Some("The Longest Yard"),
        "q3dm17 longname matches pak0.pk3"
    );
    assert_eq!(
        menu.selected_map().map(ArenaEntry::levelshot_path),
        Some("levelshots/Q3DM17".to_string()),
        "levelshot path matches ui_startserver.c"
    );
    menu.set_fraglimit(25);
    menu.set_timelimit(15);
    menu.set_bot_skill(BotSkill::Hardcore);
    assert_eq!(
        menu.build_launch_command(),
        Some("g_gametype 0; fraglimit 25; timelimit 15; g_spSkill 4; map q3dm17\n".to_string()),
        "FFA launch command for q3dm17 must match exact Q3A console syntax"
    );
}

#[test]
fn start_server_real_pak0_gametype_filtering_ctf_tdm_tourney() {
    let Some(arenas_bytes) = load_real_arenas_txt() else {
        return;
    };
    let mut menu = StartServerMenuState::from_arenas_script(&arenas_bytes);

    menu.set_gametype(GameType::CaptureTheFlag);
    let ctf_maps: Vec<String> = menu.filtered_maps().iter().map(|a| a.map.clone()).collect();
    assert!(
        ctf_maps.len() >= 4,
        "CTF list should have at least 4 stock maps, got {}",
        ctf_maps.len()
    );
    for required in ["q3ctf1", "q3ctf2", "q3ctf3", "q3ctf4"] {
        assert!(
            ctf_maps.iter().any(|m| m.eq_ignore_ascii_case(required)),
            "CTF list should contain {required}"
        );
    }
    assert!(
        !ctf_maps.iter().any(|m| m.eq_ignore_ascii_case("q3dm17")),
        "CTF list must not contain FFA map q3dm17"
    );
    assert!(
        menu.select_map_by_name("q3ctf1").is_some(),
        "q3ctf1 should be selectable in CTF mode"
    );
    assert_eq!(
        menu.selected_map().map(|a| a.longname.as_str()),
        Some("Dueling Keeps"),
        "q3ctf1 longname matches pak0.pk3"
    );
    let Some(ctf_cmd) = menu.build_launch_command() else {
        panic!("CTF launch command must be Some when q3ctf1 is selected");
    };
    assert!(
        ctf_cmd.starts_with("g_gametype 4;") && ctf_cmd.ends_with("map q3ctf1\n"),
        "CTF launch command sets g_gametype 4 and launches q3ctf1: {ctf_cmd}"
    );

    menu.set_gametype(GameType::TeamDeathmatch);
    assert!(
        menu.select_map_by_name("q3dm15").is_some(),
        "Team Deathmatch includes q3dm15 despite double spaces in arenas.txt"
    );

    menu.set_gametype(GameType::Tournament);
    assert!(
        menu.select_map_by_name("q3tourney4").is_some(),
        "Tournament includes q3tourney4"
    );
}

#[test]
fn server_browser_multi_key_deterministic_sorting() {
    let entries = sample_servers();
    assert_eq!(
        entries[3].hostname, "Charlie TDM",
        "from_info_string strips Q3 color escape codes"
    );
    assert_eq!(
        entries[3].gametype,
        GameType::TeamDeathmatch,
        "from_info_string parses gametype 3 as TeamDeathmatch"
    );

    let mut browser = ServerBrowserState::new();
    browser.set_servers(entries.clone());

    let by_ping: Vec<&str> = browser
        .visible_servers()
        .iter()
        .map(|s| s.hostname.as_str())
        .collect();
    assert_eq!(
        by_ping,
        vec!["Bravo Duel", "alpha Arena", "Zulu Fraghouse", "Charlie TDM"],
        "Ping sort orders ascending ping and breaks ties by case-insensitive hostname"
    );

    browser.set_sort_key(ServerSortKey::Host);
    let by_host: Vec<&str> = browser
        .visible_servers()
        .iter()
        .map(|s| s.hostname.as_str())
        .collect();
    assert_eq!(
        by_host,
        vec!["alpha Arena", "Bravo Duel", "Charlie TDM", "Zulu Fraghouse"],
        "Host sort is case-insensitive alphabetical"
    );

    browser.set_sort_key(ServerSortKey::Map);
    let by_map: Vec<&str> = browser
        .visible_servers()
        .iter()
        .map(|s| s.mapname.as_str())
        .collect();
    assert_eq!(
        by_map,
        vec!["q3ctf1", "q3dm17", "q3dm6", "q3tourney4"],
        "Map sort is alphabetical by mapname"
    );

    browser.set_sort_key(ServerSortKey::Clients);
    let by_open_slots: Vec<u32> = browser
        .visible_servers()
        .iter()
        .map(|s| s.open_slots())
        .collect();
    assert_eq!(
        by_open_slots,
        vec![16, 6, 1, 0],
        "Clients sort orders descending by open slots"
    );

    browser.set_sort_key(ServerSortKey::GameType);
    let by_gametype: Vec<GameType> = browser
        .visible_servers()
        .iter()
        .map(|s| s.gametype)
        .collect();
    assert_eq!(
        by_gametype,
        vec![
            GameType::FreeForAll,
            GameType::Tournament,
            GameType::TeamDeathmatch,
            GameType::CaptureTheFlag,
        ],
        "GameType sort orders ascending by GT_* enum value"
    );

    let mut reversed_browser = ServerBrowserState::new();
    let mut reversed_entries = entries;
    reversed_entries.reverse();
    reversed_browser.set_servers(reversed_entries);
    for key in [
        ServerSortKey::Host,
        ServerSortKey::Map,
        ServerSortKey::Clients,
        ServerSortKey::GameType,
        ServerSortKey::Ping,
    ] {
        browser.set_sort_key(key);
        reversed_browser.set_sort_key(key);
        assert_eq!(
            browser.visible_servers(),
            reversed_browser.visible_servers(),
            "sorting under {key:?} must be deterministic regardless of insertion order"
        );
    }
}

#[test]
fn server_browser_filtering_empty_full_and_gametype() {
    let mut browser = ServerBrowserState::new();
    browser.set_servers(sample_servers());

    browser.set_show_empty(ServerVisibility::Hide);
    assert!(
        browser.visible_servers().iter().all(|s| !s.is_empty()),
        "hiding empty servers removes 0-client entries"
    );
    assert_eq!(
        browser.visible_count(),
        3,
        "3 non-empty servers remain visible"
    );

    browser.set_show_full(ServerVisibility::Hide);
    assert!(
        browser.visible_servers().iter().all(|s| !s.is_full()),
        "hiding full servers removes max-client entries"
    );
    assert_eq!(
        browser.visible_count(),
        2,
        "only Bravo Duel and Charlie TDM are neither empty nor full"
    );

    browser.set_gametype_filter(ServerGameTypeFilter::Only(GameType::TeamDeathmatch));
    assert_eq!(
        browser.visible_count(),
        1,
        "TDM filter leaves only Charlie TDM"
    );
    assert_eq!(
        browser.connect(),
        MenuAction::ExecCommand("connect 198.51.100.40:27960\n".to_string()),
        "connect() emits connect command for filtered selection"
    );
    assert_eq!(
        browser.refresh_command(68),
        Some("globalservers 0 68 team\n".to_string()),
        "Internet1 refresh command reflects active gametype and empty/full flags"
    );

    browser.set_show_empty(ServerVisibility::Show);
    browser.set_show_full(ServerVisibility::Show);
    browser.set_gametype_filter(ServerGameTypeFilter::All);
    assert_eq!(
        browser.refresh_command(68),
        Some("globalservers 0 68 empty full\n".to_string()),
        "Internet1 refresh includes empty and full tokens when shown"
    );
}

#[test]
fn server_browser_sources_refresh_favorites_and_connect() {
    let mut browser = ServerBrowserState::new();
    assert_eq!(
        browser.source(),
        ServerSource::Internet1,
        "default source matches ui_browserMaster = 1"
    );
    assert_eq!(
        browser.connect_command(),
        None,
        "empty browser emits no connect command"
    );

    browser.set_source(ServerSource::Local);
    assert_eq!(
        browser.refresh_command(68),
        Some("localservers\n".to_string()),
        "Local source refresh command is localservers"
    );
    browser.add_server(ServerListEntry {
        address: "192.168.1.50:27960".to_string(),
        hostname: "LAN Box".to_string(),
        mapname: "q3dm1".to_string(),
        num_clients: 2,
        max_clients: 8,
        ping_ms: 3,
        gametype: GameType::FreeForAll,
        min_ping: 0,
        max_ping: 0,
    });
    assert_eq!(
        browser.handle_key(MenuInputKey::Enter),
        MenuAction::ExecCommand("connect 192.168.1.50:27960\n".to_string()),
        "Enter connects to selected LAN server"
    );

    browser.set_source(ServerSource::Favorites);
    assert_eq!(
        browser.refresh_command(68),
        None,
        "Favorites does not query master or broadcast"
    );
    browser.add_server(ServerListEntry {
        address: "203.0.113.5:27960".to_string(),
        hostname: "Fav One".to_string(),
        mapname: "q3dm17".to_string(),
        num_clients: 4,
        max_clients: 12,
        ping_ms: 15,
        gametype: GameType::FreeForAll,
        min_ping: 0,
        max_ping: 0,
    });
    browser.add_server(ServerListEntry {
        address: "203.0.113.6:27960".to_string(),
        hostname: "Fav Two".to_string(),
        mapname: "q3ctf1".to_string(),
        num_clients: 6,
        max_clients: 12,
        ping_ms: 30,
        gametype: GameType::CaptureTheFlag,
        min_ping: 0,
        max_ping: 0,
    });
    assert_eq!(
        browser.handle_key(MenuInputKey::Up),
        MenuAction::PlaySound(MenuSound::Buzz),
        "Up at top of server list buzzes"
    );
    assert_eq!(
        browser.handle_key(MenuInputKey::Down),
        MenuAction::PlaySound(MenuSound::Move),
        "Down moves selection to second favorite"
    );
    assert_eq!(
        browser.connect_command(),
        Some("connect 203.0.113.6:27960\n".to_string()),
        "selection moved to Fav Two"
    );
    assert_eq!(
        browser.remove_selected_favorite().map(|e| e.address),
        Some("203.0.113.6:27960".to_string()),
        "removing selected favorite returns removed entry"
    );
    assert_eq!(
        browser.visible_count(),
        1,
        "one favorite remains after deletion"
    );
    assert_eq!(
        browser.handle_key(MenuInputKey::Escape),
        MenuAction::Pop,
        "Escape leaves server browser"
    );
}

#[test]
fn qmenu_key_and_sound_interop() {
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_UPARROW),
        Some(MenuInputKey::Up),
        "K_UPARROW maps to Up"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_DOWNARROW),
        Some(MenuInputKey::Down),
        "K_DOWNARROW maps to Down"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_TAB),
        Some(MenuInputKey::Down),
        "K_TAB maps to Down"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_LEFTARROW),
        Some(MenuInputKey::Left),
        "K_LEFTARROW maps to Left"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_RIGHTARROW),
        Some(MenuInputKey::Right),
        "K_RIGHTARROW maps to Right"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_ENTER),
        Some(MenuInputKey::Enter),
        "K_ENTER maps to Enter"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_ESCAPE),
        Some(MenuInputKey::Escape),
        "K_ESCAPE maps to Escape"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(K_MOUSE1),
        Some(MenuInputKey::Mouse1),
        "K_MOUSE1 maps to Mouse1"
    );
    assert_eq!(
        MenuInputKey::from_qmenu_key(i32::from(b'Y')),
        Some(MenuInputKey::Char('Y')),
        "ASCII letter maps to Char"
    );

    assert_eq!(
        MenuSound::Move.to_qmenu_sound(),
        MENU_MOVE_SOUND,
        "Move sound handle matches qmenu"
    );
    assert_eq!(
        MenuSound::Select.to_qmenu_sound(),
        MENU_IN_SOUND,
        "Select sound handle matches qmenu"
    );
    assert_eq!(
        MenuSound::Buzz.to_qmenu_sound(),
        MENU_BUZZ_SOUND,
        "Buzz sound handle matches qmenu"
    );
    assert_eq!(
        MenuSound::Exit.to_qmenu_sound(),
        MENU_OUT_SOUND,
        "Exit sound handle matches qmenu"
    );
}
