use std::cell::RefCell;
use std::rc::Rc;

use ioq3_qcommon::com_frame::{
    CONFIG_HEADER, ComError, ComFrameClock, DEFAULT_COM_MAXFPS, DedicatedMode, EngineLoop,
    ErrorParm, EventHandler, EventQueue, FrameClockConfig, MAX_DEDICATED_FRAME_MSEC,
    MAX_NORMAL_FRAME_MSEC, MAX_QUED_EVENTS, MIN_FRAME_MSEC, NoopEventHandler, PROTOCOL_VERSION,
    Q3_VERSION, QTime, SysEvent, SysEventType, com_real_time, qtime_from_unix_secs,
};
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CVAR_LATCH, CVAR_ROM, CVAR_TEMP};

#[derive(Debug, Default)]
struct RecordingHandler {
    keys: Vec<(i32, i32, i32)>,
    chars: Vec<(i32, i32)>,
    mice: Vec<(i32, i32, i32)>,
    joysticks: Vec<(i32, i32, i32)>,
    packets: Vec<(Vec<u8>, i32)>,
    commands: Vec<Vec<u8>>,
}

impl EventHandler for RecordingHandler {
    fn on_key(&mut self, key: i32, down: i32, time_ms: i32) {
        self.keys.push((key, down, time_ms));
    }

    fn on_char(&mut self, ch: i32, time_ms: i32) {
        self.chars.push((ch, time_ms));
    }

    fn on_mouse(&mut self, dx: i32, dy: i32, time_ms: i32) {
        self.mice.push((dx, dy, time_ms));
    }

    fn on_joystick_axis(&mut self, axis: i32, state: i32, time_ms: i32) {
        self.joysticks.push((axis, state, time_ms));
    }

    fn on_packet(&mut self, payload: &[u8], time_ms: i32) {
        self.packets.push((payload.to_vec(), time_ms));
    }

    fn on_command(&mut self, line: &[u8]) {
        self.commands.push(line.to_vec());
    }
}

#[test]
fn event_queue_fifo_order() {
    let mut queue = EventQueue::new();
    let expected = vec![
        SysEvent::key(10, 32, 1),
        SysEvent::char_input(12, i32::from(b'a')),
        SysEvent::joystick_axis(15, 2, -64),
        SysEvent::console(20, b"echo hi".to_vec()),
        SysEvent::packet(25, vec![0xff, 0xff, 0xff, 0xff, b's']),
    ];

    for ev in &expected {
        queue.queue_event(ev.clone());
    }

    assert_eq!(
        queue.queued_len(),
        expected.len(),
        "queued_len should match enqueued events"
    );
    assert_eq!(
        queue.overflow_count(),
        0,
        "no overflow expected for 5 events"
    );

    for (idx, want) in expected.iter().enumerate() {
        let got = queue.get_event(999);
        assert_eq!(&got, want, "FIFO mismatch at index {idx}");
    }

    assert!(
        queue.is_empty(),
        "queue must be empty after draining all items"
    );
    assert_eq!(
        queue.get_event(1234),
        SysEvent::none(1234),
        "empty queue must yield SysEvent::none(now_ms)"
    );
}

#[test]
fn event_queue_empty_drain() {
    let mut queue = EventQueue::new();
    assert!(queue.is_empty(), "new queue must be empty");
    assert_eq!(queue.len(), 0, "new queue length must be 0");
    assert_eq!(queue.pop_event(), None, "pop_event on empty must be None");
    assert!(
        queue.drain_all().is_empty(),
        "drain_all on empty queue must return empty Vec"
    );
    assert_eq!(
        queue.get_event(777),
        SysEvent::none(777),
        "get_event on empty queue must return SysEventType::None with timestamp"
    );
}

#[test]
fn event_queue_256_slot_wraparound() {
    let mut queue = EventQueue::new();

    // Advance head and tail to 180 so the next 256 writes wrap across slot 255 -> 0.
    for i in 0..180_i32 {
        queue.queue_event(SysEvent::key(i, i, 1));
    }
    for i in 0..180_i32 {
        let ev = queue.get_event(0);
        assert_eq!(
            ev.ev_value, i,
            "initial drain mismatch before wraparound at {i}"
        );
    }
    assert!(
        queue.is_empty(),
        "queue should be empty after advancing head/tail"
    );

    let cap = i32::try_from(MAX_QUED_EVENTS).expect("MAX_QUED_EVENTS fits in i32");
    for i in 0..cap {
        queue.queue_event(SysEvent::char_input(1000 + i, i));
    }

    assert_eq!(
        queue.queued_len(),
        MAX_QUED_EVENTS,
        "queue must hold exactly 256 events across wraparound"
    );
    assert_eq!(
        queue.overflow_count(),
        0,
        "exactly 256 queued events must not trigger overflow"
    );

    for i in 0..cap {
        let ev = queue.get_event(0);
        assert_eq!(
            ev.ev_type,
            SysEventType::Char,
            "wrapped event type mismatch at {i}"
        );
        assert_eq!(ev.ev_time, 1000 + i, "wrapped event time mismatch at {i}");
        assert_eq!(ev.ev_value, i, "wrapped event value mismatch at {i}");
    }
    assert!(
        queue.is_empty(),
        "queue must be empty after draining 256 wrapped events"
    );
}

#[test]
fn event_queue_overflow_overwrites_oldest() {
    let mut queue = EventQueue::new();
    let total = 300_i32;
    let cap = i32::try_from(MAX_QUED_EVENTS).expect("MAX_QUED_EVENTS fits in i32");
    let expected_dropped = total - cap;

    for i in 0..total {
        queue.queue_event(SysEvent::key(i, i, 1));
    }

    assert_eq!(
        queue.queued_len(),
        MAX_QUED_EVENTS,
        "overflowing queue stays capped at 256 slots"
    );
    assert_eq!(
        queue.overflow_count(),
        u64::try_from(expected_dropped).expect("positive count fits in u64"),
        "overflow counter must equal discarded oldest events"
    );

    let drained = queue.drain_all();
    assert_eq!(
        drained.len(),
        MAX_QUED_EVENTS,
        "drain_all must yield the 256 surviving events"
    );
    for (offset, ev) in drained.iter().enumerate() {
        let offset_i32 = i32::try_from(offset).expect("offset fits in i32");
        let want = expected_dropped + offset_i32;
        assert_eq!(
            ev.ev_value, want,
            "surviving event at offset {offset} must be {want}"
        );
    }
}

#[test]
fn event_queue_mouse_coalescing_and_priority_ordering() {
    let mut queue = EventQueue::new();
    queue.queue_event(SysEvent::mouse(100, 5, -3));
    queue.queue_event(SysEvent::mouse(104, 7, 10));
    queue.queue_event(SysEvent::key(105, 13, 1));
    queue.queue_event(SysEvent::mouse(108, -2, 4));

    // Pushed events take precedence over queued system events; deferred packets
    // drain after both pushed and queued events.
    queue.push_event(SysEvent::console(50, b"pushed_first".to_vec()));
    queue.push_event(SysEvent::console(51, b"pushed_second".to_vec()));
    queue.queue_packet(SysEvent::packet(200, b"pkt_1".to_vec()));
    queue.queue_packet(SysEvent::packet(201, b"pkt_2".to_vec()));

    assert_eq!(queue.pushed_len(), 2, "two pushed events pending");
    assert_eq!(
        queue.queued_len(),
        3,
        "adjacent mouse moves must coalesce from 4 into 3 queued slots"
    );
    assert_eq!(queue.packet_len(), 2, "two deferred packets pending");

    let drained = queue.drain_all();
    assert_eq!(drained.len(), 7, "all 7 events must drain in order");
    assert_eq!(
        drained[0].ev_data, b"pushed_first",
        "pushed[0] must come first"
    );
    assert_eq!(
        drained[1].ev_data, b"pushed_second",
        "pushed[1] must come second"
    );
    assert_eq!(
        drained[2],
        SysEvent::mouse(100, 12, 7),
        "coalesced mouse event must sum dx/dy and preserve first timestamp"
    );
    assert_eq!(
        drained[3],
        SysEvent::key(105, 13, 1),
        "key event separates mouse events"
    );
    assert_eq!(
        drained[4],
        SysEvent::mouse(108, -2, 4),
        "second mouse event after key must remain separate"
    );
    assert_eq!(
        drained[5].ev_data, b"pkt_1",
        "first packet drains after system events"
    );
    assert_eq!(
        drained[6].ev_data, b"pkt_2",
        "second packet preserves packet FIFO order"
    );
}

#[test]
fn event_queue_zero_time_fallback_and_clear() {
    let mut queue = EventQueue::new();
    queue.queue_event_at(SysEvent::key(0, 65, 1), 4321);
    queue.queue_event_at(SysEvent::key(999, 66, 0), 4321);

    let first = queue.get_event(0);
    let second = queue.get_event(0);
    assert_eq!(
        first.ev_time, 4321,
        "zero timestamp must be replaced with now_ms"
    );
    assert_eq!(
        second.ev_time, 999,
        "non-zero timestamp must be preserved verbatim"
    );

    for i in 0..260_i32 {
        queue.queue_event(SysEvent::key(i, i, 1));
    }
    assert!(
        queue.overflow_count() > 0,
        "overflow_count must be positive after 260 events"
    );
    queue.clear();
    assert!(queue.is_empty(), "clear must empty queue");
    assert_eq!(
        queue.overflow_count(),
        0,
        "clear must reset overflow counter"
    );
}

#[test]
fn modify_msec_fixedtime_override() {
    let mut clock = ComFrameClock::new();
    let cfg = FrameClockConfig {
        fixedtime: 20,
        timescale: 2.0,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(5, &cfg),
        20,
        "fixedtime must override small raw msec and ignore timescale"
    );
    assert_eq!(
        clock.modify_msec(150, &cfg),
        20,
        "fixedtime must override large raw msec"
    );

    let large_fixed_client = FrameClockConfig {
        fixedtime: 500,
        dedicated: DedicatedMode::Client,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(16, &large_fixed_client),
        MAX_NORMAL_FRAME_MSEC,
        "fixedtime above 200 ms must clamp to 200 in client mode"
    );

    let large_fixed_ded = FrameClockConfig {
        fixedtime: 500,
        dedicated: DedicatedMode::Lan,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(16, &large_fixed_ded),
        500,
        "fixedtime 500 ms is allowed in dedicated mode"
    );

    let neg_fixed = FrameClockConfig {
        fixedtime: -10,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(16, &neg_fixed),
        MIN_FRAME_MSEC,
        "negative fixedtime must clamp to 1 ms"
    );
}

#[test]
fn modify_msec_timescale_half_and_double_with_carryover() {
    let mut clock = ComFrameClock::new();

    let half_cfg = FrameClockConfig {
        timescale: 0.5,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(16, &half_cfg),
        8,
        "timescale 0.5 halves even 16 ms to 8 ms"
    );
    assert!(
        clock.fractional_msec().abs() < 1e-9,
        "even division leaves zero fractional remainder"
    );

    // Odd 25 ms * 0.5 = 12.5 ms -> 12 ms + 0.5 carry, next 25 ms * 0.5 + 0.5 = 13 ms.
    let f1 = clock.modify_msec(25, &half_cfg);
    let f2 = clock.modify_msec(25, &half_cfg);
    assert_eq!(f1, 12, "first odd half-scaled frame emits 12 ms");
    assert_eq!(
        f2, 13,
        "second odd half-scaled frame receives 0.5 ms carryover and emits 13 ms"
    );
    assert_eq!(
        f1 + f2,
        25,
        "two 25 ms frames at 0.5 timescale preserve exact 25 ms total"
    );

    // Quarter timescale: 10 ms * 0.25 = 2.5 -> 2, 3, 2, 3 across 4 frames (sum = 10).
    let quarter_cfg = FrameClockConfig {
        timescale: 0.25,
        ..FrameClockConfig::default()
    };
    let steps = [
        clock.modify_msec(10, &quarter_cfg),
        clock.modify_msec(10, &quarter_cfg),
        clock.modify_msec(10, &quarter_cfg),
        clock.modify_msec(10, &quarter_cfg),
    ];
    assert_eq!(
        steps,
        [2, 3, 2, 3],
        "0.25 timescale carryover must alternate 2 and 3 ms"
    );

    let double_cfg = FrameClockConfig {
        timescale: 2.0,
        ..FrameClockConfig::default()
    };
    assert_eq!(
        clock.modify_msec(16, &double_cfg),
        32,
        "timescale 2.0 doubles 16 ms to 32 ms"
    );
    assert_eq!(
        clock.modify_msec(150, &double_cfg),
        MAX_NORMAL_FRAME_MSEC,
        "timescale 2.0 on 150 ms must clamp at 200 ms in normal mode"
    );
}

#[test]
fn modify_msec_clamp_bounds_and_negative_delta_safety() {
    let mut clock = ComFrameClock::new();
    let client_cfg = FrameClockConfig::default();

    assert_eq!(
        clock.modify_msec(0, &client_cfg),
        MIN_FRAME_MSEC,
        "0 ms clamps up to 1 ms"
    );
    assert_eq!(
        clock.modify_msec(1, &client_cfg),
        1,
        "1 ms lower bound is preserved"
    );
    assert_eq!(
        clock.modify_msec(200, &client_cfg),
        MAX_NORMAL_FRAME_MSEC,
        "200 ms upper bound in client mode is preserved"
    );
    assert_eq!(
        clock.modify_msec(201, &client_cfg),
        MAX_NORMAL_FRAME_MSEC,
        "201 ms clamps to 200 ms in client mode"
    );
    assert_eq!(
        clock.modify_msec(5000, &client_cfg),
        MAX_NORMAL_FRAME_MSEC,
        "5000 ms clamps to 200 ms in client mode"
    );

    // Negative deltas must never produce negative msec or corrupt fractional carryover.
    for delta in [-1, -42, -50_000, i32::MIN] {
        assert_eq!(
            clock.modify_msec(delta, &client_cfg),
            MIN_FRAME_MSEC,
            "negative delta {delta} must clamp safely to 1 ms"
        );
        assert!(
            clock.fractional_msec().abs() < 1e-9,
            "negative delta {delta} must keep fractional carryover at 0.0"
        );
    }

    let half_cfg = FrameClockConfig {
        timescale: 0.5,
        ..client_cfg
    };
    assert_eq!(
        clock.modify_msec(-100, &half_cfg),
        MIN_FRAME_MSEC,
        "negative delta with timescale 0.5 must clamp to 1 ms"
    );
    let nan_cfg = FrameClockConfig {
        timescale: f32::NAN,
        ..client_cfg
    };
    assert_eq!(
        clock.modify_msec(-10, &nan_cfg),
        MIN_FRAME_MSEC,
        "NaN timescale with negative delta must clamp safely to 1 ms"
    );

    // Dedicated server clamps at 5000 ms and records hitch warnings above 500 ms.
    let ded_cfg = FrameClockConfig {
        dedicated: DedicatedMode::Internet,
        ..client_cfg
    };
    assert_eq!(
        clock.modify_msec(500, &ded_cfg),
        500,
        "dedicated server allows 500 ms without clamping"
    );
    assert_eq!(
        clock.last_hitch_warning(),
        None,
        "500 ms must not trigger dedicated hitch warning"
    );
    assert_eq!(
        clock.modify_msec(1000, &ded_cfg),
        1000,
        "dedicated server allows 1000 ms without clamping"
    );
    assert_eq!(
        clock.last_hitch_warning(),
        Some("Hitch warning: 1000 msec frame time\n"),
        "dedicated server emits hitch warning above 500 ms"
    );
    assert_eq!(
        clock.modify_msec(9000, &ded_cfg),
        MAX_DEDICATED_FRAME_MSEC,
        "dedicated server clamps above 5000 ms to 5000 ms"
    );
    assert_eq!(
        clock.last_hitch_warning(),
        Some("Hitch warning: 9000 msec frame time\n"),
        "hitch warning reports un-clamped frame time before 5000 ms clamp"
    );
}

#[test]
fn step_frame_advances_clock_and_smooths_fps() {
    let mut clock = ComFrameClock::with_initial_time(1000);
    let cfg = FrameClockConfig {
        com_maxfps: 125,
        ..FrameClockConfig::default()
    };

    assert_eq!(
        ComFrameClock::min_frame_msec(&cfg),
        8,
        "125 fps corresponds to 8 ms frame period"
    );
    assert_eq!(
        clock.time_val(1003, 8),
        5,
        "Com_TimeVal should report 5 ms sleep remaining"
    );
    assert_eq!(
        clock.time_val(1010, 8),
        0,
        "Com_TimeVal should report 0 when frame period elapsed"
    );

    let mut now = 1000_i32;
    for frame in 1..=8_i32 {
        now += 16;
        let step = clock.step_frame(now, &cfg);
        assert_eq!(step.raw_msec, 16, "raw_msec should be 16 on frame {frame}");
        assert_eq!(step.msec, 16, "scaled msec should be 16 on frame {frame}");
        assert_eq!(
            step.com_frame_time, now,
            "com_frame_time should track now_ms on frame {frame}"
        );
        assert_eq!(
            step.com_frame_number, frame,
            "com_frame_number should increment monotonically"
        );
        assert!(
            (step.smoothed_fps - 62.5).abs() < 0.01,
            "steady 16 ms frames should yield 62.5 FPS, got {}",
            step.smoothed_fps
        );
    }

    // One 100 ms hitch after eight 16 ms frames should be smoothed across the 9-sample window.
    now += 100;
    let spike = clock.step_frame(now, &cfg);
    assert_eq!(spike.raw_msec, 100, "raw_msec reflects 100 ms spike");
    assert_eq!(spike.msec, 100, "100 ms fits inside 200 ms client clamp");
    assert!(
        spike.smoothed_fps > 30.0 && spike.smoothed_fps < 50.0,
        "FPS smoothing must dampen single spike (expected 30..50 FPS, got {})",
        spike.smoothed_fps
    );
}

#[test]
fn com_error_display_codes_and_escalation() {
    for (raw, expected) in [
        (0, ErrorParm::Fatal),
        (1, ErrorParm::Drop),
        (2, ErrorParm::ServerDisconnect),
        (3, ErrorParm::Disconnect),
        (4, ErrorParm::NeedCd),
    ] {
        assert_eq!(
            ErrorParm::try_from(raw),
            Ok(expected),
            "ErrorParm::try_from({raw}) must succeed"
        );
        assert_eq!(
            expected.as_i32(),
            raw,
            "ErrorParm::as_i32 must match C enum value {raw}"
        );
    }
    assert!(
        ErrorParm::try_from(99).is_err(),
        "invalid errorParm_t must fail TryFrom"
    );

    let err = ComError::drop_game("lost connection");
    assert_eq!(
        err.to_string(),
        "ERR_DROP: lost connection",
        "ComError Display format mismatch"
    );

    let mut engine = EngineLoop::new();
    engine.init_default_cvars();

    // Disconnect should NOT overwrite com_errorMessage.
    let e_disc = engine.raise_error(ErrorParm::Disconnect, "quiet disconnect", 500);
    assert_eq!(
        e_disc.code,
        ErrorParm::Disconnect,
        "first error stays Disconnect"
    );
    assert_eq!(
        engine.cvars.variable_string(b"com_errorMessage"),
        b"",
        "ERR_DISCONNECT must not populate com_errorMessage"
    );

    // 4 rapid ERR_DROP calls within 100 ms of each other escalate the 4th (count > 3) to Fatal.
    let mut last = ComError::drop_game("");
    for step in 0..5_i32 {
        last = engine.raise_error(ErrorParm::Drop, format!("drop #{step}"), 1000 + step * 10);
        if step < 4 {
            assert_eq!(
                last.code,
                ErrorParm::Drop,
                "error {step} before threshold stays Drop"
            );
        }
    }
    assert_eq!(
        last.code,
        ErrorParm::Fatal,
        "rapid error storm (>3 errors within 100 ms) must escalate to Fatal"
    );
    assert_eq!(
        engine.cvars.variable_string(b"com_errorMessage"),
        b"drop #4",
        "non-disconnect errors must update com_errorMessage"
    );
}

#[test]
fn com_real_time_and_epoch_calendar_math() {
    // 1970-01-01 00:00:00 UTC (Thursday).
    assert_eq!(
        qtime_from_unix_secs(0),
        QTime {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 1,
            tm_mon: 0,
            tm_year: 70,
            tm_wday: 4,
            tm_yday: 0,
            tm_isdst: 0,
        },
        "Unix epoch calendar conversion mismatch"
    );

    // 2000-02-29 12:34:56 UTC (leap day, Tuesday).
    let y2k_leap = 11_016_i64 * 86_400 + 12 * 3600 + 34 * 60 + 56;
    assert_eq!(
        qtime_from_unix_secs(y2k_leap),
        QTime {
            tm_sec: 56,
            tm_min: 34,
            tm_hour: 12,
            tm_mday: 29,
            tm_mon: 1,
            tm_year: 100,
            tm_wday: 2,
            tm_yday: 59,
            tm_isdst: 0,
        },
        "2000-02-29 leap day conversion mismatch"
    );

    // 2000-03-01 00:00:00 UTC (Wednesday, yday 60).
    let y2k_mar1 = 11_017_i64 * 86_400;
    let mar1 = qtime_from_unix_secs(y2k_mar1);
    assert_eq!(mar1.tm_mon, 2, "March should be tm_mon = 2");
    assert_eq!(mar1.tm_mday, 1, "March 1 day should be 1");
    assert_eq!(
        mar1.tm_yday, 60,
        "March 1 in leap year should be tm_yday = 60"
    );
    assert_eq!(mar1.tm_wday, 3, "2000-03-01 was Wednesday (3)");

    let now = com_real_time();
    assert!((0..60).contains(&now.tm_sec), "tm_sec out of range");
    assert!((0..60).contains(&now.tm_min), "tm_min out of range");
    assert!((0..24).contains(&now.tm_hour), "tm_hour out of range");
    assert!((1..=31).contains(&now.tm_mday), "tm_mday out of range");
    assert!((0..12).contains(&now.tm_mon), "tm_mon out of range");
    assert!(now.tm_year >= 120, "tm_year should be >= 2020 (120)");
    assert!((0..7).contains(&now.tm_wday), "tm_wday out of range");
    assert!((0..=365).contains(&now.tm_yday), "tm_yday out of range");
    let _via_engine = EngineLoop::com_real_time();
}

#[test]
fn engine_init_default_cvars_registers_core_vars() {
    let mut engine = EngineLoop::new();
    engine.init_default_cvars();

    assert_eq!(
        engine.cvars.variable_integer_value(b"com_maxfps"),
        DEFAULT_COM_MAXFPS,
        "com_maxfps default must be 85"
    );
    assert_ne!(
        engine.cvars.flags(b"com_maxfps") & CVAR_ARCHIVE,
        0,
        "com_maxfps must carry CVAR_ARCHIVE"
    );
    assert!(
        (engine.cvars.variable_value(b"timescale") - 1.0).abs() < f32::EPSILON,
        "timescale default must be 1.0"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"fixedtime"),
        0,
        "fixedtime default must be 0"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"developer"),
        0,
        "developer default must be 0"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"cheats"),
        0,
        "cheats default must be 0"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"dedicated"),
        0,
        "dedicated default must be 0"
    );
    assert_eq!(
        engine.cvars.variable_string(b"version"),
        Q3_VERSION.as_bytes(),
        "version cvar must match Q3_VERSION"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"protocol"),
        PROTOCOL_VERSION,
        "protocol cvar must default to 68"
    );
    assert_ne!(
        engine.cvars.flags(b"protocol") & CVAR_ROM,
        0,
        "protocol must carry CVAR_ROM"
    );
    for name in [
        b"cl_paused".as_slice(),
        b"sv_paused",
        b"sv_running",
        b"cl_running",
    ] {
        assert!(
            engine.cvars.exists(name),
            "default cvar {:?} must exist",
            String::from_utf8_lossy(name)
        );
        assert_eq!(
            engine.cvars.variable_integer_value(name),
            0,
            "default cvar {:?} must be 0",
            String::from_utf8_lossy(name)
        );
    }
    assert!(
        engine.cvars.exists(b"com_errorMessage"),
        "com_errorMessage must be registered"
    );
    assert_eq!(
        engine.cvars.variable_string(b"com_errorMessage"),
        b"",
        "com_errorMessage must default to empty string"
    );
}

#[test]
fn engine_startup_commands_parse_set_and_map() {
    let mut engine = EngineLoop::new();
    engine.init_default_cvars();

    let added = engine.parse_startup_commands(&[
        "+set",
        "com_maxfps",
        "125",
        "+set",
        "sv_hostname",
        "Arena + Pro",
        "+set",
        "g_gametype",
        "3",
        "+map",
        "q3dm17",
        "+echo",
        "ready",
    ]);

    assert!(
        added,
        "non-set commands (+map, +echo) must cause parse_startup_commands to return true"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"com_maxfps"),
        125,
        "+set com_maxfps 125 must apply immediately"
    );
    assert_eq!(
        engine.cvars.variable_string(b"sv_hostname"),
        b"Arena + Pro",
        "space-containing +set value with '+' must stay intact"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"g_gametype"),
        3,
        "+set on new user cvar must create and populate it"
    );

    let mut handler = RecordingHandler::default();
    engine.execute_command_buffer(&mut handler);
    assert_eq!(
        handler.commands,
        vec![b"map q3dm17".to_vec(), b"echo ready".to_vec()],
        "late startup commands must execute from command buffer in order"
    );

    // Only `+set` commands should return false (no late commands enqueued).
    let mut set_only = EngineLoop::new();
    set_only.init_default_cvars();
    let added_set_only = set_only.parse_startup_commands(&["+set", "developer", "1"]);
    assert!(
        !added_set_only,
        "only +set startup args must return false (no late commands)"
    );
    assert_eq!(
        set_only.cvars.variable_integer_value(b"developer"),
        1,
        "+set developer 1 must take effect"
    );

    // Safe mode detection (`+safe`).
    let mut safe_engine = EngineLoop::new();
    let _ = safe_engine.parse_startup_commands(&["+safe", "+set", "developer", "1"]);
    assert!(
        safe_engine.is_safe_mode(),
        "+safe must trigger Com_SafeMode"
    );
    assert!(
        !safe_engine.is_safe_mode(),
        "second Com_SafeMode check must return false once consumed"
    );
}

fn engine_with_sample_archive_cvars() -> EngineLoop {
    let mut src = EngineLoop::new();
    src.init_default_cvars();
    src.cvars.set(b"com_maxfps", b"125");
    let _ = src.cvars.get(Some(b"cg_fov"), Some(b"105"), CVAR_ARCHIVE);
    let _ = src
        .cvars
        .get(Some(b"name"), Some(b"Quake III Player"), CVAR_ARCHIVE);
    let _ = src
        .cvars
        .get(Some(b"cl_motdString"), Some(b""), CVAR_ARCHIVE);
    let _ = src
        .cvars
        .get(Some(b"r_mode"), Some(b"4"), CVAR_ARCHIVE | CVAR_LATCH);
    src.cvars.set_latched(b"r_mode", b"6");
    let _ = src
        .cvars
        .get(Some(b"cl_cdkey"), Some(b"secret1234"), CVAR_ARCHIVE);
    let _ = src
        .cvars
        .get(Some(b"temp_ephemeral"), Some(b"42"), CVAR_TEMP);
    src
}

#[test]
fn engine_write_configuration_formats_archive_cvars() {
    let src = engine_with_sample_archive_cvars();
    let cfg = src.write_configuration();

    assert!(
        cfg.starts_with(CONFIG_HEADER),
        "q3config.cfg output must start with ioq3 header"
    );
    for expected in [
        "seta com_maxfps \"125\"\n",
        "seta cg_fov \"105\"\n",
        "seta name \"Quake III Player\"\n",
        "seta cl_motdString \"\"\n",
        "seta r_mode \"6\"\n",
    ] {
        assert!(
            cfg.contains(expected),
            "generated config missing expected entry: {expected}"
        );
    }
    for excluded in ["cl_cdkey", "temp_ephemeral", "protocol"] {
        assert!(
            !cfg.contains(excluded),
            "config must not serialize excluded cvar: {excluded}"
        );
    }
}

#[test]
fn engine_write_configuration_reparse_round_trip() {
    let cfg = engine_with_sample_archive_cvars().write_configuration();

    let mut dst = EngineLoop::new();
    dst.init_default_cvars();
    dst.execute_config(&cfg);

    assert_eq!(
        dst.cvars.variable_integer_value(b"com_maxfps"),
        125,
        "round-tripped com_maxfps must be 125"
    );
    assert_eq!(
        dst.cvars.variable_integer_value(b"cg_fov"),
        105,
        "round-tripped cg_fov must be 105"
    );
    assert_ne!(
        dst.cvars.flags(b"cg_fov") & CVAR_ARCHIVE,
        0,
        "round-tripped seta cvar must keep CVAR_ARCHIVE flag"
    );
    assert_eq!(
        dst.cvars.variable_string(b"name"),
        b"Quake III Player",
        "round-tripped cvar with spaces must match verbatim"
    );
    assert_eq!(
        dst.cvars.variable_string(b"cl_motdString"),
        b"",
        "round-tripped empty cvar must remain empty"
    );
    assert_eq!(
        dst.cvars.variable_integer_value(b"r_mode"),
        6,
        "round-tripped latched value must be restored"
    );
    assert!(
        !dst.cvars.exists(b"temp_ephemeral"),
        "non-archive cvar must not appear after round-trip"
    );

    let cfg2 = dst.write_configuration();
    for line in [
        "seta com_maxfps \"125\"",
        "seta cg_fov \"105\"",
        "seta name \"Quake III Player\"",
        "seta cl_motdString \"\"",
        "seta r_mode \"6\"",
    ] {
        assert!(
            cfg2.contains(line),
            "second-generation config missing line: {line}"
        );
    }
}

#[test]
fn engine_event_pump_and_frame_dispatch() {
    let mut engine = EngineLoop::with_initial_time(1000);
    engine.init_default_cvars();

    let ping_hits = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));
    let ping_hits_cb = Rc::clone(&ping_hits);
    engine.cmd.add_command(
        b"ping",
        Some(Box::new(move |cmd| {
            ping_hits_cb.borrow_mut().push(cmd.args());
        })),
    );

    engine.queue_event(SysEvent::key(1002, 27, 1));
    engine.queue_event(SysEvent::char_input(1003, i32::from(b'w')));
    engine.queue_event(SysEvent::mouse(1004, 10, -4));
    engine.queue_event(SysEvent::mouse(1005, -3, 9));
    engine.queue_event(SysEvent::joystick_axis(1006, 0, 120));
    engine.queue_event(SysEvent::console(
        1007,
        b"set developer 1; ping 42; map q3tourney2".to_vec(),
    ));
    engine
        .events
        .queue_packet(SysEvent::packet(1010, b"cl_packet".to_vec()));

    let mut handler = RecordingHandler::default();
    let step = engine.run_frame(1016, &mut handler);

    assert_eq!(step.raw_msec, 16, "frame delta should be 16 ms");
    assert_eq!(step.msec, 16, "scaled msec should be 16 ms");
    assert_eq!(
        step.com_frame_time, 1016,
        "com_frame_time must equal pump now_ms"
    );
    assert_eq!(step.com_frame_number, 1, "first frame must be number 1");
    assert_eq!(
        handler.keys,
        vec![(27, 1, 1002)],
        "key event must reach handler"
    );
    assert_eq!(
        handler.chars,
        vec![(i32::from(b'w'), 1003)],
        "char event must reach handler"
    );
    assert_eq!(
        handler.mice,
        vec![(7, 5, 1004)],
        "coalesced mouse event must reach handler"
    );
    assert_eq!(
        handler.joysticks,
        vec![(0, 120, 1006)],
        "joystick event must reach handler"
    );
    assert_eq!(
        handler.packets,
        vec![(b"cl_packet".to_vec(), 1010)],
        "deferred packet event must reach handler"
    );
    assert_eq!(
        engine.cvars.variable_integer_value(b"developer"),
        1,
        "console event `set developer 1` must update cvar"
    );
    assert_eq!(
        *ping_hits.borrow(),
        vec![b"42".to_vec()],
        "registered CmdSystem callback `ping` must be invoked"
    );
    assert_eq!(
        handler.commands,
        vec![b"map q3tourney2".to_vec()],
        "unhandled console command must be forwarded to handler"
    );

    // Next frame with NoopEventHandler verifies timescale cvar integration.
    engine.cvars.set(b"timescale", b"0.5");
    let step2 = engine.run_frame(1036, &mut NoopEventHandler);
    assert_eq!(step2.raw_msec, 20, "second frame raw_msec should be 20 ms");
    assert_eq!(
        step2.msec, 10,
        "timescale 0.5 cvar must halve 20 ms frame to 10 ms"
    );
    assert_eq!(step2.com_frame_number, 2, "frame number increments to 2");
}
