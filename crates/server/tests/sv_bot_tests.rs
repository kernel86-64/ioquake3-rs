//! Integration tests for `ioq3_server::sv_bot` (bot client bridge, debug polygons, and RCON).

use std::error::Error;
use std::fmt::Write as _;

use ioq3_qcommon::net::NetAdrType;
use ioq3_server::sv_bot::{
    BotClientAllocError, BotDebugPolygon, MAX_BOT_CONSOLE_MESSAGES, MAX_DEBUGPOLY_VERTS,
    MAX_DEBUGPOLYS, MAX_RCON_PACKET, RCON_BAD_PASSWORD_DELAY_MS, RCON_OOB_PRINT_PREFIX,
    RconAuthOutcome, RconError, RconServer, SvBotManager,
};

// ============================================================================
// SvBotManager: Client Slot Allocation & Teardown
// ============================================================================

#[test]
fn bot_allocation_respects_private_clients_and_skips_human_slots() {
    let mut manager = SvBotManager::new(8, 2);
    assert_eq!(manager.max_clients(), 8, "max_clients should be 8");
    assert_eq!(manager.private_clients(), 2, "private_clients should be 2");

    // Slot 1 is a private human; slots 2 and 4 are public humans.
    let occupied_humans = [false, true, true, false, true, false, false, false];

    let mut allocated = Vec::new();
    for expected_slot in [3_usize, 5, 6, 7] {
        let slot = manager
            .allocate_client(&occupied_humans)
            .expect("public free slot should allocate for bot");
        assert_eq!(
            slot, expected_slot,
            "allocator must skip private slots 0..2 and occupied human slots 2 and 4"
        );
        assert!(
            manager.is_bot_slot(slot),
            "allocated slot {slot} must report as active bot slot"
        );
        let slot_state = manager
            .slot(slot)
            .expect("allocated slot index must exist in manager");
        assert!(slot_state.active, "allocated slot {slot} must be active");
        assert_eq!(
            slot_state.net_addr.kind,
            NetAdrType::Bot,
            "allocated slot {slot} must use NA_BOT address type"
        );
        allocated.push(slot);
    }

    assert_eq!(
        manager.active_bot_clients(),
        allocated,
        "active_bot_clients must list every active bot slot in ascending order"
    );

    // Private slots and human slots must never report as bot slots.
    for non_bot in [0_usize, 1, 2, 4, 8, 99] {
        assert!(
            !manager.is_bot_slot(non_bot),
            "slot {non_bot} must not report as a bot slot"
        );
    }

    let full_err = manager.allocate_client(&occupied_humans);
    assert_eq!(
        full_err,
        Err(BotClientAllocError::ServerFull),
        "allocation must fail with ServerFull once all public slots are occupied"
    );
}

#[test]
fn bot_allocation_edge_cases_short_human_slice_and_private_clamp() {
    // Shorter occupied_human_slots slice treats trailing slots as unoccupied.
    let mut manager = SvBotManager::new(4, 1);
    let first = manager
        .allocate_client(&[false, true])
        .expect("slot 2 should be free when human slice only covers 0..2");
    assert_eq!(first, 2, "slot 1 is occupied by human so bot takes slot 2");
    let second = manager
        .allocate_client(&[])
        .expect("empty human slice leaves remaining public slots free");
    assert_eq!(second, 1, "slot 1 becomes free when human slice is empty");

    // private_clients >= max_clients leaves zero public slots.
    let mut all_private = SvBotManager::new(4, 6);
    assert_eq!(
        all_private.private_clients(),
        4,
        "private_clients above max_clients must clamp to max_clients"
    );
    assert_eq!(
        all_private.allocate_client(&[]),
        Err(BotClientAllocError::ServerFull),
        "server with all slots private cannot allocate bots"
    );

    // Zero-slot server always returns ServerFull.
    let mut empty = SvBotManager::new(0, 0);
    assert_eq!(
        empty.allocate_client(&[]),
        Err(BotClientAllocError::ServerFull),
        "zero-capacity server must return ServerFull"
    );
}

#[test]
fn bot_free_clears_slot_reuses_slot_and_reports_errors() {
    let mut manager = SvBotManager::new(6, 1);
    let humans = [false, false, false, false, false, false];

    let b1 = manager.allocate_client(&humans).expect("bot 1");
    let b2 = manager.allocate_client(&humans).expect("bot 2");
    let b3 = manager.allocate_client(&humans).expect("bot 3");
    assert_eq!(
        [b1, b2, b3],
        [1, 2, 3],
        "initial bot allocations should start at private_clients=1"
    );

    manager
        .push_console_message(b2, "print \"hello\"\n")
        .expect("push console message to b2");
    manager.set_snapshot_entities(b2, vec![10, 20, 30]);
    manager
        .set_last_frame_time_ms(b2, 42_000)
        .expect("update last_frame_time_ms on b2");

    // Free middle bot and confirm state is fully scrubbed.
    manager.free_client(b2).expect("freeing active bot b2");
    assert!(!manager.is_bot_slot(b2), "freed slot must not be a bot");
    assert_eq!(
        manager.active_bot_clients(),
        vec![b1, b3],
        "active_bot_clients must omit freed bot b2"
    );
    let freed_slot = manager.slot(b2).expect("slot b2 still exists");
    assert!(!freed_slot.active, "freed slot must be inactive");
    assert_eq!(
        freed_slot.net_addr.kind,
        NetAdrType::Bad,
        "freed slot net_addr must reset to Bad"
    );
    assert!(
        freed_slot.console_messages.is_empty(),
        "freed slot must drop queued console messages"
    );
    assert!(
        freed_slot.snapshot_entities.is_empty(),
        "freed slot must drop snapshot entities"
    );
    assert_eq!(
        freed_slot.last_frame_time_ms, 0,
        "freed slot must reset last_frame_time_ms"
    );

    // Error paths on free_client.
    assert_eq!(
        manager.free_client(b2),
        Err(BotClientAllocError::NotABot),
        "freeing an already-freed slot must return NotABot"
    );
    assert_eq!(
        manager.free_client(0),
        Err(BotClientAllocError::NotABot),
        "freeing a private non-bot slot must return NotABot"
    );
    assert_eq!(
        manager.free_client(6),
        Err(BotClientAllocError::InvalidSlot),
        "freeing client_num == max_clients must return InvalidSlot"
    );

    // Reallocate and confirm slot b2 is reused cleanly without stale state.
    let reused = manager
        .allocate_client(&humans)
        .expect("freed slot b2 should be reused");
    assert_eq!(reused, b2, "lowest freed public slot must be reused first");
    assert_eq!(
        manager.get_console_message(reused),
        None,
        "reused bot slot must start with empty console queue"
    );
    assert_eq!(
        manager.get_snapshot_entity(reused, 0),
        -1,
        "reused bot slot must start with empty snapshot entity list"
    );
}

// ============================================================================
// SvBotManager: Console Message FIFO & Snapshot Entities
// ============================================================================

#[test]
fn bot_console_messages_follow_fifo_and_enforce_queue_limit() {
    let mut manager = SvBotManager::new(4, 0);
    let bot_a = manager.allocate_client(&[]).expect("alloc bot_a");
    let bot_b = manager.allocate_client(&[]).expect("alloc bot_b");

    manager
        .push_console_message(bot_a, "cs 0 \"\\mapname\\q3dm17\"")
        .expect("push msg 1");
    manager
        .push_console_message(bot_a, "print \"Frag!\"\n")
        .expect("push msg 2");
    manager
        .push_console_message(bot_b, "chat \"bot_b only\"")
        .expect("push msg to bot_b");

    assert_eq!(
        manager.get_console_message(bot_a).as_deref(),
        Some("cs 0 \"\\mapname\\q3dm17\""),
        "first popped message must be first pushed (FIFO)"
    );
    assert_eq!(
        manager.get_console_message(bot_a).as_deref(),
        Some("print \"Frag!\"\n"),
        "second popped message must be second pushed (FIFO)"
    );
    assert_eq!(
        manager.get_console_message(bot_a),
        None,
        "drained console queue must return None"
    );
    assert_eq!(
        manager.get_console_message(bot_b).as_deref(),
        Some("chat \"bot_b only\""),
        "bot_b queue must remain isolated from bot_a"
    );

    // Fill queue to MAX_BOT_CONSOLE_MESSAGES and verify overflow rejection.
    for i in 0..MAX_BOT_CONSOLE_MESSAGES {
        manager
            .push_console_message(bot_a, &format!("msg-{i}"))
            .expect("push within MAX_BOT_CONSOLE_MESSAGES capacity must succeed");
    }
    assert_eq!(
        manager.push_console_message(bot_a, "overflow"),
        Err(BotClientAllocError::MessageQueueFull),
        "pushing beyond MAX_BOT_CONSOLE_MESSAGES must fail with MessageQueueFull"
    );

    // Draining one entry makes room for another push while preserving order.
    assert_eq!(
        manager.get_console_message(bot_a).as_deref(),
        Some("msg-0"),
        "oldest message must pop first"
    );
    manager
        .push_console_message(bot_a, "msg-after-pop")
        .expect("push after freeing one slot must succeed");
    for i in 1..MAX_BOT_CONSOLE_MESSAGES {
        assert_eq!(
            manager.get_console_message(bot_a),
            Some(format!("msg-{i}")),
            "FIFO order must remain intact after queue full/pop cycle"
        );
    }
    assert_eq!(
        manager.get_console_message(bot_a).as_deref(),
        Some("msg-after-pop"),
        "newly appended message must appear at the tail of the FIFO"
    );

    // Invalid and non-bot slots.
    assert_eq!(
        manager.push_console_message(3, "inactive"),
        Err(BotClientAllocError::NotABot),
        "pushing to free slot must return NotABot"
    );
    assert_eq!(
        manager.push_console_message(4, "oob"),
        Err(BotClientAllocError::InvalidSlot),
        "pushing to out-of-range slot must return InvalidSlot"
    );
    assert_eq!(
        manager.get_console_message(3),
        None,
        "reading console message from free slot must return None"
    );
    assert_eq!(
        manager.get_console_message(99),
        None,
        "reading console message from out-of-range slot must return None"
    );
}

#[test]
fn bot_snapshot_entity_enumeration_returns_minus_one_past_end() {
    let mut manager = SvBotManager::new(4, 0);
    let bot = manager.allocate_client(&[]).expect("alloc bot");

    assert_eq!(
        manager.get_snapshot_entity(bot, 0),
        -1,
        "empty snapshot entity list must return -1 at sequence 0"
    );

    manager.set_snapshot_entities(bot, vec![0, 17, 255, 1023]);
    assert_eq!(
        manager.get_snapshot_entity(bot, 0),
        0,
        "sequence 0 must return first entity number"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, 1),
        17,
        "sequence 1 must return second entity number"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, 2),
        255,
        "sequence 2 must return third entity number"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, 3),
        1023,
        "sequence 3 must return fourth entity number"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, 4),
        -1,
        "sequence immediately past end must return -1"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, usize::MAX),
        -1,
        "far past-end sequence must return -1 without overflow"
    );

    // Replacing with a shorter list immediately shrinks the visible sequence.
    manager.set_snapshot_entities(bot, vec![7]);
    assert_eq!(
        manager.get_snapshot_entity(bot, 0),
        7,
        "updated entity 0 must be returned"
    );
    assert_eq!(
        manager.get_snapshot_entity(bot, 1),
        -1,
        "old index 1 must now return -1"
    );

    // Non-bot and out-of-bounds slots are ignored and return -1.
    manager.set_snapshot_entities(2, vec![99]);
    manager.set_snapshot_entities(99, vec![99]);
    assert_eq!(
        manager.get_snapshot_entity(2, 0),
        -1,
        "inactive slot must always return -1"
    );
    assert_eq!(
        manager.get_snapshot_entity(99, 0),
        -1,
        "out-of-range slot must always return -1"
    );
}

// ============================================================================
// SvBotManager: Debug Polygon Store Lifecycle
// ============================================================================

#[test]
fn bot_debug_polygon_create_show_delete_lifecycle() {
    let mut manager = SvBotManager::new(4, 0);
    let tri = [[0.0, 0.0, 0.0], [16.0, 0.0, 0.0], [0.0, 16.0, 0.0]];
    let quad = [
        [0.0, 0.0, 1.0],
        [32.0, 0.0, 1.0],
        [32.0, 32.0, 1.0],
        [0.0, 32.0, 1.0],
    ];

    let id1 = manager
        .debug_polygon_create(1, &tri)
        .expect("first polygon should allocate");
    let id2 = manager
        .debug_polygon_create(2, &quad)
        .expect("second polygon should allocate");
    assert_eq!(id1, 1, "debug polygon handles must be 1-based");
    assert_eq!(id2, 2, "second polygon handle must be 2");

    let visible = manager.visible_debug_polygons();
    assert_eq!(
        visible,
        vec![
            &BotDebugPolygon {
                id: 1,
                color: 1,
                points: tri.to_vec(),
                visible: true,
            },
            &BotDebugPolygon {
                id: 2,
                color: 2,
                points: quad.to_vec(),
                visible: true,
            },
        ],
        "visible_debug_polygons must return both created polygons in handle order"
    );

    // Update polygon 1 in place via debug_polygon_show.
    let updated_pts = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]];
    assert!(
        manager.debug_polygon_show(id1, 7, &updated_pts),
        "debug_polygon_show on active polygon must succeed"
    );
    assert_eq!(
        manager.debug_polygon(id1),
        Some(&BotDebugPolygon {
            id: 1,
            color: 7,
            points: updated_pts.to_vec(),
            visible: true,
        }),
        "debug_polygon_show must update color and vertices"
    );

    // Delete polygon 1 and verify visibility, idempotency, and handle reuse.
    assert!(
        manager.debug_polygon_delete(id1),
        "deleting active polygon 1 must return true"
    );
    assert!(
        !manager.debug_polygon_delete(id1),
        "deleting already-deleted polygon 1 must return false"
    );
    assert!(
        !manager.debug_polygon_show(id1, 3, &tri),
        "showing a deleted polygon handle must return false"
    );
    assert!(
        !manager.debug_polygon_delete(0),
        "handle 0 is reserved and cannot be deleted"
    );
    assert!(
        !manager.debug_polygon_show(0, 3, &tri),
        "handle 0 is reserved and cannot be shown"
    );
    assert!(
        !manager.debug_polygon_delete(999),
        "out-of-range handle cannot be deleted"
    );

    let remaining = manager.visible_debug_polygons();
    assert_eq!(
        remaining.len(),
        1,
        "only polygon 2 should remain visible after deleting polygon 1"
    );
    assert_eq!(
        remaining[0].id, id2,
        "remaining visible polygon must be id 2"
    );

    let reused = manager
        .debug_polygon_create(5, &tri)
        .expect("deleted handle 1 should be reused");
    assert_eq!(
        reused, id1,
        "creating a new polygon must reuse lowest freed handle"
    );
}

#[test]
fn bot_debug_polygon_enforces_vertex_and_pool_limits() {
    let mut manager = SvBotManager::new(2, 0);

    // Exact MAX_DEBUGPOLY_VERTS succeeds; MAX_DEBUGPOLY_VERTS + 1 is rejected.
    let max_verts = vec![[1.0_f32, 2.0, 3.0]; MAX_DEBUGPOLY_VERTS];
    let too_many_verts = vec![[1.0_f32, 2.0, 3.0]; MAX_DEBUGPOLY_VERTS + 1];

    assert_eq!(
        manager.debug_polygon_create(1, &too_many_verts),
        None,
        "creating a polygon with more than MAX_DEBUGPOLY_VERTS must fail"
    );
    let poly_id = manager
        .debug_polygon_create(4, &max_verts)
        .expect("creating a polygon with exact MAX_DEBUGPOLY_VERTS must succeed");
    assert!(
        !manager.debug_polygon_show(poly_id, 9, &too_many_verts),
        "debug_polygon_show with more than MAX_DEBUGPOLY_VERTS must return false"
    );
    assert_eq!(
        manager
            .debug_polygon(poly_id)
            .expect("polygon should remain intact")
            .color,
        4,
        "rejected debug_polygon_show must leave existing polygon unchanged"
    );
    assert!(
        manager.debug_polygon_delete(poly_id),
        "cleanup initial polygon before pool exhaustion test"
    );

    // Exhaust the full MAX_DEBUGPOLYS (4096) pool.
    let pt = [[0.0_f32, 0.0, 0.0]];
    for expected_id in 1..=MAX_DEBUGPOLYS {
        let id = manager
            .debug_polygon_create(1, &pt)
            .expect("pool should accept up to MAX_DEBUGPOLYS polygons");
        assert_eq!(
            id, expected_id,
            "sequential allocations should issue handles 1..=MAX_DEBUGPOLYS"
        );
    }
    assert_eq!(
        manager.debug_polygon_create(1, &pt),
        None,
        "allocating beyond MAX_DEBUGPOLYS must return None"
    );
    assert!(
        manager.debug_polygon_delete(2048),
        "deleting polygon 2048 from full pool must succeed"
    );
    assert_eq!(
        manager.debug_polygon_create(2, &pt),
        Some(2048),
        "re-allocating after deleting 2048 must reuse handle 2048"
    );
}

// ============================================================================
// RconServer: Authentication, Rate Limiting & OOB Reply Chunking
// ============================================================================

#[test]
fn rcon_disabled_when_server_password_is_empty() {
    let mut rcon = RconServer::new("");
    assert!(
        !rcon.is_enabled(),
        "RconServer with empty password must report disabled"
    );

    let expected_oob = b"\xff\xff\xff\xffprint\nNo rconpassword set on the server.\n".to_vec();
    for (pass, cmd, now) in [("", "status", 100), ("anything", "map q3dm17", 150)] {
        let outcome = rcon.authenticate_and_extract(pass, cmd, now);
        assert_eq!(
            outcome,
            RconAuthOutcome::Rejected {
                error: RconError::Disabled,
                response_oob: expected_oob.clone(),
            },
            "empty server password must reject with Disabled for pass={pass:?}"
        );
    }
    assert_eq!(
        rcon.last_bad_time_ms(),
        None,
        "Disabled rejections must not populate last_bad_time_ms"
    );

    // Enabling a password later permits authentication.
    rcon.set_password("quake3");
    assert!(
        rcon.is_enabled(),
        "set_password with non-empty secret must enable RconServer"
    );
    assert_eq!(
        rcon.authenticate_and_extract("quake3", "status", 200),
        RconAuthOutcome::Authorized {
            command: "status".to_owned(),
        },
        "newly configured password must authorize valid requests"
    );
}

#[test]
fn rcon_valid_auth_and_empty_command_handling() {
    let mut rcon = RconServer::new("s3cr3t!");

    let ok = rcon.authenticate_and_extract("s3cr3t!", "  say \"hello world\"  \n", 1_000);
    assert_eq!(
        ok,
        RconAuthOutcome::Authorized {
            command: "say \"hello world\"".to_owned(),
        },
        "valid password must trim outer whitespace while preserving quoted arguments"
    );

    for blank in ["", "   ", "\t\r\n"] {
        let outcome = rcon.authenticate_and_extract("s3cr3t!", blank, 1_050);
        match outcome {
            RconAuthOutcome::Rejected {
                error,
                response_oob,
            } => {
                assert_eq!(
                    error,
                    RconError::EmptyCommand,
                    "blank command {blank:?} must reject with EmptyCommand"
                );
                assert!(
                    response_oob.starts_with(RCON_OOB_PRINT_PREFIX),
                    "EmptyCommand response must carry OOB print prefix"
                );
            }
            RconAuthOutcome::Authorized { command } => {
                panic!("blank command {blank:?} unexpectedly authorized as {command:?}");
            }
        }
    }

    // Near-miss passwords (prefix, suffix, NUL-extended, single-char flip) must all fail.
    let bad_candidates = ["s3cr3t", "s3cr3t!!", "s3cr3t!\0", "S3cr3t!", ""];
    for (idx, candidate) in bad_candidates.iter().enumerate() {
        let now = 10_000 + i32::try_from(idx).expect("small index") * 1_000;
        let outcome = rcon.authenticate_and_extract(candidate, "status", now);
        assert_eq!(
            outcome,
            RconAuthOutcome::Rejected {
                error: RconError::BadPassword,
                response_oob: b"\xff\xff\xff\xffprint\nBad rconpassword.\n".to_vec(),
            },
            "near-miss password {candidate:?} must be rejected as BadPassword"
        );
    }
}

#[test]
fn rcon_wrong_password_500ms_rate_limit_and_recovery() {
    let mut rcon = RconServer::new("topsecret");
    let bad_oob = b"\xff\xff\xff\xffprint\nBad rconpassword.\n".to_vec();

    // First wrong password at t = 1000 -> BadPassword.
    assert_eq!(
        rcon.authenticate_and_extract("wrong", "status", 1_000),
        RconAuthOutcome::Rejected {
            error: RconError::BadPassword,
            response_oob: bad_oob.clone(),
        },
        "initial wrong password must return BadPassword with OOB reply"
    );
    assert_eq!(
        rcon.last_bad_time_ms(),
        Some(1_000),
        "last_bad_time_ms must record the timestamp of the BadPassword failure"
    );

    // Wrong passwords strictly within 500ms are silently dropped (RateLimited, empty OOB).
    for t in [
        1_000_i32,
        1_001,
        1_250,
        1_000 + RCON_BAD_PASSWORD_DELAY_MS - 1,
    ] {
        assert_eq!(
            rcon.authenticate_and_extract("wrong2", "status", t),
            RconAuthOutcome::Rejected {
                error: RconError::RateLimited,
                response_oob: Vec::new(),
            },
            "wrong password at t={t} within 500ms window must be RateLimited with empty OOB"
        );
        assert_eq!(
            rcon.last_bad_time_ms(),
            Some(1_000),
            "RateLimited drops must not extend last_bad_time_ms"
        );
    }

    // Valid password still succeeds even while bad-password cooldown is active.
    assert_eq!(
        rcon.authenticate_and_extract("topsecret", "map q3dm17", 1_300),
        RconAuthOutcome::Authorized {
            command: "map q3dm17".to_owned(),
        },
        "legitimate admin with valid password must not be blocked by bad-password cooldown"
    );

    // At exactly +500ms, rate limit expires and another wrong password gets BadPassword again.
    let recovery_time = 1_000 + RCON_BAD_PASSWORD_DELAY_MS;
    assert_eq!(
        rcon.authenticate_and_extract("stillwrong", "status", recovery_time),
        RconAuthOutcome::Rejected {
            error: RconError::BadPassword,
            response_oob: bad_oob.clone(),
        },
        "wrong password at exact 500ms boundary must recover from RateLimited to BadPassword"
    );
    assert_eq!(
        rcon.last_bad_time_ms(),
        Some(recovery_time),
        "new BadPassword must advance last_bad_time_ms"
    );

    // And a follow-up failure inside the new 500ms window is rate-limited again.
    assert_eq!(
        rcon.authenticate_and_extract("again", "status", recovery_time + 499),
        RconAuthOutcome::Rejected {
            error: RconError::RateLimited,
            response_oob: Vec::new(),
        },
        "failure 499ms after refreshed last_bad_time_ms must be RateLimited"
    );

    // Signed i32 millisecond wraparound behaves like Q3's unsigned subtraction.
    let mut wrap_rcon = RconServer::new("wrap");
    let near_max = i32::MAX - 100;
    assert_eq!(
        wrap_rcon.authenticate_and_extract("nope", "status", near_max),
        RconAuthOutcome::Rejected {
            error: RconError::BadPassword,
            response_oob: bad_oob.clone(),
        },
        "initial failure near i32::MAX must return BadPassword"
    );
    let wrapped_within = near_max.wrapping_add(250);
    assert_eq!(
        wrap_rcon.authenticate_and_extract("nope", "status", wrapped_within),
        RconAuthOutcome::Rejected {
            error: RconError::RateLimited,
            response_oob: Vec::new(),
        },
        "failure 250ms later across i32 wraparound must still be RateLimited"
    );
    let wrapped_after = near_max.wrapping_add(RCON_BAD_PASSWORD_DELAY_MS);
    assert_eq!(
        wrap_rcon.authenticate_and_extract("nope", "status", wrapped_after),
        RconAuthOutcome::Rejected {
            error: RconError::BadPassword,
            response_oob: bad_oob,
        },
        "failure 500ms later across i32 wraparound must recover to BadPassword"
    );
}

#[test]
fn rcon_format_reply_splits_long_outputs_into_1024_byte_oob_packets() {
    let max_chunk = MAX_RCON_PACKET - RCON_OOB_PRINT_PREFIX.len();

    // Empty output -> single empty print packet.
    let empty_pkts = RconServer::format_rcon_reply("");
    assert_eq!(
        empty_pkts,
        vec![RCON_OOB_PRINT_PREFIX.to_vec()],
        "empty RCON output must emit a single empty OOB print packet"
    );

    // Short output -> single packet.
    let short_pkts = RconServer::format_rcon_reply("map: q3dm17\n");
    assert_eq!(
        short_pkts,
        vec![b"\xff\xff\xff\xffprint\nmap: q3dm17\n".to_vec()],
        "short RCON output must fit in one OOB packet"
    );

    // Exact 1024-byte boundary -> single packet of exact MAX_RCON_PACKET bytes.
    let exact_body = "x".repeat(max_chunk);
    let exact_pkts = RconServer::format_rcon_reply(&exact_body);
    assert_eq!(
        exact_pkts.len(),
        1,
        "output filling exact MAX_RCON_PACKET must not split"
    );
    assert_eq!(
        exact_pkts[0].len(),
        MAX_RCON_PACKET,
        "exact boundary packet must equal MAX_RCON_PACKET bytes"
    );

    // One byte over -> 2 packets: 1024 bytes and 11 bytes.
    let over_body = "y".repeat(max_chunk + 1);
    let over_pkts = RconServer::format_rcon_reply(&over_body);
    assert_eq!(
        over_pkts.len(),
        2,
        "output 1 byte past MAX_RCON_PACKET must split into 2 packets"
    );
    assert_eq!(
        over_pkts[0].len(),
        MAX_RCON_PACKET,
        "first chunk must be full MAX_RCON_PACKET"
    );
    assert_eq!(
        over_pkts[1].len(),
        RCON_OOB_PRINT_PREFIX.len() + 1,
        "second chunk must carry the remaining 1 byte plus OOB header"
    );

    // Multi-chunk reply reassembles identically with every packet <= MAX_RCON_PACKET.
    let mut long_output = String::new();
    for i in 0..120 {
        let _ = writeln!(
            long_output,
            "player {i:03} score=10 ping=35 name=\"QuakeBot_{i:03}\""
        );
    }
    assert!(
        long_output.len() > MAX_RCON_PACKET * 3,
        "test fixture should span more than 3 packets"
    );
    let chunks = RconServer::format_rcon_reply(&long_output);
    assert!(
        chunks.len() >= 4,
        "long RCON output must split into multiple OOB packets"
    );
    let mut reassembled = String::new();
    for (idx, packet) in chunks.iter().enumerate() {
        assert!(
            packet.len() <= MAX_RCON_PACKET,
            "packet {idx} length {} exceeded MAX_RCON_PACKET",
            packet.len()
        );
        assert!(
            packet.starts_with(RCON_OOB_PRINT_PREFIX),
            "packet {idx} must start with OOB print prefix"
        );
        let payload = std::str::from_utf8(&packet[RCON_OOB_PRINT_PREFIX.len()..])
            .expect("each chunk payload must be valid UTF-8");
        reassembled.push_str(payload);
    }
    assert_eq!(
        reassembled, long_output,
        "reassembled RCON chunks must match original output verbatim"
    );
}

#[test]
fn rcon_format_reply_preserves_multibyte_utf8_boundaries() {
    let max_chunk = MAX_RCON_PACKET - RCON_OOB_PRINT_PREFIX.len();
    let mut utf8_output = "a".repeat(max_chunk - 1);
    utf8_output.push_str("é🦀");
    utf8_output.push_str(&"é".repeat(600));

    let utf8_pkts = RconServer::format_rcon_reply(&utf8_output);
    assert!(
        utf8_pkts.len() >= 3,
        "multibyte UTF-8 output should span multiple chunks"
    );
    let mut utf8_reassembled = String::new();
    for (idx, packet) in utf8_pkts.iter().enumerate() {
        assert!(
            packet.len() <= MAX_RCON_PACKET,
            "UTF-8 packet {idx} exceeded MAX_RCON_PACKET"
        );
        assert!(
            packet.starts_with(RCON_OOB_PRINT_PREFIX),
            "UTF-8 packet {idx} missing OOB print prefix"
        );
        let text = std::str::from_utf8(&packet[RCON_OOB_PRINT_PREFIX.len()..])
            .expect("UTF-8 chunk must never split inside a multibyte code point");
        utf8_reassembled.push_str(text);
    }
    assert_eq!(
        utf8_reassembled, utf8_output,
        "reassembled UTF-8 RCON output must equal input"
    );
}

#[test]
fn error_display_std_error_and_rcon_debug_redaction() {
    let bot_errors = [
        BotClientAllocError::ServerFull,
        BotClientAllocError::InvalidSlot,
        BotClientAllocError::NotABot,
        BotClientAllocError::MessageQueueFull,
    ];
    for err in bot_errors {
        let as_dyn: &dyn Error = &err;
        assert!(
            !as_dyn.to_string().is_empty(),
            "BotClientAllocError::{err:?} must format a non-empty Display string"
        );
    }

    let rcon_errors = [
        RconError::Disabled,
        RconError::RateLimited,
        RconError::BadPassword,
        RconError::EmptyCommand,
    ];
    for err in rcon_errors {
        let as_dyn: &dyn Error = &err;
        assert!(
            !as_dyn.to_string().is_empty(),
            "RconError::{err:?} must format a non-empty Display string"
        );
    }

    let rcon = RconServer::new("super-secret-rcon-pass");
    let debug_text = format!("{rcon:?}");
    assert!(
        !debug_text.contains("super-secret-rcon-pass"),
        "Debug formatting of RconServer must redact the configured password"
    );
    assert!(
        debug_text.contains("<redacted>"),
        "Debug formatting of RconServer should indicate redaction"
    );
}
