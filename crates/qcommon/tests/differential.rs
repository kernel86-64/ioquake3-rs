//! Differential tests: Rust port vs unmodified C reference for the first
//! qcommon vertical slice.

use ioq3_c_reference as c;
use ioq3_qcommon::huffman::{huff_compress, huff_decompress};
use ioq3_qcommon::md4;
use ioq3_qcommon::md5::Md5;
use ioq3_qcommon::msg::{self, Msg, UserCmd};

struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        u32::try_from(x >> 32).unwrap_or(0)
    }

    fn next_byte(&mut self) -> u8 {
        u8::try_from(self.next_u32() & 0xff).unwrap_or(0)
    }

    fn range(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.next_u32() % n }
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_byte());
        }
        out
    }
}

struct Report {
    cases: usize,
    diffs: usize,
}

impl Report {
    const fn new() -> Self {
        Self { cases: 0, diffs: 0 }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "test helper accepts both Copy and owned values for direct comparison"
    )]
    fn check<T: PartialEq + core::fmt::Debug>(&mut self, what: &str, rust: T, reference: T) {
        self.cases += 1;
        if rust != reference {
            self.diffs += 1;
            eprintln!("DIFF {what}: rust={rust:?} c={reference:?}");
        }
    }
}

fn corpus() -> Vec<Vec<u8>> {
    let mut rng = Rng::new(0x9e37_79b9_7f4a_7c15);
    let mut out = Vec::new();
    for s in [
        &b""[..],
        b"a",
        b"abc",
        b"message digest",
        b"abcdefghijklmnopqrstuvwxyz",
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
        b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
        b"Quake III Arena",
    ] {
        out.push(s.to_vec());
    }
    for len in 0..=140_usize {
        out.push(rng.bytes(len));
    }
    for len in [255_usize, 256, 511, 512, 1000, 4096, 8192] {
        out.push(rng.bytes(len));
    }
    out
}

#[test]
fn md4_and_block_checksum_match_c() {
    let mut report = Report::new();
    for (i, data) in corpus().iter().enumerate() {
        report.check(
            &format!("md4 digest case {i} len {}", data.len()),
            md4::md4_digest(data),
            c::md4_digest(data),
        );
        report.check(
            &format!("block checksum case {i} len {}", data.len()),
            md4::block_checksum(data),
            c::block_checksum(data),
        );
    }
    println!(
        "md4/block_checksum: {} comparisons, {} differences",
        report.cases, report.diffs
    );
    assert_eq!(
        report.diffs, 0,
        "differences={} cases={}",
        report.diffs, report.cases
    );
}

#[test]
fn md5_matches_c() {
    let mut report = Report::new();
    for (i, data) in corpus().iter().enumerate() {
        report.check(
            &format!("md5 whole case {i} len {}", data.len()),
            ioq3_qcommon::md5::md5(data),
            c::md5(data),
        );
        // Streamed in varying chunk sizes must equal the C digest.
        let mut ctx = Md5::new();
        let mut pos = 0_usize;
        let mut chunk = 1_usize;
        while pos < data.len() {
            let end = (pos + chunk).min(data.len());
            ctx.update(&data[pos..end]);
            pos = end;
            chunk = (chunk * 3) % 17 + 1;
        }
        report.check(
            &format!("md5 streamed case {i} len {}", data.len()),
            ctx.finalize(),
            c::md5(data),
        );
    }
    println!(
        "md5: {} comparisons, {} differences",
        report.cases, report.diffs
    );
    assert_eq!(
        report.diffs, 0,
        "differences={} cases={}",
        report.diffs, report.cases
    );
}

fn huff_case(report: &mut Report, label: &str, offset: usize, payload: &[u8]) -> bool {
    let maxsize = 65536_usize;
    let mut cbuf = vec![0_u8; maxsize];
    let mut rbuf = vec![0_u8; maxsize];
    cbuf[offset..offset + payload.len()].copy_from_slice(payload);
    rbuf[offset..offset + payload.len()].copy_from_slice(payload);
    let mut csize = offset + payload.len();
    let mut rsize = offset + payload.len();

    c::huff_compress(&mut cbuf, offset, &mut csize);
    rsize = huff_compress(&mut rbuf, offset, rsize);

    let trace = c::huff_compress_trace(payload);
    let maxoffset = i32::try_from(payload.len() << 3).unwrap_or(i32::MAX);
    let truncated = trace.last().is_some_and(|&bloc| bloc > maxoffset);
    if truncated {
        // C hits maxoffset and writes into an uninitialized `seq` byte; that
        // is source UB, not part of the parity contract.
        return false;
    }

    report.check(&format!("{label} compress cursize"), rsize, csize);
    if payload.is_empty() {
        report.check(&format!("{label} compress bytes"), &rbuf[..], &cbuf[..]);
        return true;
    }
    let defined_bits = trace.last().copied().unwrap_or(0);
    let defined_bytes = usize::try_from((defined_bits + 7) / 8).unwrap_or(0);
    report.check(
        &format!("{label} compress defined bytes"),
        &rbuf[offset..offset + defined_bytes],
        &cbuf[offset..offset + defined_bytes],
    );
    report.check(
        &format!("{label} compress prefix"),
        &rbuf[..offset],
        &cbuf[..offset],
    );

    // Feed the exact same compressed bytes (from C) into both decompressors.
    let mut cdec = cbuf.clone();
    let mut rdec = cbuf.clone();
    let mut cdec_size = csize;
    let mut rdec_size = rsize;
    rdec_size = huff_decompress(&mut rdec, maxsize, offset, rdec_size);
    c::huff_decompress(&mut cdec, offset, &mut cdec_size);
    report.check(&format!("{label} decompress cursize"), rdec_size, cdec_size);
    report.check(&format!("{label} decompress bytes"), &rdec[..], &cdec[..]);
    if !payload.is_empty() {
        report.check(
            &format!("{label} roundtrip payload"),
            &rdec[offset..offset + payload.len()],
            payload,
        );
    }
    true
}

fn huff_payloads() -> Vec<(String, Vec<u8>)> {
    let mut rng = Rng::new(0x1234_5678_9abc_def0);
    let mut out = Vec::new();
    let text = b"the quick brown fox jumps over the lazy dog 0123456789";
    for len in [
        1_usize, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 100, 200, 333, 500, 1000,
    ] {
        out.push((format!("zero len{len}"), vec![0_u8; len]));
        out.push((format!("a len{len}"), vec![b'a'; len]));
        out.push((
            format!("abc len{len}"),
            (0..len).map(|i| b"abc"[i % 3]).collect(),
        ));
        out.push((
            format!("text len{len}"),
            (0..len).map(|i| text[i % text.len()]).collect(),
        ));
        for alphabet in [2_u32, 4, 16, 64] {
            out.push((
                format!("alpha{alphabet} len{len}"),
                (0..len)
                    .map(|_| u8::try_from(rng.range(alphabet)).unwrap_or(0))
                    .collect(),
            ));
        }
    }
    out
}

#[test]
fn huffman_matches_c() {
    let mut report = Report::new();
    let mut total_cases = 0_usize;
    let mut skipped_ub = 0_usize;
    total_cases += 1;
    let _ = huff_case(&mut report, "empty off0", 0, &[]);
    total_cases += 1;
    let _ = huff_case(&mut report, "empty off12", 12, &[]);
    let payloads = huff_payloads();
    for offset in [0_usize, 4, 12] {
        for (name, payload) in &payloads {
            total_cases += 1;
            if !huff_case(&mut report, &format!("{name} off{offset}"), offset, payload) {
                skipped_ub += 1;
            }
        }
    }
    println!(
        "huffman: {} input cases ({} skipped: C UB truncation), {} field comparisons, {} differences",
        total_cases, skipped_ub, report.cases, report.diffs
    );
    assert_eq!(
        report.diffs, 0,
        "differences={} cases={}",
        report.diffs, report.cases
    );
}

fn compare_msg_state(report: &mut Report, label: &str, rust: &Msg, reference: &c::RefMsg) {
    report.check(
        &format!("{label} maxsize"),
        rust.maxsize(),
        i32::try_from(reference.maxsize()).unwrap_or(i32::MAX),
    );
    report.check(
        &format!("{label} cursize"),
        rust.cursize(),
        i32::try_from(reference.cursize()).unwrap_or(i32::MAX),
    );
    report.check(
        &format!("{label} readcount"),
        rust.readcount(),
        reference.readcount(),
    );
    report.check(&format!("{label} bit"), rust.bit(), reference.bit());
    report.check(
        &format!("{label} overflowed"),
        rust.overflowed(),
        reference.overflowed(),
    );
    report.check(&format!("{label} oob"), rust.oob(), reference.oob());
    report.check(&format!("{label} data"), rust.data(), reference.data());
}

fn write_bits_both(
    report: &mut Report,
    label: &str,
    r: &mut Msg,
    cr: &mut c::RefMsg,
    value: i32,
    bits: i32,
) {
    let ok = r.write_bits(value, bits).is_ok();
    cr.write_bits(value, bits);
    report.check(&format!("{label} write_bits ok"), ok, true);
}

fn read_bits_both(
    report: &mut Report,
    label: &str,
    r: &mut Msg,
    cr: &mut c::RefMsg,
    bits: i32,
) -> i32 {
    let rv = match r.read_bits(bits) {
        Ok(v) => v,
        Err(e) => panic!("rust read_bits error: {e}"),
    };
    let cv = cr.read_bits(bits);
    report.check(&format!("{label} read_bits"), rv, cv);
    rv
}

fn to_c_usercmd(u: &UserCmd) -> c::CUserCmd {
    c::CUserCmd {
        server_time: u.server_time,
        angles: u.angles,
        buttons: u.buttons,
        weapon: u.weapon,
        forward_move: u.forward_move,
        right_move: u.right_move,
        up_move: u.up_move,
    }
}

fn from_c_usercmd(u: &c::CUserCmd) -> UserCmd {
    UserCmd {
        server_time: u.server_time,
        angles: u.angles,
        buttons: u.buttons,
        weapon: u.weapon,
        forward_move: u.forward_move,
        right_move: u.right_move,
        up_move: u.up_move,
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one differential scenario covering the non-delta MSG surface"
)]
fn msg_non_delta_matches_c() {
    let mut report = Report::new();
    let mut rng = Rng::new(0xdead_beef_cafe_f00d);

    // In-band writes of numbers, strings, angles, and mixed bit widths.
    for maxsize in [0_usize, 4, 16, 64, 1024] {
        let mut r = Msg::new(maxsize);
        let mut cr = c::RefMsg::new(maxsize, false);
        compare_msg_state(&mut report, &format!("init max{maxsize}"), &r, &cr);
        if maxsize > 0 {
            write_bits_both(&mut report, "w8", &mut r, &mut cr, 0xab, 8);
            compare_msg_state(&mut report, "after w8", &r, &cr);
        }
        r.write_byte(0x42);
        cr.write_byte(0x42);
        r.write_char(-7);
        cr.write_char(-7);
        r.write_short(-1234);
        cr.write_short(-1234);
        r.write_long(0x1234_5678);
        cr.write_long(0x1234_5678);
        r.write_float(1.5_f32);
        cr.write_float(1.5_f32);
        r.write_string_bytes(b"hello%world\xff");
        cr.write_string(b"hello%world\xff");
        compare_msg_state(&mut report, &format!("writes max{maxsize}"), &r, &cr);
    }

    // Bit-width matrix in-band.
    let mut r = Msg::new(2048);
    let mut cr = c::RefMsg::new(2048, false);
    for bits in [1_i32, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 24, 31, 32] {
        for _ in 0..5 {
            let value = rng.next_u32().cast_signed();
            write_bits_both(
                &mut report,
                &format!("bits{bits}"),
                &mut r,
                &mut cr,
                value,
                bits,
            );
            compare_msg_state(&mut report, &format!("state bits{bits}"), &r, &cr);
        }
    }
    r.write_angle16(90.0);
    cr.write_angle16(90.0);
    r.write_angle16(-45.5);
    cr.write_angle16(-45.5);
    r.write_big_string("big%string");
    cr.write_bigstring(b"big%string");
    let raw = b"\x00\x01\x7f\x80\xff";
    r.write_data(raw);
    cr.write_data(raw);
    compare_msg_state(&mut report, "mixed writes", &r, &cr);

    // Read everything back in both implementations.
    r.begin_reading();
    cr.begin_reading();
    for bits in [1_i32, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 24, 31, 32] {
        for _ in 0..5 {
            read_bits_both(&mut report, &format!("rb{bits}"), &mut r, &mut cr, bits);
            compare_msg_state(&mut report, &format!("rstate bits{bits}"), &r, &cr);
        }
    }
    report.check("read angle16 a", r.read_angle16(), cr.read_angle16());
    report.check("read angle16 b", r.read_angle16(), cr.read_angle16());
    report.check(
        "read bigstring",
        r.read_big_string().as_bytes().to_vec(),
        cr.read_bigstring(),
    );
    let mut rout = [0_u8; 5];
    let mut cout = [0_u8; 5];
    r.read_data(&mut rout);
    cr.read_data(&mut cout);
    report.check("read data", rout, cout);

    // Strings and line strings, including sanitization and boundary.
    for s in [
        &b"simple"[..],
        b"with%percent",
        b"high\x80\xffbytes",
        b"line1\nline2",
        b"",
    ] {
        for (label, stop_line) in [("string", false), ("line", true)] {
            let mut rm = Msg::new(4096);
            let mut cm = c::RefMsg::new(4096, false);
            rm.write_data(s);
            cm.write_data(s);
            rm.write_data(&[0]);
            cm.write_data(&[0]);
            rm.begin_reading();
            cm.begin_reading();
            if stop_line {
                report.check(
                    &format!("read_{label} {s:?}"),
                    rm.read_string_line().into_bytes(),
                    cm.read_string_line(),
                );
            } else {
                report.check(
                    &format!("read_{label} {s:?}"),
                    rm.read_string().into_bytes(),
                    cm.read_string(),
                );
            }
            compare_msg_state(&mut report, &format!("read_{label} state"), &rm, &cm);
        }
    }

    // OOB writes and reads.
    let mut ro = Msg::new_oob(64);
    let mut cro = c::RefMsg::new(64, true);
    ro.write_byte(0x12);
    cro.write_byte(0x12);
    ro.write_short(-2000);
    cro.write_short(-2000);
    ro.write_long(-123_456_789);
    cro.write_long(-123_456_789);
    ro.write_float(-2.25_f32);
    cro.write_float(-2.25_f32);
    ro.write_string_bytes(b"oob%text\xff");
    cro.write_string(b"oob%text\xff");
    ro.write_angle16(180.0);
    cro.write_angle16(180.0);
    compare_msg_state(&mut report, "oob writes", &ro, &cro);
    ro.begin_reading_oob();
    cro.begin_reading_oob();
    report.check("oob read byte", ro.read_byte(), cro.read_byte());
    report.check("oob read short", ro.read_short(), cro.read_short());
    report.check("oob read long", ro.read_long(), cro.read_long());
    report.check(
        "oob read float",
        ro.read_float().to_bits(),
        cro.read_float().to_bits(),
    );
    report.check(
        "oob read string",
        ro.read_string().into_bytes(),
        cro.read_string(),
    );
    report.check(
        "oob read angle16",
        ro.read_angle16().to_bits(),
        cro.read_angle16().to_bits(),
    );
    compare_msg_state(&mut report, "oob read state", &ro, &cro);

    // Lookahead must not consume input.
    let mut rl = Msg::new(16);
    let mut cl = c::RefMsg::new(16, false);
    rl.write_data(&[1, 2, 3]);
    cl.write_data(&[1, 2, 3]);
    rl.begin_reading();
    cl.begin_reading();
    report.check("lookahead first", rl.lookahead_byte(), cl.lookahead_byte());
    report.check("lookahead after", rl.lookahead_byte(), cl.lookahead_byte());
    report.check("lookahead byte", rl.read_byte(), cl.read_byte());
    compare_msg_state(&mut report, "lookahead state", &rl, &cl);

    // Hash key corpus.
    for s in [
        &b""[..],
        b"abc",
        b"a%b",
        b"hello world",
        b"\x80\xff%",
        b"0123456789abcdef",
    ] {
        for maxlen in [-1_i32, 0, 1, 2, 4, 8, 100] {
            report.check(
                &format!("hash_key {s:?} max {maxlen}"),
                msg::hash_key(s, maxlen),
                c::hash_key(s, maxlen),
            );
        }
    }

    // Usercmd deltas.
    let mut rng = Rng::new(0xfeed_face_1234_5678);
    for i in 0..200 {
        let mut from = UserCmd {
            server_time: i32::try_from(rng.range(100_000)).unwrap_or(0) - 50_000,
            angles: [
                rng.next_u32().cast_signed(),
                rng.next_u32().cast_signed(),
                rng.next_u32().cast_signed(),
            ],
            buttons: rng.next_u32().cast_signed(),
            weapon: rng.next_byte(),
            forward_move: i8::from_ne_bytes([rng.next_byte()]),
            right_move: i8::from_ne_bytes([rng.next_byte()]),
            up_move: i8::from_ne_bytes([rng.next_byte()]),
        };
        let mut to = UserCmd {
            server_time: from.server_time + i32::try_from(rng.range(600)).unwrap_or(0) - 100,
            angles: from.angles,
            buttons: from.buttons,
            weapon: from.weapon,
            forward_move: from.forward_move,
            right_move: from.right_move,
            up_move: from.up_move,
        };
        if i % 7 != 0 {
            if rng.range(2) == 0 {
                to.angles[usize::try_from(rng.range(3)).unwrap_or(0)] ^=
                    rng.next_u32().cast_signed();
            }
            if rng.range(2) == 0 {
                to.buttons ^= rng.next_u32().cast_signed();
            }
            if rng.range(2) == 0 {
                to.weapon = rng.next_byte();
            }
            if rng.range(2) == 0 {
                to.forward_move = i8::from_ne_bytes([rng.next_byte()]);
            }
            if rng.range(2) == 0 {
                to.right_move = i8::from_ne_bytes([rng.next_byte()]);
            }
            if rng.range(2) == 0 {
                to.up_move = i8::from_ne_bytes([rng.next_byte()]);
            }
        }
        if i % 20 == 0 {
            to.forward_move = i8::MIN;
            to.right_move = i8::MIN;
            to.up_move = i8::MIN;
        }
        let key = rng.next_u32().cast_signed();
        let mut rm = Msg::new(256);
        let mut cm = c::RefMsg::new(256, false);
        rm.write_delta_usercmd_key(key, &from, &to);
        let cfrom = to_c_usercmd(&from);
        let cto = to_c_usercmd(&to);
        cm.write_delta_usercmd_key(key, &cfrom, &cto);
        compare_msg_state(&mut report, &format!("usercmd write {i}"), &rm, &cm);
        rm.begin_reading();
        cm.begin_reading();
        let mut rto = UserCmd::default();
        let mut cto2 = c::CUserCmd::default();
        rm.read_delta_usercmd_key(key, &from, &mut rto);
        cm.read_delta_usercmd_key(key, &cfrom, &mut cto2);
        report.check(&format!("usercmd read {i}"), rto, from_c_usercmd(&cto2));
        compare_msg_state(&mut report, &format!("usercmd read state {i}"), &rm, &cm);
        let _ = &mut from;
    }

    // Truncated reads and overflow flags.
    let mut rt = Msg::new_oob(3);
    let mut ct = c::RefMsg::new(3, true);
    rt.begin_reading_oob();
    ct.begin_reading_oob();
    report.check("empty oob read byte", rt.read_byte(), ct.read_byte());
    report.check("empty oob read long", rt.read_long(), ct.read_long());
    rt.write_long(1);
    ct.write_long(1);
    compare_msg_state(&mut report, "oob overflow", &rt, &ct);
    rt.write_string("ignored");
    ct.write_string(b"ignored");
    compare_msg_state(&mut report, "oob overflow2", &rt, &ct);

    // Rust-side error paths (C aborts via Com_Error, so not differentially run).
    let mut e = Msg::new(16);
    assert_eq!(
        e.write_bits(0, 0),
        Err(msg::MsgError::BadBits(0)),
        "bad bits 0"
    );
    assert_eq!(
        e.write_bits(0, 33),
        Err(msg::MsgError::BadBits(33)),
        "bad bits 33"
    );
    assert_eq!(
        e.write_bits(0, -32),
        Err(msg::MsgError::BadBits(-32)),
        "bad bits -32"
    );
    let mut eo = Msg::new_oob(16);
    assert_eq!(
        eo.write_bits(0, 12),
        Err(msg::MsgError::UnsupportedOobBits(12)),
        "oob bits 12"
    );

    println!(
        "msg/hash/usercmd: {} comparisons, {} differences",
        report.cases, report.diffs
    );
    assert_eq!(
        report.diffs, 0,
        "differences={} cases={}",
        report.diffs, report.cases
    );
}
