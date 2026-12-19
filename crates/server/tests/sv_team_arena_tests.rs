//! Integration tests verifying Quake III: Team Arena (`missionpack`) modes,
//! weapons, runes, and holdables wired into [`NativeGameBackend`].

use ioq3_game::bg_pmove::{BUTTON_ATTACK, BUTTON_USE_HOLDABLE};
use ioq3_game::bg_public::{
    CONTENTS_SOLID, GT_1FCTF, GT_HARVESTER, GT_OBELISK, PERS_CAPTURES, PM_DEAD, PW_INVULNERABILITY,
    PW_NEUTRALFLAG, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS, WP_MACHINEGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_team::Team;
use ioq3_game::g_team_arena::{
    CHAINGUN_DAMAGE, HARVESTER_SPAWN_Z_OFFSET, INVULN_DURATION_MS, NUM_NAILSHOTS,
    OBELISK_DEFAULT_HEALTH, OBELISK_RESPAWN_DELAY_MS, ONE_FLAG_RETURN_TIME_MS,
    PROX_MINE_ARM_TIME_MS, PROX_MINE_TRIGGER_FUSE_MS, TeamArenaGameType, TeamArenaHoldable,
    TeamArenaModeState, TeamRune, WP_CHAINGUN, WP_NAILGUN, WP_PROX_LAUNCHER,
};
use ioq3_qcommon::msg::UserCmd;
use ioq3_server::sv_game::{ClientType, ConnectTiming};
use ioq3_server::sv_loopback::CheatPolicy;
use ioq3_server::sv_native_game::{
    CS_FLAGSTATUS, NativeFlagAction, NativeGameBackend, NativeGameConfig, NativeGameEvent,
    ServerGameBackend,
};

const BSP_IDENT: u32 = 0x5053_4249;
const BSP_VERSION: i32 = 46;
const HEADER_LUMPS: usize = 17;
const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;
const SHADER_SIZE: usize = 72;

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFBRUSHES: usize = 6;
const LUMP_MODELS: usize = 7;
const LUMP_BRUSHES: usize = 8;
const LUMP_BRUSHSIDES: usize = 9;
const LUMP_VISIBILITY: usize = 16;

fn must_ok<T, E: std::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(err) => panic!("{ctx}: {err:?}"),
    }
}

fn usize_to_i32(value: usize) -> i32 {
    must_ok(i32::try_from(value), "usize fits i32")
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_shader(lumps: &mut [Vec<u8>; HEADER_LUMPS], name: &str, content_flags: i32) {
    let mut record = [0_u8; SHADER_SIZE];
    let bytes = name.as_bytes();
    let copy_len = bytes.len().min(63);
    record[..copy_len].copy_from_slice(&bytes[..copy_len]);
    record[68..72].copy_from_slice(&content_flags.to_le_bytes());
    lumps[LUMP_SHADERS].extend_from_slice(&record);
}

fn push_plane(lumps: &mut [Vec<u8>; HEADER_LUMPS], normal: [f32; 3], dist: f32) -> i32 {
    let idx = usize_to_i32(lumps[LUMP_PLANES].len() / 16);
    for c in normal {
        put_f32(&mut lumps[LUMP_PLANES], c);
    }
    put_f32(&mut lumps[LUMP_PLANES], dist);
    idx
}

fn push_box_brush(lumps: &mut [Vec<u8>; HEADER_LUMPS], mins: [f32; 3], maxs: [f32; 3]) -> i32 {
    let brush_idx = usize_to_i32(lumps[LUMP_BRUSHES].len() / 12);
    let first_side = usize_to_i32(lumps[LUMP_BRUSHSIDES].len() / 8);
    let planes = [
        push_plane(lumps, [-1.0, 0.0, 0.0], -mins[0]),
        push_plane(lumps, [1.0, 0.0, 0.0], maxs[0]),
        push_plane(lumps, [0.0, -1.0, 0.0], -mins[1]),
        push_plane(lumps, [0.0, 1.0, 0.0], maxs[1]),
        push_plane(lumps, [0.0, 0.0, -1.0], -mins[2]),
        push_plane(lumps, [0.0, 0.0, 1.0], maxs[2]),
    ];
    for plane_num in planes {
        put_i32(&mut lumps[LUMP_BRUSHSIDES], plane_num);
        put_i32(&mut lumps[LUMP_BRUSHSIDES], 0);
    }
    put_i32(&mut lumps[LUMP_BRUSHES], first_side);
    put_i32(&mut lumps[LUMP_BRUSHES], 6);
    put_i32(&mut lumps[LUMP_BRUSHES], 0);
    brush_idx
}

fn build_team_arena_bsp(entity_string: &str) -> Vec<u8> {
    let mut lumps: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());
    push_shader(&mut lumps, "textures/ta/solid", CONTENTS_SOLID);

    let brushes = [
        push_box_brush(&mut lumps, [-768.0, -768.0, -64.0], [768.0, 768.0, 0.0]),
        push_box_brush(&mut lumps, [-768.0, -768.0, 384.0], [768.0, 768.0, 448.0]),
        push_box_brush(&mut lumps, [-768.0, -768.0, 0.0], [-704.0, 768.0, 384.0]),
        push_box_brush(&mut lumps, [704.0, -768.0, 0.0], [768.0, 768.0, 384.0]),
        push_box_brush(&mut lumps, [-704.0, -768.0, 0.0], [704.0, -704.0, 384.0]),
        push_box_brush(&mut lumps, [-704.0, 704.0, 0.0], [704.0, 768.0, 384.0]),
    ];

    let split_plane = push_plane(&mut lumps, [0.0, 0.0, 1.0], -1024.0);
    put_i32(&mut lumps[LUMP_NODES], split_plane);
    put_i32(&mut lumps[LUMP_NODES], -1);
    put_i32(&mut lumps[LUMP_NODES], -1);
    for c in [-768, -768, -64, 768, 768, 448] {
        put_i32(&mut lumps[LUMP_NODES], c);
    }

    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    for c in [-768, -768, -64, 768, 768, 448] {
        put_i32(&mut lumps[LUMP_LEAFS], c);
    }
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], usize_to_i32(brushes.len()));

    for b in brushes {
        put_i32(&mut lumps[LUMP_LEAFBRUSHES], b);
    }

    for c in [-768.0_f32, -768.0, -64.0, 768.0, 768.0, 448.0] {
        put_f32(&mut lumps[LUMP_MODELS], c);
    }
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], usize_to_i32(brushes.len()));

    lumps[LUMP_ENTITIES].extend_from_slice(entity_string.as_bytes());
    lumps[LUMP_ENTITIES].push(0);

    put_i32(&mut lumps[LUMP_VISIBILITY], 1);
    put_i32(&mut lumps[LUMP_VISIBILITY], 1);
    lumps[LUMP_VISIBILITY].push(0x01);

    let mut offsets = [0_usize; HEADER_LUMPS];
    let mut cursor = HEADER_SIZE;
    for (idx, lump) in lumps.iter().enumerate() {
        offsets[idx] = cursor;
        cursor += lump.len();
        cursor = (cursor + 3) & !3;
    }

    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&BSP_IDENT.to_le_bytes());
    put_i32(&mut out, BSP_VERSION);
    for (idx, lump) in lumps.iter().enumerate() {
        put_i32(&mut out, usize_to_i32(offsets[idx]));
        put_i32(&mut out, usize_to_i32(lump.len()));
    }
    for (idx, lump) in lumps.iter().enumerate() {
        while out.len() < offsets[idx] {
            out.push(0);
        }
        out.extend_from_slice(lump);
    }
    out
}

fn team_arena_entities() -> &'static str {
    concat!(
        "{\n\"classname\" \"worldspawn\"\n\"message\" \"Team Arena Test\"\n}\n",
        "{\n\"classname\" \"team_CTF_redspawn\"\n\"origin\" \"-320 0 24\"\n\"angle\" \"0\"\n}\n",
        "{\n\"classname\" \"team_CTF_bluespawn\"\n\"origin\" \"320 0 24\"\n\"angle\" \"180\"\n}\n",
        "{\n\"classname\" \"team_CTF_redflag\"\n\"origin\" \"-400 0 24\"\n}\n",
        "{\n\"classname\" \"team_CTF_blueflag\"\n\"origin\" \"400 0 24\"\n}\n",
        "{\n\"classname\" \"team_CTF_neutralflag\"\n\"origin\" \"0 0 24\"\n}\n",
        "{\n\"classname\" \"team_redobelisk\"\n\"origin\" \"-400 0 0\"\n}\n",
        "{\n\"classname\" \"team_blueobelisk\"\n\"origin\" \"400 0 0\"\n}\n",
        "{\n\"classname\" \"team_neutralobelisk\"\n\"origin\" \"0 0 0\"\n}\n",
        "{\n\"classname\" \"item_armor_body\"\n\"origin\" \"0 256 24\"\n}\n",
    )
}

fn spawn_two_team_players(gametype: i32) -> (NativeGameBackend, usize, usize) {
    let bsp = build_team_arena_bsp(team_arena_entities());
    let cfg = NativeGameConfig {
        map_name: "mpq3ctf1".to_owned(),
        gametype,
        frag_limit: 20,
        time_limit_minutes: 0,
        max_clients: 4,
        bot_count: 0,
        bot_skill: 3.0,
    };
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, cfg),
        "Team Arena BSP should load",
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\RedRunner\\model\\sarge\\handicap\\100",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "slot 0 connects",
    );
    let _ = game.client_begin(0);
    let _ = must_ok(
        game.client_connect(
            1,
            "\\name\\BlueRunner\\model\\visor\\handicap\\100",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "slot 1 connects",
    );
    let _ = game.client_begin(1);

    let (red_slot, blue_slot) = if game.client_team(0) == Some(Team::Red) {
        (0, 1)
    } else {
        (1, 0)
    };
    assert_eq!(
        game.client_team(red_slot),
        Some(Team::Red),
        "red_slot must be on Red team"
    );
    assert_eq!(
        game.client_team(blue_slot),
        Some(Team::Blue),
        "blue_slot must be on Blue team"
    );
    (game, red_slot, blue_slot)
}

fn step_think(
    game: &mut NativeGameBackend,
    slot: usize,
    time_ms: i32,
    buttons: i32,
    weapon: u8,
) -> ioq3_server::sv_native_game::NativeGameSideEffects {
    let _ = game.run_frame(time_ms);
    game.client_think(
        slot,
        UserCmd {
            server_time: time_ms,
            buttons,
            weapon,
            ..UserCmd::default()
        },
    )
}

#[test]
fn live_one_flag_ctf_pickup_capture_drop_and_auto_return() {
    let (mut game, red, blue) = spawn_two_team_players(GT_1FCTF);
    assert_eq!(
        game.team_arena().gametype(),
        Some(TeamArenaGameType::OneFlagCtf),
        "g_gametype 5 must initialize One-Flag CTF"
    );

    // Move Red player onto neutral white flag at center [0, 0, 24].
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [0.0, 0.0, 24.0];
    }
    let fx = step_think(&mut game, red, 100, 0, 2);
    assert!(
        fx.changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_FLAGSTATUS && val == "2"),
        "CS_FLAGSTATUS must become '2' when Red picks up neutral flag"
    );
    let red_ps = game.player_state(red);
    assert!(
        red_ps.is_some_and(|ps| ps.powerups[PW_NEUTRALFLAG] != 0),
        "Carrier must receive PW_NEUTRALFLAG powerup"
    );

    // Carry white flag into Blue base [400, 0, 24] to capture.
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [400.0, 0.0, 24.0];
    }
    let fx = step_think(&mut game, red, 200, 0, 2);
    assert!(
        fx.changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_FLAGSTATUS && val == "0"),
        "CS_FLAGSTATUS must reset to '0' after capture"
    );
    assert_eq!(game.team_game().red_score, 1, "Red team score must be 1");
    assert_eq!(
        game.player_state(red)
            .map(|ps| ps.persistant[PERS_CAPTURES]),
        Some(1),
        "Carrier PERS_CAPTURES must increment"
    );
    assert!(
        game.events().iter().any(|ev| matches!(
            ev,
            NativeGameEvent::FlagEvent {
                action: NativeFlagAction::Captured,
                ..
            }
        )),
        "FlagEvent::Captured must be emitted"
    );

    // Blue picks up neutral flag, suicides via `kill` -> flag drops -> auto-returns after 30s.
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [0.0, 0.0, 24.0];
    }
    let _ = step_think(&mut game, blue, 300, 0, 2);
    let kill_fx = game.client_command(blue, "kill", CheatPolicy::Disabled);
    assert!(
        kill_fx
            .changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_FLAGSTATUS && val == "4"),
        "Killing carrier must drop neutral flag ('4')"
    );

    let ret_fx = game.run_frame(300 + ONE_FLAG_RETURN_TIME_MS);
    assert!(
        ret_fx
            .changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_FLAGSTATUS && val == "0"),
        "Dropped neutral flag must auto-return after 30 seconds"
    );
}

#[test]
fn live_overload_obelisk_damage_destruction_and_respawn() {
    let (mut game, red, _blue) = spawn_two_team_players(GT_OBELISK);
    assert_eq!(
        game.team_arena().gametype(),
        Some(TeamArenaGameType::Obelisk),
        "g_gametype 6 must initialize Overload"
    );

    // Give Red player Railgun + Doubler (200 dmg/shot) and aim directly at Blue obelisk at [400, 0, 0].
    game.grant_team_rune(red, TeamRune::Doubler);
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [260.0, 0.0, 24.0];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.stats[STAT_WEAPONS] |= 1 << WP_RAILGUN;
        ps.weapon = i32::try_from(WP_RAILGUN).unwrap_or(7);
        ps.ammo[WP_RAILGUN] = 20;
        ps.weapon_time = 0;
    }

    // Fire 13 railgun shots at Blue obelisk (13 * 200 = 2600 >= 2500 HP).
    let mut t = 100;
    for _ in 0..13 {
        if let Some(ps) = game.player_state_mut(red) {
            ps.weapon_time = 0;
        }
        let _ = step_think(&mut game, red, t, BUTTON_ATTACK, 7);
        t += 100;
    }

    assert_eq!(
        game.team_game().red_score,
        1,
        "Destroying Blue obelisk must award Red 1 point"
    );
    assert_eq!(
        game.player_state(red)
            .map(|ps| ps.persistant[PERS_CAPTURES]),
        Some(1),
        "Obelisk destroyer PERS_CAPTURES must increment"
    );

    if let TeamArenaModeState::Overload(overload) = game.team_arena().mode() {
        assert!(
            overload.blue_obelisk.destroyed,
            "Blue obelisk must be marked destroyed"
        );
    } else {
        panic!("Expected Overload mode state");
    }

    // Advance past OBELISK_RESPAWN_DELAY_MS -> Blue obelisk respawns at full 2500 HP.
    let _ = game.run_frame(t + OBELISK_RESPAWN_DELAY_MS);
    if let TeamArenaModeState::Overload(overload) = game.team_arena().mode() {
        assert!(
            !overload.blue_obelisk.destroyed
                && overload.blue_obelisk.health == OBELISK_DEFAULT_HEALTH,
            "Destroyed obelisk must respawn at full 2500 HP after 10s"
        );
    }
}

#[test]
fn live_harvester_kill_spawns_skull_collect_and_score_at_enemy_obelisk() {
    let (mut game, red, blue) = spawn_two_team_players(GT_HARVESTER);
    assert_eq!(
        game.team_arena().gametype(),
        Some(TeamArenaGameType::Harvester),
        "g_gametype 7 must initialize Harvester"
    );

    // Kill Blue player -> spawns a Blue skull at center generator [0, 0, 44].
    let _ = game.run_frame(100);
    let _ = game.client_command(blue, "kill", CheatPolicy::Disabled);
    if let TeamArenaModeState::Harvester(harvester) = game.team_arena().mode() {
        assert_eq!(
            harvester.active_skulls().len(),
            1,
            "Blue player death must spawn 1 Blue skull at center generator"
        );
    } else {
        panic!("Expected Harvester mode state");
    }

    // Move Red player onto center generator skull -> carries 1 skull (`generic1 == 1`).
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [0.0, 0.0, HARVESTER_SPAWN_Z_OFFSET];
    }
    let _ = step_think(&mut game, red, 200, 0, 2);
    assert_eq!(
        game.player_state(red).map(|ps| ps.generic1),
        Some(1),
        "Collecting enemy skull must set ps.generic1 = 1"
    );

    // Touch Blue obelisk at [400, 0, 0] -> scores 1 point for Red and resets generic1.
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [400.0, 0.0, 24.0];
    }
    let _ = step_think(&mut game, red, 300, 0, 2);
    assert_eq!(game.team_game().red_score, 1, "Red must score 1 point");
    assert_eq!(
        game.player_state(red).map(|ps| ps.generic1),
        Some(0),
        "Carried skulls must clear after scoring"
    );
    assert_eq!(
        game.player_state(red)
            .map(|ps| ps.persistant[PERS_CAPTURES]),
        Some(1),
        "Scorer PERS_CAPTURES must increment by skulls scored"
    );
}

#[test]
fn live_weapons_nailgun_prox_launcher_and_chaingun() {
    let (mut game, red, blue) = spawn_two_team_players(GT_1FCTF);

    // 1. WP_NAILGUN (11): spawns 15 nails & sets 1000 ms weapon_time.
    game.grant_team_arena_weapon(red, WP_NAILGUN, 10);
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [-200.0, 0.0, 24.0];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.weapon = i32::try_from(WP_NAILGUN).unwrap_or(11);
        ps.weapon_time = 0;
    }
    let _ = step_think(&mut game, red, 50, BUTTON_ATTACK, 11);
    assert_eq!(
        game.active_missile_count(),
        NUM_NAILSHOTS,
        "Nailgun fire must spawn 15 in-flight nail projectiles"
    );
    assert_eq!(
        game.player_state(red).map(|ps| ps.weapon_time),
        Some(1_000),
        "Nailgun refire delay must be 1000 ms"
    );

    // 2. WP_CHAINGUN (13): hits enemy for 7 dmg, 30 ms refire.
    game.grant_team_arena_weapon(red, WP_CHAINGUN, 80);
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [0.0, 0.0, 24.0];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.weapon = i32::try_from(WP_CHAINGUN).unwrap_or(13);
        ps.weapon_time = 0;
    }
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [40.0, 0.0, 24.0];
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 0;
    }
    let _ = step_think(&mut game, red, 70, BUTTON_ATTACK, 13);
    assert_eq!(
        game.player_state(red).map(|ps| ps.weapon_time),
        Some(30),
        "Chaingun refire delay must be 30 ms"
    );
    assert_eq!(
        game.player_state(blue).map(|ps| ps.stats[STAT_HEALTH]),
        Some(100 - CHAINGUN_DAMAGE),
        "Point-blank chaingun hit must deal 7 damage"
    );

    // 3. WP_PROX_LAUNCHER (12): sticks to floor, arms after 3s, triggers on enemy & deals splash dmg.
    game.grant_team_arena_weapon(red, WP_PROX_LAUNCHER, 5);
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [-100.0, -200.0, 24.0];
        ps.viewangles = [80.0, 0.0, 0.0]; // aim sharply down at floor
        ps.weapon = i32::try_from(WP_PROX_LAUNCHER).unwrap_or(12);
        ps.weapon_time = 0;
    }
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [300.0, 300.0, 24.0];
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 0;
    }
    let _ = step_think(&mut game, red, 120, BUTTON_ATTACK, 12);
    // Advance frames so mine hits the floor and sticks.
    let mut t = 170;
    while game.team_arena().prox_mines().is_empty() && t < 3_000 {
        let _ = game.run_frame(t);
        t += 50;
    }
    assert_eq!(
        game.team_arena().prox_mines().len(),
        1,
        "Prox launcher projectile must stick and plant a ProxMine"
    );
    let mine_origin = game.team_arena().prox_mines()[0].origin;
    let arm_t = t + PROX_MINE_ARM_TIME_MS + 100;
    let _ = game.run_frame(arm_t);

    // Move enemy Blue player onto armed mine -> triggers & detonates 500 ms later.
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [mine_origin[0], mine_origin[1], mine_origin[2] + 24.0];
    }
    let _ = game.run_frame(arm_t + 50);
    let _ = game.run_frame(arm_t + 50 + PROX_MINE_TRIGGER_FUSE_MS);
    assert!(
        game.player_state(blue)
            .is_some_and(|ps| ps.stats[STAT_HEALTH] < 100),
        "Armed proximity mine must trigger on enemy and deal splash damage"
    );
}

#[test]
fn live_runes_and_holdables_in_native_game_backend() {
    let (mut game, red, blue) = spawn_two_team_players(GT_1FCTF);

    // 1. PW_SCOUT via `give scout`: 1.5x speed (480) & 0.66x weapon time.
    let _ = game.client_command(red, "give scout", CheatPolicy::Enabled);
    let _ = step_think(&mut game, red, 100, 0, 2);
    assert_eq!(
        game.player_state(red).map(|ps| ps.speed),
        Some(480),
        "Scout rune must set ps.speed to 480 (1.5x 320)"
    );

    // 2. PW_GUARD: max health & armor raised to 200 + passive regen without decay.
    game.grant_team_rune(red, TeamRune::Guard);
    assert_eq!(
        game.player_state(red).map(|ps| ps.stats[STAT_MAX_HEALTH]),
        Some(200),
        "Guard raises STAT_MAX_HEALTH to 200"
    );
    if let Some(ps) = game.player_state_mut(red) {
        ps.stats[STAT_HEALTH] = 90;
        ps.stats[STAT_ARMOR] = 160;
    }
    let _ = game.run_frame(1_200);
    assert!(
        game.player_state(red)
            .is_some_and(|ps| ps.stats[STAT_HEALTH] > 90 && ps.stats[STAT_ARMOR] > 160),
        "Guard must passively regenerate both health and armor"
    );

    // 3. PW_AMMOREGEN: regenerates ammo for owned weapons.
    game.grant_team_rune(red, TeamRune::AmmoRegen);
    if let Some(ps) = game.player_state_mut(red) {
        ps.stats[STAT_WEAPONS] = 1 << WP_MACHINEGUN;
        ps.ammo[WP_MACHINEGUN] = 10;
        ps.ammo[WP_ROCKET_LAUNCHER] = 0;
    }
    let _ = game.run_frame(3_200);
    assert!(
        game.player_state(red)
            .is_some_and(|ps| ps.ammo[WP_MACHINEGUN] > 10 && ps.ammo[WP_ROCKET_LAUNCHER] == 0),
        "AmmoRegen must regenerate owned weapons only"
    );

    // 4. HI_INVULNERABILITY: 10s protective sphere blocks damage and immobilizes bearer.
    game.grant_team_arena_holdable(blue, TeamArenaHoldable::Invulnerability);
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [120.0, 0.0, 24.0];
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 0;
    }
    let _ = step_think(&mut game, blue, 3_300, BUTTON_USE_HOLDABLE, 2);
    assert!(
        game.player_state(blue)
            .is_some_and(|ps| ps.powerups[PW_INVULNERABILITY] == 3_300 + INVULN_DURATION_MS),
        "Activating HI_INVULNERABILITY must grant 10s PW_INVULNERABILITY"
    );
    // Shoot shielded Blue player with Railgun -> damage must be blocked!
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [0.0, 0.0, 24.0];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.stats[STAT_WEAPONS] |= 1 << WP_RAILGUN;
        ps.weapon = i32::try_from(WP_RAILGUN).unwrap_or(7);
        ps.ammo[WP_RAILGUN] = 10;
        ps.weapon_time = 0;
    }
    let _ = step_think(&mut game, red, 3_400, BUTTON_ATTACK, 7);
    assert_eq!(
        game.player_state(blue).map(|ps| ps.stats[STAT_HEALTH]),
        Some(100),
        "Invulnerability sphere must block incoming weapon damage"
    );

    // 5. HI_KAMIKAZE: shockwave blasts nearby unshielded enemy and kills activator.
    let _ = game.run_frame(3_300 + INVULN_DURATION_MS + 100);
    game.grant_team_arena_holdable(red, TeamArenaHoldable::Kamikaze);
    if let Some(ps) = game.player_state_mut(red) {
        ps.origin = [0.0, 0.0, 24.0];
    }
    if let Some(ps) = game.player_state_mut(blue) {
        ps.origin = [150.0, 0.0, 24.0];
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 0;
    }
    let _ = step_think(
        &mut game,
        red,
        3_300 + INVULN_DURATION_MS + 200,
        BUTTON_USE_HOLDABLE,
        2,
    );
    assert_eq!(
        game.player_state(red).map(|ps| ps.pm_type),
        Some(PM_DEAD),
        "Kamikaze activator must self-destruct"
    );
    assert_eq!(
        game.player_state(blue).map(|ps| ps.pm_type),
        Some(PM_DEAD),
        "Nearby enemy within Kamikaze inner blast radius must be killed"
    );
}
