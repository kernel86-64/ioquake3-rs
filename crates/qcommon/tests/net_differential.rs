//! Differential tests: Rust netchan vs unmodified C `net_chan.c`.

use ioq3_c_reference::net as c;
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::net::{FRAGMENT_SIZE, MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};

struct Report {
    cases: usize,
    diffs: usize,
}
impl Report {
    const fn new() -> Self {
        Self { cases: 0, diffs: 0 }
    }
    #[expect(clippy::needless_pass_by_value, reason = "test helper compares values")]
    fn eq<T: PartialEq + core::fmt::Debug>(&mut self, what: &str, a: T, b: T) {
        self.cases += 1;
        if a != b {
            self.diffs += 1;
            if self.diffs <= 30 {
                eprintln!("DIFF {what}: rust={a:?} c={b:?}");
            }
        }
    }
    fn finish(self, name: &str) {
        println!(
            "{name}: {} comparisons, {} differences",
            self.cases, self.diffs
        );
        assert_eq!(
            self.diffs, 0,
            "{name}: differences={} cases={}",
            self.diffs, self.cases
        );
    }
}

fn adr() -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip: [127, 0, 0, 1],
        ip6: [0; 16],
        port: 1234,
        scope_id: 0,
    }
}

fn compare_chan(rep: &mut Report, label: &str, r: &NetChan, c: &c::Chan) {
    let s = r.stats();
    rep.eq(&format!("{label} dropped"), r.dropped, c.dropped());
    rep.eq(&format!("{label} dropped stats"), s.dropped, c.dropped());
    rep.eq(
        &format!("{label} incoming"),
        r.incoming_sequence,
        c.incoming(),
    );
    rep.eq(
        &format!("{label} outgoing"),
        r.outgoing_sequence,
        c.outgoing(),
    );
    rep.eq(
        &format!("{label} frag seq"),
        r.fragment_sequence,
        c.fragment_sequence(),
    );
    rep.eq(
        &format!("{label} frag len"),
        r.fragment_length,
        c.fragment_length(),
    );
    rep.eq(
        &format!("{label} unsent fragments"),
        r.unsent_fragments,
        c.unsent_fragments(),
    );
    rep.eq(
        &format!("{label} unsent start"),
        r.unsent_fragment_start,
        c.unsent_fragment_start(),
    );
    rep.eq(
        &format!("{label} unsent len"),
        r.unsent_length,
        c.unsent_length(),
    );
    rep.eq(
        &format!("{label} last time"),
        r.last_sent_time,
        c.last_sent_time(),
    );
    rep.eq(
        &format!("{label} last size"),
        r.last_sent_size,
        c.last_sent_size(),
    );
    rep.eq(&format!("{label} challenge"), r.challenge, c.challenge());
    rep.eq(&format!("{label} qport"), r.qport, c.qport());
    rep.eq(
        &format!("{label} sock"),
        i32::from(matches!(r.sock, NetSrc::Server)),
        c.sock(),
    );
    rep.eq(&format!("{label} compat"), r.compat, c.compat());
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add(u8::try_from(i % 251).unwrap_or(0)))
        .collect()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering netchan tx/rx/fragments"
)]
fn netchan_matches_c() {
    let mut rep = Report::new();
    c::init(1234);
    let mut time = 1000_i32;

    // Transmit (non-fragmented and fragmented) across sock/compat/length combos.
    for &(sock_name, sock_c, sock_r) in &[
        ("client", 0_i32, NetSrc::Client),
        ("server", 1, NetSrc::Server),
    ] {
        for compat in [false, true] {
            for len in [
                0_usize, 1, 4, 10, 11, 100, 1299, 1300, 1301, 2599, 2600, 5000, 16384,
            ] {
                c::clear_capture();
                c::set_time(time);
                let mut cc = c::Chan::new();
                cc.setup(sock_c, 1234, 0x1234_5678, compat);
                let mut rc = NetChan::new();
                rc.setup(sock_r, adr(), 1234, 0x1234_5678, compat);
                let data = pattern(len, 7);
                let mut cap: Vec<Vec<u8>> = Vec::new();
                cc.transmit(&data);
                let max_packets = 20;
                rc.transmit(len, &data, time, &mut |_s, b, _a| cap.push(b.to_vec()))
                    .unwrap_or_else(|e| panic!("{e}"));
                let mut steps = 0;
                while cc.unsent_fragments() && steps < max_packets {
                    time += 17;
                    c::set_time(time);
                    cc.transmit_next();
                    rc.transmit_next_fragment(time, &mut |_s, b, _a| cap.push(b.to_vec()));
                    steps += 1;
                }
                rep.eq(
                    &format!("capture sock{sock_name} compat{compat} len{len}"),
                    cap,
                    c::capture(),
                );
                compare_chan(
                    &mut rep,
                    &format!("tx {sock_name} c{compat} l{len}"),
                    &rc,
                    &cc,
                );
            }
        }
    }

    // Process paired client->server and server->client packets (non-fragmented).
    for &(tx_sock_c, tx_sock_r, rx_sock_c, rx_sock_r) in &[
        (0_i32, NetSrc::Client, 1_i32, NetSrc::Server),
        (1, NetSrc::Server, 0, NetSrc::Client),
    ] {
        for compat in [false, true] {
            for len in [0_usize, 4, 10, 100, 1299] {
                let data = pattern(len, 11);
                c::clear_capture();
                c::set_time(time);
                let mut c_tx = c::Chan::new();
                c_tx.setup(tx_sock_c, 1234, 0x1122_3344, compat);
                let mut r_tx = NetChan::new();
                r_tx.setup(tx_sock_r, adr(), 1234, 0x1122_3344, compat);
                let mut c_pkts = Vec::new();
                let mut r_pkts = Vec::new();
                c_tx.transmit(&data);
                r_tx.transmit(len, &data, time, &mut |_s, b, _a| r_pkts.push(b.to_vec()))
                    .unwrap_or_else(|e| panic!("{e}"));
                c_pkts.extend(c::capture());
                for _ in 0..2 {
                    let mut c_rx = c::Chan::new();
                    c_rx.setup(rx_sock_c, 1234, 0x1122_3344, compat);
                    let mut r_rx = NetChan::new();
                    r_rx.setup(rx_sock_r, adr(), 1234, 0x1122_3344, compat);
                    let cp = c_pkts.first().cloned().unwrap_or_default();
                    let rp = r_pkts.first().cloned().unwrap_or_default();
                    let (cok, cout, ccursize, cread, cbit, coob) = c_rx.process(&cp);
                    let mut rm = Msg::from_packet(&rp, 32_768);
                    let rok = r_rx.process(&mut rm);
                    rep.eq(&format!("rx ok {rx_sock_c} c{compat} l{len}"), rok, cok);
                    rep.eq("rx cursize", rm.cursize(), ccursize);
                    rep.eq("rx readcount", rm.readcount(), cread);
                    rep.eq("rx bit", rm.bit(), cbit);
                    rep.eq("rx oob", rm.oob(), coob);
                    let rdata = rm
                        .data()
                        .get(..usize::try_from(ccursize.max(0)).unwrap_or(0))
                        .unwrap_or(&[])
                        .to_vec();
                    rep.eq(
                        &format!("rx data {rx_sock_c} c{compat} l{len}"),
                        rdata,
                        cout,
                    );
                    compare_chan(
                        &mut rep,
                        &format!("rx {rx_sock_c} c{compat} l{len}"),
                        &r_rx,
                        &c_rx,
                    );
                }
            }
        }
    }

    // Fragmented receive + sequence checks + drop/duplicate/checksum paths.
    for len in [1300_usize, 1301, 2600, 5000, 16384] {
        for compat in [false, true] {
            let data = pattern(len, 23);
            let mut c_tx = c::Chan::new();
            c_tx.setup(0, 1234, 0x5566_7788, compat);
            let mut r_tx = NetChan::new();
            r_tx.setup(NetSrc::Client, adr(), 1234, 0x5566_7788, compat);
            let mut c_pkts = Vec::new();
            let mut r_pkts = Vec::new();
            c::clear_capture();
            c_tx.transmit(&data);
            c_pkts.extend(c::capture());
            c::clear_capture();
            r_tx.transmit(len, &data, time, &mut |_s, b, _a| r_pkts.push(b.to_vec()))
                .unwrap_or_else(|e| panic!("{e}"));
            let mut steps = 0;
            while c_tx.unsent_fragments() && steps < 30 {
                c::set_time(time);
                c_tx.transmit_next();
                r_tx.transmit_next_fragment(time, &mut |_s, b, _a| r_pkts.push(b.to_vec()));
                c_pkts.extend(c::capture());
                c::clear_capture();
                steps += 1;
            }
            rep.eq(
                &format!("frag count {len} c{compat}"),
                r_pkts.len(),
                c_pkts.len(),
            );
            let mut c_rx = c::Chan::new();
            c_rx.setup(1, 1234, 0x5566_7788, compat);
            let mut r_rx = NetChan::new();
            r_rx.setup(NetSrc::Server, adr(), 1234, 0x5566_7788, compat);
            for (i, (cp, rp)) in c_pkts.iter().zip(r_pkts.iter()).enumerate() {
                rep.eq(&format!("frag pkt {len} c{compat} {i}"), rp, cp);
                let (cok, cout, ccursize, cread, cbit, coob) = c_rx.process(cp);
                let mut rm = Msg::from_packet(rp, 32_768);
                let rok = r_rx.process(&mut rm);
                rep.eq(&format!("frag rx ok {len} c{compat} {i}"), rok, cok);
                rep.eq(
                    &format!("frag rx cursize {len} c{compat} {i}"),
                    rm.cursize(),
                    ccursize,
                );
                rep.eq(
                    &format!("frag rx readcount {len} c{compat} {i}"),
                    rm.readcount(),
                    cread,
                );
                rep.eq(&format!("frag rx bit {len} c{compat} {i}"), rm.bit(), cbit);
                rep.eq(&format!("frag rx oob {len} c{compat} {i}"), rm.oob(), coob);
                let rdata = rm
                    .data()
                    .get(..usize::try_from(ccursize.max(0)).unwrap_or(0))
                    .unwrap_or(&[])
                    .to_vec();
                rep.eq(&format!("frag rx data {len} c{compat} {i}"), rdata, cout);
                compare_chan(
                    &mut rep,
                    &format!("frag rx state {len} c{compat} {i}"),
                    &r_rx,
                    &c_rx,
                );
            }
            // replay final packet: should be dropped as out of order
            if let Some(last) = c_pkts.last().cloned() {
                let mut cc = c::Chan::new();
                cc.setup(1, 1234, 0x5566_7788, compat);
                let mut rc = NetChan::new();
                rc.setup(NetSrc::Server, adr(), 1234, 0x5566_7788, compat);
                let _ = cc.process(&last);
                let mut rm = Msg::from_packet(&last, 32_768);
                let _ = rc.process(&mut rm);
                let (cok, _, _, _, _, _) = cc.process(&last);
                let mut rm2 = Msg::from_packet(&last, 32_768);
                let rok = rc.process(&mut rm2);
                rep.eq(&format!("replay {len} c{compat}"), rok, cok);
                compare_chan(&mut rep, &format!("replay state {len} c{compat}"), &rc, &cc);
            }
        }
    }

    // Bad checksum rejection.
    let data = pattern(50, 5);
    let mut c_tx = c::Chan::new();
    c_tx.setup(0, 1234, 0x0102_0304, false);
    c::clear_capture();
    c_tx.transmit(&data);
    let mut pkt = c::capture().first().cloned().unwrap_or_default();
    if pkt.get(8).is_some() {
        pkt[8] ^= 0xff;
    }
    let mut cc = c::Chan::new();
    cc.setup(1, 1234, 0x0102_0304, false);
    let mut rc = NetChan::new();
    rc.setup(NetSrc::Server, adr(), 1234, 0x0102_0304, false);
    let (cok, _, _, _, _, _) = cc.process(&pkt);
    let mut rm = Msg::from_packet(&pkt, 32_768);
    let rok = rc.process(&mut rm);
    rep.eq("bad checksum", rok, cok);
    compare_chan(&mut rep, "bad checksum state", &rc, &cc);

    rep.finish("netchan");
    let _ = FRAGMENT_SIZE;
    let _ = MAX_MSGLEN;
}
