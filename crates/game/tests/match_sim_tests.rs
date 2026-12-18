//! Integration and real-BSP match simulation tests for `match_sim`.

use std::path::Path;

use ioq3_game::bg_pmove::BUTTON_ATTACK;
use ioq3_game::bg_public::{
    CONTENTS_SOLID, PM_INTERMISSION, STAT_ARMOR, STAT_HEALTH, STAT_WEAPONS, WP_MACHINEGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_client::angle_to_short;
use ioq3_game::g_main::{ExitReason, GameType};
use ioq3_game::g_team::{FlagStatus, Team};
use ioq3_game::match_sim::{FlagAction, MatchConfig, MatchEvent, MatchSimError, NativeMatchSim};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{vectoangles, vector_length, vector_subtract};

const BSP_IDENT: u32 = 0x5053_4249; // "IBSP"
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

fn usize_to_i32(value: usize) -> i32 {
    i32::try_from(value).unwrap_or_else(|err| panic!("value {value} exceeds i32: {err}"))
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_shader(
    lumps: &mut [Vec<u8>; HEADER_LUMPS],
    name: &str,
    surface_flags: i32,
    content_flags: i32,
) {
    let mut record = [0_u8; SHADER_SIZE];
    let bytes = name.as_bytes();
    let copy_len = bytes.len().min(63);
    record[..copy_len].copy_from_slice(&bytes[..copy_len]);
    record[64..68].copy_from_slice(&surface_flags.to_le_bytes());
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

fn push_model(
    lumps: &mut [Vec<u8>; HEADER_LUMPS],
    mins: [f32; 3],
    maxs: [f32; 3],
    first_brush: i32,
    num_brushes: i32,
) {
    for c in mins {
        put_f32(&mut lumps[LUMP_MODELS], c);
    }
    for c in maxs {
        put_f32(&mut lumps[LUMP_MODELS], c);
    }
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], first_brush);
    put_i32(&mut lumps[LUMP_MODELS], num_brushes);
}

/// Builds a synthetic IBSP v46 enclosed arena (`x,y in [-512, 512]`, `z in [0, 384]`)
/// with optional inline trigger submodels (`*1`, `*2`, ...).
fn build_synthetic_arena_bsp(
    entity_string: &str,
    inline_models: &[([f32; 3], [f32; 3])],
) -> Vec<u8> {
    let mut lumps: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());
    push_shader(&mut lumps, "textures/arena/solid", 0, CONTENTS_SOLID);

    let brushes = [
        push_box_brush(&mut lumps, [-576.0, -576.0, -64.0], [576.0, 576.0, 0.0]),
        push_box_brush(&mut lumps, [-576.0, -576.0, 384.0], [576.0, 576.0, 448.0]),
        push_box_brush(&mut lumps, [-576.0, -576.0, 0.0], [-512.0, 576.0, 384.0]),
        push_box_brush(&mut lumps, [512.0, -576.0, 0.0], [576.0, 576.0, 384.0]),
        push_box_brush(&mut lumps, [-512.0, -576.0, 0.0], [512.0, -512.0, 384.0]),
        push_box_brush(&mut lumps, [-512.0, 512.0, 0.0], [512.0, 576.0, 384.0]),
    ];

    let split_plane = push_plane(&mut lumps, [0.0, 0.0, 1.0], -1024.0);
    put_i32(&mut lumps[LUMP_NODES], split_plane);
    put_i32(&mut lumps[LUMP_NODES], -1);
    put_i32(&mut lumps[LUMP_NODES], -1);
    for c in [-576, -576, -64, 576, 576, 448] {
        put_i32(&mut lumps[LUMP_NODES], c);
    }

    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    for c in [-576, -576, -64, 576, 576, 448] {
        put_i32(&mut lumps[LUMP_LEAFS], c);
    }
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], usize_to_i32(brushes.len()));

    for b in brushes {
        put_i32(&mut lumps[LUMP_LEAFBRUSHES], b);
    }

    push_model(
        &mut lumps,
        [-576.0, -576.0, -64.0],
        [576.0, 576.0, 448.0],
        0,
        usize_to_i32(brushes.len()),
    );
    for &(mins, maxs) in inline_models {
        push_model(&mut lumps, mins, maxs, 0, 0);
    }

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

fn load_real_bsp(map_name: &str) -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    paks.load_bsp(map_name).ok()
}

fn assert_players_finite(sim: &NativeMatchSim, label: &str) {
    for player in sim.players() {
        assert!(
            player.ps.origin.iter().all(|v| v.is_finite()),
            "{label}: player {} origin must be finite, got {:?}",
            player.name,
            player.ps.origin
        );
        assert!(
            player.ps.velocity.iter().all(|v| v.is_finite()),
            "{label}: player {} velocity must be finite, got {:?}",
            player.name,
            player.ps.velocity
        );
        assert!(
            player.ps.viewangles.iter().all(|v| v.is_finite()),
            "{label}: player {} viewangles must be finite, got {:?}",
            player.name,
            player.ps.viewangles
        );
    }
}

fn aim_cmd_toward(
    shooter_origin: [f32; 3],
    shooter_viewheight: i32,
    shooter_delta_angles: [i32; 3],
    target_origin: [f32; 3],
    weapon: usize,
    buttons: i32,
    forward_move: i8,
) -> UserCmd {
    let eye = [
        shooter_origin[0],
        shooter_origin[1],
        shooter_origin[2] + f32::from(i16::try_from(shooter_viewheight).unwrap_or(26)),
    ];
    let dir = vector_subtract(&target_origin, &eye);
    let desired = vectoangles(&dir);
    let angles = [
        angle_to_short(desired[0]).wrapping_sub(shooter_delta_angles[0]),
        angle_to_short(desired[1]).wrapping_sub(shooter_delta_angles[1]),
        0_i32.wrapping_sub(shooter_delta_angles[2]),
    ];
    UserCmd {
        server_time: 0,
        angles,
        buttons,
        weapon: u8::try_from(weapon).unwrap_or(2),
        forward_move,
        right_move: 0,
        up_move: 0,
    }
}

fn synthetic_trigger_arena_bsp() -> Vec<u8> {
    let ents = r#"
{
"classname" "worldspawn"
}
{
"classname" "info_player_deathmatch"
"origin" "-320 0 24"
"spawnflags" "1"
}
{
"classname" "info_player_deathmatch"
"origin" "320 0 24"
}
{
"classname" "trigger_push"
"model" "*1"
"target" "pad_apex"
}
{
"classname" "target_position"
"targetname" "pad_apex"
"origin" "-160 0 240"
}
{
"classname" "trigger_teleport"
"model" "*2"
"target" "tele_dest"
}
{
"classname" "misc_teleporter_dest"
"targetname" "tele_dest"
"origin" "0 280 24"
"angle" "270"
}
{
"classname" "trigger_hurt"
"model" "*3"
"dmg" "9999"
"spawnflags" "12"
}
{
"classname" "weapon_rocketlauncher"
"origin" "-260 0 24"
}
{
"classname" "item_armor_combat"
"origin" "-220 0 24"
}
"#;
    let inline_models = [
        ([-192.0, -32.0, 0.0], [-128.0, 32.0, 32.0]),
        ([80.0, -32.0, 0.0], [144.0, 32.0, 64.0]),
        ([220.0, -32.0, 0.0], [284.0, 32.0, 64.0]),
    ];
    build_synthetic_arena_bsp(ents, &inline_models)
}

fn synthetic_ctf_arena_bsp() -> Vec<u8> {
    let ents = r#"
{
"classname" "worldspawn"
}
{
"classname" "team_CTF_redplayer"
"origin" "-320 0 24"
}
{
"classname" "team_CTF_blueplayer"
"origin" "320 0 24"
}
{
"classname" "team_CTF_redspawn"
"origin" "-320 120 24"
}
{
"classname" "team_CTF_bluespawn"
"origin" "320 120 24"
}
{
"classname" "team_CTF_redflag"
"origin" "-260 0 24"
}
{
"classname" "team_CTF_blueflag"
"origin" "260 0 24"
}
"#;
    build_synthetic_arena_bsp(ents, &[])
}

#[test]
fn constructor_validates_bsp_frame_msec_and_spawns() {
    let bad_bsp = NativeMatchSim::from_bsp_bytes(b"not a bsp", MatchConfig::default());
    assert!(
        matches!(bad_bsp, Err(MatchSimError::InvalidBsp(_))),
        "corrupt bytes should return InvalidBsp"
    );

    let no_spawns_bsp = build_synthetic_arena_bsp("{\n\"classname\" \"worldspawn\"\n}\n", &[]);
    let no_spawns = NativeMatchSim::from_bsp_bytes(&no_spawns_bsp, MatchConfig::default());
    assert_eq!(
        no_spawns.unwrap_err(),
        MatchSimError::NoSpawnPoints,
        "map without spawn points should fail with NoSpawnPoints"
    );

    let valid_bsp = build_synthetic_arena_bsp(
        "{\n\"classname\" \"worldspawn\"\n}\n\
         {\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"0 0 24\"\n}\n",
        &[],
    );
    let bad_frame = NativeMatchSim::from_bsp_bytes(
        &valid_bsp,
        MatchConfig {
            frame_msec: 0,
            ..MatchConfig::default()
        },
    );
    assert_eq!(
        bad_frame.unwrap_err(),
        MatchSimError::InvalidFrameDuration { frame_msec: 0 },
        "zero frame_msec must be rejected"
    );
}

fn synthetic_ffa_arena_bsp() -> Vec<u8> {
    let ents = r#"
{
"classname" "worldspawn"
}
{
"classname" "info_player_deathmatch"
"origin" "-220 0 24"
"spawnflags" "1"
}
{
"classname" "info_player_deathmatch"
"origin" "220 0 24"
}
{
"classname" "info_player_deathmatch"
"origin" "0 220 24"
}
{
"classname" "weapon_rocketlauncher"
"origin" "0 -140 24"
}
{
"classname" "item_health"
"origin" "0 140 24"
}
"#;
    build_synthetic_arena_bsp(ents, &[])
}

#[test]
fn synthetic_arena_human_vs_bot_movement_combat_respawn_and_frag_limit() {
    let bsp = synthetic_ffa_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ffa,
            frag_limit: 2,
            capture_limit: 0,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 777,
        },
    )
    .expect("load synthetic arena");
    assert_eq!(sim.spawn_point_count(), 3, "three deathmatch spawns parsed");
    assert_eq!(sim.item_count(), 2, "two pickup items parsed");

    let human = sim.add_human("Ranger", Team::Free);
    let bot = sim.add_bot("Sarge", 3.0, Team::Free);

    let rail_weapon_i32 = usize_to_i32(WP_RAILGUN);
    {
        let player = sim.player_mut(human).expect("human exists");
        player.ps.stats[STAT_WEAPONS] |= 1_i32 << WP_RAILGUN;
        player.ps.ammo[WP_RAILGUN] = 20;
        player.ps.weapon = rail_weapon_i32;
    }

    let human_start = sim.player(human).expect("human").ps.origin;
    let bot_start = sim.player(bot).expect("bot").ps.origin;
    let mut human_max_disp = 0.0_f32;
    let mut bot_max_disp = 0.0_f32;
    let mut saw_frag = false;
    let mut saw_bot_dead = false;
    let mut saw_bot_respawned = false;
    let mut saw_match_ended = false;

    for _ in 0..240 {
        let shooter_state = sim.player(human).expect("human").ps;
        let opponent_state = sim.player(bot).expect("bot").ps;
        if opponent_state.stats[STAT_HEALTH] <= 0 {
            saw_bot_dead = true;
        } else if saw_bot_dead {
            saw_bot_respawned = true;
        }

        let buttons = if opponent_state.stats[STAT_HEALTH] > 0 {
            BUTTON_ATTACK
        } else {
            0
        };
        sim.set_human_cmd(
            human,
            aim_cmd_toward(
                shooter_state.origin,
                shooter_state.viewheight,
                shooter_state.delta_angles,
                opponent_state.origin,
                WP_RAILGUN,
                buttons,
                100,
            ),
        );

        let events = sim.step_frame();
        assert_players_finite(&sim, "synthetic arena");

        let human_origin = sim.player(human).expect("human").ps.origin;
        let bot_origin = sim.player(bot).expect("bot").ps.origin;
        human_max_disp =
            human_max_disp.max(vector_length(&vector_subtract(&human_origin, &human_start)));
        bot_max_disp = bot_max_disp.max(vector_length(&vector_subtract(&bot_origin, &bot_start)));

        for ev in events {
            match ev {
                MatchEvent::Frag { killer, victim, .. } if killer == human && victim == bot => {
                    saw_frag = true;
                }
                MatchEvent::MatchEnded { reason } => {
                    assert_eq!(reason, ExitReason::FragLimit, "match ends on frag limit");
                    saw_match_ended = true;
                }
                _ => {}
            }
        }
        if sim.ended().is_some() {
            break;
        }
    }

    let summary = sim.summary();
    assert!(human_max_disp > 25.0, "human moved: {human_max_disp}");
    assert!(bot_max_disp > 25.0, "bot moved: {bot_max_disp}");
    assert!(summary.total_shots > 0, "weapons fired during match");
    assert!(saw_frag, "human fragged bot");
    assert!(saw_bot_dead, "bot died after lethal damage");
    assert!(saw_bot_respawned, "bot respawned after delay");
    assert!(saw_match_ended, "MatchEnded event emitted");
    assert_eq!(summary.ended, Some(ExitReason::FragLimit), "FragLimit exit");
    assert_eq!(
        sim.player(human).expect("human").ps.pm_type,
        PM_INTERMISSION,
        "players enter intermission on match end"
    );
    assert_eq!(
        summary.standings.first().map(|row| row.0),
        Some(human),
        "human leads final standings"
    );
}

#[test]
fn synthetic_items_and_jump_pad_launch() {
    let bsp = synthetic_trigger_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            frag_limit: 0,
            ..MatchConfig::default()
        },
    )
    .expect("load synthetic trigger arena");

    assert_eq!(sim.jump_pad_count(), 1, "one jump pad loaded");
    assert_eq!(sim.teleporter_count(), 1, "one teleporter loaded");
    assert_eq!(sim.hurt_trigger_count(), 1, "one hurt trigger loaded");
    assert_eq!(sim.item_count(), 2, "two pickup items loaded");

    let p0 = sim.add_human("Tester", Team::Free);
    let mut saw_rl_pickup = false;
    let mut saw_armor_pickup = false;
    let mut saw_jump_pad = false;

    for _ in 0..35 {
        let p = sim.player(p0).expect("player");
        let cmd = UserCmd {
            angles: [
                0_i32.wrapping_sub(p.ps.delta_angles[0]),
                0_i32.wrapping_sub(p.ps.delta_angles[1]),
                0_i32.wrapping_sub(p.ps.delta_angles[2]),
            ],
            weapon: u8::try_from(p.ps.weapon).unwrap_or(2),
            forward_move: 127,
            ..UserCmd::default()
        };
        sim.set_human_cmd(p0, cmd);
        for ev in sim.step_frame() {
            match ev {
                MatchEvent::ItemPickup {
                    client_num,
                    classname,
                } if client_num == p0 => {
                    if classname == "weapon_rocketlauncher" {
                        saw_rl_pickup = true;
                    } else if classname == "item_armor_combat" {
                        saw_armor_pickup = true;
                    }
                }
                MatchEvent::JumpPadLaunch { client_num } if client_num == p0 => {
                    saw_jump_pad = true;
                }
                _ => {}
            }
        }
        if saw_jump_pad {
            break;
        }
    }

    assert!(saw_rl_pickup, "player picked up weapon_rocketlauncher");
    assert!(saw_armor_pickup, "player picked up item_armor_combat");
    assert!(saw_jump_pad, "player launched off trigger_push jump pad");
    assert!(
        sim.player(p0).expect("player").ps.velocity[2] > 300.0,
        "jump pad imparted upward ballistic velocity"
    );
    assert_eq!(
        sim.player(p0).expect("player").ps.stats[STAT_ARMOR],
        50,
        "combat armor granted 50 armor"
    );
}

#[test]
fn synthetic_rocket_missile_impact_and_knockback() {
    let bsp = synthetic_trigger_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            frag_limit: 0,
            ..MatchConfig::default()
        },
    )
    .expect("load synthetic trigger arena");

    let shooter_id = sim.add_human("Rocketeer", Team::Free);
    let target_id = sim.add_human("Target", Team::Free);
    let now = sim.time_ms();
    {
        let shooter = sim.player_mut(shooter_id).expect("shooter");
        shooter.ps.origin = [-120.0, -200.0, 24.0];
        shooter.ps.velocity = [0.0; 3];
        shooter.ps.stats[STAT_WEAPONS] |= 1_i32 << WP_ROCKET_LAUNCHER;
        shooter.ps.ammo[WP_ROCKET_LAUNCHER] = 10;
        shooter.ps.weapon = usize_to_i32(WP_ROCKET_LAUNCHER);
        shooter.ps.weapon_time = 0;
        shooter.next_fire_ms = now;
    }
    {
        let victim = sim.player_mut(target_id).expect("target");
        victim.ps.origin = [160.0, -200.0, 24.0];
        victim.ps.velocity = [0.0; 3];
    }

    let hp_before = sim.player(target_id).expect("target").ps.stats[STAT_HEALTH];
    let shooter_ps = sim.player(shooter_id).expect("shooter").ps;
    sim.set_human_cmd(
        shooter_id,
        aim_cmd_toward(
            shooter_ps.origin,
            shooter_ps.viewheight,
            shooter_ps.delta_angles,
            [160.0, -200.0, 24.0],
            WP_ROCKET_LAUNCHER,
            BUTTON_ATTACK,
            0,
        ),
    );
    let _ = sim.step_frame();
    assert!(
        sim.active_missile_count() >= 1,
        "rocket entered flight on firing frame"
    );

    sim.set_human_cmd(shooter_id, UserCmd::default());
    let _ = sim.run_for_frames(15);
    let victim_after = sim.player(target_id).expect("target");
    assert!(
        victim_after.ps.stats[STAT_HEALTH] < hp_before,
        "rocket missile impacted and damaged target (before={hp_before}, after={})",
        victim_after.ps.stats[STAT_HEALTH]
    );
    assert!(
        victim_after.ps.origin[0] > 160.0,
        "rocket impact imparted positive X knockback"
    );
}

#[test]
fn synthetic_teleporter_hurt_trigger_and_item_respawn() {
    let bsp = synthetic_trigger_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            frag_limit: 0,
            ..MatchConfig::default()
        },
    )
    .expect("load synthetic trigger arena");
    let p0 = sim.add_human("Traveler", Team::Free);

    // Pick up weapon_rocketlauncher at (-260, 0, 24), wait past 5s respawn, and pick up again.
    sim.player_mut(p0).expect("p0").ps.origin = [-260.0, 0.0, 24.0];
    let first_pick = sim.step_frame();
    assert!(
        first_pick.iter().any(|e| matches!(
            e,
            MatchEvent::ItemPickup { classname, .. } if classname == "weapon_rocketlauncher"
        )),
        "first rocket launcher pickup succeeds"
    );
    sim.player_mut(p0).expect("p0").ps.origin = [0.0, -200.0, 24.0];
    let _ = sim.run_for_frames(105); // 5.25 seconds > 5s weapon respawn
    sim.player_mut(p0).expect("p0").ps.origin = [-260.0, 0.0, 24.0];
    let second_pick = sim.step_frame();
    assert!(
        second_pick.iter().any(|e| matches!(
            e,
            MatchEvent::ItemPickup { classname, .. } if classname == "weapon_rocketlauncher"
        )),
        "weapon_rocketlauncher respawns after 5s and can be picked up again"
    );

    // Touch trigger_teleport (*2) at x=112 -> arrives near (0, 280, 24).
    {
        let p = sim.player_mut(p0).expect("p0");
        p.ps.origin = [112.0, 0.0, 24.0];
        p.ps.velocity = [0.0; 3];
    }
    let tele_events = sim.step_frame();
    assert!(
        tele_events
            .iter()
            .any(|e| matches!(e, MatchEvent::Teleported { client_num } if *client_num == p0)),
        "touching trigger_teleport emits Teleported"
    );
    assert!(
        (sim.player(p0).expect("p0").ps.origin[1] - 280.0).abs() < 40.0,
        "teleporter relocated player to misc_teleporter_dest"
    );

    // Touch trigger_hurt (*3) at x=252 -> lethal suicide + respawn after 1s.
    {
        let p = sim.player_mut(p0).expect("p0");
        p.ps.origin = [252.0, 0.0, 24.0];
        p.ps.velocity = [0.0; 3];
    }
    let hurt_events = sim.step_frame();
    assert!(
        hurt_events
            .iter()
            .any(|e| matches!(e, MatchEvent::Suicide { victim, .. } if *victim == p0)),
        "touching void trigger_hurt emits Suicide"
    );
    assert_eq!(
        sim.player(p0).expect("p0").frags,
        -1,
        "suicide deducts 1 frag"
    );
    let _ = sim.run_for_frames(22);
    assert!(
        sim.player(p0).expect("p0").ps.stats[STAT_HEALTH] > 0,
        "player respawned cleanly after hurt death"
    );
}

#[test]
fn synthetic_ctf_flag_pickup_capture_and_limit_exit() {
    let bsp = synthetic_ctf_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ctf,
            frag_limit: 0,
            capture_limit: 1,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 99,
        },
    )
    .expect("load synthetic CTF arena");

    assert!(sim.has_ctf_flags(), "CTF flags loaded");
    let red = sim.add_human("RedRunner", Team::Red);
    let blue = sim.add_human("BlueDefender", Team::Blue);

    sim.player_mut(red).expect("red").ps.origin = [260.0, 0.0, 24.0];
    let pick_events = sim.step_frame();
    assert!(
        pick_events.iter().any(|e| matches!(
            e,
            MatchEvent::FlagEvent {
                client_num,
                team: Team::Blue,
                action: FlagAction::PickedUp
            } if *client_num == red
        )),
        "red picked up blue flag"
    );
    assert_eq!(
        sim.team_game().blue_status,
        FlagStatus::Taken,
        "blue flag marked Taken"
    );

    sim.player_mut(red).expect("red").ps.origin = [-260.0, 0.0, 24.0];
    let cap_events = sim.step_frame();
    assert!(
        cap_events.iter().any(|e| matches!(
            e,
            MatchEvent::FlagEvent {
                client_num,
                team: Team::Blue,
                action: FlagAction::Captured
            } if *client_num == red
        )),
        "red captured blue flag at red base"
    );
    assert_eq!(sim.team_game().red_score, 1, "red team score is 1");
    assert_eq!(
        sim.ended(),
        Some(ExitReason::CaptureLimit),
        "match ended via CaptureLimit"
    );
    assert_eq!(
        sim.player(blue).expect("blue").ps.pm_type,
        PM_INTERMISSION,
        "all players transition to intermission"
    );
}

#[test]
fn synthetic_ctf_flag_drop_and_teammate_return() {
    let bsp = synthetic_ctf_arena_bsp();
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ctf,
            frag_limit: 0,
            capture_limit: 5,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 101,
        },
    )
    .expect("load synthetic CTF arena");

    let red = sim.add_human("RedCarrier", Team::Red);
    let blue = sim.add_human("BlueGuard", Team::Blue);

    // Red grabs Blue flag then gets fragged by Blue with a railgun.
    sim.player_mut(red).expect("red").ps.origin = [260.0, 0.0, 24.0];
    let _ = sim.step_frame();
    assert_eq!(
        sim.player(red).expect("red").carrying_flag,
        Some(Team::Blue),
        "red carries blue flag"
    );

    {
        let r = sim.player_mut(red).expect("red");
        r.ps.origin = [0.0, 0.0, 24.0];
        r.ps.stats[STAT_HEALTH] = 50;
    }
    {
        let b = sim.player_mut(blue).expect("blue");
        b.ps.origin = [160.0, 0.0, 24.0];
        b.ps.stats[STAT_WEAPONS] |= 1_i32 << WP_RAILGUN;
        b.ps.ammo[WP_RAILGUN] = 10;
        b.ps.weapon = usize_to_i32(WP_RAILGUN);
    }
    let blue_ps = sim.player(blue).expect("blue").ps;
    sim.set_human_cmd(
        blue,
        aim_cmd_toward(
            blue_ps.origin,
            blue_ps.viewheight,
            blue_ps.delta_angles,
            [0.0, 0.0, 24.0],
            WP_RAILGUN,
            BUTTON_ATTACK,
            0,
        ),
    );
    let drop_events = sim.step_frame();
    assert!(
        drop_events.iter().any(|e| matches!(
            e,
            MatchEvent::FlagEvent {
                client_num,
                team: Team::Blue,
                action: FlagAction::Dropped
            } if *client_num == red
        )),
        "killing flag carrier drops the flag"
    );
    assert_eq!(
        sim.team_game().blue_status,
        FlagStatus::Dropped,
        "blue flag status is Dropped"
    );

    // Blue touches dropped Blue flag to return it to base.
    sim.set_human_cmd(blue, UserCmd::default());
    sim.player_mut(blue).expect("blue").ps.origin = [0.0, 0.0, 24.0];
    let ret_events = sim.step_frame();
    assert!(
        ret_events.iter().any(|e| matches!(
            e,
            MatchEvent::FlagEvent {
                client_num,
                team: Team::Blue,
                action: FlagAction::Returned
            } if *client_num == blue
        )),
        "blue returned dropped blue flag"
    );
    assert_eq!(
        sim.team_game().blue_status,
        FlagStatus::AtBase,
        "blue flag returned to AtBase"
    );
}

#[test]
fn synthetic_time_limit_ends_match_when_not_tied() {
    let bsp = build_synthetic_arena_bsp(
        "{\n\"classname\" \"worldspawn\"\n}\n\
         {\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"-100 0 24\"\n}\n\
         {\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"100 0 24\"\n}\n",
        &[],
    );
    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ffa,
            frag_limit: 0,
            capture_limit: 0,
            time_limit_minutes: 1,
            frame_msec: 1_000,
            seed: 55,
        },
    )
    .expect("load arena");

    let leader = sim.add_human("Leader", Team::Free);
    let _other = sim.add_human("Trailer", Team::Free);
    sim.player_mut(leader).expect("leader").frags = 3;

    let summary = sim.run_for_frames(65);
    assert_eq!(
        summary.ended,
        Some(ExitReason::TimeLimit),
        "match exits once 1-minute timelimit elapses with a clear leader"
    );
    assert_eq!(summary.time_ms, 60_000, "match stopped exactly at 60s");
}

#[test]
fn deterministic_simulation_produces_identical_results_for_same_seed() {
    let ents = r#"
{
"classname" "worldspawn"
}
{
"classname" "info_player_deathmatch"
"origin" "-300 -200 24"
"spawnflags" "1"
}
{
"classname" "info_player_deathmatch"
"origin" "300 200 24"
}
{
"classname" "weapon_shotgun"
"origin" "0 0 24"
}
{
"classname" "item_armor_shard"
"origin" "120 -80 24"
}
"#;
    let bsp = build_synthetic_arena_bsp(ents, &[]);
    let config = MatchConfig {
        gametype: GameType::Ffa,
        frag_limit: 10,
        capture_limit: 0,
        time_limit_minutes: 0,
        frame_msec: 50,
        seed: 2026,
    };

    let run_once = || {
        let mut sim = NativeMatchSim::from_bsp_bytes(&bsp, config).expect("load arena");
        let _ = sim.add_bot("Sarge", 4.0, Team::Free);
        let _ = sim.add_bot("Visor", 4.0, Team::Free);
        let summary = sim.run_for_frames(120);
        let origins: Vec<[f32; 3]> = sim.players().iter().map(|p| p.ps.origin).collect();
        (summary, origins)
    };

    let (s1, o1) = run_once();
    let (s2, o2) = run_once();
    assert_eq!(
        s1, s2,
        "summaries must be bit-identical for identical seeds"
    );
    assert_eq!(o1, o2, "final bot origins must be bit-identical");
    assert!(s1.total_shots > 0, "bots engaged and fired in arena");
    assert_eq!(WP_MACHINEGUN, 2, "machinegun weapon id matches Q3A");
}

#[test]
fn asset_q3dm1_four_bot_ffa_match() {
    let Some(bsp) = load_real_bsp("q3dm1") else {
        return;
    };

    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ffa,
            frag_limit: 30,
            capture_limit: 0,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 4242,
        },
    )
    .expect("load real maps/q3dm1.bsp");

    assert!(sim.spawn_point_count() >= 6, "q3dm1 has >= 6 spawns");
    assert!(sim.item_count() >= 15, "q3dm1 has real map items");

    let bot_specs = [
        ("Sarge", 4.0_f32),
        ("Visor", 4.0_f32),
        ("Anarki", 4.5_f32),
        ("Xaero", 4.5_f32),
    ];
    let mut ids = [0_usize; 4];
    for (slot, (name, skill)) in bot_specs.iter().enumerate() {
        ids[slot] = sim.add_bot(name, *skill, Team::Free);
    }

    let initial_origins: [[f32; 3]; 4] =
        std::array::from_fn(|slot| sim.player(ids[slot]).expect("bot").ps.origin);
    let mut max_displacements = [0.0_f32; 4];
    let mut min_health_seen = i32::MAX;
    let mut pickup_events = 0_u32;
    let mut frag_events = 0_u32;

    for _ in 0..420 {
        let events = sim.step_frame();
        assert_players_finite(&sim, "q3dm1 4-bot FFA");

        for (slot, &id) in ids.iter().enumerate() {
            let p = sim.player(id).expect("bot");
            let disp = vector_length(&vector_subtract(&p.ps.origin, &initial_origins[slot]));
            max_displacements[slot] = max_displacements[slot].max(disp);
            min_health_seen = min_health_seen.min(p.ps.stats[STAT_HEALTH]);

            for axis in 0..3 {
                assert!(
                    p.ps.origin[axis].abs() < 16_384.0,
                    "q3dm1 bot {} out of world bounds: {:?}",
                    p.name,
                    p.ps.origin
                );
            }
        }

        for ev in events {
            match ev {
                MatchEvent::ItemPickup { .. } => pickup_events += 1,
                MatchEvent::Frag { .. } => frag_events += 1,
                _ => {}
            }
        }
    }

    let summary = sim.summary();
    assert_eq!(summary.frame_count, 420, "ran full 420 frames");
    assert_eq!(summary.time_ms, 21_000, "simulated 21 seconds of game time");

    for (slot, &disp) in max_displacements.iter().enumerate() {
        assert!(
            disp > 50.0,
            "q3dm1 bot {} must move across real BSP geometry (disp={disp})",
            bot_specs[slot].0
        );
    }
    assert!(
        pickup_events > 0 && summary.total_pickups > 0,
        "bots picked up real q3dm1 map items (pickups={pickup_events})"
    );
    assert!(
        summary.total_shots > 0,
        "bots fired real weapons on q3dm1 (shots={})",
        summary.total_shots
    );
    assert!(
        min_health_seen < 125 || frag_events > 0,
        "bots dealt real combat damage on q3dm1 (min_hp={min_health_seen}, frags={frag_events})"
    );
}

#[test]
fn asset_q3dm17_bots_launch_on_real_jump_pads() {
    let Some(bsp) = load_real_bsp("q3dm17") else {
        return;
    };

    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ffa,
            frag_limit: 30,
            capture_limit: 0,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 1717,
        },
    )
    .expect("load real maps/q3dm17.bsp");

    assert_eq!(sim.jump_pad_count(), 13, "q3dm17 has 13 real jump pads");
    assert_eq!(sim.teleporter_count(), 3, "q3dm17 has 3 real teleporters");
    assert_eq!(
        sim.hurt_trigger_count(),
        1,
        "q3dm17 has 1 void trigger_hurt"
    );

    for (name, skill) in [
        ("Sarge", 4.0_f32),
        ("Visor", 4.0_f32),
        ("Anarki", 4.0_f32),
        ("Xaero", 4.0_f32),
    ] {
        let _ = sim.add_bot(name, skill, Team::Free);
    }

    let mut jump_pad_launches = 0_u32;
    for _ in 0..420 {
        let events = sim.step_frame();
        assert_players_finite(&sim, "q3dm17 jump pad match");
        for ev in events {
            if matches!(ev, MatchEvent::JumpPadLaunch { .. }) {
                jump_pad_launches += 1;
            }
        }
    }

    assert!(
        jump_pad_launches > 0,
        "bots must launch on real q3dm17 jump pads (launches={jump_pad_launches})"
    );
}

#[test]
fn asset_q3ctf1_two_vs_two_ctf_match() {
    let Some(bsp) = load_real_bsp("q3ctf1") else {
        return;
    };

    let mut sim = NativeMatchSim::from_bsp_bytes(
        &bsp,
        MatchConfig {
            gametype: GameType::Ctf,
            frag_limit: 0,
            capture_limit: 8,
            time_limit_minutes: 0,
            frame_msec: 50,
            seed: 31337,
        },
    )
    .expect("load real maps/q3ctf1.bsp");

    assert!(sim.has_ctf_flags(), "q3ctf1 loads both red and blue flags");
    assert!(
        sim.spawn_point_count() >= 26,
        "q3ctf1 loads CTF team spawns and DM spawns"
    );
    assert!(sim.item_count() >= 20, "q3ctf1 loads real map items");

    let red0 = sim.add_bot("Sarge", 4.0, Team::Red);
    let red1 = sim.add_bot("Major", 3.5, Team::Red);
    let blue0 = sim.add_bot("Visor", 4.0, Team::Blue);
    let blue1 = sim.add_bot("Xaero", 4.5, Team::Blue);

    let red0_y = sim.player(red0).expect("red0").ps.origin[1];
    let red1_y = sim.player(red1).expect("red1").ps.origin[1];
    let blue0_y = sim.player(blue0).expect("blue0").ps.origin[1];
    let blue1_y = sim.player(blue1).expect("blue1").ps.origin[1];
    assert!(
        red0_y < -1500.0 && red1_y < -1500.0,
        "Red bots spawn in Red Base: y=({red0_y}, {red1_y})"
    );
    assert!(
        blue0_y > 500.0 && blue1_y > 500.0,
        "Blue bots spawn in Blue Base: y=({blue0_y}, {blue1_y})"
    );

    let start_origins: [[f32; 3]; 4] = std::array::from_fn(|i| sim.players()[i].ps.origin);
    let mut max_disp = [0.0_f32; 4];

    for _ in 0..320 {
        let _ = sim.step_frame();
        assert_players_finite(&sim, "q3ctf1 2v2 CTF");
        for (i, p) in sim.players().iter().enumerate() {
            let d = vector_length(&vector_subtract(&p.ps.origin, &start_origins[i]));
            max_disp[i] = max_disp[i].max(d);
        }
    }

    let summary = sim.summary();
    assert_eq!(summary.frame_count, 320, "q3ctf1 ran 320 frames cleanly");
    assert_eq!(
        summary.standings.len(),
        4,
        "all 4 players ranked in standings"
    );
    for (i, &d) in max_disp.iter().enumerate() {
        assert!(
            d > 40.0,
            "q3ctf1 bot {i} moved across CTF arena geometry (disp={d})"
        );
    }
}
