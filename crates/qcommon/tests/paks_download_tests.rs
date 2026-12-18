use std::collections::HashSet;
use std::fmt;

use ioq3_qcommon::msg::{Msg, MsgError};
use ioq3_qcommon::net::MAX_MSGLEN;
use ioq3_qcommon::paks_download::{
    ClientDownloadSession, ClientDownloadStatus, DLF_ENABLE, DLF_NO_DISCONNECT, DLF_NO_REDIRECT,
    DLF_NO_UDP, DOWNLOAD_RETRANSMIT_TIMEOUT_MS, DownloadAckOutcome, DownloadBlock, DownloadError,
    DownloadPolicy, DownloadRejectReason, MAX_DOWNLOAD_BLKSIZE, MAX_DOWNLOAD_BLKSIZE_FAST,
    MAX_DOWNLOAD_CHUNK_SIZE, MAX_DOWNLOAD_WINDOW, SVC_DOWNLOAD, ServerDownloadSession,
    is_protected_id_pak, validate_download_request, validate_referenced_download_request,
};

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: unexpected error {err:?}"),
    }
}

fn deterministic_payload(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut out = Vec::with_capacity(len);
    for idx in 0..len {
        if idx < 256 {
            // Ensure every possible byte value 0x00..=0xFF is exercised on the wire.
            out.push(u8::try_from(idx).unwrap_or(0));
        } else {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            out.push(u8::try_from((state >> 56) & 0xFF).unwrap_or(0));
        }
    }
    out
}

fn wire_roundtrip_svc(block: &DownloadBlock) -> DownloadBlock {
    let mut msg = Msg::new(MAX_MSGLEN);
    must_ok(block.write_svc_message(&mut msg), "write_svc_message");
    msg.begin_reading();
    must_ok(
        DownloadBlock::read_svc_message(&mut msg),
        "read_svc_message",
    )
}

#[test]
fn protocol_constants_match_q3a_spec() {
    assert_eq!(MAX_DOWNLOAD_WINDOW, 8, "MAX_DOWNLOAD_WINDOW must be 8");
    assert_eq!(
        MAX_DOWNLOAD_BLKSIZE, 2048,
        "MAX_DOWNLOAD_BLKSIZE must be 2048"
    );
    assert_eq!(
        MAX_DOWNLOAD_BLKSIZE_FAST, 0x2000,
        "MAX_DOWNLOAD_BLKSIZE_FAST must be 0x2000"
    );
    assert_eq!(SVC_DOWNLOAD, 6, "SVC_DOWNLOAD must match svc_download (6)");
    assert_eq!(
        MAX_DOWNLOAD_CHUNK_SIZE, MAX_MSGLEN,
        "MAX_DOWNLOAD_CHUNK_SIZE must match MAX_MSGLEN"
    );
    assert_eq!(
        DOWNLOAD_RETRANSMIT_TIMEOUT_MS, 1000,
        "retransmit timeout must match C 1000ms"
    );
    assert_eq!(
        DownloadPolicy::from_allow_download_flags(0),
        DownloadPolicy::Disabled,
        "0 flags disables downloads"
    );
    assert_eq!(
        DownloadPolicy::from_allow_download_flags(DLF_ENABLE | DLF_NO_UDP),
        DownloadPolicy::Disabled,
        "DLF_NO_UDP disables UDP downloads"
    );
    assert_eq!(
        DownloadPolicy::from_allow_download_flags(DLF_ENABLE | DLF_NO_REDIRECT | DLF_NO_DISCONNECT),
        DownloadPolicy::AllowAllNonIdPaks,
        "DLF_ENABLE without DLF_NO_UDP enables non-id UDP downloads"
    );
}

#[test]
fn validate_download_request_accepts_valid_custom_paks() {
    let valid_paths = [
        "baseq3/custom_map.pk3",
        "baseq3/CUSTOM_MAP.PK3",
        "cpma/z-cpma-pak152.pk3",
        "baseq3/pak9.pk3",
        "missionpack/pak4.pk3",
        "osp/map_pack_v1.2.pk3",
    ];
    for path in valid_paths {
        assert_eq!(
            validate_download_request(path, DownloadPolicy::AllowAllNonIdPaks),
            Ok(()),
            "expected {path} to be accepted"
        );
    }
}

#[test]
fn validate_download_request_rejects_traversal_and_invalid_paths() {
    let traversal_paths = [
        "../secret.pk3",
        "baseq3/../secret.pk3",
        "..\\secret.pk3",
        "baseq3/sub/../../evil.pk3",
        "baseq3/sneaky..name.pk3",
    ];
    for path in traversal_paths {
        assert_eq!(
            validate_download_request(path, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::DirectoryTraversal),
            "expected {path} to fail with DirectoryTraversal"
        );
    }

    let invalid_paths = [
        "",
        "/etc/passwd.pk3",
        "baseq3\\custom.pk3",
        "baseq3/.pk3",
        ".pk3",
        "baseq3//custom.pk3",
        "baseq3/./custom.pk3",
        "baseq3/custom.pk3/",
        "baseq3:pak0.pk3",
        "C:/quake3/baseq3/custom.pk3",
        "baseq3/custom.pk3\0",
        "baseq3/custom\n.pk3",
    ];
    for path in invalid_paths {
        assert_eq!(
            validate_download_request(path, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::InvalidPath),
            "expected {path:?} to fail with InvalidPath"
        );
    }
}

#[test]
fn validate_download_request_enforces_pk3_extension_and_id_pak_policy() {
    let non_pk3 = [
        "baseq3/q3config.cfg",
        "baseq3/autoexec.cfg",
        "baseq3/no_extension",
        "baseq3/custom.pk3.bak",
        "baseq3/qagamex86_64.so",
    ];
    for path in non_pk3 {
        assert_eq!(
            validate_download_request(path, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::ExtensionNotAllowed),
            "expected {path} to fail with ExtensionNotAllowed"
        );
    }

    for idx in 0..=8 {
        let lower = format!("baseq3/pak{idx}.pk3");
        let upper = format!("BASEQ3/PAK{idx}.PK3");
        assert_eq!(
            validate_download_request(&lower, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::IdPakForbidden),
            "expected {lower} to be forbidden under AllowAllNonIdPaks"
        );
        assert_eq!(
            validate_download_request(&upper, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::IdPakForbidden),
            "expected {upper} to be forbidden case-insensitively"
        );
        assert_eq!(
            validate_download_request(&lower, DownloadPolicy::AllowWithIdPaks),
            Ok(()),
            "expected {lower} to be allowed under AllowWithIdPaks"
        );
    }

    for idx in 0..=3 {
        let ta_pak = format!("missionpack/pak{idx}.pk3");
        assert!(
            is_protected_id_pak(&format!("missionpack/pak{idx}")),
            "{ta_pak} must be recognized as protected id pak"
        );
        assert_eq!(
            validate_download_request(&ta_pak, DownloadPolicy::AllowAllNonIdPaks),
            Err(DownloadRejectReason::IdPakForbidden),
            "expected {ta_pak} to be forbidden under AllowAllNonIdPaks"
        );
    }

    assert_eq!(
        validate_download_request("baseq3/custom_map.pk3", DownloadPolicy::Disabled),
        Err(DownloadRejectReason::Disabled),
        "Disabled policy must reject valid paths"
    );
}

#[test]
fn validate_referenced_download_request_checks_referenced_pak_list() {
    let referenced = ["baseq3/custom_map", "cpma/z-cpma-pak152"];
    assert_eq!(
        validate_referenced_download_request(
            "baseq3/custom_map.pk3",
            DownloadPolicy::AllowAllNonIdPaks,
            &referenced,
        ),
        Ok(()),
        "referenced pak should be accepted"
    );
    assert_eq!(
        validate_referenced_download_request(
            "BASEQ3/CUSTOM_MAP.PK3",
            DownloadPolicy::AllowAllNonIdPaks,
            &referenced,
        ),
        Ok(()),
        "referenced pak comparison should be case-insensitive"
    );
    assert_eq!(
        validate_referenced_download_request(
            "baseq3/unreferenced_map.pk3",
            DownloadPolicy::AllowAllNonIdPaks,
            &referenced,
        ),
        Err(DownloadRejectReason::NotFound),
        "unreferenced pak should fail with NotFound"
    );
}

#[test]
fn download_block_roundtrip_bitstream_and_oob() {
    let chunk_0_data = deterministic_payload(MAX_DOWNLOAD_BLKSIZE);
    let mid_chunk_data = deterministic_payload(1536);

    let cases = [
        (
            "block 0 with total_size and payload",
            DownloadBlock {
                block: 0,
                total_size: Some(25_600),
                data: chunk_0_data,
                error_message: None,
            },
        ),
        (
            "error block with size -1",
            DownloadBlock::error("Cannot autodownload id pk3 file \"baseq3/pak0.pk3\""),
        ),
        (
            "mid-file chunk",
            DownloadBlock {
                block: 7,
                total_size: None,
                data: mid_chunk_data,
                error_message: None,
            },
        ),
        (
            "zero-byte EOF block",
            DownloadBlock {
                block: 13,
                total_size: None,
                data: Vec::new(),
                error_message: None,
            },
        ),
        (
            "empty 0-byte file EOF at block 0",
            DownloadBlock::eof(0, Some(0)),
        ),
        (
            "high unsigned 16-bit block index",
            DownloadBlock::data_block(40_000, None, vec![1, 2, 3, 4]),
        ),
    ];

    for (label, original) in cases {
        let mut bitstream = Msg::new(MAX_MSGLEN);
        must_ok(original.write_to_msg(&mut bitstream), label);
        bitstream.begin_reading();
        let decoded_bitstream = must_ok(DownloadBlock::read_from_msg(&mut bitstream), label);
        assert_eq!(
            decoded_bitstream, original,
            "bitstream round-trip mismatch for {label}"
        );

        let mut oob = Msg::new_oob(MAX_MSGLEN);
        must_ok(original.write_to_msg(&mut oob), label);
        oob.begin_reading_oob();
        let decoded_oob = must_ok(DownloadBlock::read_from_msg(&mut oob), label);
        assert_eq!(decoded_oob, original, "OOB round-trip mismatch for {label}");

        let svc_decoded = wire_roundtrip_svc(&original);
        assert_eq!(
            svc_decoded, original,
            "SVC_DOWNLOAD round-trip mismatch for {label}"
        );
    }
}

#[test]
fn download_block_16bit_wraparound_at_block_65536() {
    let wrapped = DownloadBlock::data_block(65_536, None, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    let mut msg = Msg::new(MAX_MSGLEN);
    must_ok(wrapped.write_to_msg(&mut msg), "write block 65536");
    msg.begin_reading();

    let decoded = must_ok(
        DownloadBlock::read_from_msg_for_block(&mut msg, 65_536),
        "read block 65536",
    );
    assert_eq!(
        decoded.block, 0,
        "wire block should be low 16 bits (0) at 65536"
    );
    assert_eq!(
        decoded.total_size, None,
        "wrapped block 65536 must not carry a total_size header"
    );
    assert_eq!(
        decoded.data,
        vec![0xDE, 0xAD, 0xBE, 0xEF],
        "wrapped block payload must survive verbatim"
    );
}

#[test]
fn download_block_framing_rejects_malformed_and_truncated_messages() {
    let mut msg = Msg::new(MAX_MSGLEN);
    let negative_block = DownloadBlock::data_block(-1, None, vec![1, 2]);
    assert_eq!(
        negative_block.write_to_msg(&mut msg),
        Err(MsgError::BadBits(-1)),
        "negative block index must be rejected"
    );

    let err_on_nonzero = DownloadBlock {
        block: 2,
        total_size: Some(-1),
        data: Vec::new(),
        error_message: Some("invalid".to_string()),
    };
    assert_eq!(
        err_on_nonzero.write_to_msg(&mut msg),
        Err(MsgError::BadBits(2)),
        "error payload on non-zero block must be rejected"
    );

    let oversized = DownloadBlock::data_block(1, None, vec![0_u8; MAX_DOWNLOAD_CHUNK_SIZE + 1]);
    assert!(
        matches!(
            oversized.write_to_msg(&mut msg),
            Err(MsgError::CopyTooSmall { .. })
        ),
        "chunk exceeding MAX_DOWNLOAD_CHUNK_SIZE must be rejected"
    );

    let mut tiny = Msg::new(8);
    let large_block = DownloadBlock::data_block(1, None, vec![0x42; 64]);
    assert!(
        matches!(
            large_block.write_to_msg(&mut tiny),
            Err(MsgError::CopyTooSmall { .. })
        ),
        "overflowing a tiny Msg buffer must return CopyTooSmall"
    );

    let mut empty = Msg::from_bytes(&[]);
    empty.begin_reading();
    assert!(
        matches!(
            DownloadBlock::read_from_msg(&mut empty),
            Err(MsgError::CopyTooSmall { .. })
        ),
        "empty Msg must fail with CopyTooSmall"
    );

    let mut bad_len = Msg::new_oob(32);
    bad_len.write_short(1);
    bad_len.write_short(-5);
    bad_len.begin_reading_oob();
    assert_eq!(
        DownloadBlock::read_from_msg(&mut bad_len),
        Err(MsgError::BadBits(-5)),
        "negative chunk length must fail with BadBits"
    );

    let mut wrong_op = Msg::new(64);
    wrong_op.write_byte(5); // svc_serverCommand, not svc_download
    wrong_op.begin_reading();
    assert_eq!(
        DownloadBlock::read_svc_message(&mut wrong_op),
        Err(DownloadError::UnexpectedOpcode {
            expected: SVC_DOWNLOAD,
            got: 5,
        }),
        "non-SVC_DOWNLOAD opcode must return UnexpectedOpcode"
    );
}

#[test]
fn server_window_enforces_max_download_window() {
    let payload = deterministic_payload(25_600);
    let mut server = ServerDownloadSession::new("baseq3/custom_map.pk3", payload);

    assert_eq!(
        server.remote_name(),
        "baseq3/custom_map.pk3",
        "remote_name must match"
    );
    assert_eq!(server.total_size(), 25_600, "total_size must match payload");
    assert_eq!(
        server.block_size(),
        MAX_DOWNLOAD_BLKSIZE,
        "default block_size must match MAX_DOWNLOAD_BLKSIZE"
    );
    assert_eq!(
        server.window_size(),
        MAX_DOWNLOAD_WINDOW,
        "default window_size must match MAX_DOWNLOAD_WINDOW"
    );
    assert_eq!(
        server.eof_block_index(),
        13,
        "25600 / 2048 = 12.5 => 13 data blocks, EOF at block 13"
    );
    assert_eq!(
        server.total_blocks(),
        14,
        "13 data blocks + 1 EOF block = 14 blocks"
    );
    assert_eq!(
        server.acknowledge_block(0),
        DownloadAckOutcome::OutOfOrder,
        "cannot ack unsent block 0"
    );

    for expected in 0..8 {
        let Some(block) = server.next_block_to_send() else {
            panic!("expected block {expected} inside initial window");
        };
        assert_eq!(block.block, expected, "sequential block number mismatch");
        assert_eq!(
            block.total_size,
            if expected == 0 { Some(25_600) } else { None },
            "total_size must appear only on block 0"
        );
        assert_eq!(
            block.data.len(),
            MAX_DOWNLOAD_BLKSIZE,
            "full chunk size expected for block {expected}"
        );
    }

    assert_eq!(server.client_block(), 0, "no blocks acked yet");
    assert_eq!(server.xmit_block(), 8, "8 blocks transmitted");
    assert_eq!(server.current_block(), 8, "8 blocks staged");
    assert_eq!(server.in_flight_blocks(), 8, "8 blocks in flight");
    assert!(!server.eof_sent(), "EOF not yet sent");
    assert!(
        server.next_block_to_send().is_none(),
        "sliding window must pause once 8 unacked blocks are in flight"
    );
}

#[test]
fn server_acknowledge_handles_advance_retransmit_out_of_order_and_abort() {
    let payload = deterministic_payload(25_600);
    let mut server = ServerDownloadSession::new("baseq3/custom_map.pk3", payload);

    for _ in 0..MAX_DOWNLOAD_WINDOW {
        assert!(
            server.next_block_to_send().is_some(),
            "initial window must produce 8 blocks"
        );
    }

    assert_eq!(
        server.acknowledge_block(3),
        DownloadAckOutcome::OutOfOrder,
        "future ack 3 must be OutOfOrder"
    );
    assert_eq!(
        server.acknowledge_block(-1),
        DownloadAckOutcome::OutOfOrder,
        "negative ack must be OutOfOrder"
    );
    assert_eq!(
        server.client_block(),
        0,
        "client_block unchanged after OutOfOrder"
    );

    for ack in 0..3 {
        assert_eq!(
            server.acknowledge_block(ack),
            DownloadAckOutcome::Advanced,
            "in-order ack {ack} must advance window"
        );
    }
    assert_eq!(server.client_block(), 3, "client_block advanced to 3");

    assert_eq!(
        server.acknowledge_block(2),
        DownloadAckOutcome::RetransmitFrom(3),
        "duplicate ack 2 must rewind xmit_block to 3"
    );
    assert_eq!(
        server.xmit_block(),
        3,
        "xmit_block must rewind to client_block (3)"
    );
    let Some(retransmitted) = server.next_block_to_send() else {
        panic!("expected retransmitted block 3");
    };
    assert_eq!(
        retransmitted.block, 3,
        "next block after RetransmitFrom(3) must be block 3"
    );

    assert_eq!(
        server.trigger_retransmit(),
        Some(3),
        "manual trigger_retransmit must rewind to client_block (3)"
    );

    server.abort();
    assert!(server.is_aborted(), "session must report aborted");
    assert!(
        server.next_block_to_send().is_none(),
        "aborted session must emit no blocks"
    );
    assert_eq!(
        server.trigger_retransmit(),
        None,
        "aborted session cannot retransmit"
    );
    assert_eq!(
        server.acknowledge_block(3),
        DownloadAckOutcome::OutOfOrder,
        "aborted session must reject acks"
    );
}

#[test]
fn server_config_validation_and_nextdl_command_parser() {
    assert!(
        matches!(
            ServerDownloadSession::with_config("baseq3/a.pk3", vec![1], 0, 8),
            Err(DownloadError::InvalidConfig(_))
        ),
        "zero block_size must be rejected"
    );
    assert!(
        matches!(
            ServerDownloadSession::with_config(
                "baseq3/a.pk3",
                vec![1],
                MAX_DOWNLOAD_CHUNK_SIZE + 1,
                8,
            ),
            Err(DownloadError::InvalidConfig(_))
        ),
        "block_size > MAX_DOWNLOAD_CHUNK_SIZE must be rejected"
    );
    assert!(
        matches!(
            ServerDownloadSession::with_config("baseq3/a.pk3", vec![1], 1024, 0),
            Err(DownloadError::InvalidConfig(_))
        ),
        "zero window_size must be rejected"
    );

    assert_eq!(
        ServerDownloadSession::parse_nextdl_command("nextdl 0"),
        Some(0),
        "parse nextdl 0"
    );
    assert_eq!(
        ServerDownloadSession::parse_nextdl_command("NEXTDL 42"),
        Some(42),
        "parse case-insensitive NEXTDL 42"
    );
    assert_eq!(
        ServerDownloadSession::parse_nextdl_command("stopdl"),
        None,
        "non-nextdl command must return None"
    );
    assert_eq!(
        ServerDownloadSession::parse_nextdl_command("nextdl 1 2"),
        None,
        "extra tokens must return None"
    );
    assert_eq!(
        ServerDownloadSession::parse_nextdl_command("nextdl notanumber"),
        None,
        "non-integer argument must return None"
    );
}

#[test]
fn client_session_rejects_malformed_block0_atomically() {
    let mut client = ClientDownloadSession::new("baseq3/custom_map.pk3");
    assert_eq!(
        client.download_command(),
        "download baseq3/custom_map.pk3",
        "download_command must match CL_BeginDownload"
    );
    assert_eq!(
        client.nextdl_command(),
        None,
        "no nextdl command before block 0"
    );
    assert_eq!(
        ClientDownloadSession::stopdl_command(),
        "stopdl",
        "stopdl command literal"
    );
    assert_eq!(
        ClientDownloadSession::donedl_command(),
        "donedl",
        "donedl command literal"
    );
    assert!(
        (client.progress_percent() - 0.0).abs() < f32::EPSILON,
        "initial progress must be 0%"
    );

    let missing_size = DownloadBlock::data_block(0, None, vec![1, 2, 3]);
    assert_eq!(
        client.handle_block(&missing_size),
        Err(DownloadError::MissingTotalSize),
        "block 0 without total_size must fail"
    );
    assert_eq!(
        client.expected_block(),
        0,
        "expected_block unchanged after MissingTotalSize"
    );

    let too_big_block0 = DownloadBlock::data_block(0, Some(2), vec![1, 2, 3, 4]);
    assert_eq!(
        client.handle_block(&too_big_block0),
        Err(DownloadError::SizeExceeded {
            received: 4,
            declared_total: 2,
        }),
        "payload exceeding declared total_size must fail"
    );
    assert_eq!(
        client.total_size(),
        0,
        "total_size must remain unchanged after failed block 0"
    );
    assert!(
        client.buffer().is_empty(),
        "buffer must remain empty after failed block 0"
    );
}

#[test]
fn client_session_tracks_sequence_progress_and_completion() {
    let mut client = ClientDownloadSession::new("baseq3/custom_map.pk3");

    let b0 = DownloadBlock::data_block(0, Some(4), vec![0xAA, 0xBB]);
    assert_eq!(
        must_ok(client.handle_block(&b0), "block 0"),
        ClientDownloadStatus::InProgress {
            next_ack_block: 0,
            bytes_received: 2,
            total_size: 4,
        },
        "block 0 should report InProgress"
    );
    assert_eq!(
        client.nextdl_command(),
        Some("nextdl 0".to_string()),
        "nextdl_command must emit nextdl 0"
    );
    assert!(
        (client.progress_percent() - 50.0).abs() < 0.01,
        "2/4 bytes must report 50% progress"
    );

    let b2_early = DownloadBlock::data_block(2, None, vec![0xFF]);
    assert_eq!(
        client.handle_block(&b2_early),
        Err(DownloadError::UnexpectedBlock {
            expected: 1,
            got: 2,
        }),
        "out-of-order block 2 must return UnexpectedBlock"
    );
    assert_eq!(client.expected_block(), 1, "expected_block must stay 1");
    assert_eq!(client.received_bytes(), 2, "received_bytes must stay 2");
    assert_eq!(
        client.buffer(),
        &[0xAA, 0xBB],
        "buffer must be uncorrupted by out-of-order packet"
    );

    let b1 = DownloadBlock::data_block(1, None, vec![0xCC, 0xDD]);
    assert_eq!(
        must_ok(client.handle_block(&b1), "block 1"),
        ClientDownloadStatus::InProgress {
            next_ack_block: 1,
            bytes_received: 4,
            total_size: 4,
        },
        "block 1 should report InProgress"
    );
    let eof = DownloadBlock::eof(2, None);
    assert_eq!(
        must_ok(client.handle_block(&eof), "eof"),
        ClientDownloadStatus::Completed {
            data: vec![0xAA, 0xBB, 0xCC, 0xDD],
        },
        "EOF block should complete transfer"
    );
    assert!(client.is_completed(), "client must report completed");
    assert!(
        (client.progress_percent() - 100.0).abs() < f32::EPSILON,
        "completed download must report 100%"
    );
    assert_eq!(
        client.nextdl_command(),
        Some("nextdl 2".to_string()),
        "final nextdl_command must acknowledge EOF block 2"
    );
    assert_eq!(
        client.handle_block(&DownloadBlock::eof(3, None)),
        Err(DownloadError::AlreadyCompleted),
        "blocks after completion must return AlreadyCompleted"
    );
}

#[test]
fn end_to_end_server_rejection_error_over_msg() {
    let remote_name = "baseq3/pak0.pk3";
    let Err(reason) = validate_download_request(remote_name, DownloadPolicy::AllowAllNonIdPaks)
    else {
        panic!("expected baseq3/pak0.pk3 to be rejected");
    };
    assert_eq!(
        reason,
        DownloadRejectReason::IdPakForbidden,
        "pak0 must be rejected as IdPakForbidden"
    );

    let err_block = DownloadBlock::error(reason.server_error_message(remote_name));
    let wire_block = wire_roundtrip_svc(&err_block);

    let mut client = ClientDownloadSession::new(remote_name);
    let status = must_ok(client.handle_block(&wire_block), "handle server error");
    assert_eq!(
        status,
        ClientDownloadStatus::ServerError(
            "Cannot autodownload id pk3 file \"baseq3/pak0.pk3\"".to_string()
        ),
        "client must surface exact server error string"
    );
    assert!(!client.is_completed(), "failed download is not completed");
    assert_eq!(
        client.handle_block(&DownloadBlock::eof(0, Some(0))),
        Err(DownloadError::SessionFailed),
        "subsequent blocks after ServerError must fail with SessionFailed"
    );
}

#[test]
fn end_to_end_25kb_clean_windowed_transfer_over_msg() {
    let payload = deterministic_payload(25_600);
    let mut server = must_ok(
        ServerDownloadSession::begin_validated(
            "baseq3/q3dm17_custom.pk3",
            payload.clone(),
            DownloadPolicy::AllowAllNonIdPaks,
        ),
        "begin_validated",
    );
    let mut client = ClientDownloadSession::new("baseq3/q3dm17_custom.pk3");

    let mut wire_packets_sent = 0_usize;
    let mut last_progress = 0.0_f32;
    let mut completed_data = None;

    for _round in 0..32 {
        let mut flight = Vec::new();
        while let Some(block) = server.next_block_to_send() {
            flight.push(wire_roundtrip_svc(&block));
            wire_packets_sent += 1;
        }
        assert!(
            flight.len() <= MAX_DOWNLOAD_WINDOW,
            "flight burst {} must never exceed window {}",
            flight.len(),
            MAX_DOWNLOAD_WINDOW
        );
        if flight.is_empty() {
            break;
        }

        for wire_block in flight {
            let status = must_ok(client.handle_block(&wire_block), "client handle_block");
            let progress = client.progress_percent();
            assert!(
                progress >= last_progress,
                "progress must be monotonic ({progress} < {last_progress})"
            );
            last_progress = progress;

            let Some(nextdl_cmd) = client.nextdl_command() else {
                panic!("client must emit nextdl command after accepting block");
            };
            let Some(parsed_ack) = ServerDownloadSession::parse_nextdl_command(&nextdl_cmd) else {
                panic!("server failed to parse nextdl command {nextdl_cmd:?}");
            };

            match status {
                ClientDownloadStatus::InProgress { next_ack_block, .. } => {
                    assert_eq!(
                        parsed_ack, next_ack_block,
                        "nextdl command block must match InProgress next_ack_block"
                    );
                    assert_eq!(
                        server.acknowledge_block(parsed_ack),
                        DownloadAckOutcome::Advanced,
                        "server must advance on in-order ack {parsed_ack}"
                    );
                }
                ClientDownloadStatus::Completed { data } => {
                    assert_eq!(
                        server.acknowledge_block(parsed_ack),
                        DownloadAckOutcome::Completed,
                        "server must complete on EOF ack {parsed_ack}"
                    );
                    assert_eq!(
                        server.acknowledge_block(parsed_ack),
                        DownloadAckOutcome::Completed,
                        "duplicate final EOF ack should remain Completed"
                    );
                    completed_data = Some(data);
                }
                ClientDownloadStatus::ServerError(err) => {
                    panic!("unexpected ServerError during clean transfer: {err}");
                }
            }
        }

        if server.is_completed() {
            break;
        }
    }

    assert_eq!(
        wire_packets_sent, 14,
        "25600 bytes at 2048 B/block requires 13 data blocks + 1 EOF block"
    );
    assert!(server.eof_sent(), "server must have emitted EOF block");
    assert!(server.is_completed(), "server must be completed");
    assert!(client.is_completed(), "client must be completed");
    assert!(
        (client.progress_percent() - 100.0).abs() < f32::EPSILON,
        "client progress must be 100% at completion"
    );
    assert_eq!(
        completed_data.as_deref(),
        Some(payload.as_slice()),
        "reassembled 25 KB payload must match source byte-for-byte"
    );
    assert_eq!(
        client.buffer(),
        payload.as_slice(),
        "client buffer accessor must match source byte-for-byte"
    );
}

struct LossyTransferSummary {
    data: Vec<u8>,
    retransmit_starts: Vec<i32>,
    out_of_order_drops: usize,
}

fn run_duplicate_ack_lossy_transfer(
    payload: &[u8],
    drop_blocks_once: &[i32],
) -> LossyTransferSummary {
    let mut server = ServerDownloadSession::new("baseq3/arena_pack.pk3", payload.to_vec());
    let mut client = ClientDownloadSession::new("baseq3/arena_pack.pk3");
    let mut drop_once: HashSet<i32> = drop_blocks_once.iter().copied().collect();
    let mut retransmit_starts = Vec::new();
    let mut out_of_order_drops = 0_usize;
    let mut completed_data = None;

    for _round in 0..64 {
        let mut flight = Vec::new();
        while let Some(block) = server.next_block_to_send() {
            flight.push(wire_roundtrip_svc(&block));
        }
        if flight.is_empty() {
            break;
        }

        let mut triggered_retransmit_this_round = false;
        for wire_block in flight {
            if drop_once.remove(&wire_block.block) {
                continue;
            }
            match client.handle_block(&wire_block) {
                Ok(ClientDownloadStatus::InProgress { next_ack_block, .. }) => {
                    assert_eq!(
                        server.acknowledge_block(next_ack_block),
                        DownloadAckOutcome::Advanced,
                        "expected server window to advance for block {next_ack_block}"
                    );
                }
                Ok(ClientDownloadStatus::Completed { data }) => {
                    let Some(eof_ack) = client.last_ack_block() else {
                        panic!("expected last_ack_block on completion");
                    };
                    assert_eq!(
                        server.acknowledge_block(eof_ack),
                        DownloadAckOutcome::Completed,
                        "expected server completion on EOF ack {eof_ack}"
                    );
                    completed_data = Some(data);
                }
                Ok(ClientDownloadStatus::ServerError(err)) => {
                    panic!("unexpected ServerError: {err}");
                }
                Err(DownloadError::UnexpectedBlock { expected, got }) => {
                    assert!(
                        got > expected,
                        "dropped packet should produce got ({got}) > expected ({expected})"
                    );
                    out_of_order_drops += 1;
                    if !triggered_retransmit_this_round
                        && let Some(last_cmd) = client.nextdl_command()
                        && let Some(dup_ack) =
                            ServerDownloadSession::parse_nextdl_command(&last_cmd)
                    {
                        assert_eq!(
                            server.acknowledge_block(dup_ack),
                            DownloadAckOutcome::RetransmitFrom(expected),
                            "duplicate ack {dup_ack} must trigger RetransmitFrom({expected})"
                        );
                        retransmit_starts.push(expected);
                        triggered_retransmit_this_round = true;
                    }
                }
                Err(err) => panic!("unexpected client error: {err:?}"),
            }
        }

        if !server.is_completed()
            && server.in_flight_blocks() > 0
            && !triggered_retransmit_this_round
            && let Some(last_ack) = client.last_ack_block()
        {
            let expected_missing = client.expected_block();
            assert_eq!(
                server.acknowledge_block(last_ack),
                DownloadAckOutcome::RetransmitFrom(expected_missing),
                "EOF loss must recover via duplicate ack {last_ack}"
            );
            retransmit_starts.push(expected_missing);
        }

        if server.is_completed() {
            break;
        }
    }

    assert!(drop_once.is_empty(), "all scheduled drops must have fired");
    assert!(server.is_completed(), "server must complete");
    assert!(client.is_completed(), "client must complete");
    let Some(data) = completed_data else {
        panic!("expected completed transfer payload");
    };
    LossyTransferSummary {
        data,
        retransmit_starts,
        out_of_order_drops,
    }
}

#[test]
fn end_to_end_25kb_with_dropped_packets_and_duplicate_ack_retransmit() {
    let payload = deterministic_payload(25_600);

    // Blocks 3 and 7 drop inside the first 8-block window (recovered together by
    // a single rewind to 3); blocks 11 and 13 drop inside the trailing window
    // (recovered together by a rewind to 11).
    let multi_drop = run_duplicate_ack_lossy_transfer(&payload, &[3, 7, 11, 13]);
    assert_eq!(
        multi_drop.retransmit_starts,
        vec![3, 11],
        "go-back-N window rewinds must occur at blocks 3 and 11"
    );
    assert!(
        multi_drop.out_of_order_drops > 0,
        "client must observe out-of-order packets after mid-window drops"
    );
    assert_eq!(
        multi_drop.data, payload,
        "25 KB payload must remain byte-for-byte identical after multi-packet drops"
    );

    // Also test an isolated EOF-block drop where no subsequent block follows.
    let eof_drop = run_duplicate_ack_lossy_transfer(&payload, &[13]);
    assert_eq!(
        eof_drop.retransmit_starts,
        vec![13],
        "isolated EOF drop must trigger RetransmitFrom(13)"
    );
    assert_eq!(
        eof_drop.data, payload,
        "25 KB payload must remain byte-for-byte identical after EOF drop"
    );
}

#[test]
fn end_to_end_25kb_with_q3a_timeout_retransmit_including_block_0_loss() {
    let payload = deterministic_payload(25_600);
    let mut server = ServerDownloadSession::new("baseq3/timeout_test.pk3", payload.clone());
    let mut client = ClientDownloadSession::new("baseq3/timeout_test.pk3");

    // Block 0 & 5 drop in the opening window (recovered by one timeout rewind to 0);
    // EOF block 13 drops in the closing window (recovered by a second timeout rewind to 13).
    let mut drop_once: HashSet<i32> = HashSet::from([0, 5, 13]);
    let mut now_ms = 0_i32;
    let mut timeout_starts = Vec::new();
    let mut completed_data = None;

    for _step in 0..200 {
        if server.is_completed() {
            break;
        }

        let block = if let Some(b) = server.next_block_to_send_at(now_ms) {
            now_ms += 10;
            b
        } else {
            assert!(
                server
                    .next_block_to_send_at(now_ms + DOWNLOAD_RETRANSMIT_TIMEOUT_MS - 50)
                    .is_none(),
                "server must not retransmit before DOWNLOAD_RETRANSMIT_TIMEOUT_MS"
            );
            now_ms += DOWNLOAD_RETRANSMIT_TIMEOUT_MS + 1;
            let Some(retransmitted) = server.next_block_to_send_at(now_ms) else {
                panic!("expected timeout retransmit at t={now_ms}");
            };
            assert_eq!(
                retransmitted.block,
                client.expected_block(),
                "timeout retransmit must start from the exact missing block"
            );
            timeout_starts.push(retransmitted.block);
            now_ms += 10;
            retransmitted
        };

        let wire_block = wire_roundtrip_svc(&block);
        if drop_once.remove(&wire_block.block) {
            continue;
        }

        match client.handle_block(&wire_block) {
            Ok(ClientDownloadStatus::InProgress { next_ack_block, .. }) => {
                assert_eq!(
                    server.acknowledge_block_at(next_ack_block, now_ms),
                    DownloadAckOutcome::Advanced,
                    "expected server to advance at t={now_ms}"
                );
            }
            Ok(ClientDownloadStatus::Completed { data }) => {
                let Some(eof_ack) = client.last_ack_block() else {
                    panic!("expected EOF ack block");
                };
                assert_eq!(
                    server.acknowledge_block_at(eof_ack, now_ms),
                    DownloadAckOutcome::Completed,
                    "expected server completion at t={now_ms}"
                );
                completed_data = Some(data);
            }
            Ok(ClientDownloadStatus::ServerError(err)) => {
                panic!("unexpected ServerError: {err}");
            }
            Err(DownloadError::UnexpectedBlock { .. }) => {
                // Authentic CL_ParseDownload behavior: drop out-of-order block silently.
            }
            Err(err) => panic!("unexpected client error: {err:?}"),
        }
    }

    assert!(drop_once.is_empty(), "all 3 drops must have triggered");
    assert_eq!(
        timeout_starts,
        vec![0, 13],
        "1000ms stall timeout must rewind to block 0 (covering 0 & 5) and block 13"
    );
    assert!(server.is_completed(), "server must finish");
    assert!(client.is_completed(), "client must finish");
    assert_eq!(
        completed_data.as_deref(),
        Some(payload.as_slice()),
        "timeout-recovered 25 KB payload must match byte-for-byte"
    );
}

#[test]
fn end_to_end_edge_sizes_empty_exact_multiple_and_fast_blksize() {
    let cases = [
        ("empty 0-byte file", Vec::new(), MAX_DOWNLOAD_BLKSIZE, 8),
        (
            "exact multiple of block size (4096 B)",
            deterministic_payload(4096),
            MAX_DOWNLOAD_BLKSIZE,
            8,
        ),
        (
            "sub-block file (37 B)",
            deterministic_payload(37),
            MAX_DOWNLOAD_BLKSIZE,
            8,
        ),
        (
            "fast 8192-byte chunks (25 KB)",
            deterministic_payload(25_600),
            MAX_DOWNLOAD_BLKSIZE_FAST,
            MAX_DOWNLOAD_WINDOW,
        ),
    ];

    for (label, payload, block_size, window_size) in cases {
        let mut server = must_ok(
            ServerDownloadSession::with_config(
                "baseq3/edge.pk3",
                payload.clone(),
                block_size,
                window_size,
            ),
            label,
        );
        let mut client = ClientDownloadSession::new("baseq3/edge.pk3");
        let mut assembled = None;

        while let Some(block) = server.next_block_to_send() {
            let wire_block = wire_roundtrip_svc(&block);
            match must_ok(client.handle_block(&wire_block), label) {
                ClientDownloadStatus::InProgress { next_ack_block, .. } => {
                    assert_eq!(
                        server.acknowledge_block(next_ack_block),
                        DownloadAckOutcome::Advanced,
                        "advance failed for {label}"
                    );
                }
                ClientDownloadStatus::Completed { data } => {
                    let Some(eof_ack) = client.last_ack_block() else {
                        panic!("missing EOF ack for {label}");
                    };
                    assert_eq!(
                        server.acknowledge_block(eof_ack),
                        DownloadAckOutcome::Completed,
                        "completion ack failed for {label}"
                    );
                    assembled = Some(data);
                }
                ClientDownloadStatus::ServerError(err) => {
                    panic!("unexpected ServerError for {label}: {err}");
                }
            }
        }

        assert!(server.is_completed(), "server not completed for {label}");
        assert!(client.is_completed(), "client not completed for {label}");
        assert!(
            (client.progress_percent() - 100.0).abs() < f32::EPSILON,
            "progress must be 100% for {label}"
        );
        assert_eq!(
            assembled.as_deref(),
            Some(payload.as_slice()),
            "payload integrity failed for {label}"
        );
    }
}
