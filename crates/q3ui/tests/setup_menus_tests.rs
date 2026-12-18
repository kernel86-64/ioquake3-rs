use std::fs;
use std::path::Path;

use ioq3_q3ui::setup_menus::{
    BUILTIN_RESOLUTIONS, ControlSection, ControlsMenuState, DEFAULT_BRASS_TIME_MS,
    DEFAULT_SDL_SND_SPEED, GamePreferences, GeometryDetail, GraphicsTemplate, K_ALT, K_CTRL, K_DEL,
    K_DOWNARROW, K_END, K_ENTER, K_ESCAPE, K_LEFTARROW, K_MOUSE1, K_MOUSE3, K_PGDN, K_RIGHTARROW,
    K_SHIFT, K_SPACE, K_TAB, K_UNBOUND, K_UPARROW, LightingMode, MAX_MODELSPERPAGE, NUM_CROSSHAIRS,
    PlayerModelEntry, PlayerModelMenuState, SoundQuality, SoundSettings, TeamSkinFilter,
    TextureFilter, TextureQuality, ToggleState, VideoSettings, keynum_to_string,
    scan_player_models_from_pak, scan_player_models_from_paths,
};
use ioq3_qcommon::pak::PakSet;

const REAL_PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";
const REAL_BASEDIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let data_len = u32::try_from(data.len()).unwrap_or(0);
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
        let local_offset = u32::try_from(out.len()).unwrap_or(0);

        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, data_len);
        push_u32(&mut out, data_len);
        push_u16(&mut out, name_len);
        push_u16(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        push_u32(&mut central, 0x0201_4b50);
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, data_len);
        push_u32(&mut central, data_len);
        push_u16(&mut central, name_len);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, local_offset);
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).unwrap_or(0);
    let cd_size = u32::try_from(central.len()).unwrap_or(0);
    let count = u16::try_from(entries.len()).unwrap_or(0);
    out.extend_from_slice(&central);

    push_u32(&mut out, 0x0605_4b50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, count);
    push_u16(&mut out, count);
    push_u32(&mut out, cd_size);
    push_u32(&mut out, cd_offset);
    push_u16(&mut out, 0);
    out
}

fn synthetic_models(count: usize) -> Vec<PlayerModelEntry> {
    (0..count)
        .map(|i| {
            let model = format!("bot{i:02}");
            PlayerModelEntry {
                icon_path: format!("models/players/{model}/icon_default"),
                display_id: format!("{model}/default"),
                model,
                skin: "default".to_string(),
            }
        })
        .collect()
}

// =============================================================================
// 1. Player Model & Skin Scanner Tests
// =============================================================================

#[test]
fn scan_player_models_from_paths_filters_normalizes_and_sorts() {
    let paths = [
        "models/players/visor/icon_red.tga",
        "MODELS\\PLAYERS\\Sarge\\ICON_Default.TGA",
        "models/players/sarge/icon_default.jpg",
        "models/players/visor/icon_blue.jpg",
        "models/players/visor/icon_default.jpg",
        "models/players/anarki/icon_default.tga",
        "models/players/sarge/icon_krusade.tga",
        "models/players/sarge/head.md3",
        "models/players/sarge/icon_.tga",
        "models/players/sarge/icon_bad.png",
        "models/players/light/brandon/icon_default.tga",
        "models/players/../sarge/icon_default.tga",
        "textures/players/sarge/icon_default.tga",
    ];

    let all = scan_player_models_from_paths(&paths, TeamSkinFilter::IncludeAll);
    let all_ids: Vec<&str> = all.iter().map(|e| e.display_id.as_str()).collect();
    assert_eq!(
        all_ids,
        vec![
            "anarki/default",
            "sarge/default",
            "sarge/krusade",
            "visor/blue",
            "visor/default",
            "visor/red",
        ],
        "IncludeAll should deduplicate, normalize case/slashes, ignore invalid paths, and sort"
    );
    assert_eq!(
        all[1].icon_path, "models/players/sarge/icon_default",
        "icon_path should omit extension to match ui_playermodel.c"
    );

    let no_teams = scan_player_models_from_paths(&paths, TeamSkinFilter::ExcludeTeamSkins);
    let no_team_ids: Vec<&str> = no_teams.iter().map(|e| e.display_id.as_str()).collect();
    assert_eq!(
        no_team_ids,
        vec![
            "anarki/default",
            "sarge/default",
            "sarge/krusade",
            "visor/default",
        ],
        "ExcludeTeamSkins should omit red and blue skins"
    );
}

#[test]
fn scan_player_models_from_synthetic_pak_discovers_bot_and_shader_models() {
    let dir =
        std::env::temp_dir().join(format!("ioq3_setup_menus_pak_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    assert!(
        fs::create_dir_all(&dir).is_ok(),
        "failed to create temp pak directory"
    );

    let pak_bytes = make_stored_zip(&[
        (
            "scripts/custom.bot",
            b"{\nname Cyber\nmodel cyberbot/neon\n}\n",
        ),
        (
            "scripts/custom.shader",
            b"models/players/shaderbot/body\n{\n  { map models/players/shaderbot/tex.tga }\n}\n",
        ),
        ("models/players/cyberbot/icon_neon.jpg", b"jpg"),
        ("models/players/cyberbot/icon_red.tga", b"tga"),
        ("models/players/shaderbot/icon_default.tga", b"tga"),
        ("models/players/sarge/icon_default.tga", b"tga"),
        ("models/players/sarge/icon_blue.tga", b"tga"),
    ]);
    assert!(
        fs::write(dir.join("pak0.pk3"), pak_bytes).is_ok(),
        "failed to write synthetic pak0.pk3"
    );

    let Ok(paks) = PakSet::open(&dir) else {
        let _ = fs::remove_dir_all(&dir);
        panic!("expected synthetic PakSet to open cleanly");
    };

    let all = scan_player_models_from_pak(&paks, TeamSkinFilter::IncludeAll);
    let all_ids: Vec<&str> = all.iter().map(|e| e.display_id.as_str()).collect();
    assert_eq!(
        all_ids,
        vec![
            "cyberbot/neon",
            "cyberbot/red",
            "sarge/blue",
            "sarge/default",
            "shaderbot/default",
        ],
        "synthetic pak should discover bot-defined, shader-defined, and built-in models"
    );

    let filtered = scan_player_models_from_pak(&paks, TeamSkinFilter::ExcludeTeamSkins);
    let filtered_ids: Vec<&str> = filtered.iter().map(|e| e.display_id.as_str()).collect();
    assert_eq!(
        filtered_ids,
        vec!["cyberbot/neon", "sarge/default", "shaderbot/default"],
        "ExcludeTeamSkins on synthetic pak should exclude red and blue skins"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scan_player_models_from_real_pak0_discovers_classic_roster() {
    if !Path::new(REAL_PAK0_PATH).is_file() {
        eprintln!("skipping real pak0.pk3 player model scan: {REAL_PAK0_PATH} absent");
        return;
    }

    let Ok(paks) = PakSet::open(Path::new(REAL_BASEDIR)) else {
        panic!("expected real baseq3 PakSet at {REAL_BASEDIR} to open");
    };

    let all_models = scan_player_models_from_pak(&paks, TeamSkinFilter::IncludeAll);
    assert!(
        all_models.len() >= 89,
        "pak0.pk3 alone contains 89 player icons, got {}",
        all_models.len()
    );

    for pair in all_models.windows(2) {
        assert!(
            (&pair[0].model, &pair[0].skin) < (&pair[1].model, &pair[1].skin),
            "entries should be strictly sorted by (model, skin): {:?} vs {:?}",
            pair[0].display_id,
            pair[1].display_id
        );
    }

    for expected in [
        "anarki/default",
        "crash/default",
        "major/default",
        "major/daemia",
        "sarge/default",
        "sarge/krusade",
        "visor/default",
        "visor/red",
        "visor/blue",
        "xaero/default",
    ] {
        assert!(
            all_models.iter().any(|entry| entry.display_id == expected),
            "expected classic Q3A skin '{expected}' in pak0 scan"
        );
    }

    let no_team_models = scan_player_models_from_pak(&paks, TeamSkinFilter::ExcludeTeamSkins);
    assert!(
        no_team_models.len() < all_models.len(),
        "excluding team skins must reduce total count"
    );
    assert!(
        no_team_models
            .iter()
            .all(|entry| entry.skin != "red" && entry.skin != "blue"),
        "ExcludeTeamSkins must not contain red or blue skins"
    );
    assert!(
        no_team_models
            .iter()
            .any(|entry| entry.display_id == "sarge/default"),
        "sarge/default must remain when excluding team skins"
    );
}

#[test]
fn player_model_menu_real_pak0_pagination_and_apply_commands() {
    if !Path::new(REAL_PAK0_PATH).is_file() {
        eprintln!("skipping real pak0.pk3 pagination test: {REAL_PAK0_PATH} absent");
        return;
    }

    let Ok(paks) = PakSet::open(Path::new(REAL_BASEDIR)) else {
        panic!("expected real baseq3 PakSet at {REAL_BASEDIR} to open");
    };

    let mut menu = PlayerModelMenuState::from_pak(&paks, TeamSkinFilter::IncludeAll);
    assert!(
        menu.page_count() >= 6,
        "89+ models across 16-slot pages should yield at least 6 pages, got {}",
        menu.page_count()
    );
    assert_eq!(
        menu.current_page_entries().len(),
        MAX_MODELSPERPAGE,
        "first page should be full (16 slots)"
    );
    assert!(
        menu.select_by_cvar_model("sarge"),
        "should match bare 'sarge' to sarge/default"
    );
    assert_eq!(
        menu.selected().map(|entry| entry.display_id.as_str()),
        Some("sarge/default"),
        "bare model cvar should resolve to /default"
    );
    assert!(
        menu.current_page() > 0,
        "sarge/default should reside past page 0 in alphabetical roster"
    );
    assert!(
        menu.selected_slot_on_current_page().is_some(),
        "selected model should highlight a slot on the active page"
    );

    let cmds = menu.apply_commands();
    assert!(
        cmds.contains(&"set model \"sarge/default\"".to_string()),
        "apply_commands should emit set model: {cmds:?}"
    );
    assert!(
        cmds.contains(&"set headmodel \"sarge/default\"".to_string()),
        "apply_commands should emit set headmodel: {cmds:?}"
    );

    assert!(
        menu.select_by_cvar_model("VISOR/RED"),
        "cvar model selection should be case-insensitive"
    );
    assert_eq!(
        menu.apply_commands()[0],
        "set model \"visor/red\"",
        "apply_commands should reflect newly selected visor/red"
    );
}

#[test]
fn player_model_menu_pagination_and_edge_cases() {
    let mut empty = PlayerModelMenuState::new(Vec::new());
    assert_eq!(empty.page_count(), 0, "empty menu has 0 pages");
    assert!(empty.selected().is_none(), "empty menu has no selection");
    assert!(
        empty.current_page_entries().is_empty(),
        "empty menu page slice should be empty"
    );
    assert!(
        empty.apply_commands().is_empty(),
        "empty menu should emit no apply commands"
    );
    assert!(!empty.next_page(), "cannot advance past 0 pages");
    assert!(!empty.prev_page(), "cannot go before page 0");
    assert!(
        !empty.select_grid_slot(0),
        "cannot select slot on empty menu"
    );

    let mut menu = PlayerModelMenuState::new(synthetic_models(35));
    assert_eq!(menu.page_count(), 3, "35 entries across 16/page => 3 pages");
    assert_eq!(menu.current_page(), 0, "initial page is 0");
    assert!(!menu.has_prev_page(), "page 0 has no previous page");
    assert!(menu.has_next_page(), "page 0 has next page");
    assert_eq!(
        menu.current_page_entries().len(),
        16,
        "page 0 has 16 entries"
    );

    assert!(menu.next_page(), "advance to page 1");
    assert_eq!(menu.current_page(), 1, "now on page 1");
    assert_eq!(
        menu.selected_slot_on_current_page(),
        None,
        "selection at index 0 is not on page 1"
    );
    assert!(menu.select_grid_slot(3), "select slot 3 on page 1");
    assert_eq!(
        menu.selected_index(),
        Some(19),
        "page 1 slot 3 corresponds to global index 19"
    );
    assert_eq!(
        menu.selected_slot_on_current_page(),
        Some(3),
        "selection slot should report 3 on page 1"
    );

    assert!(menu.next_page(), "advance to final page 2");
    assert_eq!(
        menu.current_page_entries().len(),
        3,
        "page 2 holds remaining 3 entries"
    );
    assert!(!menu.has_next_page(), "no page after page 2");
    assert!(!menu.next_page(), "next_page returns false on last page");
    assert!(
        !menu.select_grid_slot(5),
        "selecting beyond trailing items on last page fails"
    );
    assert!(
        !menu.select_grid_slot(MAX_MODELSPERPAGE),
        "slot >= MAX_MODELSPERPAGE fails"
    );

    assert!(
        menu.select_by_cvar_model("bot34/"),
        "trailing slash should fall back to /default"
    );
    assert_eq!(
        menu.selected_index(),
        Some(34),
        "bot34/ should select index 34"
    );
    assert_eq!(menu.current_page(), 2, "index 34 is on page 2");
    assert!(
        !menu.select_by_cvar_model("nonexistent/skin"),
        "unknown model returns false"
    );
    assert!(
        !menu.select_by_cvar_model("   "),
        "blank cvar returns false"
    );
    assert!(menu.prev_page(), "prev_page moves back to page 1");
    assert_eq!(menu.current_page(), 1, "current page is now 1");
}

// =============================================================================
// 2. Key Binding & Controls Config Tests
// =============================================================================

#[test]
fn controls_menu_has_authentic_q3a_defaults_and_sections() {
    let controls = ControlsMenuState::new();
    assert_eq!(
        controls.bindings().len(),
        35,
        "authentic g_bindings table has 35 actions"
    );
    assert_eq!(
        controls.bindings_in_section(ControlSection::Move).len(),
        10,
        "Move section has 10 bindings"
    );
    assert_eq!(
        controls.bindings_in_section(ControlSection::Look).len(),
        5,
        "Look section has 5 bindings"
    );
    assert_eq!(
        controls.bindings_in_section(ControlSection::Shoot).len(),
        12,
        "Shoot section has 12 bindings"
    );
    assert_eq!(
        controls.bindings_in_section(ControlSection::Misc).len(),
        8,
        "Misc section has 8 bindings"
    );

    let expected_defaults = [
        ("+forward", Some(K_UPARROW), ControlSection::Move),
        ("+back", Some(K_DOWNARROW), ControlSection::Move),
        ("+moveleft", Some(i32::from(b',')), ControlSection::Move),
        ("+moveright", Some(i32::from(b'.')), ControlSection::Move),
        ("+moveup", Some(K_SPACE), ControlSection::Move),
        ("+movedown", Some(i32::from(b'c')), ControlSection::Move),
        ("+left", Some(K_LEFTARROW), ControlSection::Move),
        ("+right", Some(K_RIGHTARROW), ControlSection::Move),
        ("+speed", Some(K_SHIFT), ControlSection::Move),
        ("+strafe", Some(K_ALT), ControlSection::Move),
        ("+lookup", Some(K_PGDN), ControlSection::Look),
        ("+lookdown", Some(K_DEL), ControlSection::Look),
        ("+mlook", Some(i32::from(b'/')), ControlSection::Look),
        ("centerview", Some(K_END), ControlSection::Look),
        ("+zoom", None, ControlSection::Look),
        ("+attack", Some(K_CTRL), ControlSection::Shoot),
        ("weapprev", Some(i32::from(b'[')), ControlSection::Shoot),
        ("weapnext", Some(i32::from(b']')), ControlSection::Shoot),
        ("weapon 1", Some(i32::from(b'1')), ControlSection::Shoot),
        ("weapon 5", Some(i32::from(b'5')), ControlSection::Shoot),
        ("weapon 9", Some(i32::from(b'9')), ControlSection::Shoot),
        ("+scores", Some(K_TAB), ControlSection::Misc),
        ("+button2", Some(K_ENTER), ControlSection::Misc),
        ("+button3", Some(K_MOUSE3), ControlSection::Misc),
        ("messagemode", Some(i32::from(b't')), ControlSection::Misc),
        ("togglemenu", Some(K_ESCAPE), ControlSection::Misc),
    ];

    for (cmd, key, section) in expected_defaults {
        let Some(binding) = controls.find_binding(cmd) else {
            panic!("missing default binding for {cmd}");
        };
        assert_eq!(
            binding.bound_key1, key,
            "unexpected default primary key for {cmd}"
        );
        assert_eq!(
            binding.bound_key2, None,
            "default secondary key for {cmd} should be None"
        );
        assert_eq!(binding.section, section, "unexpected section for {cmd}");
    }
}

#[test]
fn controls_rebind_unbinds_conflicts_and_handles_dual_slots() {
    let mut controls = ControlsMenuState::new();
    let key_c = i32::from(b'c');
    let key_w = i32::from(b'w');

    assert!(
        controls.bind_key("+forward", key_c),
        "binding 'c' to +forward should succeed"
    );
    let Some(movedown) = controls.find_binding("+movedown") else {
        panic!("+movedown missing");
    };
    assert_eq!(
        movedown.bound_key1, None,
        "conflicting primary key 'c' must be removed from +movedown"
    );
    let Some(forward) = controls.find_binding("+forward") else {
        panic!("+forward missing");
    };
    assert_eq!(
        (forward.bound_key1, forward.bound_key2),
        (Some(K_UPARROW), Some(key_c)),
        "+forward should now have UPARROW and 'c'"
    );

    assert!(
        controls.bind_key("+forward", key_w),
        "third bind on +forward should succeed"
    );
    let Some(forward) = controls.find_binding("+forward") else {
        panic!("+forward missing");
    };
    assert_eq!(
        (forward.bound_key1, forward.bound_key2),
        (Some(key_w), None),
        "third bind should replace both slots with new primary key"
    );

    assert!(
        controls.bind_key("+attack", K_MOUSE1),
        "add MOUSE1 as secondary key on +attack"
    );
    assert!(
        controls.bind_key("+zoom", K_CTRL),
        "steal CTRL from +attack onto +zoom"
    );
    let Some(attack) = controls.find_binding("+attack") else {
        panic!("+attack missing");
    };
    assert_eq!(
        (attack.bound_key1, attack.bound_key2),
        (Some(K_MOUSE1), None),
        "stealing +attack's primary CTRL must promote MOUSE1 to primary"
    );
    let Some(zoom) = controls.find_binding("+zoom") else {
        panic!("+zoom missing");
    };
    assert_eq!(zoom.bound_key1, Some(K_CTRL), "+zoom should now own CTRL");

    assert!(
        !controls.bind_key("+does_not_exist", K_SPACE),
        "unknown command must return false"
    );
    assert_eq!(
        controls.find_binding("+moveup").and_then(|b| b.bound_key1),
        Some(K_SPACE),
        "failed bind on unknown command must leave SPACE bound to +moveup"
    );
    assert!(
        !controls.bind_key("+forward", K_UNBOUND),
        "negative key code must be rejected"
    );
}

#[test]
fn controls_export_bind_commands_clear_and_reset_defaults() {
    let mut controls = ControlsMenuState::new();
    let key_c = i32::from(b'c');
    let key_w = i32::from(b'w');

    assert!(controls.bind_key("+forward", key_c), "bind second slot");
    assert!(controls.bind_key("+forward", key_w), "replace with 'w'");
    assert!(controls.bind_key("+attack", K_MOUSE1), "add MOUSE1");
    assert!(controls.bind_key("+zoom", K_CTRL), "move CTRL to +zoom");
    assert!(
        controls.bind_key("+movedown", i32::from(b';')),
        "binding semicolon should succeed"
    );

    let exported = controls.export_bind_commands();
    assert!(
        exported.contains(&"bind w \"+forward\"".to_string()),
        "expected bind w \"+forward\" in {exported:?}"
    );
    assert!(
        exported.contains(&"bind MOUSE1 \"+attack\"".to_string()),
        "expected bind MOUSE1 \"+attack\" in {exported:?}"
    );
    assert!(
        exported.contains(&"bind CTRL \"+zoom\"".to_string()),
        "expected bind CTRL \"+zoom\" in {exported:?}"
    );
    assert!(
        exported.contains(&"bind SEMICOLON \"+movedown\"".to_string()),
        "semicolon must export as SEMICOLON: {exported:?}"
    );
    assert!(
        !exported.iter().any(|cmd| cmd.contains("messagemode2")),
        "unbound actions should not appear in export_bind_commands"
    );

    assert!(
        controls.clear_binding("+forward"),
        "clear_binding should succeed on known action"
    );
    assert_eq!(
        controls.find_binding("+forward").and_then(|b| b.bound_key1),
        None,
        "cleared binding should have no primary key"
    );

    controls.reset_defaults();
    assert_eq!(
        controls.find_binding("+forward").and_then(|b| b.bound_key1),
        Some(K_UPARROW),
        "reset_defaults should restore UPARROW for +forward"
    );
    assert_eq!(
        controls
            .find_binding("+movedown")
            .and_then(|b| b.bound_key1),
        Some(key_c),
        "reset_defaults should restore 'c' for +movedown"
    );
    assert_eq!(
        controls.find_binding("+zoom").and_then(|b| b.bound_key1),
        None,
        "reset_defaults should return +zoom to unbound"
    );
    assert_eq!(
        controls.find_binding("+attack").and_then(|b| b.bound_key1),
        Some(K_CTRL),
        "reset_defaults should restore CTRL for +attack"
    );
    assert_eq!(
        controls.find_binding("+attack").and_then(|b| b.bound_key2),
        None,
        "reset_defaults should clear secondary key on +attack"
    );

    assert_eq!(
        keynum_to_string(K_UNBOUND),
        "<KEY NOT FOUND>",
        "K_UNBOUND formatting"
    );
    assert_eq!(
        keynum_to_string(999),
        "<OUT OF RANGE>",
        "out-of-range key formatting"
    );
    assert_eq!(
        keynum_to_string(i32::from(b'"')),
        "0x22",
        "double quote should format as hex to match Key_KeynumToString"
    );
}

// =============================================================================
// 3. Video / Graphics Settings Tests
// =============================================================================

#[test]
fn video_presets_round_trip_and_emit_required_cvars() {
    let presets = [
        GraphicsTemplate::HighQuality,
        GraphicsTemplate::Normal,
        GraphicsTemplate::Fast,
        GraphicsTemplate::Fastest,
    ];

    for preset in presets {
        let settings = VideoSettings::from_template(preset);
        assert_eq!(
            settings.template, preset,
            "from_template should tag template field for {preset:?}"
        );
        assert_eq!(
            settings.detect_template(),
            preset,
            "{preset:?} must round-trip through detect_template()"
        );
        assert!(
            settings.resolution_label().is_some(),
            "{preset:?} mode {} must index BUILTIN_RESOLUTIONS",
            settings.mode
        );

        let cmds = settings.to_cvar_commands();
        assert_eq!(
            cmds.last().map(String::as_str),
            Some("vid_restart"),
            "{preset:?} command stream must end with vid_restart"
        );
        for required in [
            "set r_mode ",
            "set r_picmip ",
            "set r_vertexLight ",
            "set r_lodbias ",
            "set r_subdivisions ",
            "set r_textureMode ",
            "set r_gamma ",
        ] {
            assert!(
                cmds.iter().any(|cmd| cmd.starts_with(required)),
                "{preset:?} missing command prefix '{required}': {cmds:?}"
            );
        }
    }

    assert_eq!(
        VideoSettings::from_template(GraphicsTemplate::Custom).detect_template(),
        GraphicsTemplate::Custom,
        "Custom template must detect as Custom"
    );
}

#[test]
fn video_settings_field_mutations_switch_template_to_custom() {
    let base = VideoSettings::from_template(GraphicsTemplate::HighQuality);

    let mut mutated = base.clone();
    mutated.mode = 6;
    assert_eq!(
        mutated.refresh_template(),
        GraphicsTemplate::Custom,
        "changing mode switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.color_depth = TextureQuality::Bits16;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing color_depth switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.fullscreen = ToggleState::Off;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing fullscreen switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.lighting = LightingMode::Vertex;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing lighting switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.geometry = GeometryDetail::High;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing geometry switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.texture_detail = 3;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing texture_detail switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.texture_bits = TextureQuality::Bits16;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing texture_bits switches to Custom"
    );

    let mut mutated = base.clone();
    mutated.filter = TextureFilter::Bilinear;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing filter switches to Custom"
    );

    let mut mutated = base;
    mutated.extensions = ToggleState::Off;
    assert_eq!(
        mutated.detect_template(),
        GraphicsTemplate::Custom,
        "changing extensions switches to Custom"
    );
}

#[test]
fn video_settings_cvar_mapping_matches_ui_video_c() {
    assert_eq!(BUILTIN_RESOLUTIONS[3], "640x480", "mode 3 must be 640x480");
    assert_eq!(BUILTIN_RESOLUTIONS[4], "800x600", "mode 4 must be 800x600");

    // HighQuality: mode 4, 32-bit color/textures, picmip 1, lightmap, medium geom, trilinear.
    let hq = VideoSettings::from_template(GraphicsTemplate::HighQuality);
    let hq_cmds = hq.to_cvar_commands();
    assert!(
        hq_cmds.contains(&"set r_mode \"4\"".to_string()),
        "HighQuality mode 4: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_texturebits \"32\"".to_string()),
        "HighQuality r_texturebits 32: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_colorbits \"32\"".to_string()),
        "HighQuality r_colorbits 32: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_depthbits \"24\"".to_string()),
        "HighQuality r_depthbits 24: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_stencilbits \"8\"".to_string()),
        "HighQuality r_stencilbits 8: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_picmip \"1\"".to_string()),
        "HighQuality tq=2 => r_picmip 1: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_lodbias \"1\"".to_string()),
        "Medium geometry => r_lodbias 1: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_subdivisions \"12\"".to_string()),
        "Medium geometry => r_subdivisions 12: {hq_cmds:?}"
    );
    assert!(
        hq_cmds.contains(&"set r_textureMode \"GL_LINEAR_MIPMAP_LINEAR\"".to_string()),
        "Trilinear => GL_LINEAR_MIPMAP_LINEAR: {hq_cmds:?}"
    );

    // Fastest: mode 2, 16-bit color, vertex lighting, low geom, bilinear, picmip 2.
    let fastest = VideoSettings::from_template(GraphicsTemplate::Fastest);
    let fastest_cmds = fastest.to_cvar_commands();
    assert!(
        fastest_cmds.contains(&"set r_vertexLight \"1\"".to_string()),
        "Fastest => r_vertexLight 1: {fastest_cmds:?}"
    );
    assert!(
        fastest_cmds.contains(&"set r_picmip \"2\"".to_string()),
        "Fastest tq=1 => r_picmip 2: {fastest_cmds:?}"
    );
    assert!(
        fastest_cmds.contains(&"set r_subdivisions \"20\"".to_string()),
        "Low geometry => r_subdivisions 20: {fastest_cmds:?}"
    );
    assert!(
        fastest_cmds.contains(&"set r_textureMode \"GL_LINEAR_MIPMAP_NEAREST\"".to_string()),
        "Bilinear => GL_LINEAR_MIPMAP_NEAREST: {fastest_cmds:?}"
    );

    // High geometry + out-of-range texture_detail and gamma clamping.
    let mut custom = VideoSettings::from_template(GraphicsTemplate::Normal);
    custom.geometry = GeometryDetail::High;
    custom.texture_detail = 9;
    custom.gamma = 5.0;
    let custom_cmds = custom.to_cvar_commands();
    assert!(
        custom_cmds.contains(&"set r_picmip \"0\"".to_string()),
        "texture_detail > 3 must clamp to 3 (r_picmip 0): {custom_cmds:?}"
    );
    assert!(
        custom_cmds.contains(&"set r_lodbias \"0\"".to_string()),
        "High geometry => r_lodbias 0: {custom_cmds:?}"
    );
    assert!(
        custom_cmds.contains(&"set r_subdivisions \"4\"".to_string()),
        "High geometry => r_subdivisions 4: {custom_cmds:?}"
    );
    assert!(
        custom_cmds.contains(&"reset r_stencilbits".to_string()),
        "Default color depth emits reset r_stencilbits: {custom_cmds:?}"
    );
    assert!(
        custom_cmds.contains(&"set r_gamma \"2.00\"".to_string()),
        "gamma > 2.0 must clamp to 2.00: {custom_cmds:?}"
    );

    custom.gamma = f32::NAN;
    let nan_cmds = custom.to_cvar_commands();
    assert!(
        nan_cmds.contains(&"set r_gamma \"1.00\"".to_string()),
        "NaN gamma must fall back to default 1.00: {nan_cmds:?}"
    );
}

// =============================================================================
// 4. Sound & Gameplay Preferences Tests
// =============================================================================

#[test]
fn sound_settings_clamping_quality_and_cvar_commands() {
    assert_eq!(
        SoundQuality::Low.sample_rate_hz(),
        11_025,
        "Low sample rate"
    );
    assert_eq!(
        SoundQuality::Medium.sample_rate_hz(),
        DEFAULT_SDL_SND_SPEED,
        "Medium sample rate matches DEFAULT_SDL_SND_SPEED"
    );
    assert_eq!(
        SoundQuality::High.sample_rate_hz(),
        44_100,
        "High sample rate"
    );
    assert_eq!(
        SoundQuality::from_sdl_speed(0),
        SoundQuality::Medium,
        "s_sdlSpeed 0 maps to Medium"
    );
    assert_eq!(
        SoundQuality::from_sdl_speed(11_025),
        SoundQuality::Low,
        "11025 maps to Low"
    );
    assert_eq!(
        SoundQuality::from_sdl_speed(44_100),
        SoundQuality::High,
        "44100 maps to High"
    );

    let defaults = SoundSettings::default();
    let default_cmds = defaults.to_cvar_commands();
    assert_eq!(
        default_cmds,
        vec![
            "set s_volume \"0.80\"",
            "set s_musicvolume \"0.25\"",
            "set s_sdlSpeed \"0\"",
            "set s_doppler \"1\"",
            "snd_restart",
        ],
        "default sound cvars must match Q3A/ioq3 defaults"
    );

    let extreme = SoundSettings {
        effects_volume: 4.5,
        music_volume: -0.75,
        quality: SoundQuality::High,
        doppler: ToggleState::Off,
    };
    let clamped = extreme.clamped();
    assert!(
        (clamped.effects_volume - 1.0).abs() < 1e-6,
        "effects_volume > 1.0 clamps to 1.0"
    );
    assert!(
        clamped.music_volume.abs() < 1e-6,
        "negative music_volume clamps to 0.0"
    );
    assert_eq!(
        extreme.to_cvar_commands(),
        vec![
            "set s_volume \"1.00\"",
            "set s_musicvolume \"0.00\"",
            "set s_sdlSpeed \"44100\"",
            "set s_doppler \"0\"",
            "snd_restart",
        ],
        "clamped high-quality sound commands"
    );

    let nan_sound = SoundSettings {
        effects_volume: f32::NAN,
        music_volume: f32::INFINITY,
        quality: SoundQuality::Low,
        doppler: ToggleState::On,
    };
    assert_eq!(
        nan_sound.to_cvar_commands(),
        vec![
            "set s_volume \"0.00\"",
            "set s_musicvolume \"1.00\"",
            "set s_sdlSpeed \"11025\"",
            "set s_doppler \"1\"",
            "snd_restart",
        ],
        "NaN and infinity sound volumes should sanitize safely"
    );
}

#[test]
fn game_preferences_clamping_inverted_sky_and_cvar_commands() {
    let defaults = GamePreferences::default();
    let default_cmds = defaults.to_cvar_commands();
    assert_eq!(
        default_cmds,
        vec![
            "set cg_drawCrosshair \"4\"",
            "set cg_simpleItems \"0\"",
            "set r_fastsky \"0\"",
            "set r_dynamiclight \"1\"",
            "set cg_marks \"1\"",
            &format!("set cg_brassTime \"{DEFAULT_BRASS_TIME_MS}\""),
            "set r_finish \"0\"",
            "set cg_forcemodel \"0\"",
            "set cg_drawTeamOverlay \"0\"",
            "set cl_allowDownload \"0\"",
            "set sv_allowDownload \"0\"",
        ],
        "default GamePreferences must emit authentic Q3A preference cvars"
    );

    let custom = GamePreferences {
        crosshair: NUM_CROSSHAIRS + 25,
        simple_items: ToggleState::On,
        high_quality_sky: ToggleState::Off,
        dynamic_lights: ToggleState::Off,
        wall_marks: ToggleState::Off,
        brass_time: ToggleState::Off,
        sync_every_frame: ToggleState::On,
        force_player_models: ToggleState::On,
        draw_team_overlay: ToggleState::On,
        allow_download: ToggleState::On,
    };
    assert_eq!(
        custom.clamped().crosshair,
        NUM_CROSSHAIRS - 1,
        "out-of-range crosshair must clamp to NUM_CROSSHAIRS - 1"
    );
    assert_eq!(
        custom.to_cvar_commands(),
        vec![
            "set cg_drawCrosshair \"9\"",
            "set cg_simpleItems \"1\"",
            "set r_fastsky \"1\"",
            "set r_dynamiclight \"0\"",
            "set cg_marks \"0\"",
            "set cg_brassTime \"0\"",
            "set r_finish \"1\"",
            "set cg_forcemodel \"1\"",
            "set cg_drawTeamOverlay \"1\"",
            "set cl_allowDownload \"1\"",
            "set sv_allowDownload \"1\"",
        ],
        "toggled GamePreferences must invert r_fastsky, zero cg_brassTime, and mirror allowDownload"
    );

    assert_eq!(
        ToggleState::Off.toggle(),
        ToggleState::On,
        "ToggleState::Off toggles to On"
    );
    assert_eq!(
        ToggleState::from_cvar_int(0),
        ToggleState::Off,
        "0 maps to ToggleState::Off"
    );
    assert_eq!(
        ToggleState::from_cvar_int(2),
        ToggleState::On,
        "non-zero maps to ToggleState::On"
    );
    assert!(
        ToggleState::On.is_on(),
        "ToggleState::On reports is_on() == true"
    );
}
