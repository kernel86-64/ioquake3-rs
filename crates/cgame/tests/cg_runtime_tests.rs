//! End-to-end integration tests for [`ioq3_cgame::cg_runtime::CgRuntime`].

use std::path::Path;
use std::sync::Arc;

use ioq3_cgame::cg_draw::{GameType, HudToggle, Team};
use ioq3_cgame::cg_localents::{MARK_TOTAL_TIME, MarkFadeMode};
use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
use ioq3_cgame::cg_runtime::{CgRuntime, CgRuntimeConfig, PredictionMode, ScoreboardVisibility};
use ioq3_cgame::cg_snapshot::{
    CS_INTERMISSION, CS_LEVEL_START_TIME, CS_MESSAGE, CS_PLAYERS, CS_SCORES1, CS_SCORES2,
    CS_SERVERINFO, CgSnapshot, ChatChannel, ET_EVENTS, ET_PLAYER, SNAPFLAG_NOT_ACTIVE,
    TR_INTERPOLATE,
};
use ioq3_cgame::cg_view::{
    CameraMode, DEFAULT_VIEWHEIGHT, DF_FIXED_FOV, PM_INTERMISSION, PM_NORMAL, PmovePredictor,
    STAT_HEALTH,
};
use ioq3_cgame::cg_weapons::{
    CgameEffect, EV_BULLET_HIT_FLESH, EV_BULLET_HIT_WALL, EV_ITEM_PICKUP, EV_MISSILE_HIT,
    EV_PLAYER_TELEPORT_IN, EV_RAILTRAIL, WP_RAILGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_cgame::cl_parse::ClientMessageParser;
use ioq3_cgame::demo::DemoReader;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::gl_state::{GlCall, MockGl};
use ioq3_renderer::shader::ShaderRegistry;
use ioq3_renderer::types::{PolyVert, RefExport, StereoFrame};
use ioq3_renderer::{EmptyAssets, Q3Renderer};

const STAT_WEAPONS: usize = 2;
const STAT_ARMOR: usize = 3;
const PERS_SCORE: usize = 0;
const WP_ROCKET_AMMO_IDX: usize = 5;
const WP_RAIL_AMMO_IDX: usize = 7;

struct NoOpPredictor;

impl PmovePredictor for NoOpPredictor {
    fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip_map: Option<&ClipMap>) {}
}

struct LinearPredictor {
    steps: usize,
}

impl LinearPredictor {
    const fn new() -> Self {
        Self { steps: 0 }
    }
}

impl PmovePredictor for LinearPredictor {
    fn step(&mut self, ps: &mut PlayerState, cmd: &UserCmd, _clip_map: Option<&ClipMap>) {
        let dt_ms = cmd.server_time.saturating_sub(ps.command_time).max(0);
        let dt_hundredths = f32::from(i16::try_from(dt_ms).unwrap_or(0)) / 100.0;
        ps.origin[0] += f32::from(cmd.forward_move) * dt_hundredths;
        ps.origin[1] += f32::from(cmd.right_move) * dt_hundredths;
        ps.command_time = cmd.server_time;
        self.steps += 1;
    }
}

fn make_player_state(
    client_num: i32,
    command_time: i32,
    origin: [f32; 3],
    health: i32,
    armor: i32,
) -> PlayerState {
    let mut ps = PlayerState {
        command_time,
        pm_type: PM_NORMAL,
        origin,
        viewangles: [0.0, 0.0, 0.0],
        viewheight: DEFAULT_VIEWHEIGHT,
        client_num,
        weapon: WP_ROCKET_LAUNCHER,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = health;
    ps.stats[STAT_ARMOR] = armor;
    ps.stats[STAT_WEAPONS] = (1 << WP_ROCKET_LAUNCHER) | (1 << WP_RAILGUN);
    ps.ammo[WP_ROCKET_AMMO_IDX] = 15;
    ps.ammo[WP_RAIL_AMMO_IDX] = 10;
    ps.persistant[PERS_SCORE] = 7;
    ps
}

fn make_interpolated_player_entity(number: i32, origin: [f32; 3]) -> EntityState {
    EntityState {
        number,
        e_type: ET_PLAYER,
        pos: Trajectory {
            tr_type: TR_INTERPOLATE,
            tr_base: origin,
            ..Trajectory::default()
        },
        origin,
        client_num: number,
        weapon: WP_ROCKET_LAUNCHER,
        ..EntityState::default()
    }
}

fn make_event_entity(
    number: i32,
    event_code: i32,
    event_parm: i32,
    origin: [f32; 3],
    origin2: [f32; 3],
    weapon: i32,
) -> EntityState {
    EntityState {
        number,
        e_type: ET_EVENTS + event_code,
        pos: Trajectory {
            tr_type: 0,
            tr_base: origin,
            ..Trajectory::default()
        },
        origin,
        origin2,
        event_parm,
        weapon,
        ..EntityState::default()
    }
}

fn build_synthetic_gamestate() -> CgameGameState {
    let mut gs = CgameGameState::new();
    assert!(
        gs.set_configstring(
            CS_SERVERINFO,
            "\\mapname\\q3dm17\\g_gametype\\0\\fraglimit\\20\\timelimit\\15\\sv_maxclients\\8",
        ),
        "setting CS_SERVERINFO must succeed"
    );
    assert!(
        gs.set_configstring(CS_LEVEL_START_TIME, "1000"),
        "setting CS_LEVEL_START_TIME must succeed"
    );
    assert!(
        gs.set_configstring(CS_SCORES1, "7"),
        "setting CS_SCORES1 must succeed"
    );
    assert!(
        gs.set_configstring(CS_SCORES2, "4"),
        "setting CS_SCORES2 must succeed"
    );
    assert!(
        gs.set_configstring(CS_PLAYERS, "\\n\\^2Ranger\\t\\0"),
        "setting CS_PLAYERS+0 must succeed"
    );
    assert!(
        gs.set_configstring(CS_PLAYERS + 1, "\\n\\^1Sarge\\t\\0"),
        "setting CS_PLAYERS+1 must succeed"
    );
    gs
}

fn make_synthetic_renderer(width: i32, height: i32) -> Q3Renderer<MockGl> {
    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/synthetic_fx.shader",
        r"
        rocketExplosion
        {
            {
                map *white
                blendFunc add
                rgbGen entity
            }
        }
        railExplosion
        {
            {
                map *white
                blendFunc add
                rgbGen entity
            }
        }
        railCore
        {
            {
                map *white
                blendFunc add
                rgbGen entity
            }
        }
        bulletExplosion
        {
            {
                map *white
                blendFunc add
                rgbGen entity
            }
        }
        teleportEffect
        {
            {
                map *white
                blendFunc add
                rgbGen entity
            }
        }
        gfx/damage/plasma_mrk
        {
            polygonOffset
            {
                map *white
                blendFunc blend
                rgbGen vertex
            }
        }
        ",
    );
    Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(EmptyAssets), width, height)
}

fn build_three_synthetic_snapshots() -> [CgameSnapshot; 3] {
    let snap1 = CgameSnapshot {
        server_time: 1000,
        ps: make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 50),
        entities: vec![make_interpolated_player_entity(1, [200.0, 0.0, 24.0])],
        ..CgameSnapshot::default()
    };
    let snap2 = CgameSnapshot {
        server_time: 1100,
        ps: make_player_state(0, 1100, [16.0, 0.0, 24.0], 85, 40),
        entities: vec![
            make_interpolated_player_entity(1, [240.0, 10.0, 24.0]),
            make_event_entity(
                40,
                EV_MISSILE_HIT,
                0,
                [180.0, 0.0, 32.0],
                [0.0; 3],
                WP_ROCKET_LAUNCHER,
            ),
            make_event_entity(
                41,
                EV_RAILTRAIL,
                0,
                [260.0, 16.0, 48.0],
                [40.0, 0.0, 48.0],
                WP_RAILGUN,
            ),
        ],
        ..CgameSnapshot::default()
    };
    let snap3 = CgameSnapshot {
        server_time: 1200,
        ps: make_player_state(0, 1200, [32.0, 0.0, 24.0], 85, 40),
        entities: vec![make_interpolated_player_entity(1, [280.0, 20.0, 24.0])],
        ..CgameSnapshot::default()
    };
    [snap1, snap2, snap3]
}

fn render_one_frame(
    runtime: &mut CgRuntime,
    renderer: &mut Q3Renderer<MockGl>,
    predictor: &mut impl PmovePredictor,
    render_time_ms: i32,
    clip: Option<&ClipMap>,
) -> ioq3_cgame::cg_runtime::CgFrameReport {
    renderer.begin_frame(StereoFrame::Center);
    let report = runtime.draw_active_frame(render_time_ms, &[], clip, predictor, renderer);
    let _ = renderer.end_frame();
    report
}

fn setup_synthetic_runtime() -> (CgRuntime, Q3Renderer<MockGl>) {
    let mut renderer = make_synthetic_renderer(800, 600);
    let config = CgRuntimeConfig {
        screen_width: 800,
        screen_height: 600,
        fov: 95.0,
        draw_2d: HudToggle::Enabled,
        camera_mode: CameraMode::FirstPerson,
        error_decay_ms: 100,
    };

    let mut runtime = CgRuntime::init(config, &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());
    for snap in build_three_synthetic_snapshots() {
        runtime.ingest_parsed_snapshot(snap);
    }
    runtime.queue_server_command("cs 3 \"The Longest Yard\"");
    runtime.queue_server_command("cp \"FIGHT!\"");
    runtime.queue_server_command(
        "scores 2 7 4 0 7 25 3 0 0 55 1 0 0 0 0 0 0 1 4 40 3 0 0 38 0 0 0 0 0 0 0",
    );
    (runtime, renderer)
}

#[test]
fn synthetic_multi_snapshot_lifecycle_with_q3_renderer_and_explosions() {
    let (mut runtime, mut renderer) = setup_synthetic_runtime();
    assert!(
        runtime.is_initialized()
            && runtime.hud_media.charset.is_valid()
            && runtime.effect_media.rocket_explosion.is_valid(),
        "CgRuntime::init must initialize runtime and register HUD/explosion shaders"
    );
    assert_eq!(
        (
            runtime.server_info.map_name.as_str(),
            runtime.scoreboard.gametype,
            runtime.client_info(0).map(|c| c.name.as_str()),
        ),
        ("q3dm17", GameType::Ffa, Some("^2Ranger")),
        "ingest_gamestate must parse mapname, gametype, and CS_PLAYERS client names"
    );

    let mut predictor = NoOpPredictor;

    // Frame 1 (t = 1000ms): initial snapshot, configstring/cp/scores commands, and 2D HUD.
    let report1 = render_one_frame(&mut runtime, &mut renderer, &mut predictor, 1000, None);
    assert_eq!(
        (
            report1.render_time_ms,
            report1.snapshots_transitioned,
            report1.server_commands_processed,
            report1.entities_submitted,
        ),
        (1000, 1, 3, 1),
        "frame 1 report must reflect initial activation, 3 server commands, and 1 entity"
    );
    assert_eq!(
        (
            runtime.configstrings.get(CS_MESSAGE),
            runtime
                .active_center_print
                .as_ref()
                .map(|b| b.text.as_str()),
            runtime.scoreboard.entries.len(),
        ),
        (Some("The Longest Yard"), Some("FIGHT!"), 2),
        "cs, cp, and scores server commands must update configstrings, banner, and scoreboard"
    );
    assert!(
        report1.hud_stats.pics > 0
            && report1.hud_stats.chars > 0
            && renderer.last_frame_stats().cmds_2d_drawn == report1.hud_stats.total(),
        "frame 1 HUD must emit pics/chars matching Q3Renderer cmds_2d_drawn"
    );

    // Frame 2 (t = 1100ms): transitions to snap2, spawns rocket explosion + rail trail.
    let report2 = render_one_frame(&mut runtime, &mut renderer, &mut predictor, 1100, None);
    assert_eq!(
        (
            report2.snapshots_transitioned,
            report2.local_events_count,
            runtime.local_entities.len()
        ),
        (1, 2, 3),
        "frame 2 must transition snap2, dispatch 2 weapon events, and spawn 3 local entities"
    );
    assert!(
        report2.entities_submitted >= 4 && renderer.last_frame_stats().triangles_drawn > 0,
        "explosion sprites and rail trail must draw 3D triangles through Q3Renderer<MockGl>"
    );

    // Frame 3 (t = 1150ms): interpolated halfway between snap2 and snap3 with scoreboard visible.
    runtime.set_scoreboard_visibility(ScoreboardVisibility::Visible);
    let report3 = render_one_frame(&mut runtime, &mut renderer, &mut predictor, 1150, None);
    assert_eq!(
        report3.snapshots_transitioned, 0,
        "interpolated frame at 1150ms must remain between snap2 and snap3"
    );
    assert!(
        (runtime.snapshots.frame_interpolation - 0.5).abs() < 1e-4,
        "frame_interpolation at 1150ms must be 0.5, got {}",
        runtime.snapshots.frame_interpolation
    );
    assert!(
        report3.hud_stats.total() > report2.hud_stats.total()
            && renderer.last_frame_stats().cmds_2d_drawn == report3.hud_stats.total(),
        "scoreboard must add 2D draw calls matching Q3Renderer cmds_2d_drawn"
    );

    // Frame 4 (t = 1200ms) -> snap3, then shutdown cleanly.
    let report4 = render_one_frame(&mut runtime, &mut renderer, &mut predictor, 1200, None);
    assert_eq!(
        report4.snapshots_transitioned, 1,
        "frame 4 at 1200ms must transition into snap3"
    );
    runtime.shutdown();
    assert!(
        !runtime.is_initialized()
            && runtime.local_entities.is_empty()
            && runtime.active_center_print.is_none(),
        "shutdown must reset initialized flag, local entities, and banners"
    );
    let post_shutdown = runtime.draw_active_frame(1300, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        (
            post_shutdown.entities_submitted,
            post_shutdown.hud_stats.total()
        ),
        (0, 0),
        "draw_active_frame after shutdown must be a clean no-op"
    );
}

#[test]
fn server_commands_dispatch_cs_scores_cp_chat_and_map_restart() {
    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());

    let snap1 = CgSnapshot {
        server_time: 2000,
        ps: make_player_state(0, 2000, [0.0, 0.0, 24.0], 100, 0),
        entities: vec![make_event_entity(
            55,
            EV_MISSILE_HIT,
            0,
            [100.0, 0.0, 24.0],
            [0.0; 3],
            WP_ROCKET_LAUNCHER,
        )],
        server_commands: vec![
            "cs 6 \"14\"".to_owned(),
            "cs 7 \"11\"".to_owned(),
            "cs 24 \"textures/a=textures/b:0.5@\"".to_owned(),
            "cp \"OVERTIME!\"".to_owned(),
            "chat \"Sarge:\x19 nice shot\"".to_owned(),
            "tchat \"Visor:\x19 defend base\"".to_owned(),
            "print \"Sarge entered the game\n\"".to_owned(),
        ],
        ..CgSnapshot::default()
    };
    runtime.ingest_snapshot(snap1);

    let mut predictor = NoOpPredictor;
    let rep1 = runtime.draw_active_frame(2000, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        rep1.server_commands_processed, 7,
        "all 7 server commands on snap1 must be processed"
    );
    assert_eq!(runtime.scores1, 14, "cs 6 must update scores1");
    assert_eq!(runtime.scores2, 11, "cs 7 must update scores2");
    assert_eq!(
        runtime.chat_log.len(),
        2,
        "chat and tchat must append two ChatMessage entries"
    );
    assert_eq!(
        runtime.chat_log[0].text, "Sarge: nice shot",
        "chat must strip \\x19 escape marker"
    );
    assert_eq!(
        runtime.chat_log[0].channel,
        ChatChannel::All,
        "chat must use ChatChannel::All"
    );
    assert_eq!(
        runtime.chat_log[1].text, "Visor: defend base",
        "tchat must strip \\x19 escape marker"
    );
    assert_eq!(
        runtime.chat_log[1].channel,
        ChatChannel::Team,
        "tchat must use ChatChannel::Team"
    );
    assert_eq!(
        runtime.console_prints.len(),
        1,
        "print command must append to console_prints"
    );
    assert_eq!(
        runtime.local_entities.len(),
        1,
        "rocket hit must leave 1 explosion before map_restart"
    );

    // Now deliver a snapshot with `map_restart` and verify transient state resets cleanly.
    let snap2 = CgSnapshot {
        server_time: 2100,
        ps: make_player_state(0, 2100, [0.0, 0.0, 24.0], 100, 0),
        server_commands: vec!["map_restart".to_owned()],
        ..CgSnapshot::default()
    };
    runtime.ingest_snapshot(snap2);
    let rep2 = runtime.draw_active_frame(2100, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        rep2.server_commands_processed, 1,
        "map_restart command must be counted"
    );
    assert_eq!(
        runtime.map_restart_count, 1,
        "map_restart must increment map_restart_count"
    );
    assert!(
        runtime.local_entities.is_empty(),
        "map_restart must clear active local entities"
    );
    assert!(
        runtime.active_center_print.is_none(),
        "map_restart must clear active center print banner"
    );
}

#[test]
fn player_prediction_and_camera_modes_drive_refdef() {
    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

    let snap = CgameSnapshot {
        server_time: 1000,
        ps: make_player_state(0, 1000, [100.0, 0.0, 24.0], 100, 0),
        ..CgameSnapshot::default()
    };
    runtime.ingest_parsed_snapshot(snap);

    let cmds = vec![
        UserCmd {
            server_time: 1050,
            forward_move: 100,
            ..UserCmd::default()
        },
        UserCmd {
            server_time: 1100,
            forward_move: 100,
            ..UserCmd::default()
        },
    ];
    let mut predictor = LinearPredictor::new();

    let _ = runtime.draw_active_frame(1100, &cmds, None, &mut predictor, &mut renderer);
    assert_eq!(
        predictor.steps, 2,
        "CgPredictState must replay both unacknowledged usercmds"
    );

    let predicted = runtime
        .last_predicted_ps
        .expect("last_predicted_ps must be populated");
    assert!(
        (predicted.origin[0] - 200.0).abs() < 1e-3,
        "predicted origin[0] must advance from 100 to 200, got {}",
        predicted.origin[0]
    );
    let first_person_refdef = runtime
        .last_refdef
        .clone()
        .expect("last_refdef must be populated");
    assert!(
        (first_person_refdef.vieworg[0] - 200.0).abs() < 1e-3,
        "first-person refdef.vieworg[0] must match predicted origin"
    );
    assert!(
        (first_person_refdef.vieworg[2] - (24.0 + 26.0)).abs() < 1e-3,
        "first-person refdef.vieworg[2] must include DEFAULT_VIEWHEIGHT (26), got {}",
        first_person_refdef.vieworg[2]
    );

    // Switch to third-person and verify camera pulls back behind player.
    runtime.set_camera_mode(CameraMode::ThirdPerson);
    let _ = runtime.draw_active_frame(1100, &cmds, None, &mut predictor, &mut renderer);
    let third_person_refdef = runtime
        .last_refdef
        .clone()
        .expect("third-person refdef must be populated");
    assert!(
        third_person_refdef.vieworg[0] < predicted.origin[0] - 10.0,
        "third-person camera must pull behind player along -X (vieworg={:?}, player={:?})",
        third_person_refdef.vieworg,
        predicted.origin
    );

    // Disabling 2D HUD suppresses both HUD and scoreboard rendering cleanly.
    runtime.set_scoreboard_visibility(ScoreboardVisibility::Visible);
    runtime.set_hud_draw_2d(HudToggle::Disabled);
    let disabled_report =
        runtime.draw_active_frame(1100, &cmds, None, &mut predictor, &mut renderer);
    assert_eq!(
        disabled_report.hud_stats.total(),
        0,
        "HudToggle::Disabled must suppress all 2D HUD and scoreboard draw calls"
    );
}

#[test]
fn entity_events_spawn_pickup_banner_bullet_impacts_and_teleport_effects() {
    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

    let mut local_player_ent = make_interpolated_player_entity(0, [0.0, 0.0, 24.0]);
    local_player_ent.event = EV_ITEM_PICKUP;
    local_player_ent.event_parm = 12; // Rocket Launcher

    let snap = CgameSnapshot {
        server_time: 3000,
        ps: make_player_state(0, 3000, [0.0, 0.0, 24.0], 100, 25),
        entities: vec![
            local_player_ent,
            make_event_entity(60, EV_BULLET_HIT_WALL, 0, [120.0, 0.0, 24.0], [0.0; 3], 2),
            make_event_entity(61, EV_BULLET_HIT_FLESH, 0, [140.0, 0.0, 24.0], [0.0; 3], 2),
            make_event_entity(
                62,
                EV_PLAYER_TELEPORT_IN,
                0,
                [160.0, 0.0, 24.0],
                [0.0; 3],
                0,
            ),
        ],
        ..CgameSnapshot::default()
    };
    runtime.ingest_parsed_snapshot(snap);

    let mut predictor = NoOpPredictor;
    let rep = runtime.draw_active_frame(3000, &[], None, &mut predictor, &mut renderer);

    assert_eq!(
        rep.local_events_count, 4,
        "all 4 entity events must be dispatched"
    );
    let banner = runtime
        .pickup_banner
        .as_ref()
        .expect("EV_ITEM_PICKUP on local player must set pickup_banner");
    assert_eq!(
        banner.name, "Rocket Launcher",
        "item index 12 must map to Rocket Launcher"
    );
    assert!(
        banner.icon.is_valid(),
        "Rocket Launcher pickup banner must have a valid icon handle"
    );
    assert_eq!(
        runtime.local_entities.len(),
        3,
        "bullet wall hit, bullet flesh hit, and teleport-in must spawn 3 local entities"
    );
    assert!(
        runtime
            .last_effects
            .iter()
            .any(|eff| matches!(eff, CgameEffect::SpawnTeleportEffect { .. })),
        "last_effects must record SpawnTeleportEffect"
    );

    // Advance beyond all effect lifetimes (300..600ms) -> all 3 local entities expire cleanly.
    let snap_later = CgameSnapshot {
        server_time: 4000,
        ps: make_player_state(0, 4000, [0.0, 0.0, 24.0], 100, 25),
        ..CgameSnapshot::default()
    };
    runtime.ingest_parsed_snapshot(snap_later);
    let _ = runtime.draw_active_frame(4000, &[], None, &mut predictor, &mut renderer);
    assert!(
        runtime.local_entities.is_empty(),
        "local entities must expire once render_time_ms >= end_time"
    );
}

#[test]
fn marks_pool_and_inactive_snapshots_behave_accurately() {
    let mut renderer = make_synthetic_renderer(640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    let mut predictor = NoOpPredictor;

    // Inactive snapshot (`SNAPFLAG_NOT_ACTIVE`) is skipped by SnapshotTimeline.
    let inactive = CgameSnapshot {
        snap_flags: SNAPFLAG_NOT_ACTIVE,
        server_time: 500,
        ps: make_player_state(0, 500, [0.0; 3], 100, 0),
        ..CgameSnapshot::default()
    };
    runtime.ingest_parsed_snapshot(inactive);
    let skipped = runtime.draw_active_frame(500, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        skipped.entities_submitted, 0,
        "SNAPFLAG_NOT_ACTIVE snapshot must not submit entities"
    );

    // Add a persistent impact mark polygon directly into MarkPolyPool and verify submission + expiry.
    let mark_shader = runtime.effect_media.energy_mark;
    let tri = vec![
        PolyVert {
            xyz: [100.0, -8.0, 0.0],
            st: [0.0, 0.0],
            modulate: [255, 255, 255, 255],
        },
        PolyVert {
            xyz: [100.0, 8.0, 0.0],
            st: [1.0, 0.0],
            modulate: [255, 255, 255, 255],
        },
        PolyVert {
            xyz: [100.0, 0.0, 16.0],
            st: [0.5, 1.0],
            modulate: [255, 255, 255, 255],
        },
    ];
    let _ = runtime.marks.add_mark_poly(
        mark_shader,
        1000,
        MarkFadeMode::AlphaFade,
        [255, 255, 255, 255],
        tri,
    );

    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0),
        ..CgameSnapshot::default()
    });
    renderer.begin_frame(StereoFrame::Center);
    let active_rep = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);
    let _ = renderer.end_frame();
    assert_eq!(
        active_rep.marks_drawn, 1,
        "active mark polygon must be submitted and reported in marks_drawn"
    );
    assert!(
        renderer.last_frame_stats().triangles_drawn > 0,
        "mark polygon must produce triangles in Q3Renderer<MockGl>"
    );

    // After MARK_TOTAL_TIME (10_000 ms), mark expires cleanly.
    let expired_time = 1000 + MARK_TOTAL_TIME + 100;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: expired_time,
        ps: make_player_state(0, expired_time, [0.0, 0.0, 24.0], 100, 0),
        ..CgameSnapshot::default()
    });
    let expired_rep =
        runtime.draw_active_frame(expired_time, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        expired_rep.marks_drawn, 0,
        "expired mark polygon must not be drawn"
    );
}

#[test]
fn intermission_and_fixed_fov_match_q3a_rules() {
    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let config = CgRuntimeConfig {
        fov: 120.0,
        ..CgRuntimeConfig::default()
    };
    let mut runtime = CgRuntime::init(config, &mut renderer);

    let mut gs = CgameGameState::new();
    let serverinfo = format!("\\mapname\\q3tourney2\\g_gametype\\3\\dmflags\\{DF_FIXED_FOV}");
    assert!(
        gs.set_configstring(CS_SERVERINFO, &serverinfo),
        "setting CS_SERVERINFO with DF_FIXED_FOV must succeed"
    );
    assert!(
        gs.set_configstring(CS_PLAYERS, "\\n\\RedLead\\t\\1"),
        "setting CS_PLAYERS+0 red player must succeed"
    );
    assert!(
        gs.set_configstring(CS_PLAYERS + 1, "\\n\\BlueLead\\t\\2"),
        "setting CS_PLAYERS+1 blue player must succeed"
    );
    runtime.ingest_gamestate(&gs);
    assert_eq!(
        runtime.scoreboard.gametype,
        GameType::Team,
        "g_gametype 3 must map to GameType::Team"
    );
    assert_eq!(
        runtime.client_info(0).map(|c| c.team),
        Some(Team::Red),
        "t=1 must map to Team::Red"
    );
    assert_eq!(
        runtime.client_info(1).map(|c| c.team),
        Some(Team::Blue),
        "t=2 must map to Team::Blue"
    );

    let mut predictor = NoOpPredictor;

    // Regular gameplay frame: DF_FIXED_FOV locks 4:3 fov_x to 90 degrees despite config.fov = 120.
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: make_player_state(0, 1000, [0.0; 3], 100, 0),
        ..CgameSnapshot::default()
    });
    let normal_rep = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);
    let refdef = runtime
        .last_refdef
        .clone()
        .expect("refdef must exist after active frame");
    assert!(
        (refdef.fov_x - 90.0).abs() < 1e-2,
        "DF_FIXED_FOV must lock 4:3 fov_x to 90.0 degrees, got {}",
        refdef.fov_x
    );

    // Intermission (via CS_INTERMISSION + PM_INTERMISSION) auto-renders scoreboard without explicit toggle.
    let mut inter_ps = make_player_state(0, 2000, [0.0; 3], 100, 0);
    inter_ps.pm_type = PM_INTERMISSION;
    runtime.queue_server_command(format!("cs {CS_INTERMISSION} \"1\""));
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 2000,
        ps: inter_ps,
        ..CgameSnapshot::default()
    });
    let inter_rep = runtime.draw_active_frame(2000, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        runtime.intermission, 1,
        "cs CS_INTERMISSION 1 must set intermission flag"
    );
    assert!(
        inter_rep.hud_stats.total() > normal_rep.hud_stats.total(),
        "intermission must automatically draw scoreboard overlay ({} vs {})",
        inter_rep.hud_stats.total(),
        normal_rep.hud_stats.total()
    );
}

#[derive(Default)]
struct DemoPlaybackTotals {
    gamestate_ingested: bool,
    live_snapshots_fed: usize,
    total_transitions: usize,
    total_entities_submitted: usize,
    total_local_events: usize,
    total_hud_draws: usize,
    total_3d_surfs: usize,
    total_3d_tris: usize,
    total_2d_cmds: usize,
}

fn drive_demo_playback(
    demo_bytes: &[u8],
    pak_set: &PakSet,
    runtime: &mut CgRuntime,
    renderer: &mut Q3Renderer<MockGl>,
    max_snapshots: usize,
) -> Result<DemoPlaybackTotals, String> {
    let mut demo_reader = DemoReader::new(demo_bytes);
    let mut parser = ClientMessageParser::new();
    let mut predictor = NoOpPredictor;
    let mut clip_map: Option<ClipMap> = None;
    let mut totals = DemoPlaybackTotals::default();

    while totals.live_snapshots_fed < max_snapshots {
        let Some(packet) = demo_reader
            .next_packet()
            .map_err(|err| format!("read demo packet failed: {err}"))?
        else {
            break;
        };

        let outcome = parser
            .parse_server_message(&packet.data, packet.sequence)
            .map_err(|err| format!("parse server message failed: {err}"))?;

        if outcome.received_gamestate {
            runtime.ingest_gamestate(&parser.game_state);
            totals.gamestate_ingested = true;

            if !runtime.server_info.map_path.is_empty()
                && let Ok(Some(bsp_bytes)) = pak_set.read_file(&runtime.server_info.map_path)
            {
                clip_map = ClipMap::load(&bsp_bytes).ok();
            }
        }

        if let Some(parsed_snap) = outcome.snapshot {
            let cmds: Vec<String> = outcome
                .server_commands
                .into_iter()
                .map(|(_, text)| text)
                .collect();
            let render_time = parsed_snap.server_time;
            let cg_snap = parsed_snap.to_cgame_snapshot(parser.server_command_sequence);

            if cmds.is_empty() {
                runtime.ingest_parsed_snapshot(cg_snap);
            } else {
                runtime.ingest_parsed_snapshot_with_commands(cg_snap, cmds);
            }

            let report = render_one_frame(
                runtime,
                renderer,
                &mut predictor,
                render_time,
                clip_map.as_ref(),
            );
            let stats = renderer.last_frame_stats();
            totals.live_snapshots_fed += 1;
            totals.total_transitions += report.snapshots_transitioned;
            totals.total_entities_submitted += report.entities_submitted;
            totals.total_local_events += report.local_events_count;
            totals.total_hud_draws += report.hud_stats.total();
            totals.total_3d_surfs += stats.draw_surfs_rendered;
            totals.total_3d_tris += stats.triangles_drawn;
            totals.total_2d_cmds += stats.cmds_2d_drawn;
        }
    }

    Ok(totals)
}

#[test]
fn baseq3_four_dm68_end_to_end_native_cgame_playback_if_present() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    let pak0_path = basedir.join("pak0.pk3");
    if !pak0_path.is_file() {
        eprintln!(
            "skipping baseq3 four.dm_68 native CgRuntime playback test: {} missing",
            pak0_path.display()
        );
        return;
    }

    let Ok(opened_paks) = PakSet::open(basedir) else {
        eprintln!(
            "skipping baseq3 four.dm_68 native CgRuntime playback test: failed opening {}",
            basedir.display()
        );
        return;
    };
    let Ok(Some(demo_bytes)) = opened_paks.read_file("demos/four.dm_68") else {
        eprintln!(
            "skipping baseq3 four.dm_68 native CgRuntime playback test: demos/four.dm_68 not in pak"
        );
        return;
    };

    let pak_set = Arc::new(opened_paks);
    let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&pak_set), 640, 480)
        .expect("construct Q3Renderer<MockGl> from baseq3 PakSet");
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

    let totals = drive_demo_playback(&demo_bytes, &pak_set, &mut runtime, &mut renderer, 40)
        .expect("drive 40 live frames from demos/four.dm_68");

    assert!(
        totals.gamestate_ingested && !runtime.server_info.map_name.is_empty(),
        "demos/four.dm_68 must yield gamestate with a non-empty map name"
    );
    assert!(
        renderer.world().is_some(),
        "CgRuntime must load the real BSP world ({}) into Q3Renderer",
        runtime.server_info.map_path
    );
    assert_eq!(
        totals.live_snapshots_fed, 40,
        "expected to feed 40 live demo snapshots from demos/four.dm_68"
    );
    assert!(
        totals.total_transitions >= 35 && totals.total_entities_submitted > 0,
        "expected >=35 transitions ({}) and submitted entities ({})",
        totals.total_transitions,
        totals.total_entities_submitted
    );
    assert!(
        totals.total_3d_surfs > 0 && totals.total_3d_tris > 0,
        "real Q3A demo frames must render 3D geometry (surfs={}, tris={})",
        totals.total_3d_surfs,
        totals.total_3d_tris
    );
    assert!(
        totals.total_hud_draws > 0 && totals.total_2d_cmds == totals.total_hud_draws,
        "native 2D HUD must draw through Q3Renderer<MockGl> (hud={}, cmds_2d={})",
        totals.total_hud_draws,
        totals.total_2d_cmds
    );

    let draw_arrays_calls = renderer
        .gl_state()
        .gl()
        .calls()
        .iter()
        .filter(|call| matches!(call, GlCall::DrawArraysStage { .. }))
        .count();
    assert!(
        draw_arrays_calls > 100,
        "expected >100 MockGl DrawArraysStage calls across 40 frames, got {draw_arrays_calls} (local_events={})",
        totals.total_local_events
    );

    runtime.shutdown();
    assert!(
        !runtime.is_initialized(),
        "runtime must shut down cleanly after 40 live demo frames"
    );
}

#[test]
fn cg_nopredict_interpolates_player_origin_and_keeps_instant_local_mouse_look() {
    let mut renderer = make_synthetic_renderer(640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());
    runtime.set_prediction_mode(PredictionMode::Disabled);

    let mut ps1 = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0);
    ps1.delta_angles = [0, ioq3_cgame::cl_input::angle_to_short(20.0), 0];
    let mut ps2 = make_player_state(0, 1050, [100.0, 0.0, 24.0], 100, 0);
    ps2.delta_angles = ps1.delta_angles;

    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: ps1,
        ..CgameSnapshot::default()
    });
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1050,
        ps: ps2,
        ..CgameSnapshot::default()
    });

    let mut predictor = LinearPredictor::new();
    let cmd = UserCmd {
        server_time: 1025,
        angles: [0, ioq3_cgame::cl_input::angle_to_short(35.0), 0],
        forward_move: 127,
        ..UserCmd::default()
    };
    let _ = runtime.draw_active_frame(1025, &[cmd], None, &mut predictor, &mut renderer);

    assert_eq!(
        predictor.steps, 0,
        "cg_nopredict must skip client-side pmove prediction"
    );
    let ps = runtime
        .last_predicted_ps
        .expect("last_predicted_ps populated");
    assert!(
        (ps.origin[0] - 50.0).abs() < 1e-2,
        "cg_nopredict must smoothly interpolate player origin to midpoint 50.0, got {}",
        ps.origin[0]
    );
    assert!(
        (ps.viewangles[1] - 55.0).abs() < 0.05,
        "cg_nopredict must still apply instant local cmd (35) + delta (20) = 55 deg yaw, got {}",
        ps.viewangles[1]
    );
}

#[derive(Default)]
struct CaptureOriginRenderer {
    origins: Vec<[f32; 3]>,
}

impl RefExport for CaptureOriginRenderer {
    fn begin_registration(&mut self) -> ioq3_renderer::types::GlConfig {
        ioq3_renderer::types::GlConfig::default()
    }
    fn register_model(&mut self, _name: &str) -> ioq3_renderer::types::QHandle {
        ioq3_renderer::types::QHandle::INVALID
    }
    fn register_skin(&mut self, _name: &str) -> ioq3_renderer::types::QHandle {
        ioq3_renderer::types::QHandle::INVALID
    }
    fn register_shader(&mut self, _name: &str) -> ioq3_renderer::types::QHandle {
        ioq3_renderer::types::QHandle::INVALID
    }
    fn register_shader_no_mip(&mut self, _name: &str) -> ioq3_renderer::types::QHandle {
        ioq3_renderer::types::QHandle::INVALID
    }
    fn load_world(&mut self, _name: &str) {}
    fn end_registration(&mut self) {}
    fn clear_scene(&mut self) {
        self.origins.clear();
    }
    fn add_ref_entity_to_scene(&mut self, entity: &ioq3_renderer::types::RefEntity) {
        self.origins.push(entity.origin);
    }
    fn add_poly_to_scene(&mut self, _shader: ioq3_renderer::types::QHandle, _verts: &[PolyVert]) {}
    fn light_for_point(&self, _point: [f32; 3]) -> Option<ioq3_renderer::types::EntityLight> {
        None
    }
    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn render_scene(&mut self, _refdef: &ioq3_renderer::types::RefDef) {}
    fn set_color(&mut self, _rgba: Option<[f32; 4]>) {}
    fn draw_stretch_pic(
        &mut self,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
        _s1: f32,
        _t1: f32,
        _s2: f32,
        _t2: f32,
        _shader: ioq3_renderer::types::QHandle,
    ) {
    }
    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}
    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }
    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::types::MarkFragment>) {
        (Vec::new(), Vec::new())
    }
    fn lerp_tag(
        &self,
        _model: ioq3_renderer::types::QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<ioq3_renderer::types::Orientation> {
        None
    }
    fn model_bounds(&self, _model: ioq3_renderer::types::QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }
    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}
    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

#[test]
fn remote_player_interpolates_smoothly_across_intermediate_timestamps() {
    let mut renderer = CaptureOriginRenderer::default();
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());

    let remote_t0 = make_interpolated_player_entity(1, [100.0, 0.0, 24.0]);
    let remote_t1 = make_interpolated_player_entity(1, [200.0, 50.0, 24.0]);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 2000,
        ps: make_player_state(0, 2000, [0.0, 0.0, 24.0], 100, 0),
        entities: vec![remote_t0],
        ..CgameSnapshot::default()
    });
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 2050,
        ps: make_player_state(0, 2050, [0.0, 0.0, 24.0], 100, 0),
        entities: vec![remote_t1],
        ..CgameSnapshot::default()
    });

    let mut predictor = NoOpPredictor;
    let mut sampled_x = Vec::new();
    for (time_ms, expected_x, expected_y) in [
        (2000, 100.0_f32, 0.0_f32),
        (2010, 120.0, 10.0),
        (2025, 150.0, 25.0),
        (2040, 180.0, 40.0),
    ] {
        let _ = runtime.draw_active_frame(time_ms, &[], None, &mut predictor, &mut renderer);
        assert_eq!(renderer.origins.len(), 1, "one remote player rendered");
        assert!(
            (renderer.origins[0][0] - expected_x).abs() < 1e-2,
            "at t={time_ms} expected remote x={expected_x}, got {}",
            renderer.origins[0][0]
        );
        assert!(
            (renderer.origins[0][1] - expected_y).abs() < 1e-2,
            "at t={time_ms} expected remote y={expected_y}, got {}",
            renderer.origins[0][1]
        );
        sampled_x.push(renderer.origins[0][0]);
    }
    assert!(
        sampled_x.windows(2).all(|w| w[1] > w[0]),
        "remote player X must advance strictly monotonically between snapshots: {sampled_x:?}"
    );
}

#[test]
fn multiplayer_local_and_remote_jump_events_emit_play_sound_once_and_parse_model() {
    use ioq3_cgame::cg_weapons::EV_JUMP;

    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

    let mut gs = build_synthetic_gamestate();
    assert!(gs.set_configstring(
        CS_PLAYERS,
        r"n\VisorPlayer\t\0\model\visor/blue\hmodel\visor/blue",
    ));
    assert!(gs.set_configstring(
        CS_PLAYERS + 1,
        r"n\AnarkiBot\t\0\model\anarki\hmodel\anarki",
    ));
    runtime.ingest_gamestate(&gs);

    assert_eq!(
        runtime.client_info(0).map(|ci| ci.model.as_str()),
        Some("visor/blue"),
        "CS_PLAYERS + 0 must parse model key"
    );
    assert_eq!(
        runtime.client_info(1).map(|ci| ci.model.as_str()),
        Some("anarki"),
        "CS_PLAYERS + 1 must parse model key"
    );

    // Frame 1: establish initial snapshot with no events yet.
    let ps1 = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: ps1,
        entities: vec![make_interpolated_player_entity(1, [128.0, 0.0, 24.0])],
        ..CgameSnapshot::default()
    });
    let mut predictor = NoOpPredictor;
    let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);
    assert!(
        runtime.last_effects.is_empty(),
        "initial quiet frame should emit no sound effects"
    );

    // Frame 2: local player jumps (ps.events) and remote player 1 jumps (es.event).
    let mut ps2 = make_player_state(0, 1050, [0.0, 0.0, 40.0], 100, 0);
    ps2.events[0] = EV_JUMP;
    ps2.event_sequence = 1;
    let mut remote_jump = make_interpolated_player_entity(1, [128.0, 0.0, 40.0]);
    remote_jump.event = EV_JUMP;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1050,
        ps: ps2,
        entities: vec![remote_jump],
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1050, &[], None, &mut predictor, &mut renderer);

    let count_jumps = |effects: &[CgameEffect], ent: i32| {
        effects
            .iter()
            .filter(|eff| {
                matches!(
                    eff,
                    CgameEffect::PlaySound {
                        path: "*jump1.wav",
                        entity_num,
                        ..
                    } if *entity_num == ent
                )
            })
            .count()
    };
    assert_eq!(
        count_jumps(&runtime.last_effects, 0),
        1,
        "local EV_JUMP must emit *jump1.wav once"
    );
    assert_eq!(
        count_jumps(&runtime.last_effects, 1),
        1,
        "remote EV_JUMP must emit *jump1.wav once"
    );

    // Frame 3: same event_sequence while airborne -> EV_JUMP must NOT repeat!
    let _ = runtime.draw_active_frame(1070, &[], None, &mut predictor, &mut renderer);
    assert_eq!(
        count_jumps(&runtime.last_effects, 0),
        0,
        "airborne frame with unchanged event_sequence must not replay local *jump1.wav"
    );
}

#[test]
fn multiplayer_local_and_remote_fall_and_footstep_events_emit_play_sound() {
    use ioq3_cgame::cg_weapons::{EV_FALL_FAR, EV_FALL_SHORT, EV_FOOTSTEP};

    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());

    let ps1 = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: ps1,
        entities: vec![make_interpolated_player_entity(1, [128.0, 0.0, 24.0])],
        ..CgameSnapshot::default()
    });
    let mut predictor = NoOpPredictor;
    let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

    // Local player lands (EV_FALL_SHORT) and steps (EV_FOOTSTEP), remote player falls far.
    let mut ps2 = make_player_state(0, 1100, [16.0, 0.0, 24.0], 100, 0);
    ps2.events[0] = EV_FALL_SHORT;
    ps2.events[1] = EV_FOOTSTEP;
    ps2.event_sequence = 2;
    let mut remote_fall = make_interpolated_player_entity(1, [128.0, 0.0, 24.0]);
    remote_fall.event = EV_FALL_FAR;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1100,
        ps: ps2,
        entities: vec![remote_fall],
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1100, &[], None, &mut predictor, &mut renderer);

    assert!(
        runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path: "sound/player/land1.wav",
                entity_num: 0,
                ..
            }
        )),
        "local EV_FALL_SHORT must emit sound/player/land1.wav, got {:?}",
        runtime.last_effects
    );
    assert!(
        runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path,
                entity_num: 0,
                ..
            } if path.starts_with("sound/player/footsteps/step")
        )),
        "local EV_FOOTSTEP must emit sound/player/footsteps/step*.wav, got {:?}",
        runtime.last_effects
    );
    assert!(
        runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path: "*fall1.wav",
                entity_num: 1,
                ..
            }
        )),
        "remote EV_FALL_FAR must emit *fall1.wav, got {:?}",
        runtime.last_effects
    );
}

#[test]
fn pers_hits_increment_emits_hit_feedback_sound_once_per_hit() {
    use ioq3_cgame::cg_effects::PERS_HITS;

    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
    runtime.ingest_gamestate(&build_synthetic_gamestate());

    let mut predictor = NoOpPredictor;

    // Frame 1: establish initial snapshot with PERS_HITS == 0.
    let ps1 = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps: ps1,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);
    assert!(
        !runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path: "sound/feedback/hit.wav",
                ..
            }
        )),
        "initial frame with PERS_HITS == 0 must not emit hit.wav"
    );

    // Frame 2: server reports enemy hit (PERS_HITS: 0 -> 1).
    let mut ps2 = make_player_state(0, 1050, [0.0, 0.0, 24.0], 100, 0);
    ps2.persistant[PERS_HITS] = 1;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1050,
        ps: ps2,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1050, &[], None, &mut predictor, &mut renderer);
    let hit_count = runtime
        .last_effects
        .iter()
        .filter(|eff| {
            matches!(
                eff,
                CgameEffect::PlaySound {
                    path: "sound/feedback/hit.wav",
                    entity_num: 0,
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        hit_count, 1,
        "PERS_HITS increment must emit sound/feedback/hit.wav exactly once, got {:?}",
        runtime.last_effects
    );

    // Frame 3: steady frame with PERS_HITS unchanged at 1 -> must NOT replay hit.wav.
    let _ = runtime.draw_active_frame(1070, &[], None, &mut predictor, &mut renderer);
    assert!(
        !runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path: "sound/feedback/hit.wav",
                ..
            }
        )),
        "unchanged PERS_HITS must not replay sound/feedback/hit.wav"
    );

    // Frame 4: friendly fire hit decreases PERS_HITS (1 -> 0) -> emits hit_teammate.wav.
    let ps4 = make_player_state(0, 1100, [0.0, 0.0, 24.0], 100, 0);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1100,
        ps: ps4,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1100, &[], None, &mut predictor, &mut renderer);
    assert!(
        runtime.last_effects.iter().any(|eff| matches!(
            eff,
            CgameEffect::PlaySound {
                path: "sound/feedback/hit_teammate.wav",
                entity_num: 0,
                ..
            }
        )),
        "decreased PERS_HITS must emit sound/feedback/hit_teammate.wav, got {:?}",
        runtime.last_effects
    );
}

#[derive(Clone, Debug)]
struct RecordedLerpTag {
    model: ioq3_renderer::types::QHandle,
    start_frame: i32,
    end_frame: i32,
    frac: f32,
    tag_name: String,
}

#[derive(Default)]
struct ViewWeaponSpyRenderer {
    next_handle: i32,
    models: std::collections::HashMap<String, ioq3_renderer::types::QHandle>,
    shaders: std::collections::HashMap<String, ioq3_renderer::types::QHandle>,
    entities: Vec<ioq3_renderer::types::RefEntity>,
    lights: Vec<([f32; 3], f32, [f32; 3])>,
    lerp_tags: std::cell::RefCell<Vec<RecordedLerpTag>>,
}

impl ViewWeaponSpyRenderer {
    fn alloc_handle(&mut self) -> ioq3_renderer::types::QHandle {
        self.next_handle += 1;
        ioq3_renderer::types::QHandle(self.next_handle)
    }

    fn model_handle(&self, name: &str) -> ioq3_renderer::types::QHandle {
        self.models
            .get(name)
            .copied()
            .unwrap_or(ioq3_renderer::types::QHandle::INVALID)
    }

    fn shader_handle(&self, name: &str) -> ioq3_renderer::types::QHandle {
        self.shaders
            .get(name)
            .copied()
            .unwrap_or(ioq3_renderer::types::QHandle::INVALID)
    }
}

impl RefExport for ViewWeaponSpyRenderer {
    fn begin_registration(&mut self) -> ioq3_renderer::types::GlConfig {
        ioq3_renderer::types::GlConfig::default()
    }
    fn register_model(&mut self, name: &str) -> ioq3_renderer::types::QHandle {
        if let Some(&existing) = self.models.get(name) {
            return existing;
        }
        let h = self.alloc_handle();
        self.models.insert(name.to_owned(), h);
        h
    }
    fn register_skin(&mut self, _name: &str) -> ioq3_renderer::types::QHandle {
        ioq3_renderer::types::QHandle::INVALID
    }
    fn register_shader(&mut self, name: &str) -> ioq3_renderer::types::QHandle {
        if let Some(&existing) = self.shaders.get(name) {
            return existing;
        }
        let h = self.alloc_handle();
        self.shaders.insert(name.to_owned(), h);
        h
    }
    fn register_shader_no_mip(&mut self, name: &str) -> ioq3_renderer::types::QHandle {
        self.register_shader(name)
    }
    fn load_world(&mut self, _name: &str) {}
    fn end_registration(&mut self) {}
    fn clear_scene(&mut self) {
        self.entities.clear();
        self.lights.clear();
        self.lerp_tags.borrow_mut().clear();
    }
    fn add_ref_entity_to_scene(&mut self, entity: &ioq3_renderer::types::RefEntity) {
        self.entities.push(*entity);
    }
    fn add_poly_to_scene(&mut self, _shader: ioq3_renderer::types::QHandle, _verts: &[PolyVert]) {}
    fn light_for_point(&self, _point: [f32; 3]) -> Option<ioq3_renderer::types::EntityLight> {
        None
    }
    fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.lights.push((org, intensity, rgb));
    }
    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn render_scene(&mut self, _refdef: &ioq3_renderer::types::RefDef) {}
    fn set_color(&mut self, _rgba: Option<[f32; 4]>) {}
    fn draw_stretch_pic(
        &mut self,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
        _s1: f32,
        _t1: f32,
        _s2: f32,
        _t2: f32,
        _shader: ioq3_renderer::types::QHandle,
    ) {
    }
    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}
    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }
    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::types::MarkFragment>) {
        (Vec::new(), Vec::new())
    }
    fn lerp_tag(
        &self,
        model: ioq3_renderer::types::QHandle,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<ioq3_renderer::types::Orientation> {
        self.lerp_tags.borrow_mut().push(RecordedLerpTag {
            model,
            start_frame,
            end_frame,
            frac,
            tag_name: tag_name.to_owned(),
        });
        let origin = match tag_name {
            "tag_weapon" => [12.0, -4.0, -3.0],
            "tag_barrel" => [8.0, 0.0, 0.0],
            "tag_flash" => [18.0, 0.0, 1.0],
            _ => [0.0, 0.0, 0.0],
        };
        Some(ioq3_renderer::types::Orientation {
            origin,
            axis: ioq3_qcommon::q_math::AXIS_DEFAULT,
        })
    }
    fn model_bounds(&self, _model: ioq3_renderer::types::QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }
    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}
    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

fn setup_view_weapon_spy() -> (CgRuntime, ViewWeaponSpyRenderer) {
    let mut renderer = ViewWeaponSpyRenderer::default();
    let mut runtime = CgRuntime::init(
        CgRuntimeConfig {
            draw_2d: HudToggle::Disabled,
            ..CgRuntimeConfig::default()
        },
        &mut renderer,
    );
    runtime.ingest_gamestate(&build_synthetic_gamestate());
    (runtime, renderer)
}

fn find_hand_tag(
    renderer: &ViewWeaponSpyRenderer,
    hand_model: ioq3_renderer::types::QHandle,
) -> Option<RecordedLerpTag> {
    renderer
        .lerp_tags
        .borrow()
        .iter()
        .find(|t| t.model == hand_model && t.tag_name == "tag_weapon")
        .cloned()
}

fn find_base_barrel_axis(
    renderer: &ViewWeaponSpyRenderer,
    barrel_model: ioq3_renderer::types::QHandle,
) -> Option<[[f32; 3]; 3]> {
    renderer
        .entities
        .iter()
        .find(|e| {
            e.h_model == barrel_model && e.custom_shader == ioq3_renderer::types::QHandle::INVALID
        })
        .map(|e| e.axis)
}

#[test]
fn add_view_weapon_animates_hand_spins_barrel_flashes_muzzle_and_applies_quad() {
    use ioq3_cgame::cg_ents::{EF_FIRING, PW_QUAD};
    use ioq3_cgame::cg_weapons::WP_MACHINEGUN;

    const WEAPON_READY: i32 = 0;
    const WEAPON_FIRING: i32 = 3;

    let (mut runtime, mut renderer) = setup_view_weapon_spy();
    let mut predictor = NoOpPredictor;

    let mg_hand = renderer.model_handle("models/weapons2/machinegun/machinegun_hand.md3");
    let mg_barrel = renderer.model_handle("models/weapons2/machinegun/machinegun_barrel.md3");
    let mg_flash = renderer.model_handle("models/weapons2/machinegun/machinegun_flash.md3");
    let quad_weapon_shader = renderer.shader_handle("powerups/quadWeapon");

    // 1. Idle Machinegun: hand frame 0, no muzzle flash.
    let mut ps = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 50);
    ps.weapon = WP_MACHINEGUN;
    ps.weaponstate = WEAPON_READY;
    ps.weapon_time = 0;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1000,
        ps,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

    let idle_tag = find_hand_tag(&renderer, mg_hand).expect("idle machinegun hand tag");
    assert_eq!((idle_tag.start_frame, idle_tag.end_frame), (0, 0));
    assert!(!renderer.entities.iter().any(|e| e.h_model == mg_flash));

    // 2. Firing Machinegun with PW_QUAD: hand attack frames (1..=6), spinning barrel,
    //    muzzle flash + dlight, and powerups/quadWeapon shell on both gun and barrel.
    ps.command_time = 1050;
    ps.weaponstate = WEAPON_FIRING;
    ps.weapon_time = 100;
    ps.e_flags = EF_FIRING;
    ps.powerups[usize::try_from(PW_QUAD).expect("quad index")] = 10_000;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1050,
        ps,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1050, &[], None, &mut predictor, &mut renderer);

    let fire_tag_1 = find_hand_tag(&renderer, mg_hand).expect("firing machinegun hand tag");
    assert!((1..=6).contains(&fire_tag_1.start_frame));
    assert!(renderer.entities.iter().any(|e| e.h_model == mg_flash));
    assert!(
        renderer
            .lights
            .iter()
            .any(|&(_, intensity, rgb)| intensity >= 300.0 && rgb[0] > 0.5 && rgb[1] > 0.5)
    );
    let quad_passes = renderer
        .entities
        .iter()
        .filter(|e| e.custom_shader == quad_weapon_shader)
        .count();
    assert_eq!(quad_passes, 2);
    let barrel_axis_t1 = find_base_barrel_axis(&renderer, mg_barrel).expect("barrel at t1");

    // 3. Advance 30ms while still firing: barrel roll rotates and hand animation advances.
    ps.command_time = 1080;
    ps.weapon_time = 70;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1080,
        ps,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1080, &[], None, &mut predictor, &mut renderer);

    let barrel_axis_t2 = find_base_barrel_axis(&renderer, mg_barrel).expect("barrel at t2");
    let axis_diff = (barrel_axis_t2[1][2] - barrel_axis_t1[1][2]).abs()
        + (barrel_axis_t2[2][1] - barrel_axis_t1[2][1]).abs();
    assert!(
        axis_diff > 0.05,
        "machinegun barrel must spin (diff={axis_diff})"
    );
    let fire_tag_2 = find_hand_tag(&renderer, mg_hand).expect("firing machinegun hand tag at t2");
    assert!(
        fire_tag_2.frac > fire_tag_1.frac || fire_tag_2.start_frame > fire_tag_1.start_frame,
        "hand attack animation must advance: t1={fire_tag_1:?}, t2={fire_tag_2:?}"
    );
}

#[test]
fn add_view_weapon_gauntlet_spins_barrel_and_drop_raise_animate_hand() {
    use ioq3_cgame::cg_ents::EF_FIRING;
    use ioq3_cgame::cg_weapons::{WP_GAUNTLET, WP_MACHINEGUN};

    const WEAPON_READY: i32 = 0;
    const WEAPON_RAISING: i32 = 1;
    const WEAPON_DROPPING: i32 = 2;

    let (mut runtime, mut renderer) = setup_view_weapon_spy();
    let mut predictor = NoOpPredictor;

    let mg_hand = renderer.model_handle("models/weapons2/machinegun/machinegun_hand.md3");
    let gaunt_barrel = renderer.model_handle("models/weapons2/gauntlet/gauntlet_barrel.md3");
    let gaunt_flash = renderer.model_handle("models/weapons2/gauntlet/gauntlet_flash.md3");

    // 1. Gauntlet firing: spins gauntlet_barrel and shows continuous gauntlet_flash.
    let mut ps_gaunt1 = make_player_state(0, 1200, [0.0, 0.0, 24.0], 100, 50);
    ps_gaunt1.weapon = WP_GAUNTLET;
    ps_gaunt1.weaponstate = WEAPON_READY;
    ps_gaunt1.e_flags = EF_FIRING;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1200,
        ps: ps_gaunt1,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1200, &[], None, &mut predictor, &mut renderer);
    let gaunt_axis_1 = renderer
        .entities
        .iter()
        .find(|e| e.h_model == gaunt_barrel)
        .expect("gauntlet barrel rendered")
        .axis;
    assert!(renderer.entities.iter().any(|e| e.h_model == gaunt_flash));

    let mut ps_gaunt2 = ps_gaunt1;
    ps_gaunt2.command_time = 1240;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1240,
        ps: ps_gaunt2,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1240, &[], None, &mut predictor, &mut renderer);
    let gaunt_axis_2 = renderer
        .entities
        .iter()
        .find(|e| e.h_model == gaunt_barrel)
        .expect("gauntlet barrel rendered at t2")
        .axis;
    let gaunt_diff = (gaunt_axis_2[1][2] - gaunt_axis_1[1][2]).abs()
        + (gaunt_axis_2[2][1] - gaunt_axis_1[2][1]).abs();
    assert!(
        gaunt_diff > 0.05,
        "gauntlet barrel must spin (diff={gaunt_diff})"
    );

    // 2. Weapon drop/raise states drive drop (6..=10) and raise (11..=15) hand frames.
    let mut ps_drop = ps_gaunt1;
    ps_drop.command_time = 1300;
    ps_drop.weapon = WP_MACHINEGUN;
    ps_drop.weaponstate = WEAPON_DROPPING;
    ps_drop.weapon_time = 100;
    ps_drop.e_flags = 0;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1300,
        ps: ps_drop,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1300, &[], None, &mut predictor, &mut renderer);
    let drop_tag = renderer
        .lerp_tags
        .borrow()
        .iter()
        .find(|t| t.model == mg_hand && t.tag_name == "tag_weapon")
        .cloned()
        .expect("dropping hand tag");
    assert!((6..=10).contains(&drop_tag.start_frame));

    let mut ps_raise = ps_drop;
    ps_raise.command_time = 1350;
    ps_raise.weaponstate = WEAPON_RAISING;
    ps_raise.weapon_time = 125;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1350,
        ps: ps_raise,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1350, &[], None, &mut predictor, &mut renderer);
    let raise_tag = renderer
        .lerp_tags
        .borrow()
        .iter()
        .find(|t| t.model == mg_hand && t.tag_name == "tag_weapon")
        .cloned()
        .expect("raising hand tag");
    assert!((11..=15).contains(&raise_tag.start_frame));
}

#[test]
fn add_view_weapon_respects_drawgun_modes_and_marks_toggle() {
    use ioq3_cgame::cg_ents::EF_FIRING;
    use ioq3_cgame::cg_runtime::{DrawGunMode, MarksMode};
    use ioq3_cgame::cg_weapons::WP_MACHINEGUN;

    const WEAPON_FIRING: i32 = 3;

    let (mut runtime, mut renderer) = setup_view_weapon_spy();
    let mut predictor = NoOpPredictor;

    let mg_hand = renderer.model_handle("models/weapons2/machinegun/machinegun_hand.md3");
    let mg_weapon = renderer.model_handle("models/weapons2/machinegun/machinegun.md3");
    let mg_barrel = renderer.model_handle("models/weapons2/machinegun/machinegun_barrel.md3");
    let mg_flash = renderer.model_handle("models/weapons2/machinegun/machinegun_flash.md3");

    let mut ps_fire = make_player_state(0, 1400, [0.0, 0.0, 24.0], 100, 50);
    ps_fire.weapon = WP_MACHINEGUN;
    ps_fire.weaponstate = WEAPON_FIRING;
    ps_fire.weapon_time = 100;
    ps_fire.e_flags = EF_FIRING;

    // cg_drawGun == 2 locks frame-0 non-bobbing even during WEAPON_FIRING.
    runtime.set_draw_gun(DrawGunMode::StaticFrame0);
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1400,
        ps: ps_fire,
        ..CgameSnapshot::default()
    });
    let _ = runtime.draw_active_frame(1400, &[], None, &mut predictor, &mut renderer);
    let static_tag = renderer
        .lerp_tags
        .borrow()
        .iter()
        .find(|t| t.model == mg_hand && t.tag_name == "tag_weapon")
        .cloned()
        .expect("static frame-0 hand tag");
    assert_eq!((static_tag.start_frame, static_tag.end_frame), (0, 0));

    // cg_drawGun == 0 hides weapon, barrel, and muzzle flash completely.
    runtime.set_draw_gun(DrawGunMode::Hidden);
    runtime.set_marks_mode(MarksMode::Disabled);
    ps_fire.command_time = 1450;
    runtime.ingest_parsed_snapshot(CgameSnapshot {
        server_time: 1450,
        ps: ps_fire,
        ..CgameSnapshot::default()
    });
    let report = runtime.draw_active_frame(1450, &[], None, &mut predictor, &mut renderer);
    assert!(
        !renderer
            .entities
            .iter()
            .any(|e| e.h_model == mg_weapon || e.h_model == mg_barrel || e.h_model == mg_flash),
        "cg_drawGun 0 must hide gun, barrel, and muzzle flash"
    );
    assert_eq!(report.marks_drawn, 0, "cg_marks 0 must draw 0 impact marks");
}

mod world_entities_fx_tests {
    use std::collections::HashMap;

    use ioq3_cgame::cg_ents::{EF_FIRING, ET_ITEM, ET_MISSILE, PW_BATTLESUIT, PW_INVIS, PW_QUAD};
    use ioq3_cgame::cg_runtime::{BulletTracerConfig, ItemRenderMode, MarksMode};
    use ioq3_cgame::cg_weapons::{
        EV_MISSILE_MISS, WP_BFG, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN,
    };
    use ioq3_renderer::types::{
        MarkFragment, Orientation, PolyVert, QHandle, RF_MINLIGHT, RF_THIRD_PERSON, RefEntity,
        RefEntityType, RefExport,
    };

    use super::*;

    // ---------------------------------------------------------------------------
    // Recording RefExport mock for authentic world entity & weapon FX verification
    // ---------------------------------------------------------------------------

    struct RecordingRefExport {
        next_handle: i32,
        path_to_handle: HashMap<String, QHandle>,
        handle_to_path: HashMap<QHandle, String>,
        reject_substrings: Vec<String>,
        entities: Vec<RefEntity>,
        lights: Vec<([f32; 3], f32, [f32; 3])>,
        polys: Vec<(QHandle, Vec<PolyVert>)>,
    }

    impl RecordingRefExport {
        fn new() -> Self {
            Self {
                next_handle: 1,
                path_to_handle: HashMap::new(),
                handle_to_path: HashMap::new(),
                reject_substrings: Vec::new(),
                entities: Vec::new(),
                lights: Vec::new(),
                polys: Vec::new(),
            }
        }

        fn reject_containing(mut self, needle: &str) -> Self {
            self.reject_substrings.push(needle.to_owned());
            self
        }

        fn alloc_asset(&mut self, prefix: &str, name: &str) -> QHandle {
            if name.is_empty() || self.reject_substrings.iter().any(|s| name.contains(s)) {
                return QHandle::INVALID;
            }
            let key = format!("{prefix}:{name}");
            if let Some(&h) = self.path_to_handle.get(&key) {
                return h;
            }
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.path_to_handle.insert(key, handle);
            self.handle_to_path.insert(handle, name.to_owned());
            handle
        }

        fn asset_name(&self, handle: QHandle) -> Option<&str> {
            self.handle_to_path.get(&handle).map(String::as_str)
        }

        fn has_model(&self, path: &str) -> bool {
            self.entities
                .iter()
                .any(|e| self.asset_name(e.h_model) == Some(path))
        }

        fn has_model_with_shader(&self, model_path: &str, shader_path: &str) -> bool {
            self.entities.iter().any(|e| {
                self.asset_name(e.h_model) == Some(model_path)
                    && self.asset_name(e.custom_shader) == Some(shader_path)
            })
        }
    }

    impl RefExport for RecordingRefExport {
        fn begin_registration(&mut self) -> ioq3_renderer::types::GlConfig {
            ioq3_renderer::types::GlConfig::default()
        }

        fn register_model(&mut self, name: &str) -> QHandle {
            self.alloc_asset("model", name)
        }

        fn register_skin(&mut self, name: &str) -> QHandle {
            self.alloc_asset("skin", name)
        }

        fn register_shader(&mut self, name: &str) -> QHandle {
            self.alloc_asset("shader", name)
        }

        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            self.alloc_asset("shader", name)
        }

        fn load_world(&mut self, _name: &str) {}

        fn end_registration(&mut self) {}

        fn clear_scene(&mut self) {
            self.entities.clear();
            self.lights.clear();
            self.polys.clear();
        }

        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.entities.push(*entity);
        }

        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
            self.polys.push((shader, verts.to_vec()));
        }

        fn light_for_point(&self, _point: [f32; 3]) -> Option<ioq3_renderer::types::EntityLight> {
            None
        }

        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
        }

        fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
        }

        fn render_scene(&mut self, _refdef: &ioq3_renderer::types::RefDef) {}

        fn set_color(&mut self, _rgba: Option<[f32; 4]>) {}

        fn draw_stretch_pic(
            &mut self,
            _x: f32,
            _y: f32,
            _w: f32,
            _h: f32,
            _s1: f32,
            _t1: f32,
            _s2: f32,
            _t2: f32,
            _shader: QHandle,
        ) {
        }

        fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

        fn end_frame(&mut self) -> (i32, i32) {
            (0, 0)
        }

        fn mark_fragments(
            &self,
            points: &[[f32; 3]],
            _projection: [f32; 3],
            _max_points: usize,
            _max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
            if points.len() < 3 {
                return (Vec::new(), Vec::new());
            }
            (
                points.to_vec(),
                vec![MarkFragment {
                    first_point: 0,
                    num_points: points.len(),
                }],
            )
        }

        fn lerp_tag(
            &self,
            _model: QHandle,
            _start_frame: i32,
            _end_frame: i32,
            _frac: f32,
            tag_name: &str,
        ) -> Option<Orientation> {
            let origin = match tag_name {
                "tag_torso" => [0.0, 0.0, 12.0],
                "tag_head" => [0.0, 0.0, 16.0],
                "tag_weapon" => [8.0, -4.0, 6.0],
                "tag_barrel" => [10.0, 0.0, 0.0],
                "tag_flash" => [18.0, 0.0, 2.0],
                _ => return None,
            };
            Some(Orientation {
                origin,
                ..Orientation::default()
            })
        }

        fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            Some(([-4.0, -4.0, -4.0], [12.0, 4.0, 4.0]))
        }

        fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

        fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
            true
        }
    }

    fn make_item_entity(number: i32, bg_item_index: i32, origin: [f32; 3]) -> EntityState {
        EntityState {
            number,
            e_type: ET_ITEM,
            modelindex: bg_item_index,
            pos: Trajectory {
                tr_type: 0,
                tr_base: origin,
                ..Trajectory::default()
            },
            origin,
            ..EntityState::default()
        }
    }

    #[test]
    fn et_item_renders_spinning_3d_models_with_attachments_and_switches_to_simple_sprites() {
        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime.ingest_gamestate(&build_synthetic_gamestate());

        // Item indices in `bg_itemlist()`:
        // 10 = weapon_machinegun (has barrel), 28 = item_quad (has ring), 34 = team_CTF_redflag.
        let snap = CgameSnapshot {
            server_time: 1000,
            ps: make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0),
            entities: vec![
                make_item_entity(50, 10, [100.0, 0.0, 16.0]),
                make_item_entity(51, 28, [200.0, 0.0, 16.0]),
                make_item_entity(52, 34, [300.0, 0.0, 16.0]),
            ],
            ..CgameSnapshot::default()
        };
        runtime.ingest_parsed_snapshot(snap);

        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        let item_models_t0: Vec<(&str, &RefEntity)> = renderer
            .entities
            .iter()
            .filter(|e| e.re_type == RefEntityType::Model && (e.renderfx & RF_THIRD_PERSON) == 0)
            .filter_map(|e| renderer.asset_name(e.h_model).map(|name| (name, e)))
            .filter(|(name, _)| !name.contains("rocketl"))
            .collect();

        assert!(
            item_models_t0
                .iter()
                .any(|(n, e)| *n == "models/weapons2/machinegun/machinegun.md3"
                    && (e.renderfx & RF_MINLIGHT) != 0
                    && e.non_normalized_axes),
            "weapon_machinegun item must submit scaled RF_MINLIGHT 3D weapon model, got {item_models_t0:?}"
        );
        assert!(
            item_models_t0
                .iter()
                .any(|(n, _)| *n == "models/weapons2/machinegun/machinegun_barrel.md3"),
            "weapon_machinegun item must attach barrel model via tag_barrel, got {item_models_t0:?}"
        );
        assert!(
            item_models_t0
                .iter()
                .any(|(n, _)| *n == "models/powerups/instant/quad.md3")
                && item_models_t0
                    .iter()
                    .any(|(n, _)| *n == "models/powerups/instant/quad_ring.md3"),
            "item_quad must render both quad.md3 and companion quad_ring.md3, got {item_models_t0:?}"
        );

        let quad_t0 = item_models_t0
            .iter()
            .find(|(n, _)| *n == "models/powerups/instant/quad.md3")
            .map(|(_, e)| **e)
            .expect("quad entity at t=1000");

        // Advance time to t=1400ms and verify 3D item spins (axis changes) and bobs (Z changes).
        let _ = runtime.draw_active_frame(1400, &[], None, &mut predictor, &mut renderer);
        let quad_t1 = renderer
            .entities
            .iter()
            .find(|e| renderer.asset_name(e.h_model) == Some("models/powerups/instant/quad.md3"))
            .copied()
            .expect("quad entity at t=1400");
        assert!(
            (quad_t1.axis[0][0] - quad_t0.axis[0][0]).abs() > 1e-3
                || (quad_t1.axis[0][1] - quad_t0.axis[0][1]).abs() > 1e-3,
            "3D item must rotate over time (t0={:?}, t1={:?})",
            quad_t0.axis[0],
            quad_t1.axis[0]
        );
        assert!(
            (quad_t1.origin[2] - quad_t0.origin[2]).abs() > 1e-3,
            "3D item must bob vertically over time (z0={}, z1={})",
            quad_t0.origin[2],
            quad_t1.origin[2]
        );

        // Enable `cg_simpleItems` (`ItemRenderMode::SimpleSprites`): non-team items become 2D sprites
        // with radius 14.0 and their `bg_itemlist` icon shader, while team flag stays 3D.
        runtime.set_item_render_mode(ItemRenderMode::SimpleSprites);
        let _ = runtime.draw_active_frame(1450, &[], None, &mut predictor, &mut renderer);

        let sprites: Vec<(&str, f32)> = renderer
            .entities
            .iter()
            .filter(|e| e.re_type == RefEntityType::Sprite)
            .filter_map(|e| renderer.asset_name(e.custom_shader).map(|s| (s, e.radius)))
            .collect();
        assert!(
            sprites
                .iter()
                .any(|(s, r)| *s == "icons/iconw_machinegun" && (*r - 14.0).abs() < 1e-4),
            "simpleItems must render machinegun as radius-14 iconw_machinegun sprite, got {sprites:?}"
        );
        assert!(
            sprites
                .iter()
                .any(|(s, r)| *s == "icons/quad" && (*r - 14.0).abs() < 1e-4),
            "simpleItems must render quad as radius-14 icons/quad sprite, got {sprites:?}"
        );
        assert!(
            renderer
                .entities
                .iter()
                .any(|e| e.re_type == RefEntityType::Model
                    && renderer.asset_name(e.h_model) == Some("models/flags/r_flag.md3")),
            "IT_TEAM red flag must remain a 3D model even under ItemRenderMode::SimpleSprites"
        );
    }

    #[test]
    fn et_player_renders_three_part_md3_weapon_skins_powerups_and_third_person_flag() {
        let mut renderer = RecordingRefExport::new().reject_containing("ghostbot");
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

        let mut gs = build_synthetic_gamestate();
        assert!(gs.set_configstring(CS_PLAYERS, r"n\Local\t\0\model\sarge"));
        assert!(gs.set_configstring(CS_PLAYERS + 1, r"n\Visor\t\0\model\visor/blue"));
        assert!(gs.set_configstring(CS_PLAYERS + 2, r"n\Unknown\t\0\model\ghostbot/red"));
        runtime.ingest_gamestate(&gs);

        let local_ent = make_interpolated_player_entity(0, [0.0, 0.0, 24.0]);
        let mut remote_visor = make_interpolated_player_entity(1, [200.0, 0.0, 24.0]);
        remote_visor.weapon = WP_MACHINEGUN;
        remote_visor.powerups = (1 << PW_QUAD) | (1 << PW_BATTLESUIT);
        let mut remote_fallback = make_interpolated_player_entity(2, [300.0, 0.0, 24.0]);
        remote_fallback.weapon = WP_RAILGUN;
        remote_fallback.powerups = 1 << PW_INVIS;

        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1000,
            ps: make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0),
            entities: vec![local_ent, remote_visor, remote_fallback],
            ..CgameSnapshot::default()
        });

        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        // Local player in FirstPerson must set RF_THIRD_PERSON on lower/upper/head/weapon.
        let local_parts: Vec<&str> = renderer
            .entities
            .iter()
            .filter(|e| (e.renderfx & RF_THIRD_PERSON) != 0)
            .filter_map(|e| renderer.asset_name(e.h_model))
            .collect();
        for expected in [
            "models/players/sarge/lower.md3",
            "models/players/sarge/upper.md3",
            "models/players/sarge/head.md3",
            "models/weapons2/rocketl/rocketl.md3",
        ] {
            assert!(
                local_parts.contains(&expected),
                "local first-person player must submit {expected} with RF_THIRD_PERSON, got {local_parts:?}"
            );
        }

        // Remote player 1 ("visor/blue") must submit 3-part MD3 + blue skins + MG + barrel + Quad/Battlesuit shells.
        let visor_lower = renderer
            .entities
            .iter()
            .find(|e| {
                renderer.asset_name(e.h_model) == Some("models/players/visor/lower.md3")
                    && !e.custom_shader.is_valid()
            })
            .expect("visor lower.md3 base entity");
        assert_eq!(
            renderer.asset_name(visor_lower.custom_skin),
            Some("models/players/visor/lower_blue.skin"),
            "visor lower.md3 must apply lower_blue.skin"
        );
        assert!(
            renderer
                .entities
                .iter()
                .any(
                    |e| renderer.asset_name(e.h_model) == Some("models/players/visor/upper.md3")
                        && e.origin[2] > visor_lower.origin[2]
                ),
            "visor upper.md3 must attach above lower.md3 via tag_torso"
        );
        assert!(
            renderer.has_model("models/players/visor/head.md3"),
            "visor head.md3 must attach via tag_head"
        );
        assert!(
            renderer.entities.iter().any(|e| {
                renderer.asset_name(e.h_model) == Some("models/weapons2/machinegun/machinegun.md3")
                    && (e.renderfx & RF_THIRD_PERSON) == 0
            }) && renderer.has_model("models/weapons2/machinegun/machinegun_barrel.md3"),
            "visor must attach held machinegun and spinning barrel"
        );
        assert!(
            renderer.has_model_with_shader("models/players/visor/lower.md3", "powerups/quad"),
            "PW_QUAD must submit powerups/quad shell overlay on player parts"
        );
        assert!(
            renderer.has_model_with_shader("models/players/visor/lower.md3", "powerups/battleSuit"),
            "PW_BATTLESUIT must submit powerups/battleSuit shell overlay on player parts"
        );

        // Remote player 2 ("ghostbot/red") fails registration -> falls back to "sarge" with PW_INVIS shader.
        assert!(
            renderer
                .has_model_with_shader("models/players/sarge/lower.md3", "powerups/invisibility"),
            "unknown model must fall back to sarge and PW_INVIS must replace shader with powerups/invisibility"
        );
    }

    #[test]
    fn et_missile_submits_projectile_models_sprites_velocity_axis_and_dlights() {
        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime.ingest_gamestate(&build_synthetic_gamestate());

        let make_missile = |num: i32, weapon: i32, origin: [f32; 3], vel: [f32; 3]| EntityState {
            number: num,
            e_type: ET_MISSILE,
            weapon,
            pos: Trajectory {
                tr_type: 2, // TR_LINEAR
                tr_time: 1000,
                tr_base: origin,
                tr_delta: vel,
                ..Trajectory::default()
            },
            origin,
            ..EntityState::default()
        };

        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1000,
            ps: make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 0),
            entities: vec![
                make_missile(
                    70,
                    WP_ROCKET_LAUNCHER,
                    [100.0, 0.0, 32.0],
                    [900.0, 0.0, 0.0],
                ),
                make_missile(
                    71,
                    WP_GRENADE_LAUNCHER,
                    [120.0, 20.0, 32.0],
                    [0.0, 700.0, 0.0],
                ),
                make_missile(72, WP_PLASMAGUN, [140.0, -20.0, 32.0], [2000.0, 0.0, 0.0]),
                make_missile(73, WP_BFG, [160.0, 0.0, 48.0], [2000.0, 0.0, 0.0]),
            ],
            ..CgameSnapshot::default()
        });

        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        let rocket = renderer
            .entities
            .iter()
            .find(|e| renderer.asset_name(e.h_model) == Some("models/ammo/rocket/rocket.md3"))
            .expect("rocket ET_MISSILE must render rocket.md3");
        assert!(
            (rocket.axis[0][0] - 1.0).abs() < 1e-4,
            "rocket forward axis must align with +X tr_delta, got {:?}",
            rocket.axis[0]
        );
        assert!(
            renderer
                .entities
                .iter()
                .any(|e| renderer.asset_name(e.h_model) == Some("models/ammo/grenade1.md3")),
            "grenade ET_MISSILE must render grenade1.md3"
        );
        assert!(
            renderer.entities.iter().any(|e| {
                e.re_type == RefEntityType::Sprite
                    && (e.radius - 16.0).abs() < 1e-4
                    && renderer.asset_name(e.custom_shader) == Some("sprites/plasma1")
            }),
            "plasma ET_MISSILE must render radius-16 sprites/plasma1 billboard"
        );
        assert!(
            renderer
                .entities
                .iter()
                .any(|e| renderer.asset_name(e.h_model) == Some("models/weaphits/bfg.md3")),
            "BFG ET_MISSILE must render models/weaphits/bfg.md3"
        );

        // Verify dynamic lights for rocket (orange), plasma (blue), and BFG (green).
        assert!(
            renderer
                .lights
                .iter()
                .any(|(_, intensity, rgb)| (*intensity - 200.0).abs() < 1.0
                    && rgb[0] > 0.9
                    && rgb[1] > 0.7),
            "rocket missile must emit orange dynamic light, got {:?}",
            renderer.lights
        );
        assert!(
            renderer
                .lights
                .iter()
                .any(|(_, intensity, rgb)| (*intensity - 150.0).abs() < 1.0 && rgb[2] > 0.9),
            "plasma missile must emit blue dynamic light, got {:?}",
            renderer.lights
        );
        assert!(
            renderer
                .lights
                .iter()
                .any(|(_, intensity, rgb)| (*intensity - 200.0).abs() < 1.0
                    && rgb[1] > 0.9
                    && rgb[0] < 0.3),
            "BFG missile must emit green dynamic light, got {:?}",
            renderer.lights
        );
    }

    #[test]
    fn weapon_impacts_spawn_wall_marks_bullet_tracers_and_lightning_beams() {
        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime.ingest_gamestate(&build_synthetic_gamestate());
        runtime.set_tracer_config(BulletTracerConfig {
            chance: 1.0,
            width: 1.5,
            length: 100.0,
        });

        // Local player actively firing Lightning Gun (`EF_FIRING` + `WP_LIGHTNING`),
        // plus remote player firing Lightning Gun, plus bullet/rocket/railgun wall hits.
        let mut ps = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 50);
        ps.weapon = WP_LIGHTNING;
        ps.e_flags = EF_FIRING;

        let mut remote_lg = make_interpolated_player_entity(1, [200.0, 100.0, 24.0]);
        remote_lg.weapon = WP_LIGHTNING;
        remote_lg.e_flags = EF_FIRING;

        let mut bullet_hit = make_event_entity(
            80,
            EV_BULLET_HIT_WALL,
            0,
            [300.0, 0.0, 48.0],
            [0.0; 3],
            WP_MACHINEGUN,
        );
        bullet_hit.other_entity_num = 0;

        let rocket_miss = make_event_entity(
            81,
            EV_MISSILE_MISS,
            0,
            [240.0, 40.0, 48.0],
            [0.0; 3],
            WP_ROCKET_LAUNCHER,
        );
        let rail_hit = make_event_entity(
            82,
            EV_RAILTRAIL,
            0,
            [260.0, -40.0, 48.0],
            [20.0, 0.0, 48.0],
            WP_RAILGUN,
        );

        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1000,
            ps,
            entities: vec![remote_lg, bullet_hit, rocket_miss, rail_hit],
            ..CgameSnapshot::default()
        });

        let mut predictor = NoOpPredictor;
        let report = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        // 1. Persistent wall marks spawned for bullet, rocket, and railgun impacts.
        assert_eq!(
            report.marks_drawn, 3,
            "bullet, rocket, and railgun impacts must spawn and draw 3 wall marks"
        );
        let poly_shaders: Vec<&str> = renderer
            .polys
            .iter()
            .filter_map(|(shader, _)| renderer.asset_name(*shader))
            .collect();
        for expected_shader in [
            "gfx/damage/bullet_mrk",
            "gfx/damage/burn_med_mrk",
            "gfx/damage/plasma_mrk",
            "gfx/misc/tracer",
        ] {
            assert!(
                poly_shaders.contains(&expected_shader),
                "expected poly shader {expected_shader} in submitted polys, got {poly_shaders:?}"
            );
        }

        // 2. Lightning Gun firing submits RefEntityType::Lightning with lightningBoltNew for both
        //    the local first-person player and the remote player.
        let lightning_beams: Vec<&RefEntity> = renderer
            .entities
            .iter()
            .filter(|e| {
                e.re_type == RefEntityType::Lightning
                    && renderer.asset_name(e.custom_shader) == Some("lightningBoltNew")
            })
            .collect();
        assert_eq!(
            lightning_beams.len(),
            2,
            "local and remote firing Lightning Gun must submit 2 RefEntityType::Lightning beams, got {}",
            lightning_beams.len()
        );

        // 3. Toggling `cg_marks 0` (`MarksMode::Disabled`) suppresses rendering and spawning wall marks.
        runtime.set_marks_mode(MarksMode::Disabled);
        let report_disabled =
            runtime.draw_active_frame(1050, &[], None, &mut predictor, &mut renderer);
        assert_eq!(
            report_disabled.marks_drawn, 0,
            "MarksMode::Disabled (cg_marks 0) must suppress wall mark rendering"
        );
    }

    #[test]
    fn ev_gib_player_spawns_ten_bouncing_gib_models_and_respects_cg_gibs() {
        use ioq3_cgame::cg_effects::GIB_MODEL_PATHS;
        use ioq3_cgame::cg_runtime::GibsMode;
        use ioq3_cgame::cg_weapons::EV_GIB_PLAYER;

        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

        let ps = PlayerState {
            client_num: 0,
            origin: [0.0, 0.0, 48.0],
            stats: {
                let mut s = [0_i32; 16];
                s[0] = 100;
                s
            },
            ..PlayerState::default()
        };

        let gib_ev = make_event_entity(90, EV_GIB_PLAYER, 0, [160.0, 0.0, 48.0], [0.0; 3], 0);
        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1000,
            ps,
            entities: vec![gib_ev],
            ..CgameSnapshot::default()
        });

        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        assert!(
            runtime.last_effects.iter().any(|fx| matches!(
                fx,
                CgameEffect::PlaySound {
                    path: "sound/player/gibsplt1.wav",
                    ..
                }
            )),
            "EV_GIB_PLAYER must emit sound/player/gibsplt1.wav"
        );

        let submitted_models: Vec<&str> = renderer
            .entities
            .iter()
            .filter(|e| e.re_type == RefEntityType::Model)
            .filter_map(|e| renderer.asset_name(e.h_model))
            .collect();
        for expected_gib in GIB_MODEL_PATHS {
            assert!(
                submitted_models.contains(&expected_gib),
                "expected gib MD3 model {expected_gib} in submitted models, got {submitted_models:?}"
            );
        }

        // With `cg_gibs 0` (`GibsMode::Disabled`), a subsequent gib event spawns zero gib fragments.
        let mut runtime_disabled = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime_disabled.set_gibs_mode(GibsMode::Disabled);
        runtime_disabled.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 2000,
            ps,
            entities: vec![make_event_entity(
                91,
                EV_GIB_PLAYER,
                0,
                [200.0, 0.0, 48.0],
                [0.0; 3],
                0,
            )],
            ..CgameSnapshot::default()
        });
        renderer.entities.clear();
        let _ = runtime_disabled.draw_active_frame(2000, &[], None, &mut predictor, &mut renderer);
        let gib_count_disabled = renderer
            .entities
            .iter()
            .filter(|e| {
                e.re_type == RefEntityType::Model
                    && renderer
                        .asset_name(e.h_model)
                        .is_some_and(|name| GIB_MODEL_PATHS.contains(&name))
            })
            .count();
        assert_eq!(
            gib_count_disabled, 0,
            "GibsMode::Disabled (cg_gibs 0) must suppress spawning gib fragments"
        );
    }

    fn step_remote_player_legs(
        runtime: &mut CgRuntime,
        renderer: &mut RecordingRefExport,
        local_ps: &PlayerState,
        t: i32,
        legs_anim: i32,
        movement_dir: f32,
        vel: [f32; 3],
    ) -> RefEntity {
        use ioq3_cgame::cg_weapons::PlayerAnim;

        let mut remote = make_interpolated_player_entity(1, [200.0, 0.0, 24.0]);
        remote.angles = [0.0, 0.0, 0.0];
        remote.angles2 = [0.0, movement_dir, 0.0];
        remote.legs_anim = legs_anim;
        remote.torso_anim = PlayerAnim::TorsoStand.as_i32();
        remote.pos.tr_delta = vel;

        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: t,
            ps: *local_ps,
            entities: vec![remote],
            ..CgameSnapshot::default()
        });
        renderer.entities.clear();
        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(t, &[], None, &mut predictor, renderer);

        let Some(legs) = renderer.entities.iter().find(|e| {
            e.skin_num == 1
                && renderer
                    .asset_name(e.h_model)
                    .is_some_and(|n| n.ends_with("/lower.md3"))
        }) else {
            panic!("remote player lower.md3");
        };
        *legs
    }

    #[test]
    fn et_player_animates_smoothly_with_backlerp_distinct_back_anim_and_strafe_leg_angles() {
        use ioq3_cgame::cg_weapons::PlayerAnim;

        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime.ingest_gamestate(&build_synthetic_gamestate());
        let local_ps = make_player_state(0, 1000, [0.0, 0.0, 24.0], 100, 50);

        // 1. Run forward (`LEGS_RUN`) across 10ms steps: smooth fractional backlerp in [110..=120].
        let mut saw_fractional_backlerp = false;
        let mut run_frames = Vec::new();
        for step in 0..12_i32 {
            let legs = step_remote_player_legs(
                &mut runtime,
                &mut renderer,
                &local_ps,
                1000 + step * 10,
                PlayerAnim::LegsRun.as_i32(),
                0.0,
                [320.0, 0.0, 0.0],
            );
            run_frames.push(legs.frame);
            if legs.oldframe != legs.frame && legs.backlerp > 0.01 && legs.backlerp < 0.99 {
                saw_fractional_backlerp = true;
            }
        }
        assert!(
            saw_fractional_backlerp,
            "remote player legs must smoothly interpolate frames with fractional backlerp"
        );
        assert!(
            run_frames.iter().all(|&f| (110..=120).contains(&f)),
            "LEGS_RUN frames must stay in Sarge's run range [110..=120], got {run_frames:?}"
        );

        // 2. Run backward (`LEGS_BACK`): must play Sarge's distinct backwards sequence [121..=130].
        let back_frames: Vec<i32> = (0..8_i32)
            .map(|step| {
                step_remote_player_legs(
                    &mut runtime,
                    &mut renderer,
                    &local_ps,
                    1200 + step * 50,
                    PlayerAnim::LegsBack.as_i32(),
                    4.0,
                    [-320.0, 0.0, 0.0],
                )
                .frame
            })
            .collect();
        assert!(
            back_frames.iter().any(|&f| (121..=130).contains(&f)),
            "LEGS_BACK must play Sarge's distinct backwards range [121..=130], got {back_frames:?}"
        );

        // 3. Strafe left (`movement_dir = 2`, +45 deg) vs strafe right (`movement_dir = 6`, -45 deg).
        let mut legs_forward_y_left = 0.0_f32;
        for step in 0..20_i32 {
            let legs = step_remote_player_legs(
                &mut runtime,
                &mut renderer,
                &local_ps,
                1700 + step * 20,
                PlayerAnim::LegsRun.as_i32(),
                2.0,
                [0.0, 320.0, 0.0],
            );
            legs_forward_y_left = legs.axis[0][1];
        }
        assert!(
            legs_forward_y_left > 0.65,
            "strafing left (movement_dir=2) must rotate legs toward +45 deg (+Y), got {legs_forward_y_left:.3}"
        );

        let mut legs_forward_y_right = 0.0_f32;
        for step in 0..30_i32 {
            let legs = step_remote_player_legs(
                &mut runtime,
                &mut renderer,
                &local_ps,
                2200 + step * 20,
                PlayerAnim::LegsRun.as_i32(),
                6.0,
                [0.0, -320.0, 0.0],
            );
            legs_forward_y_right = legs.axis[0][1];
        }
        assert!(
            legs_forward_y_right < -0.65,
            "strafing right (movement_dir=6) must rotate legs toward -45 deg (-Y), got {legs_forward_y_right:.3}"
        );
    }

    #[test]
    fn ev_global_item_pickup_plays_quaddamage_globally_and_both_death1_animates_smoothly() {
        use ioq3_cgame::cg_ents::EF_DEAD;
        use ioq3_cgame::cg_weapons::{CgameEffect, EV_GLOBAL_ITEM_PICKUP, PlayerAnim};

        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);

        let local_ps = PlayerState {
            client_num: 0,
            origin: [0.0, 0.0, 48.0],
            stats: {
                let mut s = [0_i32; 16];
                s[0] = 100;
                s
            },
            ..PlayerState::default()
        };

        // 1. Remote player (client 1) picks up item_quad (index 28) via temp entity 768.
        let mut global_quad = make_event_entity(
            768,
            EV_GLOBAL_ITEM_PICKUP,
            28,
            [900.0, 0.0, 48.0],
            [0.0; 3],
            0,
        );
        global_quad.client_num = 1;
        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1000,
            ps: local_ps,
            entities: vec![global_quad],
            ..CgameSnapshot::default()
        });
        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1000, &[], None, &mut predictor, &mut renderer);

        assert!(
            runtime.last_effects.iter().any(|eff| matches!(
                eff,
                CgameEffect::PlaySound {
                    path: "sound/items/quaddamage.wav",
                    entity_num: 0,
                    ..
                }
            )),
            "EV_GLOBAL_ITEM_PICKUP for item_quad must route quaddamage.wav to local client 0 for full-volume global playback, got {:?}",
            runtime.last_effects
        );
        assert!(
            runtime.pickup_banner.is_none(),
            "remote player's EV_GLOBAL_ITEM_PICKUP must not overwrite local HUD pickup banner"
        );

        // 2. Dead remote player with `legs_anim = 0` (`BOTH_DEATH1`, togglebit 0) must play the
        //    multi-frame death animation [0..=29] instead of snapping straight to `BOTH_DEAD1`.
        let mut frames = Vec::new();
        for step in 0..8_i32 {
            let t = 1100 + step * 60;
            let mut dead_player = EntityState {
                number: 1,
                e_type: ET_PLAYER,
                e_flags: EF_DEAD,
                client_num: 1,
                origin: [180.0, 0.0, 48.0],
                legs_anim: PlayerAnim::BothDeath1.as_i32(),
                torso_anim: PlayerAnim::BothDeath1.as_i32(),
                ..EntityState::default()
            };
            dead_player.pos.tr_base = [180.0, 0.0, 48.0];
            runtime.ingest_parsed_snapshot(CgameSnapshot {
                server_time: t,
                ps: local_ps,
                entities: vec![dead_player],
                ..CgameSnapshot::default()
            });
            renderer.entities.clear();
            let _ = runtime.draw_active_frame(t, &[], None, &mut predictor, &mut renderer);
            let Some(legs) = renderer
                .entities
                .iter()
                .find(|e| e.re_type == RefEntityType::Model && e.skin_num == 1)
            else {
                panic!("dead player legs entity");
            };
            frames.push(legs.frame);
        }
        assert!(
            frames.windows(2).any(|w| w[1] > w[0]),
            "BOTH_DEATH1 (anim 0) must animate smoothly across frames instead of snapping flat, got {frames:?}"
        );
    }

    fn build_single_brush_clipmap(mins: [f32; 3], maxs: [f32; 3], contents: i32) -> ClipMap {
        use ioq3_qcommon::cm_load::{CBrush, CBrushSide, CLeaf, CModel, CNode, CPlane};

        let defs: [([f32; 3], f32); 6] = [
            ([-1.0, 0.0, 0.0], -mins[0]),
            ([1.0, 0.0, 0.0], maxs[0]),
            ([0.0, -1.0, 0.0], -mins[1]),
            ([0.0, 1.0, 0.0], maxs[1]),
            ([0.0, 0.0, -1.0], -mins[2]),
            ([0.0, 0.0, 1.0], maxs[2]),
        ];
        let mut planes = Vec::with_capacity(6);
        let mut sides = Vec::with_capacity(6);
        for (normal, dist) in defs {
            let signbits = u8::from(normal[0] < 0.0)
                | (u8::from(normal[1] < 0.0) << 1)
                | (u8::from(normal[2] < 0.0) << 2);
            let plane_index = planes.len();
            planes.push(CPlane {
                normal,
                dist,
                signbits,
            });
            sides.push(CBrushSide {
                plane_index,
                surface_flags: 0,
                shader_num: 0,
            });
        }
        let brush = CBrush {
            shader_num: 0,
            contents,
            bounds_min: mins,
            bounds_max: maxs,
            sides,
            check_count: 0,
        };
        ClipMap {
            planes,
            nodes: vec![CNode {
                plane_index: 0,
                children: [-1, -1],
            }],
            leafs: vec![CLeaf {
                cluster: 0,
                area: 0,
                mins: [-1024.0, -1024.0, -1024.0],
                maxs: [1024.0, 1024.0, 1024.0],
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 1,
            }],
            leaf_brushes: vec![0],
            brushes: vec![brush],
            models: vec![CModel::default()],
            num_clusters: 1,
            cluster_bytes: 1,
            visibility: vec![0xff],
            num_areas: 1,
            area_portals: vec![0],
            ..ClipMap::default()
        }
    }

    #[test]
    fn crosshair_scan_detects_visible_opponent_holds_and_fades_over_1000ms() {
        let mut renderer = RecordingRefExport::new();
        let mut runtime = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        runtime.ingest_gamestate(&build_synthetic_gamestate());
        let _ = runtime
            .configstrings
            .update(CS_PLAYERS + 1, "n\\Visor\\t\\0\\model\\visor".to_owned());

        let local_ps = make_player_state(0, 1_000, [0.0, 0.0, 24.0], 100, 50);
        // Opponent directly along +X at [200, 0, 24] with synthetic `solid == 0` fallback!
        let opponent = make_interpolated_player_entity(1, [200.0, 0.0, 24.0]);
        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: local_ps,
            entities: vec![opponent],
            ..CgameSnapshot::default()
        });

        let mut predictor = NoOpPredictor;
        let _ = runtime.draw_active_frame(1_000, &[], None, &mut predictor, &mut renderer);

        assert_eq!(
            runtime.crosshair_client_num,
            Some(1),
            "crosshair trace must hit living opponent in slot 1"
        );
        assert_eq!(
            runtime.crosshair_client_time_ms, 1_000,
            "crosshair timestamp must record sighting frame time"
        );

        // Next frame at t=1100: look 90 deg left (+Y) so crosshair no longer hits opponent,
        // exercising the authentic 1000ms hold-and-fade window from t=1000.
        let mut turned_ps = make_player_state(0, 1_100, [0.0, 0.0, 24.0], 100, 50);
        turned_ps.viewangles = [0.0, 90.0, 0.0];
        runtime.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_100,
            ps: turned_ps,
            entities: vec![opponent],
            ..CgameSnapshot::default()
        });
        let _ = runtime.draw_active_frame(1_100, &[], None, &mut predictor, &mut renderer);
        assert_eq!(
            runtime.crosshair_client_time_ms, 1_000,
            "looking away must preserve original sighting timestamp for fade-out"
        );

        let expected_timeline = [
            (1_000, Some(0.5_f32)),
            (1_500, Some(0.5_f32)),
            (1_800, Some(0.5_f32)),
            (1_900, Some(0.25_f32)),
            (1_950, Some(0.125_f32)),
            (2_000, None),
            (2_500, None),
        ];
        for (query_ms, expected_alpha) in expected_timeline {
            let actual = runtime.active_crosshair_target(query_ms);
            match expected_alpha {
                Some(alpha) => {
                    let Some((name, got_alpha)) = actual else {
                        panic!("expected active crosshair target at {query_ms}ms");
                    };
                    assert_eq!(name, "Visor", "target display name at {query_ms}ms");
                    assert!(
                        (got_alpha - alpha).abs() < 1.0e-5,
                        "alpha mismatch at {query_ms}ms: got {got_alpha}, expected {alpha}"
                    );
                }
                None => assert_eq!(
                    actual, None,
                    "crosshair target must expire at {query_ms}ms (>= 1000ms elapsed)"
                ),
            }
        }

        // MapRestart and shutdown must reset crosshair tracking immediately.
        runtime.queue_server_command("map_restart");
        let _ = runtime.draw_active_frame(1_150, &[], None, &mut predictor, &mut renderer);
        assert_eq!(
            runtime.crosshair_client_num, None,
            "map_restart must clear crosshair_client_num"
        );
        assert_eq!(
            runtime.crosshair_client_time_ms, 0,
            "map_restart must clear crosshair_client_time_ms"
        );
    }

    #[test]
    fn crosshair_scan_ignores_invisible_dead_wall_occluded_and_fogged_opponents() {
        use ioq3_cgame::cg_ents::{EF_DEAD, PW_INVIS};
        use ioq3_qcommon::cm_load::{CONTENTS_FOG, CONTENTS_SOLID};

        const PACKED_STANDING_SOLID: i32 = (64 << 16) | (24 << 8) | 15;

        let local_ps = make_player_state(0, 1_000, [0.0, 0.0, 24.0], 100, 50);
        let mut base_opp = make_interpolated_player_entity(1, [200.0, 0.0, 24.0]);
        base_opp.solid = PACKED_STANDING_SOLID;

        let init_runtime = || {
            let mut renderer = RecordingRefExport::new();
            let mut rt = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
            rt.ingest_gamestate(&build_synthetic_gamestate());
            let _ = rt
                .configstrings
                .update(CS_PLAYERS + 1, "n\\Visor\\t\\0\\model\\visor".to_owned());
            (rt, renderer)
        };
        let mut predictor = NoOpPredictor;

        // 1. Invisible (`PW_INVIS`) opponent must be ignored.
        let (mut rt_invis, mut ren_invis) = init_runtime();
        let mut invis_opp = base_opp;
        invis_opp.powerups = 1 << PW_INVIS;
        rt_invis.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: local_ps,
            entities: vec![invis_opp],
            ..CgameSnapshot::default()
        });
        let _ = rt_invis.draw_active_frame(1_000, &[], None, &mut predictor, &mut ren_invis);
        assert_eq!(
            rt_invis.active_crosshair_target(1_000),
            None,
            "PW_INVIS opponent must not register as crosshair target"
        );

        // 2. Dead (`EF_DEAD`) opponent must be ignored even if `solid != 0`.
        let (mut rt_dead, mut ren_dead) = init_runtime();
        let mut dead_opp = base_opp;
        dead_opp.e_flags = EF_DEAD;
        rt_dead.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: local_ps,
            entities: vec![dead_opp],
            ..CgameSnapshot::default()
        });
        let _ = rt_dead.draw_active_frame(1_000, &[], None, &mut predictor, &mut ren_dead);
        assert_eq!(
            rt_dead.active_crosshair_target(1_000),
            None,
            "EF_DEAD opponent must not register as crosshair target"
        );

        // 3. Wall-occluded (`CONTENTS_SOLID` brush at x=80..112) opponent must be ignored.
        let wall_clip = build_single_brush_clipmap(
            [80.0, -128.0, -64.0],
            [112.0, 128.0, 128.0],
            CONTENTS_SOLID,
        );
        let (mut rt_wall, mut ren_wall) = init_runtime();
        rt_wall.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: local_ps,
            entities: vec![base_opp],
            ..CgameSnapshot::default()
        });
        let _ =
            rt_wall.draw_active_frame(1_000, &[], Some(&wall_clip), &mut predictor, &mut ren_wall);
        assert_eq!(
            rt_wall.active_crosshair_target(1_000),
            None,
            "wall-occluded opponent behind CONTENTS_SOLID brush must be ignored"
        );

        // 4. Opponent inside a `CONTENTS_FOG` volume must be ignored (`cg_draw.c:2017`).
        let fog_clip =
            build_single_brush_clipmap([150.0, -128.0, -64.0], [260.0, 128.0, 128.0], CONTENTS_FOG);
        let (mut rt_fog, mut ren_fog) = init_runtime();
        rt_fog.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: local_ps,
            entities: vec![base_opp],
            ..CgameSnapshot::default()
        });
        let _ = rt_fog.draw_active_frame(1_000, &[], Some(&fog_clip), &mut predictor, &mut ren_fog);
        assert_eq!(
            rt_fog.active_crosshair_target(1_000),
            None,
            "opponent shrouded in CONTENTS_FOG must be ignored"
        );
    }
}
