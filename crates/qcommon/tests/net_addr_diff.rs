use ioq3_c_reference::net_ip as c;
use ioq3_qcommon::net::{NetAdr, NetAdrType};

fn kind_index(kind: NetAdrType) -> i32 {
    match kind {
        NetAdrType::Bad => 0,
        NetAdrType::Bot => 1,
        NetAdrType::Loopback => 2,
        NetAdrType::Broadcast => 3,
        NetAdrType::Ip => 4,
        NetAdrType::Ip6 => 5,
        NetAdrType::Multicast6 => 6,
        NetAdrType::Unspec => 7,
    }
}

fn ref_adr(a: &NetAdr) -> c::RefAdrSlice<'_> {
    c::RefAdrSlice {
        kind: kind_index(a.kind),
        ip: &a.ip,
        ip6: &a.ip6,
        port: a.port,
    }
}

fn mk(kind: NetAdrType, ip: [u8; 4], ip6: [u8; 16], port: u16) -> NetAdr {
    NetAdr {
        kind,
        ip,
        ip6,
        port,
        scope_id: 0,
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "differential matrix over address types, bytes, masks, ports and string formatting"
)]
fn net_compare_addr_matches_c() {
    let types = [
        NetAdrType::Bad,
        NetAdrType::Bot,
        NetAdrType::Loopback,
        NetAdrType::Broadcast,
        NetAdrType::Ip,
        NetAdrType::Ip6,
        NetAdrType::Multicast6,
        NetAdrType::Unspec,
    ];
    let v4s = [
        [127, 0, 0, 1],
        [127, 0, 0, 1],
        [192, 168, 1, 10],
        [192, 168, 2, 10],
        [10, 0, 0, 1],
    ];
    let v6s: [[u8; 16]; 4] = [
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
    ];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for &ta in &types {
        for &tb in &types {
            for (i, aip) in v4s.iter().enumerate() {
                for (j, bip) in v4s.iter().enumerate() {
                    let a = mk(ta, *aip, v6s[i % 4], 100 + u16::try_from(i).unwrap_or(0));
                    let b = mk(tb, *bip, v6s[j % 4], 100 + u16::try_from(j).unwrap_or(0));
                    let ra = ref_adr(&a);
                    let rb = ref_adr(&b);
                    for mask in [-5_i32, 0, 8, 16, 23, 24, 25, 31, 32, 64, 128, 200] {
                        cases += 1;
                        let r = NetAdr::compare_base_adr_mask(a, b, mask);
                        let cv = c::compare_base_mask(&ra, &rb, mask);
                        if r != cv {
                            diffs += 1;
                            eprintln!(
                                "DIFF base ta={} tb={} mask={mask}: rust={r} c={cv}",
                                kind_index(ta),
                                kind_index(tb)
                            );
                        }
                    }
                    cases += 1;
                    let r = NetAdr::compare_base_adr(a, b);
                    let cv = c::compare_base_mask(&ra, &rb, -1);
                    if r != cv {
                        diffs += 1;
                        eprintln!("DIFF base-full");
                    }
                    cases += 1;
                    let r = NetAdr::compare_adr(a, b);
                    let cv = c::compare_adr(&ra, &rb);
                    if r != cv {
                        diffs += 1;
                        eprintln!("DIFF adr");
                    }
                    cases += 1;
                    if a.is_local_address() != c::is_local(&ra) {
                        diffs += 1;
                        eprintln!("DIFF local");
                    }
                }
            }
        }
    }
    let lan_ips = [
        [10, 0, 0, 1],
        [10, 255, 255, 255],
        [172, 15, 0, 1],
        [172, 16, 0, 1],
        [172, 31, 255, 255],
        [172, 32, 0, 1],
        [192, 168, 0, 1],
        [192, 169, 0, 1],
        [127, 0, 0, 1],
        [8, 8, 8, 8],
    ];
    let lan_ip6s: [[u8; 16]; 6] = [
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfe, 0xbf, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
    ];
    for &kind in &types {
        for ip in lan_ips {
            for ip6 in lan_ip6s {
                let a = mk(kind, ip, ip6, 0);
                let ra = ref_adr(&a);
                cases += 1;
                if a.is_lan_address() != c::is_lan(&ra) {
                    diffs += 1;
                    eprintln!("DIFF is_lan kind={} {ip:?} {ip6:?}", kind_index(kind));
                }
            }
        }
    }
    for kind in [
        NetAdrType::Loopback,
        NetAdrType::Bot,
        NetAdrType::Ip,
        NetAdrType::Ip6,
    ] {
        for ip in v4s {
            for ip6 in v6s {
                for port in [0_u16, 1, 0x1234, 0xbeef] {
                    let a = mk(kind, ip, ip6, port);
                    let ra = ref_adr(&a);
                    cases += 1;
                    let r = a.adr_to_string();
                    let cv = c::adr_to_string(&ra, false);
                    if r.as_bytes() != cv.as_slice() {
                        diffs += 1;
                        eprintln!(
                            "DIFF to_string kind={}: rust={r:?} c={:?}",
                            kind_index(kind),
                            String::from_utf8_lossy(&cv)
                        );
                    }
                    cases += 1;
                    let r = a.adr_to_string_with_port();
                    let cv = c::adr_to_string(&ra, true);
                    if r.as_bytes() != cv.as_slice() {
                        diffs += 1;
                        eprintln!(
                            "DIFF to_string_port kind={}: rust={r:?} c={:?}",
                            kind_index(kind),
                            String::from_utf8_lossy(&cv)
                        );
                    }
                }
            }
        }
    }
    println!("net addr compare: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
