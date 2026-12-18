use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot, MAX_CONFIGSTRINGS};
use ioq3_cgame::cg_snapshot::{
    CS_FLAGSTATUS, CS_INTERMISSION, CS_LEVEL_START_TIME, CS_MODELS, CS_MOTD, CS_MUSIC, CS_PLAYERS,
    CS_SCORES1, CS_SCORES2, CS_SERVERINFO, CS_SHADERSTATE, CS_SOUNDS, CS_SYSTEMINFO, CS_WARMUP,
    CgSnapshot, ChatChannel, ConfigStringChange, ConfigStringDiff, ConfigStringTable, EF_DEAD,
    EF_PLAYER_EVENT, EF_TELEPORT_BIT, ET_EVENTS, ET_INVISIBLE, ET_PLAYER, EV_EVENT_BIT1,
    EV_EVENT_BIT2, EVENT_VALID_MSEC, GIB_HEALTH, MAX_CLIENTS, MAX_GENTITIES, PM_INTERMISSION,
    PM_SPECTATOR, ParsedScoreRow, SNAPFLAG_NOT_ACTIVE, SNAPFLAG_RATE_DELAYED, SNAPFLAG_SERVERCOUNT,
    STAT_HEALTH, ServerCmdEvent, ServerInfo, SnapRounding, SnapshotTimeline, TR_INTERPOLATE,
    compute_frame_interpolation, parse_server_command, parse_server_info,
    player_state_to_entity_state,
};
use ioq3_cgame::cl_parse::ParsedSnapshot;
use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::player_state::PlayerState;

const EPSILON: f32 = 1e-5;

fn assert_approx(actual: f32, expected: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= EPSILON,
        "{label}: expected {expected}, got {actual} (diff {diff})"
    );
}

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], label: &str) {
    for axis in 0..3 {
        let diff = (actual[axis] - expected[axis]).abs();
        assert!(
            diff <= EPSILON,
            "{label}[{axis}]: expected {}, got {} (diff {diff})",
            expected[axis],
            actual[axis]
        );
    }
}

fn make_entity(number: i32, origin: [f32; 3], e_flags: i32) -> EntityState {
    EntityState {
        number,
        e_type: ET_PLAYER,
        e_flags,
        pos: Trajectory {
            tr_type: TR_INTERPOLATE,
            tr_base: origin,
            ..Trajectory::default()
        },
        origin,
        ..EntityState::default()
    }
}

fn make_snapshot(
    server_time: i32,
    entities: Vec<EntityState>,
    server_commands: Vec<String>,
) -> CgSnapshot {
    let mut ps = PlayerState {
        client_num: 0,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = 100;
    CgSnapshot {
        snap_flags: 0,
        ping: 24,
        server_time,
        areamask: [0; 32],
        ps,
        entities,
        server_commands,
    }
}

// ---------------------------------------------------------------------------
// 1. Snapshot Data Model & PlayerState Conversion Tests
// ---------------------------------------------------------------------------

#[test]
fn snapshot_flags_and_conversions_match_q3() {
    assert_eq!(SNAPFLAG_RATE_DELAYED, 1);
    assert_eq!(SNAPFLAG_NOT_ACTIVE, 2);
    assert_eq!(SNAPFLAG_SERVERCOUNT, 4);

    let active = CgSnapshot {
        snap_flags: SNAPFLAG_RATE_DELAYED,
        ..CgSnapshot::default()
    };
    assert!(
        active.is_active(),
        "SNAPFLAG_RATE_DELAYED alone must remain active"
    );

    let inactive = CgSnapshot {
        snap_flags: SNAPFLAG_NOT_ACTIVE | SNAPFLAG_SERVERCOUNT,
        ..CgSnapshot::default()
    };
    assert!(
        !inactive.is_active(),
        "SNAPFLAG_NOT_ACTIVE must report inactive"
    );

    let mut cgame_snap = CgameSnapshot {
        snap_flags: SNAPFLAG_SERVERCOUNT,
        ping: 33,
        server_time: 4200,
        ..CgameSnapshot::default()
    };
    cgame_snap.areamask[0] = 0xAA;
    cgame_snap.entities.push(make_entity(5, [1.0, 2.0, 3.0], 0));

    let converted = CgSnapshot::from(cgame_snap);
    assert_eq!(converted.snap_flags, SNAPFLAG_SERVERCOUNT);
    assert_eq!(converted.ping, 33);
    assert_eq!(converted.server_time, 4200);
    assert_eq!(converted.areamask[0], 0xAA);
    assert_eq!(converted.entities.len(), 1);
    assert!(
        converted.server_commands.is_empty(),
        "CgameSnapshot carries sequence numbers, not unpacked command strings"
    );

    let parsed = ParsedSnapshot {
        valid: true,
        snap_flags: SNAPFLAG_RATE_DELAYED,
        server_time: 5000,
        message_num: 12,
        delta_num: 11,
        areamask: [0x55; 32],
        ps: PlayerState::default(),
        entities: vec![make_entity(9, [4.0, 5.0, 6.0], 0)],
    };
    let from_parsed = CgSnapshot::from_parsed(&parsed, 18, vec!["cp \"Fight!\"".to_owned()]);
    assert_eq!(from_parsed.ping, 18);
    assert_eq!(from_parsed.server_time, 5000);
    assert_eq!(from_parsed.areamask[31], 0x55);
    assert_eq!(from_parsed.server_commands, vec!["cp \"Fight!\""]);
}

#[test]
fn player_state_to_entity_state_covers_rounding_health_and_powerups() {
    let mut ps = PlayerState {
        client_num: 3,
        origin: [12.9, -45.7, 64.2],
        velocity: [100.0, 0.0, 50.0],
        viewangles: [10.8, 179.9, -2.6],
        movement_dir: 4,
        weapon: 5,
        ground_entity_num: 1022,
        e_flags: EF_TELEPORT_BIT,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = 100;
    ps.powerups[1] = 15_000;
    ps.powerups[4] = 12_000;

    let mut exact = EntityState::default();
    player_state_to_entity_state(&ps, &mut exact, SnapRounding::Exact);
    assert_eq!(exact.e_type, ET_PLAYER);
    assert_eq!(exact.number, 3);
    assert_eq!(exact.client_num, 3);
    assert_vec3_approx(exact.pos.tr_base, [12.9, -45.7, 64.2], "exact origin");
    assert_vec3_approx(exact.apos.tr_base, [10.8, 179.9, -2.6], "exact angles");
    assert_eq!(exact.e_flags, EF_TELEPORT_BIT);
    assert_eq!(exact.powerups, (1 << 1) | (1 << 4));

    let mut snapped = EntityState::default();
    player_state_to_entity_state(&ps, &mut snapped, SnapRounding::SnapToInt);
    assert_vec3_approx(snapped.pos.tr_base, [12.0, -45.0, 64.0], "snapped origin");
    assert_vec3_approx(snapped.apos.tr_base, [10.0, 179.0, -2.0], "snapped angles");

    // Dead player gets EF_DEAD; gibbed/spectator/intermission becomes ET_INVISIBLE.
    ps.stats[STAT_HEALTH] = 0;
    player_state_to_entity_state(&ps, &mut exact, SnapRounding::Exact);
    assert_eq!(exact.e_type, ET_PLAYER);
    assert_ne!(
        exact.e_flags & EF_DEAD,
        0,
        "health == 0 must set EF_DEAD flag"
    );

    ps.stats[STAT_HEALTH] = GIB_HEALTH;
    player_state_to_entity_state(&ps, &mut exact, SnapRounding::Exact);
    assert_eq!(exact.e_type, ET_INVISIBLE);

    ps.stats[STAT_HEALTH] = 100;
    ps.pm_type = PM_SPECTATOR;
    player_state_to_entity_state(&ps, &mut exact, SnapRounding::Exact);
    assert_eq!(exact.e_type, ET_INVISIBLE);

    ps.pm_type = PM_INTERMISSION;
    player_state_to_entity_state(&ps, &mut exact, SnapRounding::Exact);
    assert_eq!(exact.e_type, ET_INVISIBLE);
}

// ---------------------------------------------------------------------------
// 2. SnapshotTimeline: Ingestion, Interpolation, Teleport, Events, Catch-Up
// ---------------------------------------------------------------------------

#[test]
fn compute_frame_interpolation_exact_percentages_and_clamping() {
    let cases = [
        (950, 1000, 1100, 0.0, "below start clamps to 0%"),
        (1000, 1000, 1100, 0.0, "0%"),
        (1025, 1000, 1100, 0.25, "25%"),
        (1050, 1000, 1100, 0.50, "50%"),
        (1075, 1000, 1100, 0.75, "75%"),
        (1100, 1000, 1100, 1.0, "100%"),
        (1250, 1000, 1100, 1.0, "past end clamps to 100%"),
        (1050, 1000, 1000, 0.0, "zero delta returns 0%"),
        (1050, 1100, 1000, 0.0, "negative delta returns 0%"),
    ];

    for (render_time, snap_time, next_time, expected, label) in cases {
        let actual = compute_frame_interpolation(render_time, snap_time, next_time);
        assert_approx(actual, expected, label);
    }
}

#[test]
fn timeline_multi_snapshot_ingestion_and_interpolation_at_0_25_50_100_percent() {
    let mut timeline = SnapshotTimeline::new();
    assert_eq!(timeline.entity_slots.len(), MAX_GENTITIES);

    // Empty timeline does nothing.
    let empty_step = timeline.process_snapshots(1000);
    assert_eq!(empty_step.transitioned_count, 0);
    assert!(
        timeline.snap.is_none(),
        "empty timeline must leave snap as None"
    );
    assert_approx(timeline.frame_interpolation, 0.0, "empty interpolation");

    // Push two snapshots 100ms apart for entity 5 moving from (0,0,0) to (100,200,40).
    let snap1 = make_snapshot(1000, vec![make_entity(5, [0.0, 0.0, 0.0], 0)], Vec::new());
    let snap2 = make_snapshot(
        1100,
        vec![make_entity(5, [100.0, 200.0, 40.0], 0)],
        Vec::new(),
    );
    timeline.push_snapshot(snap1);
    timeline.push_snapshot(snap2);
    assert_eq!(timeline.latest_snapshot_num, 2);

    // 0% (t = 1000): initial snapshot activated, snap2 staged as next_snap.
    let step_start = timeline.process_snapshots(1000);
    assert_eq!(step_start.transitioned_count, 1);
    assert_eq!(timeline.processed_snapshot_num, 2);
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(1000));
    assert_eq!(
        timeline.next_snap.as_ref().map(|s| s.server_time),
        Some(1100)
    );
    assert_approx(timeline.frame_interpolation, 0.0, "0% frame_interpolation");
    if let Some(pos) = timeline.interpolated_entity_origin(5) {
        assert_vec3_approx(pos, [0.0, 0.0, 0.0], "entity 5 at 0%");
    } else {
        panic!("entity 5 should be valid at 0%");
    }

    // 25% (t = 1025): no transition, exact 0.25 fraction.
    let step_quarter = timeline.process_snapshots(1025);
    assert_eq!(step_quarter.transitioned_count, 0);
    assert_approx(
        timeline.frame_interpolation,
        0.25,
        "25% frame_interpolation",
    );
    if let Some(pos) = timeline.interpolated_entity_origin(5) {
        assert_vec3_approx(pos, [25.0, 50.0, 10.0], "entity 5 at 25%");
    } else {
        panic!("entity 5 should be valid at 25%");
    }

    // 50% (t = 1050): no transition, exact 0.50 fraction.
    let step_half = timeline.process_snapshots(1050);
    assert_eq!(step_half.transitioned_count, 0);
    assert_approx(timeline.frame_interpolation, 0.5, "50% frame_interpolation");
    if let Some(pos) = timeline.interpolated_entity_origin(5) {
        assert_vec3_approx(pos, [50.0, 100.0, 20.0], "entity 5 at 50%");
    } else {
        panic!("entity 5 should be valid at 50%");
    }

    // 100% (t = 1100): reaches snap2 boundary -> transitions snap1 -> snap2,
    // entity 5 is now at 100% of travel ([100, 200, 40]) and next_snap is None.
    let step_end = timeline.process_snapshots(1100);
    assert_eq!(step_end.transitioned_count, 1);
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(1100));
    assert!(
        timeline.next_snap.is_none(),
        "next_snap must be None after exhausting queue at t=1100"
    );
    assert_approx(
        timeline.frame_interpolation,
        0.0,
        "frame_interpolation resets to 0.0 when next_snap is None",
    );
    if let Some(pos) = timeline.interpolated_entity_origin(5) {
        assert_vec3_approx(pos, [100.0, 200.0, 40.0], "entity 5 at 100% (snap2)");
    } else {
        panic!("entity 5 should be valid at 100%");
    }
}

#[test]
fn timeline_skips_not_active_initial_snapshots() {
    let mut timeline = SnapshotTimeline::new();

    let mut loading = make_snapshot(500, Vec::new(), vec!["print \"loading\"".to_owned()]);
    loading.snap_flags = SNAPFLAG_NOT_ACTIVE;
    timeline.push_snapshot(loading);

    let step1 = timeline.process_snapshots(500);
    assert_eq!(step1.transitioned_count, 0);
    assert!(
        step1.server_commands.is_empty(),
        "SNAPFLAG_NOT_ACTIVE snapshot must not emit server commands"
    );
    assert!(
        timeline.snap.is_none(),
        "SNAPFLAG_NOT_ACTIVE snapshot must not become cg.snap"
    );
    assert_eq!(timeline.processed_snapshot_num, 1);

    let active = make_snapshot(1000, Vec::new(), vec!["cp \"Ready\"".to_owned()]);
    timeline.push_snapshot(active);

    let step2 = timeline.process_snapshots(1000);
    assert_eq!(step2.transitioned_count, 1);
    assert_eq!(step2.server_commands, vec!["cp \"Ready\""]);
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(1000));
}

#[test]
fn timeline_suppresses_entity_interpolation_across_ef_teleport_bit() {
    let mut timeline = SnapshotTimeline::new();

    // Entity 7 will teleport (EF_TELEPORT_BIT toggled); entity 8 moves normally.
    // Entity 9 only appears in snap2 (new entity, must not interpolate).
    let snap1 = make_snapshot(
        2000,
        vec![
            make_entity(7, [0.0, 0.0, 0.0], 0),
            make_entity(8, [0.0, 0.0, 0.0], 0),
        ],
        Vec::new(),
    );
    let snap2 = make_snapshot(
        2100,
        vec![
            make_entity(7, [500.0, 0.0, 0.0], EF_TELEPORT_BIT),
            make_entity(8, [100.0, 0.0, 0.0], 0),
            make_entity(9, [300.0, 0.0, 0.0], 0),
        ],
        Vec::new(),
    );

    timeline.push_snapshot(snap1);
    timeline.push_snapshot(snap2);

    // Midpoint (50%): entity 7 must NOT interpolate across teleport; entity 8 MUST interpolate.
    let step_mid = timeline.process_snapshots(2050);
    assert_eq!(step_mid.transitioned_count, 1);
    assert_approx(timeline.frame_interpolation, 0.5, "midpoint fraction");

    if let Some(ent7) = timeline.entity(7) {
        assert!(
            !ent7.interpolate,
            "entity 7 interpolation must be suppressed when EF_TELEPORT_BIT toggles"
        );
    } else {
        panic!("entity slot 7 must exist");
    }
    if let Some(ent8) = timeline.entity(8) {
        assert!(
            ent8.interpolate,
            "entity 8 should interpolate normally when EF_TELEPORT_BIT matches"
        );
    } else {
        panic!("entity slot 8 must exist");
    }
    if let Some(ent9) = timeline.entity(9) {
        assert!(
            !ent9.interpolate,
            "newly appeared entity 9 must not interpolate"
        );
    } else {
        panic!("entity slot 9 must exist");
    }

    if let Some(pos7) = timeline.interpolated_entity_origin(7) {
        assert_vec3_approx(
            pos7,
            [0.0, 0.0, 0.0],
            "teleported entity 7 must stay at snap1 origin until transition",
        );
    } else {
        panic!("entity 7 must be valid");
    }
    if let Some(pos8) = timeline.interpolated_entity_origin(8) {
        assert_vec3_approx(pos8, [50.0, 0.0, 0.0], "entity 8 lerps to midpoint");
    } else {
        panic!("entity 8 must be valid");
    }

    // Cross into snap2: entity 7 is reset to its post-teleport origin.
    let step_after = timeline.process_snapshots(2100);
    assert_eq!(step_after.transitioned_count, 1);
    if let Some(ent7) = timeline.entity(7) {
        assert_vec3_approx(
            ent7.lerp_origin,
            [500.0, 0.0, 0.0],
            "CG_ResetEntity snaps lerp_origin after teleport",
        );
        assert_eq!(ent7.trail_time, 2100);
    } else {
        panic!("entity slot 7 must exist");
    }
}

#[test]
fn timeline_suppresses_player_interpolation_and_flags_teleported_on_transition() {
    let mut timeline = SnapshotTimeline::new();

    let mut snap1 = make_snapshot(1000, Vec::new(), Vec::new());
    snap1.ps.origin = [10.0, 20.0, 30.0];
    snap1.ps.e_flags = 0;

    let mut snap2 = make_snapshot(1100, Vec::new(), Vec::new());
    snap2.ps.origin = [900.0, 800.0, 700.0];
    snap2.ps.e_flags = EF_TELEPORT_BIT;

    let mut snap3 = make_snapshot(1200, Vec::new(), Vec::new());
    snap3.ps.origin = [940.0, 800.0, 700.0];
    snap3.ps.e_flags = EF_TELEPORT_BIT;

    timeline.push_snapshot(snap1);
    timeline.push_snapshot(snap2);
    timeline.push_snapshot(snap3);

    // At t = 1050 (before crossing into snap2): next_frame_teleport is true, not yet teleported.
    let step1 = timeline.process_snapshots(1050);
    assert!(
        timeline.next_frame_teleport,
        "next_frame_teleport must be set when ps EF_TELEPORT_BIT differs"
    );
    assert!(
        !timeline.this_frame_teleport && !step1.teleported,
        "this_frame_teleport must stay false until crossing into snap2"
    );
    if let Some(origin) = timeline.interpolated_player_origin() {
        assert_vec3_approx(
            origin,
            [10.0, 20.0, 30.0],
            "player origin must not interpolate across next_frame_teleport",
        );
    } else {
        panic!("player origin must be available");
    }

    // At t = 1150 (crossed into snap2, interpolating towards snap3): teleported on this frame,
    // while snap2 -> snap3 has matching EF_TELEPORT_BIT so next_frame_teleport is now false!
    let step2 = timeline.process_snapshots(1150);
    assert!(
        step2.teleported && timeline.this_frame_teleport,
        "crossing into snap2 must report teleported"
    );
    assert!(
        !timeline.next_frame_teleport,
        "snap2 -> snap3 has matching EF_TELEPORT_BIT so next_frame_teleport clears"
    );
    if let Some(origin) = timeline.interpolated_player_origin() {
        assert_vec3_approx(
            origin,
            [920.0, 800.0, 700.0],
            "player interpolates normally between snap2 and snap3",
        );
    } else {
        panic!("player origin must be available");
    }

    // Next frame without transition clears this_frame_teleport.
    let step3 = timeline.process_snapshots(1175);
    assert!(
        !step3.teleported && !timeline.this_frame_teleport,
        "subsequent non-teleport frame must clear this_frame_teleport"
    );
}

#[test]
fn timeline_detects_servercount_and_follow_client_change_as_teleports() {
    let mut timeline = SnapshotTimeline::new();

    let mut snap1 = make_snapshot(1000, vec![make_entity(4, [0.0, 0.0, 0.0], 0)], Vec::new());
    snap1.snap_flags = 0;

    let mut snap2 = make_snapshot(1100, vec![make_entity(4, [100.0, 0.0, 0.0], 0)], Vec::new());
    snap2.snap_flags = SNAPFLAG_SERVERCOUNT;

    timeline.push_snapshot(snap1);
    timeline.push_snapshot(snap2);

    let _ = timeline.process_snapshots(1050);
    assert!(
        timeline.next_frame_teleport,
        "SNAPFLAG_SERVERCOUNT flip must set next_frame_teleport"
    );
    if let Some(ent4) = timeline.entity(4) {
        assert!(
            !ent4.interpolate,
            "SNAPFLAG_SERVERCOUNT flip must suppress entity interpolation"
        );
    } else {
        panic!("entity slot 4 must exist");
    }

    let step_restart = timeline.process_snapshots(1100);
    assert!(
        step_restart.teleported,
        "transition across SNAPFLAG_SERVERCOUNT must flag teleported"
    );

    // Follow-target client_num change also sets next_frame_teleport.
    let mut snap3 = make_snapshot(1200, Vec::new(), Vec::new());
    snap3.snap_flags = SNAPFLAG_SERVERCOUNT;
    snap3.ps.client_num = 5;
    timeline.push_snapshot(snap3);

    let _ = timeline.process_snapshots(1150);
    assert!(
        timeline.next_frame_teleport,
        "client_num change must set next_frame_teleport"
    );
}

#[test]
fn timeline_deduplicates_entity_events_and_respects_event_toggle_and_window() {
    const EV_FIRE_WEAPON: i32 = 23;

    let mut timeline = SnapshotTimeline::new();

    // Entity 12 fires weapon event 23 with EV_EVENT_BIT1 in snap1 and keeps the same
    // raw event word in snap2 (must NOT duplicate!), then toggles EV_EVENT_BIT2 in snap3
    // (MUST fire again!), then clears to 0 in snap4 (no event).
    let mut e1 = make_entity(12, [0.0, 0.0, 0.0], 0);
    e1.event = EV_FIRE_WEAPON | EV_EVENT_BIT1;
    e1.event_parm = 7;

    let e2 = e1;

    let mut e3 = make_entity(12, [0.0, 0.0, 0.0], 0);
    e3.event = EV_FIRE_WEAPON | EV_EVENT_BIT2;
    e3.event_parm = 9;

    let mut e4 = make_entity(12, [0.0, 0.0, 0.0], 0);
    e4.event = 0;
    e4.event_parm = 0;

    // Event-only entity 99 with EF_PLAYER_EVENT redirecting number -> other_entity_num (3).
    let ev_only = EntityState {
        number: 99,
        e_type: ET_EVENTS + 46,
        e_flags: EF_PLAYER_EVENT,
        other_entity_num: 3,
        event_parm: 11,
        ..EntityState::default()
    };

    timeline.push_snapshot(make_snapshot(1000, vec![e1, ev_only], Vec::new()));
    timeline.push_snapshot(make_snapshot(1050, vec![e2, ev_only], Vec::new()));
    timeline.push_snapshot(make_snapshot(1100, vec![e3], Vec::new()));
    timeline.push_snapshot(make_snapshot(1150, vec![e4], Vec::new()));

    // Snap 1: fires both entity 12 (23, 7) and redirected event-only entity (3, 46, 11).
    let s1 = timeline.process_snapshots(1000);
    assert_eq!(s1.new_events, vec![(12, 23, 7), (3, 46, 11)]);

    // Snap 2: identical event words -> zero duplicate events!
    let s2 = timeline.process_snapshots(1050);
    assert!(
        s2.new_events.is_empty(),
        "identical riding and event-only events must not fire twice: {:?}",
        s2.new_events
    );

    // Snap 3: EV_EVENT_BIT2 toggled -> fires (12, 23, 9) with toggle bits masked off!
    // Entity 99 is absent from snap 3 so its current_valid becomes false.
    let s3 = timeline.process_snapshots(1100);
    assert_eq!(s3.new_events, vec![(12, 23, 9)]);

    // Snap 4: event cleared to 0 -> no event fired.
    let s4 = timeline.process_snapshots(1150);
    assert!(
        s4.new_events.is_empty(),
        "clearing event to 0 must not emit an event"
    );

    // After > EVENT_VALID_MSEC (300ms) past snap 2 (t = 1050), reusing slot 99 for a new
    // event-only entity resets `previous_event` inside CG_ResetEntity and fires again.
    let ev_reused = EntityState {
        number: 99,
        e_type: ET_EVENTS + 47,
        event_parm: 5,
        ..EntityState::default()
    };
    timeline.push_snapshot(make_snapshot(
        1050 + EVENT_VALID_MSEC + 100,
        vec![ev_reused],
        Vec::new(),
    ));
    let s5 = timeline.process_snapshots(1050 + EVENT_VALID_MSEC + 100);
    assert_eq!(s5.new_events, vec![(99, 47, 5)]);
}

#[test]
fn timeline_catches_up_across_multiple_snapshots_in_one_frame() {
    let mut timeline = SnapshotTimeline::new();

    for step in 0..5_i32 {
        let time = 1000 + step * 50;
        let mut ent = make_entity(
            20,
            [f32::from(i16::try_from(step * 10).unwrap_or(0)), 0.0, 0.0],
            0,
        );
        ent.event = (10 + step) | EV_EVENT_BIT1;
        ent.event_parm = step;
        let cmd = format!("print \"tick {step}\"");
        timeline.push_snapshot(make_snapshot(time, vec![ent], vec![cmd]));
    }

    // Jump straight to t = 1175 (between snap at 1150 and snap at 1200) in one call!
    let result = timeline.process_snapshots(1175);
    assert_eq!(result.transitioned_count, 4);
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(1150));
    assert_eq!(
        timeline.next_snap.as_ref().map(|s| s.server_time),
        Some(1200)
    );
    assert_approx(timeline.frame_interpolation, 0.5, "catch-up interpolation");

    // Commands from ticks 0, 1, 2, 3 must be emitted in order; tick 4 stays queued in next_snap.
    assert_eq!(
        result.server_commands,
        vec![
            "print \"tick 0\"",
            "print \"tick 1\"",
            "print \"tick 2\"",
            "print \"tick 3\"",
        ]
    );
    assert_eq!(
        result.new_events,
        vec![(20, 10, 0), (20, 11, 1), (20, 12, 2), (20, 13, 3)]
    );

    // Advancing to t = 1200 delivers tick 4's command and event.
    let final_step = timeline.process_snapshots(1200);
    assert_eq!(final_step.transitioned_count, 1);
    assert_eq!(final_step.server_commands, vec!["print \"tick 4\""]);
    assert_eq!(final_step.new_events, vec![(20, 14, 4)]);
}

#[test]
fn timeline_handles_early_render_time_backwards_server_time_and_invalid_entity_nums() {
    let mut timeline = SnapshotTimeline::new();

    // Entity numbers out of 0..MAX_GENTITIES must be ignored safely.
    let bad_neg = make_entity(-5, [0.0, 0.0, 0.0], 0);
    let bad_hi = make_entity(
        i32::try_from(MAX_GENTITIES).unwrap_or(1024),
        [0.0, 0.0, 0.0],
        0,
    );
    timeline.push_snapshot(make_snapshot(2000, vec![bad_neg, bad_hi], Vec::new()));
    timeline.push_snapshot(make_snapshot(2100, Vec::new(), Vec::new()));

    // Render time before first snapshot clamps timeline.time to snap.server_time (2000).
    let step_early = timeline.process_snapshots(1500);
    assert_eq!(step_early.transitioned_count, 1);
    assert_eq!(timeline.time, 2000);
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(2000));
    assert_approx(timeline.frame_interpolation, 0.0, "clamped early time");

    // Backwards server time (e.g. map restart resetting server clock to 100ms).
    timeline.push_snapshot(make_snapshot(
        100,
        Vec::new(),
        vec!["map_restart".to_owned()],
    ));
    timeline.push_snapshot(make_snapshot(200, Vec::new(), Vec::new()));

    let step_reset = timeline.process_snapshots(150);
    assert!(
        step_reset.teleported,
        "backwards server time reset must flag teleported"
    );
    assert_eq!(timeline.snap.as_ref().map(|s| s.server_time), Some(100));
    assert_eq!(
        timeline.next_snap.as_ref().map(|s| s.server_time),
        Some(200)
    );
    assert_approx(
        timeline.frame_interpolation,
        0.5,
        "post-reset interpolation",
    );
}

// ---------------------------------------------------------------------------
// 3. Server Command Parser Tests (`code/cgame/cg_servercmds.c`)
// ---------------------------------------------------------------------------

#[test]
fn parse_server_command_handles_configstring_cp_print_chat_tchat_restart_and_deferred() {
    assert_eq!(
        parse_server_command("cs 0 \"\\mapname\\q3dm1\""),
        ServerCmdEvent::ConfigString {
            index: CS_SERVERINFO,
            value: "\\mapname\\q3dm1".to_owned(),
        }
    );

    assert_eq!(
        parse_server_command("cs 544 \"\""),
        ServerCmdEvent::ConfigString {
            index: CS_PLAYERS,
            value: String::new(),
        }
    );

    assert_eq!(
        parse_server_command("cs 2 music/sonic1.wav music/sonic2.wav"),
        ServerCmdEvent::ConfigString {
            index: CS_MUSIC,
            value: "music/sonic1.wav music/sonic2.wav".to_owned(),
        }
    );

    assert_eq!(
        parse_server_command("cp \"You fragged Sarge\""),
        ServerCmdEvent::CenterPrint("You fragged Sarge".to_owned())
    );

    assert_eq!(
        parse_server_command("print \"Sarge entered the game\n\""),
        ServerCmdEvent::Print("Sarge entered the game\n".to_owned())
    );

    assert_eq!(
        parse_server_command("chat \"Sarge: hi\""),
        ServerCmdEvent::Chat {
            text: "Sarge: hi".to_owned(),
            team: ChatChannel::All,
        }
    );

    assert_eq!(
        parse_server_command("chat \"Sarge\x19: \x19^2hi\""),
        ServerCmdEvent::Chat {
            text: "Sarge: ^2hi".to_owned(),
            team: ChatChannel::All,
        }
    );

    assert_eq!(
        parse_server_command("tchat \"(Visor)\x19: \x19^5defend the base\""),
        ServerCmdEvent::Chat {
            text: "(Visor): ^5defend the base".to_owned(),
            team: ChatChannel::Team,
        }
    );

    assert_eq!(
        parse_server_command("map_restart"),
        ServerCmdEvent::MapRestart
    );

    assert_eq!(
        parse_server_command("loaddefered"),
        ServerCmdEvent::LoadDeferred
    );
}

#[test]
fn parse_server_command_decodes_full_scores_rows_and_clamps_bounds() {
    let cmd = concat!(
        "scores 2 15 10 ",
        "0 15 24 12 0 0 0 0 0 0 0 0 0 0 ",
        "1 10 42 11 3 128 48 2 1 4 5 6 1 3"
    );
    assert_eq!(
        parse_server_command(cmd),
        ServerCmdEvent::Scores {
            num_scores: 2,
            score1: 15,
            score2: 10,
            rows: vec![
                ParsedScoreRow {
                    client: 0,
                    score: 15,
                    ping: 24,
                    time: 12,
                    ..ParsedScoreRow::default()
                },
                ParsedScoreRow {
                    client: 1,
                    score: 10,
                    ping: 42,
                    time: 11,
                    score_flags: 3,
                    powerups: 128,
                    accuracy: 48,
                    impressive_count: 2,
                    excellent_count: 1,
                    gauntlet_count: 4,
                    defend_count: 5,
                    assist_count: 6,
                    perfect: 1,
                    captures: 3,
                },
            ],
        }
    );

    // Out-of-range client index clamps to 0 as in CG_ParseScores, and num_scores > MAX_CLIENTS clamps.
    let clamped = parse_server_command("scores 99 -5 2 120 7 30 5");
    if let ServerCmdEvent::Scores {
        num_scores,
        score1,
        score2,
        rows,
    } = clamped
    {
        assert_eq!(num_scores, MAX_CLIENTS);
        assert_eq!(rows.len(), MAX_CLIENTS);
        assert_eq!(score1, -5);
        assert_eq!(score2, 2);
        assert_eq!(rows[0].client, 0);
        assert_eq!(rows[0].score, 7);
        assert_eq!(rows[0].ping, 30);
        assert_eq!(rows[0].time, 5);
    } else {
        panic!("expected ServerCmdEvent::Scores, got {clamped:?}");
    }

    // Negative num_scores produces zero rows without panicking.
    assert_eq!(
        parse_server_command("scores -4 1 2"),
        ServerCmdEvent::Scores {
            num_scores: 0,
            score1: 1,
            score2: 2,
            rows: Vec::new(),
        }
    );
}

#[test]
fn parse_server_command_returns_unknown_for_invalid_or_unrecognized_commands() {
    let unknown_cases = [
        "",
        "   ",
        "cs",
        "cs -1 \"bad\"",
        "cs 1024 \"oob\"",
        "cs notanumber \"bad\"",
        "loaddeferred",
        "custom_mod_cmd 1 2 3",
    ];
    for raw in unknown_cases {
        assert_eq!(
            parse_server_command(raw),
            ServerCmdEvent::Unknown(raw.to_owned()),
            "input: {raw:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. ConfigStringTable & ConfigStringDiff Notification Tests
// ---------------------------------------------------------------------------

#[test]
fn configstring_table_parses_serverinfo_and_match_state() {
    let mut table = ConfigStringTable::new();

    let serverinfo = "\\mapname\\q3dm1\\g_gametype\\4\\dmflags\\8\\teamflags\\1\\fraglimit\\20\\capturelimit\\8\\timelimit\\15\\sv_maxclients\\16\\g_redTeam\\Stroggs\\g_blueTeam\\Pagans";
    let expected_info = ServerInfo {
        gametype: 4,
        dmflags: 8,
        teamflags: 1,
        fraglimit: 20,
        capturelimit: 8,
        timelimit: 15,
        max_clients: 16,
        map_name: "q3dm1".to_owned(),
        map_path: "maps/q3dm1.bsp".to_owned(),
        red_team: "Stroggs".to_owned(),
        blue_team: "Pagans".to_owned(),
    };
    assert_eq!(parse_server_info(serverinfo), expected_info);

    assert_eq!(
        table.update(CS_SERVERINFO, serverinfo),
        ConfigStringChange::ServerInfo {
            raw: serverinfo.to_owned(),
            parsed: expected_info.clone(),
        }
    );
    assert_eq!(table.server_info(), expected_info);

    // Repeating the same value reports Unchanged.
    assert_eq!(
        table.update(CS_SERVERINFO, serverinfo),
        ConfigStringChange::Unchanged {
            index: CS_SERVERINFO,
        }
    );

    assert_eq!(
        table.update(CS_SYSTEMINFO, "\\sv_pure\\1\\timescale\\1"),
        ConfigStringChange::SystemInfo("\\sv_pure\\1\\timescale\\1".to_owned())
    );
    assert_eq!(
        table.update(CS_MUSIC, "music/sonic1.wav"),
        ConfigStringChange::Music("music/sonic1.wav".to_owned())
    );
    assert_eq!(
        table.update(CS_WARMUP, "20000"),
        ConfigStringChange::Warmup(20_000)
    );
    assert_eq!(
        table.update(CS_SCORES1, "15"),
        ConfigStringChange::Scores1(15)
    );
    assert_eq!(
        table.update(CS_SCORES2, "10"),
        ConfigStringChange::Scores2(10)
    );
    assert_eq!(
        table.update(CS_LEVEL_START_TIME, "12345"),
        ConfigStringChange::LevelStartTime(12_345)
    );
    assert_eq!(
        table.update(CS_INTERMISSION, "1"),
        ConfigStringChange::Intermission(1)
    );
    assert_eq!(
        table.update(CS_FLAGSTATUS, "12"),
        ConfigStringChange::FlagStatus {
            red_flag: 1,
            blue_flag: 2,
            raw: "12".to_owned(),
        }
    );
}

#[test]
fn configstring_table_classifies_assets_players_and_bounds() {
    let mut table = ConfigStringTable::new();

    assert_eq!(
        table.update(CS_SHADERSTATE, "orig=new:0.0@"),
        ConfigStringChange::ShaderState("orig=new:0.0@".to_owned())
    );
    assert_eq!(
        table.update(CS_MODELS + 3, "models/weapons2/railgun/railgun.md3"),
        ConfigStringChange::Model {
            model_index: 3,
            path: "models/weapons2/railgun/railgun.md3".to_owned(),
        }
    );
    assert_eq!(
        table.update(CS_SOUNDS + 7, "sound/weapons/railgun/railgf1a.wav"),
        ConfigStringChange::Sound {
            sound_index: 7,
            path: "sound/weapons/railgun/railgf1a.wav".to_owned(),
        }
    );
    assert_eq!(
        table.update(CS_PLAYERS + 2, "n\\Sarge\\t\\1\\model\\sarge"),
        ConfigStringChange::PlayerInfo {
            client_num: 2,
            info: "n\\Sarge\\t\\1\\model\\sarge".to_owned(),
        }
    );
    assert_eq!(
        table.update(CS_MOTD, "Welcome to Q3A"),
        ConfigStringChange::Other {
            index: CS_MOTD,
            value: "Welcome to Q3A".to_owned(),
        }
    );
    assert_eq!(
        table.update(MAX_CONFIGSTRINGS, "invalid"),
        ConfigStringChange::OutOfRange {
            index: MAX_CONFIGSTRINGS,
        }
    );
    assert!(
        table.get(MAX_CONFIGSTRINGS).is_none(),
        "out-of-range get must return None"
    );
}

#[test]
fn configstring_table_diff_and_gamestate_roundtrip() {
    let mut before = ConfigStringTable::new();
    let _ = before.update(CS_SCORES1, "3");
    let _ = before.update(CS_SCORES2, "2");
    let _ = before.update(CS_PLAYERS, "n\\Ranger\\t\\0");

    let mut after = before.clone();
    let first_diff = after.update_with_diff(CS_SCORES1, "4");
    assert_eq!(
        first_diff,
        Some(ConfigStringDiff {
            index: CS_SCORES1,
            old_value: "3".to_owned(),
            new_value: "4".to_owned(),
            change: ConfigStringChange::Scores1(4),
        })
    );
    assert!(
        after.update_with_diff(CS_SCORES1, "4").is_none(),
        "unchanged update_with_diff must return None"
    );
    assert!(
        after.update_with_diff(MAX_CONFIGSTRINGS, "x").is_none(),
        "out-of-range update_with_diff must return None"
    );

    let _ = after.update(CS_PLAYERS + 1, "n\\Sarge\\t\\1");

    let table_diffs = before.diff(&after);
    assert_eq!(
        table_diffs,
        vec![
            ConfigStringDiff {
                index: CS_SCORES1,
                old_value: "3".to_owned(),
                new_value: "4".to_owned(),
                change: ConfigStringChange::Scores1(4),
            },
            ConfigStringDiff {
                index: CS_PLAYERS + 1,
                old_value: String::new(),
                new_value: "n\\Sarge\\t\\1".to_owned(),
                change: ConfigStringChange::PlayerInfo {
                    client_num: 1,
                    info: "n\\Sarge\\t\\1".to_owned(),
                },
            },
        ]
    );

    // Round-trip through CgameGameState.
    let packed: CgameGameState = after.to_game_state();
    let unpacked = ConfigStringTable::from_game_state(&packed);
    assert_eq!(unpacked, after);
}

#[test]
fn end_to_end_snapshot_commands_drive_configstring_table() {
    let mut timeline = SnapshotTimeline::new();
    let mut configstrings = ConfigStringTable::new();

    timeline.push_snapshot(make_snapshot(
        1000,
        Vec::new(),
        vec![
            "cs 0 \"\\mapname\\q3dm17\\g_gametype\\0\"".to_owned(),
            "cs 6 \"12\"".to_owned(),
            "cp \"You have taken the lead\"".to_owned(),
        ],
    ));

    let step = timeline.process_snapshots(1000);
    let mut changes = Vec::new();
    let mut center_prints = Vec::new();
    for raw_cmd in &step.server_commands {
        let parsed = parse_server_command(raw_cmd);
        if let Some(change) = configstrings.apply_server_cmd(&parsed) {
            changes.push(change);
        } else if let ServerCmdEvent::CenterPrint(msg) = parsed {
            center_prints.push(msg);
        }
    }

    assert_eq!(changes.len(), 2);
    assert_eq!(configstrings.server_info().map_name, "q3dm17");
    assert_eq!(configstrings.get(CS_SCORES1), Some("12"));
    assert_eq!(center_prints, vec!["You have taken the lead"]);
}
