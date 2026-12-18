use std::fmt;

use ioq3_qcommon::huffman::{huff_compress, huff_decompress};
use ioq3_qcommon::loopback::{
    DownloadListFormat, FaultProfile, LoopbackBus, LoopbackError, LoopbackStats, MAX_LOOPBACK,
    MAX_PACKETLEN, MockUdpTransport, OOB_DATA_HUFF_OFFSET, OOB_HEADER, PERMILLE_SCALE,
    PacketTransport, PakRef, build_oob_data, build_oob_print, compare_server_paks, decode_oob_data,
    format_download_list, format_sv_pak_lists, is_oob_packet, netchan_transmit_next_fragment_via,
    netchan_transmit_via, parse_sv_pak_lists, strip_oob_header,
};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::net::{FRAGMENT_SIZE, MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: unexpected error {err:?}"),
    }
}

fn ipv4_adr(ip: [u8; 4], port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip,
        port,
        ..NetAdr::default()
    }
}

fn ipv6_adr(ip6: [u8; 16], port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip6,
        ip6,
        port,
        ..NetAdr::default()
    }
}

fn assert_stats_conservation(stats: LoopbackStats, pending: usize, label: &str) {
    let pending_u64 = u64::try_from(pending).unwrap_or(u64::MAX);
    let lhs = stats.sent_packets + stats.duplicated_simulated;
    let rhs =
        stats.dropped_simulated + stats.dropped_overflow + stats.received_packets + pending_u64;
    assert_eq!(
        lhs, rhs,
        "loopback stats conservation violated for {label}: stats={stats:?}, pending={pending}"
    );
}

#[test]
fn loopback_bidirectional_fifo_ordering() {
    let mut bus = LoopbackBus::new();

    let c2s_payloads: [&[u8]; 3] = [b"c2s-one", b"c2s-two", b"c2s-three"];
    let s2c_payloads: [&[u8]; 2] = [b"s2c-alpha", b"s2c-beta"];

    for (idx, payload) in c2s_payloads.iter().enumerate() {
        let now = i32::try_from(idx).unwrap_or(0) * 10;
        must_ok(
            bus.send_loop_packet(NetSrc::Client, payload, now),
            "client send",
        );
    }
    for (idx, payload) in s2c_payloads.iter().enumerate() {
        let now = 50 + i32::try_from(idx).unwrap_or(0) * 10;
        must_ok(
            bus.send_loop_packet(NetSrc::Server, payload, now),
            "server send",
        );
    }

    for (idx, expected) in c2s_payloads.iter().enumerate() {
        let Some((from, got)) = bus.get_loop_packet(NetSrc::Server, 100) else {
            panic!("expected server packet at index {idx}");
        };
        assert_eq!(from, NetAdr::loopback(), "sender must be NA_LOOPBACK");
        assert!(from.is_local_address(), "NA_LOOPBACK must be local");
        assert_eq!(
            got.as_slice(),
            *expected,
            "client->server FIFO mismatch at index {idx}"
        );
    }
    assert!(
        bus.get_loop_packet(NetSrc::Server, 100).is_none(),
        "server inbox should be empty after drain"
    );

    for (idx, expected) in s2c_payloads.iter().enumerate() {
        let Some((from, got)) = bus.get_loop_packet(NetSrc::Client, 100) else {
            panic!("expected client packet at index {idx}");
        };
        assert_eq!(from, NetAdr::loopback(), "sender must be NA_LOOPBACK");
        assert_eq!(
            got.as_slice(),
            *expected,
            "server->client FIFO mismatch at index {idx}"
        );
    }
    assert!(
        bus.get_loop_packet(NetSrc::Client, 100).is_none(),
        "client inbox should be empty after drain"
    );

    let server_stats = bus.stats(NetSrc::Server);
    assert_eq!(
        server_stats,
        LoopbackStats {
            sent_packets: 3,
            received_packets: 3,
            dropped_overflow: 0,
            dropped_simulated: 0,
            duplicated_simulated: 0,
        },
        "server inbox stats mismatch"
    );
    assert_stats_conservation(server_stats, bus.pending_count(NetSrc::Server), "server");

    let client_stats = bus.stats(NetSrc::Client);
    assert_eq!(
        client_stats,
        LoopbackStats {
            sent_packets: 2,
            received_packets: 2,
            dropped_overflow: 0,
            dropped_simulated: 0,
            duplicated_simulated: 0,
        },
        "client inbox stats mismatch"
    );
    assert_stats_conservation(client_stats, bus.pending_count(NetSrc::Client), "client");
}

#[test]
fn loopback_client_server_inbox_isolation() {
    let mut bus = LoopbackBus::new();

    assert_eq!(
        bus.pending_count(NetSrc::Client),
        0,
        "client inbox starts empty"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        0,
        "server inbox starts empty"
    );

    must_ok(
        bus.send_loop_packet(NetSrc::Client, b"hello-server", 10),
        "client send",
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        1,
        "client sends route exclusively to server inbox"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Client),
        0,
        "client inbox remains untouched by client sends"
    );
    assert!(
        bus.get_loop_packet(NetSrc::Client, 10).is_none(),
        "client must not read its own outgoing datagram"
    );

    must_ok(
        bus.send_loop_packet(NetSrc::Server, b"hello-client", 20),
        "server send",
    );
    assert_eq!(
        bus.pending_count(NetSrc::Client),
        1,
        "server sends route exclusively to client inbox"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        1,
        "server inbox stays intact when server sends"
    );

    bus.clear_inbox(NetSrc::Client);
    assert_eq!(
        bus.pending_count(NetSrc::Client),
        0,
        "clear_inbox empties target inbox only"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        1,
        "clear_inbox must not disturb peer inbox"
    );
}

#[test]
fn loopback_max_ring_overflow_evicts_oldest_and_accounts_drops() {
    let mut bus = LoopbackBus::new();
    let total_sent = MAX_LOOPBACK + 7;

    for seq in 0..total_sent {
        let seq_u8 = u8::try_from(seq).unwrap_or(0);
        let payload = [b'P', seq_u8];
        must_ok(
            bus.send_loop_packet(NetSrc::Client, &payload, i32::try_from(seq).unwrap_or(0)),
            "ring send",
        );
    }

    assert_eq!(
        bus.pending_count(NetSrc::Server),
        MAX_LOOPBACK,
        "pending count must be capped at MAX_LOOPBACK (16)"
    );
    let stats_before_drain = bus.stats(NetSrc::Server);
    assert_eq!(
        stats_before_drain.sent_packets,
        u64::try_from(total_sent).unwrap_or(0),
        "all submitted packets should be counted in sent_packets"
    );
    assert_eq!(
        stats_before_drain.dropped_overflow, 7,
        "7 oldest unread packets must be recorded as dropped_overflow"
    );
    assert_stats_conservation(
        stats_before_drain,
        bus.pending_count(NetSrc::Server),
        "overflow before drain",
    );

    // Mirrors C `NET_GetLoopPacket` (`if (send - get > MAX_LOOPBACK) get = send - MAX_LOOPBACK`).
    let mut received_seqs = Vec::new();
    while let Some((from, data)) = bus.get_loop_packet(NetSrc::Server, 1000) {
        assert_eq!(from, NetAdr::loopback(), "overflowed ring preserves source");
        assert_eq!(data.len(), 2, "payload length should remain 2 bytes");
        received_seqs.push(usize::from(data[1]));
    }

    let expected: Vec<usize> = (7..total_sent).collect();
    assert_eq!(
        received_seqs, expected,
        "overflow must keep the newest MAX_LOOPBACK packets in FIFO order"
    );

    let stats_after_drain = bus.stats(NetSrc::Server);
    assert_eq!(
        stats_after_drain.received_packets,
        u64::try_from(MAX_LOOPBACK).unwrap_or(0),
        "exactly MAX_LOOPBACK packets should be received"
    );
    assert_stats_conservation(
        stats_after_drain,
        bus.pending_count(NetSrc::Server),
        "overflow after drain",
    );
}

#[test]
fn loopback_packet_length_bounds_and_clear() {
    let mut bus = LoopbackBus::new();

    must_ok(
        bus.send_loop_packet(NetSrc::Client, &[], 10),
        "empty packet",
    );
    let max_payload = vec![0x5a_u8; MAX_PACKETLEN];
    must_ok(
        bus.send_loop_packet(NetSrc::Client, &max_payload, 20),
        "max-length packet",
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        2,
        "empty and MAX_PACKETLEN packets should enqueue"
    );

    let oversized = vec![0xff_u8; MAX_PACKETLEN + 1];
    let err = bus.send_loop_packet(NetSrc::Client, &oversized, 30);
    assert_eq!(
        err,
        Err(LoopbackError::PacketTooLarge {
            len: MAX_PACKETLEN + 1,
            max: MAX_PACKETLEN,
        }),
        "packet exceeding MAX_PACKETLEN must fail with PacketTooLarge"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        2,
        "rejected oversized packet must not enter queue"
    );
    assert_eq!(
        bus.stats(NetSrc::Server).sent_packets,
        2,
        "rejected oversized packet must not increment sent_packets"
    );

    let peeked_times: Vec<i32> = bus
        .peek_inbox(NetSrc::Server)
        .map(|pkt| pkt.sent_time_ms)
        .collect();
    assert_eq!(
        peeked_times,
        vec![10, 20],
        "peek_inbox should expose queued LoopPacket metadata"
    );

    must_ok(
        bus.send_loop_packet(NetSrc::Server, b"reply", 25),
        "server reply",
    );
    bus.clear();
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        0,
        "clear must empty server inbox"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Client),
        0,
        "clear must empty client inbox"
    );
    assert_eq!(
        bus.stats(NetSrc::Server).sent_packets,
        2,
        "clear preserves lifetime stats until reset_stats"
    );
    bus.reset_stats();
    assert_eq!(
        bus.stats(NetSrc::Server),
        LoopbackStats::default(),
        "reset_stats must zero server stats"
    );
}

#[test]
fn netchan_fragmented_3500_byte_round_trip_over_loopback() {
    let mut bus = LoopbackBus::new();
    let mut client_chan = NetChan::new();
    let mut server_chan = NetChan::new();
    let challenge = 0x1a2b_3c4d;
    let qport = 27961;

    client_chan.setup(NetSrc::Client, NetAdr::loopback(), qport, challenge, false);
    server_chan.setup(NetSrc::Server, NetAdr::loopback(), qport, challenge, false);

    // 3500 bytes > FRAGMENT_SIZE (1300) -> 3 fragments: 1300 + 1300 + 900.
    let mut payload = Vec::with_capacity(3500);
    for idx in 0..3500_usize {
        let byte = u8::try_from((idx.wrapping_mul(37).wrapping_add(13)) & 0xff).unwrap_or(0);
        payload.push(byte);
    }

    must_ok(
        netchan_transmit_via(&mut client_chan, &mut bus, &payload, 100),
        "transmit fragment 0",
    );
    let mut fragment_count = 1_usize;
    while client_chan.unsent_fragments {
        let t = 100 + i32::try_from(fragment_count).unwrap_or(0) * 5;
        must_ok(
            netchan_transmit_next_fragment_via(&mut client_chan, &mut bus, t),
            "transmit next fragment",
        );
        fragment_count += 1;
    }

    assert_eq!(
        fragment_count, 3,
        "3500-byte payload must split into 3 fragments (1300 + 1300 + 900)"
    );
    assert_eq!(
        bus.pending_count(NetSrc::Server),
        3,
        "all 3 fragments should be queued in server loopback inbox"
    );

    let mut reassembled: Option<Vec<u8>> = None;
    let mut delivered_packets = 0_usize;
    while let Some((from, raw)) = bus.get_loop_packet(NetSrc::Server, 200) {
        assert_eq!(from, NetAdr::loopback(), "fragment sender must be loopback");
        assert!(
            raw.len() <= MAX_PACKETLEN,
            "each wire fragment must fit within MAX_PACKETLEN"
        );
        delivered_packets += 1;
        let mut msg = Msg::from_packet(&raw, MAX_MSGLEN);
        if server_chan.process(&mut msg) {
            let cur = usize::try_from(msg.cursize()).unwrap_or(0);
            let read = usize::try_from(msg.readcount()).unwrap_or(0);
            reassembled = Some(msg.data()[read..cur].to_vec());
        }
    }

    assert_eq!(
        delivered_packets, 3,
        "server should receive all 3 fragments"
    );
    assert_eq!(
        reassembled.as_deref(),
        Some(payload.as_slice()),
        "reassembled 3500-byte NetChan message must match byte-for-byte"
    );
    assert_eq!(
        server_chan.incoming_sequence, 1,
        "server incoming_sequence must advance to 1 after final fragment"
    );
    assert_eq!(
        server_chan.dropped, 0,
        "no packets should be reported dropped on clean loopback"
    );
}

#[test]
fn netchan_exact_fragment_multiple_sends_zero_length_terminator() {
    let mut bus = LoopbackBus::new();
    let mut client_chan = NetChan::new();
    let mut server_chan = NetChan::new();

    client_chan.setup(NetSrc::Client, NetAdr::loopback(), 27962, 555_123, false);
    server_chan.setup(NetSrc::Server, NetAdr::loopback(), 27962, 555_123, false);

    // Exact 2*FRAGMENT_SIZE (2600 bytes) requires a trailing 0-byte terminating fragment.
    let exact_multiple: Vec<u8> = (0..(FRAGMENT_SIZE * 2))
        .map(|i| u8::try_from(i & 0xff).unwrap_or(0))
        .collect();
    must_ok(
        netchan_transmit_via(&mut server_chan, &mut bus, &exact_multiple, 300),
        "transmit exact-multiple fragment 0",
    );
    let mut sv_frags = 1_usize;
    while server_chan.unsent_fragments {
        must_ok(
            netchan_transmit_next_fragment_via(&mut server_chan, &mut bus, 300),
            "transmit next exact-multiple fragment",
        );
        sv_frags += 1;
    }
    assert_eq!(
        sv_frags, 3,
        "exact 2*FRAGMENT_SIZE payload requires trailing 0-byte terminating fragment"
    );

    let mut client_reassembled: Option<Vec<u8>> = None;
    while let Some((_, raw)) = bus.get_loop_packet(NetSrc::Client, 300) {
        let mut msg = Msg::from_packet(&raw, MAX_MSGLEN);
        if client_chan.process(&mut msg) {
            let cur = usize::try_from(msg.cursize()).unwrap_or(0);
            let read = usize::try_from(msg.readcount()).unwrap_or(0);
            client_reassembled = Some(msg.data()[read..cur].to_vec());
        }
    }
    assert_eq!(
        client_reassembled.as_deref(),
        Some(exact_multiple.as_slice()),
        "server->client exact-multiple fragmented payload must reassemble identically"
    );
}

#[test]
fn fault_profile_latency_delivery_timing() {
    let profile = FaultProfile {
        latency_ms: 45,
        jitter_ms: 0,
        drop_rate_permille: 0,
        duplicate_rate_permille: 0,
        seed: 7,
    };
    must_ok(profile.validate(), "latency profile valid");

    let mut bus = LoopbackBus::with_fault_profile(profile);
    must_ok(
        bus.send_loop_packet(NetSrc::Client, b"delayed-a", 100),
        "send delayed-a",
    );
    must_ok(
        bus.send_loop_packet(NetSrc::Client, b"delayed-b", 120),
        "send delayed-b",
    );

    assert_eq!(
        bus.pending_count(NetSrc::Server),
        2,
        "both delayed packets are pending"
    );
    assert_eq!(
        bus.ready_count(NetSrc::Server, 144),
        0,
        "neither packet should be ready at t=144"
    );
    assert_eq!(
        bus.next_delivery_time_ms(NetSrc::Server),
        Some(145),
        "earliest delivery timestamp should be 100 + 45 = 145"
    );
    assert!(
        bus.get_loop_packet(NetSrc::Server, 144).is_none(),
        "packet must not deliver 1ms early"
    );

    let Some((_, first)) = bus.get_loop_packet_with_meta(NetSrc::Server, 145) else {
        panic!("first packet should be ready at t=145");
    };
    assert_eq!(first.data, b"delayed-a", "first packet payload mismatch");
    assert_eq!(first.sent_time_ms, 100, "first sent_time_ms mismatch");
    assert_eq!(first.deliver_at_ms, 145, "first deliver_at_ms mismatch");

    assert!(
        bus.get_loop_packet(NetSrc::Server, 164).is_none(),
        "second packet must stay queued until t=165"
    );
    let Some((_, second)) = bus.get_loop_packet_with_meta(NetSrc::Server, 165) else {
        panic!("second packet should be ready at t=165");
    };
    assert_eq!(second.data, b"delayed-b", "second packet payload mismatch");
    assert_eq!(second.sent_time_ms, 120, "second sent_time_ms mismatch");
    assert_eq!(second.deliver_at_ms, 165, "second deliver_at_ms mismatch");
}

#[test]
fn fault_profile_deterministic_jitter_delivery_order() {
    let jitter_profile = FaultProfile {
        latency_ms: 20,
        jitter_ms: 15,
        drop_rate_permille: 0,
        duplicate_rate_permille: 0,
        seed: 0xfeed_face,
    };
    must_ok(jitter_profile.validate(), "jitter profile valid");

    let mut jitter_bus_a = LoopbackBus::with_fault_profile(jitter_profile);
    let mut jitter_bus_b = LoopbackBus::with_fault_profile(jitter_profile);

    for idx in 0..12_u8 {
        must_ok(
            jitter_bus_a.send_loop_packet(NetSrc::Client, &[idx], 500),
            "send jitter a",
        );
        must_ok(
            jitter_bus_b.send_loop_packet(NetSrc::Client, &[idx], 500),
            "send jitter b",
        );
    }

    let mut schedule_a = Vec::new();
    let mut schedule_b = Vec::new();
    while let Some((_, pkt)) = jitter_bus_a.get_loop_packet_with_meta(NetSrc::Server, 1000) {
        assert!(
            (505..=535).contains(&pkt.deliver_at_ms),
            "jittered deliver_at_ms {} must lie in [505, 535]",
            pkt.deliver_at_ms
        );
        schedule_a.push((pkt.deliver_at_ms, pkt.data[0]));
    }
    while let Some((_, pkt)) = jitter_bus_b.get_loop_packet_with_meta(NetSrc::Server, 1000) {
        schedule_b.push((pkt.deliver_at_ms, pkt.data[0]));
    }

    assert_eq!(
        schedule_a, schedule_b,
        "identical jitter FaultProfile seeds must produce identical delivery schedules"
    );
    assert!(
        schedule_a.windows(2).all(|w| w[0].0 <= w[1].0),
        "packets must dequeue in non-decreasing deliver_at_ms order"
    );
}

fn run_fault_trial(profile: FaultProfile) -> (Vec<u16>, LoopbackStats) {
    let mut bus = LoopbackBus::with_fault_profile(profile);
    let mut delivered = Vec::new();
    for seq in 0..400_u16 {
        let now = i32::from(seq);
        must_ok(
            bus.send_loop_packet(NetSrc::Client, &seq.to_le_bytes(), now),
            "fault trial send",
        );
        while let Some((_, raw)) = bus.get_loop_packet(NetSrc::Server, now) {
            let bytes = [raw[0], raw[1]];
            delivered.push(u16::from_le_bytes(bytes));
        }
    }
    let stats = bus.stats(NetSrc::Server);
    assert_stats_conservation(stats, bus.pending_count(NetSrc::Server), "fault trial");
    (delivered, stats)
}

#[test]
fn fault_profile_deterministic_drops_and_duplications() {
    let profile = FaultProfile {
        latency_ms: 0,
        jitter_ms: 0,
        drop_rate_permille: 250,
        duplicate_rate_permille: 200,
        seed: 0x1234_5678_9abc_def0,
    };
    must_ok(profile.validate(), "drop/dup profile valid");

    let (delivered_1, stats_1) = run_fault_trial(profile);
    let (delivered_2, stats_2) = run_fault_trial(profile);

    assert_eq!(
        delivered_1, delivered_2,
        "fixed seed must yield identical delivered sequence across runs"
    );
    assert_eq!(
        stats_1, stats_2,
        "fixed seed must yield identical drop/duplication counters"
    );
    assert!(
        (60..=140).contains(&stats_1.dropped_simulated),
        "25% drop rate over 400 packets should drop roughly 100 packets, got {}",
        stats_1.dropped_simulated
    );
    assert!(
        (30..=100).contains(&stats_1.duplicated_simulated),
        "20% duplication rate on ~300 survivors should duplicate roughly 60 packets, got {}",
        stats_1.duplicated_simulated
    );

    let alt_profile = FaultProfile {
        seed: profile.seed ^ 0xffff,
        ..profile
    };
    let (delivered_alt, _) = run_fault_trial(alt_profile);
    assert_ne!(
        delivered_1, delivered_alt,
        "different seeds should produce different delivery sequences"
    );

    let total_drop = FaultProfile {
        drop_rate_permille: PERMILLE_SCALE,
        duplicate_rate_permille: PERMILLE_SCALE,
        ..FaultProfile::clean()
    };
    let (drop_all_out, drop_all_stats) = run_fault_trial(total_drop);
    assert!(
        drop_all_out.is_empty(),
        "1000 permille drop rate must deliver zero packets"
    );
    assert_eq!(
        drop_all_stats.dropped_simulated, 400,
        "all 400 packets must be recorded as dropped_simulated"
    );
    assert_eq!(
        drop_all_stats.duplicated_simulated, 0,
        "dropped packets must not be duplicated"
    );

    let total_dup = FaultProfile {
        drop_rate_permille: 0,
        duplicate_rate_permille: PERMILLE_SCALE,
        ..FaultProfile::clean()
    };
    let (dup_all_out, dup_all_stats) = run_fault_trial(total_dup);
    assert_eq!(
        dup_all_out.len(),
        800,
        "1000 permille duplication rate must deliver every packet twice"
    );
    assert_eq!(
        dup_all_stats.duplicated_simulated, 400,
        "all 400 packets must record one simulated duplicate"
    );
}

#[test]
fn fault_profile_validation_rejects_out_of_range_values() {
    let invalid_cases = [
        FaultProfile {
            latency_ms: -1,
            ..FaultProfile::clean()
        },
        FaultProfile {
            jitter_ms: -5,
            ..FaultProfile::clean()
        },
        FaultProfile {
            drop_rate_permille: PERMILLE_SCALE + 1,
            ..FaultProfile::clean()
        },
        FaultProfile {
            duplicate_rate_permille: PERMILLE_SCALE + 1,
            ..FaultProfile::clean()
        },
    ];
    for case in invalid_cases {
        assert!(
            matches!(
                case.validate(),
                Err(LoopbackError::InvalidFaultProfile { .. })
            ),
            "invalid fault profile {case:?} must return InvalidFaultProfile"
        );
    }
    assert_eq!(
        FaultProfile::clean().validate(),
        Ok(()),
        "FaultProfile::clean() must pass validation"
    );
}

#[test]
fn netchan_sequence_recovery_under_deterministic_drops_and_duplicates() {
    let profile = FaultProfile {
        latency_ms: 10,
        jitter_ms: 0,
        drop_rate_permille: 300,
        duplicate_rate_permille: 250,
        seed: 4242,
    };
    let mut bus = LoopbackBus::with_fault_profile(profile);

    let mut client = NetChan::new();
    let mut server = NetChan::new();
    client.setup(NetSrc::Client, NetAdr::loopback(), 1337, 987_654, false);
    server.setup(NetSrc::Server, NetAdr::loopback(), 1337, 987_654, false);

    let mut accepted_payloads: Vec<u32> = Vec::new();
    let mut total_reported_drops = 0_i32;
    let mut duplicate_rejections = 0_usize;

    let mut drain = |bus: &mut LoopbackBus, server: &mut NetChan, now: i32| {
        while let Some((_, raw)) = bus.get_loop_packet(NetSrc::Server, now) {
            let mut msg = Msg::from_packet(&raw, MAX_MSGLEN);
            if server.process(&mut msg) {
                let read = usize::try_from(msg.readcount()).unwrap_or(0);
                let payload_bytes = [
                    msg.data()[read],
                    msg.data()[read + 1],
                    msg.data()[read + 2],
                    msg.data()[read + 3],
                ];
                accepted_payloads.push(u32::from_le_bytes(payload_bytes));
                total_reported_drops += server.dropped;
            } else {
                duplicate_rejections += 1;
            }
        }
    };

    for idx in 1_u32..=60 {
        let now = i32::try_from(idx).unwrap_or(0) * 20;
        must_ok(
            netchan_transmit_via(&mut client, &mut bus, &idx.to_le_bytes(), now),
            "transmit sequenced packet",
        );
        drain(&mut bus, &mut server, now);
    }
    drain(&mut bus, &mut server, 5000);

    let stats = bus.stats(NetSrc::Server);
    assert!(
        stats.dropped_simulated > 0,
        "test seed must trigger at least one simulated drop"
    );
    assert!(
        stats.duplicated_simulated > 0,
        "test seed must trigger at least one simulated duplicate"
    );
    assert_eq!(
        u64::try_from(duplicate_rejections).unwrap_or(0),
        stats.duplicated_simulated,
        "every simulated duplicate must be rejected by NetChan::process"
    );
    assert!(
        accepted_payloads.windows(2).all(|w| w[0] < w[1]),
        "accepted NetChan sequence numbers must remain strictly increasing"
    );
    assert!(
        total_reported_drops > 0,
        "NetChan::dropped must record sequence gaps caused by simulated drops"
    );
    let last_accepted = accepted_payloads.last().copied().unwrap_or(0);
    let expected_last = u32::try_from(accepted_payloads.len()).unwrap_or(0)
        + u32::try_from(total_reported_drops).unwrap_or(0);
    assert_eq!(
        last_accepted, expected_last,
        "NetChan dropped accounting must exactly reconcile gaps up to the last delivered packet"
    );
}

#[test]
fn netchan_recovers_after_dropped_middle_fragment() {
    let mut bus = LoopbackBus::new();
    let mut client = NetChan::new();
    let mut server = NetChan::new();
    client.setup(NetSrc::Client, NetAdr::loopback(), 2024, 112_233, false);
    server.setup(NetSrc::Server, NetAdr::loopback(), 2024, 112_233, false);

    let big_payload = vec![0xab_u8; 3200];
    must_ok(
        netchan_transmit_via(&mut client, &mut bus, &big_payload, 100),
        "transmit fragmented message",
    );
    while client.unsent_fragments {
        must_ok(
            netchan_transmit_next_fragment_via(&mut client, &mut bus, 100),
            "transmit remaining fragments",
        );
    }

    let Some((_, frag0)) = bus.get_loop_packet(NetSrc::Server, 100) else {
        panic!("expected fragment 0");
    };
    let _dropped_frag1 = bus.get_loop_packet(NetSrc::Server, 100);
    let Some((_, frag2)) = bus.get_loop_packet(NetSrc::Server, 100) else {
        panic!("expected fragment 2");
    };

    let mut msg0 = Msg::from_packet(&frag0, MAX_MSGLEN);
    assert!(
        !server.process(&mut msg0),
        "first fragment must wait for remaining fragments"
    );
    let mut msg2 = Msg::from_packet(&frag2, MAX_MSGLEN);
    assert!(
        !server.process(&mut msg2),
        "missing middle fragment must prevent assembly"
    );

    let seq_before = server.incoming_sequence;
    must_ok(
        netchan_transmit_via(&mut client, &mut bus, b"recovered", 200),
        "transmit recovery message",
    );
    let Some((_, recovery_raw)) = bus.get_loop_packet(NetSrc::Server, 200) else {
        panic!("expected recovery packet");
    };
    let mut recovery_msg = Msg::from_packet(&recovery_raw, MAX_MSGLEN);
    assert!(
        server.process(&mut recovery_msg),
        "NetChan must recover cleanly on the next complete packet after a dropped fragment"
    );
    assert!(
        server.incoming_sequence > seq_before,
        "incoming_sequence must advance past the abandoned fragmented message"
    );
    assert!(
        server.dropped >= 1,
        "abandoned fragmented message must be accounted for in dropped"
    );
}

fn assert_oob_transport_round_trip<T: PacketTransport>(
    transport: &mut T,
    server_adr: NetAdr,
    expected_client_from: NetAdr,
    expected_server_from: NetAdr,
) {
    must_ok(
        transport.send_oob_print(NetSrc::Client, server_adr, "getchallenge 42", 10),
        "send client OOB",
    );
    let Some((from_client, raw_req)) = transport.get_packet(NetSrc::Server, 10) else {
        panic!("server should receive OOB request");
    };
    assert_eq!(
        from_client, expected_client_from,
        "server observed unexpected client address"
    );
    assert_eq!(
        strip_oob_header(&raw_req),
        Some(b"getchallenge 42".as_slice()),
        "OOB request payload mismatch"
    );

    must_ok(
        transport.send_oob_print(NetSrc::Server, from_client, "challengeResponse 999", 15),
        "send server OOB",
    );
    let Some((from_server, raw_resp)) = transport.get_packet(NetSrc::Client, 15) else {
        panic!("client should receive OOB response");
    };
    assert_eq!(
        from_server, expected_server_from,
        "client observed unexpected server address"
    );
    assert_eq!(
        strip_oob_header(&raw_resp),
        Some(b"challengeResponse 999".as_slice()),
        "OOB response payload mismatch"
    );

    let bot_adr = NetAdr {
        kind: NetAdrType::Bot,
        ..NetAdr::default()
    };
    must_ok(
        transport.send_packet(NetSrc::Server, bot_adr, b"ignored", 20),
        "bot send no-op",
    );
    must_ok(
        transport.send_packet(NetSrc::Server, NetAdr::default(), b"ignored", 20),
        "bad send no-op",
    );
    assert!(
        transport.get_packet(NetSrc::Client, 20).is_none(),
        "bot/bad packets must not be delivered"
    );
}

#[test]
fn packet_transport_unifies_loopback_and_mock_udp() {
    let mut loopback = LoopbackBus::new();
    assert_oob_transport_round_trip(
        &mut loopback,
        NetAdr::loopback(),
        NetAdr::loopback(),
        NetAdr::loopback(),
    );
    let remote_v4 = ipv4_adr([192, 168, 1, 10], 27960_u16.to_be());
    assert_eq!(
        loopback.send_packet(NetSrc::Client, remote_v4, b"ping", 30),
        Err(LoopbackError::UnsupportedAddress(NetAdrType::Ip)),
        "pure LoopbackBus must reject IP destinations"
    );

    let client_v4 = ipv4_adr([10, 0, 0, 2], 41000_u16.to_be());
    let server_v4 = ipv4_adr([10, 0, 0, 1], 27960_u16.to_be());
    let mut udp = MockUdpTransport::new(client_v4, server_v4);
    assert_oob_transport_round_trip(&mut udp, server_v4, client_v4, server_v4);
    assert_oob_transport_round_trip(
        &mut udp,
        NetAdr::loopback(),
        NetAdr::loopback(),
        NetAdr::loopback(),
    );

    let unknown = ipv4_adr([10, 0, 0, 99], 27960_u16.to_be());
    assert_eq!(
        udp.send_packet(NetSrc::Client, unknown, b"lost", 40),
        Err(LoopbackError::UnknownEndpoint(unknown)),
        "MockUdpTransport must report UnknownEndpoint for unbound peer"
    );

    let client_v6 = ipv6_adr(
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
        42000_u16.to_be(),
    );
    let server_v6 = ipv6_adr(
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        27960_u16.to_be(),
    );
    let mut udp6 = MockUdpTransport::new(client_v6, server_v6);
    assert_oob_transport_round_trip(&mut udp6, server_v6, client_v6, server_v6);
}

#[test]
fn oob_print_data_huffman_round_trip_and_c_parity() {
    let printed = build_oob_print("getstatus mychallenge");
    assert!(
        is_oob_packet(&printed),
        "build_oob_print output must start with OOB_HEADER"
    );
    assert_eq!(
        &printed[..4],
        &OOB_HEADER,
        "first 4 bytes must equal 0xffffffff"
    );
    assert_eq!(
        strip_oob_header(&printed),
        Some(b"getstatus mychallenge".as_slice()),
        "strip_oob_header must return exact text payload"
    );

    assert_eq!(
        strip_oob_header(&OOB_HEADER),
        Some(b"".as_slice()),
        "bare OOB_HEADER strips to empty slice"
    );
    assert_eq!(
        strip_oob_header(&[0xff, 0xff, 0xff]),
        None,
        "3-byte truncated header must return None"
    );
    assert_eq!(
        strip_oob_header(&[0x00, 0x00, 0x00, 0x01, b'a']),
        None,
        "sequenced NetChan packet must return None"
    );
    assert_eq!(
        decode_oob_data(&[0x01, 0x02, 0x03, 0x04]),
        None,
        "non-OOB packet must fail decode_oob_data"
    );

    let connect_payload = concat!(
        "connect \"\\protocol\\68\\qport\\27961\\challenge\\-123456789",
        "\\name\\UnnamedPlayer\\rate\\25000\\snaps\\40\\model\\sarge\""
    );
    let wire = build_oob_data(connect_payload.as_bytes());

    assert_eq!(
        &wire[..4],
        &OOB_HEADER,
        "build_oob_data must preserve 0xffffffff OOB_HEADER"
    );
    assert_eq!(
        &wire[4..OOB_DATA_HUFF_OFFSET],
        b"connect ",
        "bytes 4..12 must remain uncompressed so SV_ConnectionlessPacket detects \"connect\""
    );
    assert!(
        wire.len() < OOB_HEADER.len() + connect_payload.len(),
        "Huffman compression should shrink typical connect userinfo ({} vs {})",
        wire.len(),
        OOB_HEADER.len() + connect_payload.len()
    );

    let mut ref_buf = vec![0_u8; MAX_MSGLEN];
    ref_buf[..4].copy_from_slice(&OOB_HEADER);
    ref_buf[4..4 + connect_payload.len()].copy_from_slice(connect_payload.as_bytes());
    let ref_size = huff_compress(
        &mut ref_buf,
        OOB_DATA_HUFF_OFFSET,
        4 + connect_payload.len(),
    );
    assert_eq!(
        wire.as_slice(),
        &ref_buf[..ref_size],
        "build_oob_data must match Huffman compression at OOB_DATA_HUFF_OFFSET (12) byte-for-byte"
    );

    let mut decomp_buf = vec![0_u8; MAX_MSGLEN];
    decomp_buf[..wire.len()].copy_from_slice(&wire);
    let decomp_len = huff_decompress(
        &mut decomp_buf,
        MAX_MSGLEN,
        OOB_DATA_HUFF_OFFSET,
        wire.len(),
    );
    assert_eq!(
        strip_oob_header(&decomp_buf[..decomp_len]),
        Some(connect_payload.as_bytes()),
        "huff_decompress at offset 12 must recover exact connect payload"
    );

    assert_eq!(
        decode_oob_data(&wire).as_deref(),
        Some(connect_payload.as_bytes()),
        "decode_oob_data must recover exact payload"
    );

    let short = b"connect";
    let short_wire = build_oob_data(short);
    assert_eq!(
        strip_oob_header(&short_wire),
        Some(short.as_slice()),
        "payloads of <= 8 bytes must remain intact after OOB_HEADER"
    );
    assert_eq!(
        decode_oob_data(&short_wire).as_deref(),
        Some(short.as_slice()),
        "short OOB data must round-trip through decode_oob_data"
    );
}

#[test]
fn pure_pak_comparison_exact_match_and_missing_custom_map() {
    let local_paks = vec![
        PakRef::new("baseq3/pak0", 1_566_731_103),
        PakRef::new("baseq3/pak1", 298_122_907),
        PakRef::new("baseq3/pak8", 977_125_798),
        PakRef::new("baseq3/map_proq3dm6", 0x1111_2222),
    ];

    let exact = compare_server_paks(
        &[1_566_731_103, 298_122_907, 977_125_798],
        &["baseq3/pak0", "baseq3/pak1", "baseq3/pak8"],
        &local_paks,
    );
    assert!(
        exact.is_pure_satisfied,
        "all required checksums exist locally so pure check must succeed"
    );
    assert!(
        exact.missing_paks.is_empty(),
        "no paks should be missing on exact match"
    );
    assert_eq!(
        exact.matched_paks.len(),
        3,
        "all 3 required paks must be listed in matched_paks"
    );

    let server_checksums = [1_566_731_103, -1_303_473_980, 0x3333_4444];
    let server_names = ["baseq3/pak0", "baseq3/q3wcp9", "baseq3/map_proq3dm6"];
    let cmp = compare_server_paks(&server_checksums, &server_names, &local_paks);

    assert!(
        !cmp.is_pure_satisfied,
        "missing custom map paks must fail pure satisfaction"
    );
    assert_eq!(
        cmp.matched_paks,
        vec![PakRef::new("baseq3/pak0", 1_566_731_103)],
        "pak0 must be reported matched"
    );
    assert_eq!(
        cmp.missing_paks,
        vec![
            PakRef::new("baseq3/q3wcp9", -1_303_473_980),
            PakRef::new("baseq3/map_proq3dm6", 0x3333_4444),
        ],
        "custom map and wrong-checksum pak must be reported missing"
    );

    // Checksum-only match succeeds even if local archive has a checksum-disambiguated name.
    let renamed_local = vec![PakRef::new("baseq3/q3wcp9.b24e76c4", -1_303_473_980)];
    let checksum_match = compare_server_paks(&[-1_303_473_980], &["baseq3/q3wcp9"], &renamed_local);
    assert!(
        checksum_match.is_pure_satisfied,
        "checksum match must succeed regardless of local filename suffix"
    );

    let empty_cmp = compare_server_paks(&[], &[], &local_paks);
    assert!(
        empty_cmp.is_pure_satisfied,
        "empty server pak list must be pure-satisfied"
    );
    assert!(
        empty_cmp.missing_paks.is_empty() && empty_cmp.matched_paks.is_empty(),
        "empty server pak list should produce empty matched and missing lists"
    );
}

#[test]
fn pure_pak_download_list_formatting_and_safety() {
    let local_paks = vec![
        PakRef::new("baseq3/pak0", 1_566_731_103),
        PakRef::new("baseq3/map_proq3dm6", 0x1111_2222),
    ];
    let cmp = compare_server_paks(
        &[1_566_731_103, -1_303_473_980, 0x3333_4444],
        &["baseq3/pak0", "baseq3/q3wcp9", "baseq3/map_proq3dm6"],
        &local_paks,
    );

    let wire_dl = format_download_list(&cmp, &local_paks, DownloadListFormat::WireDownloadSpec);
    assert_eq!(
        wire_dl,
        "@baseq3/q3wcp9.pk3@baseq3/q3wcp9.pk3@baseq3/map_proq3dm6.pk3@baseq3/map_proq3dm6.33334444.pk3",
        "wire download list must disambiguate colliding local pak name with hex checksum"
    );
    let human_dl = format_download_list(&cmp, &local_paks, DownloadListFormat::HumanReadable);
    assert_eq!(
        human_dl,
        "baseq3/q3wcp9.pk3\nbaseq3/map_proq3dm6.pk3 (local file exists with wrong checksum)\n",
        "human-readable list must flag local wrong-checksum collision"
    );

    let unsafe_cmp = compare_server_paks(
        &[111, 222, 333, 444],
        &[
            "baseq3/pak0",
            "missionpack/pak2",
            "baseq3/../../etc/passwd",
            "mods/arena",
        ],
        &[],
    );
    assert!(
        !unsafe_cmp.is_pure_satisfied,
        "missing all 4 paks must not satisfy pure check"
    );
    assert_eq!(
        format_download_list(&unsafe_cmp, &[], DownloadListFormat::WireDownloadSpec),
        "@mods/arena.pk3@mods/arena.pk3",
        "download list must skip id paks and directory-traversal names"
    );
}

#[test]
fn sv_paks_and_sv_pak_names_format_and_parse_round_trip() {
    let paks = vec![
        PakRef::new("baseq3/pak0", 1_566_731_103),
        PakRef::new("baseq3/pak3", -1_303_473_980),
        PakRef::new("baseq3/pak8", 977_125_798),
        PakRef::new("cpma/z-cpma-pak152", i32::MIN),
        PakRef::new("baseq3/zero_edge", 0),
    ];

    let (sv_paks, sv_pak_names) = format_sv_pak_lists(&paks);
    assert_eq!(
        sv_paks, "1566731103 -1303473980 977125798 -2147483648 0",
        "sv_paks formatting mismatch"
    );
    assert_eq!(
        sv_pak_names, "baseq3/pak0 baseq3/pak3 baseq3/pak8 cpma/z-cpma-pak152 baseq3/zero_edge",
        "sv_pakNames formatting mismatch"
    );

    let parsed = parse_sv_pak_lists(&sv_paks, &sv_pak_names);
    assert_eq!(
        parsed, paks,
        "format_sv_pak_lists -> parse_sv_pak_lists must round-trip losslessly"
    );

    let parsed_c_style = parse_sv_pak_lists("100  -200 300 ", "pak0 pak1");
    assert_eq!(
        parsed_c_style,
        vec![
            PakRef::new("pak0", 100),
            PakRef::new("pak1", -200),
            PakRef::new("", 300),
        ],
        "trailing spaces and shorter sv_pakNames must parse cleanly"
    );

    let parsed_with_bad = parse_sv_pak_lists("10 notanumber 30", "pakA pakB pakC");
    assert_eq!(
        parsed_with_bad,
        vec![PakRef::new("pakA", 10), PakRef::new("pakC", 30)],
        "invalid checksum token must be skipped without misaligning subsequent names"
    );

    let (empty_sums, empty_names) = format_sv_pak_lists(&[]);
    assert!(empty_sums.is_empty(), "empty sv_paks must be empty string");
    assert!(
        empty_names.is_empty(),
        "empty sv_pakNames must be empty string"
    );
    assert!(
        parse_sv_pak_lists(&empty_sums, &empty_names).is_empty(),
        "empty strings must parse to empty Vec"
    );
}
