#![expect(
    clippy::similar_names,
    clippy::map_unwrap_or,
    clippy::redundant_clone,
    clippy::useless_conversion,
    reason = "differential test harness keeps C-style names and direct values for clarity"
)]

//! Differential tests: Rust `q_shared` port vs unmodified C `q_shared.c`.

use ioq3_c_reference::q_shared as c;
use ioq3_qcommon::q_shared as r;

struct Report {
    cases: usize,
    diffs: usize,
}
impl Report {
    const fn new() -> Self {
        Self { cases: 0, diffs: 0 }
    }
    #[expect(clippy::needless_pass_by_value, reason = "test comparison helper")]
    fn eq<T: PartialEq + core::fmt::Debug>(&mut self, what: &str, a: T, b: T) {
        self.cases += 1;
        if a != b {
            self.diffs += 1;
            if self.diffs <= 20 {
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

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single scenario covering q_shared string/path/info/parser surface"
)]
fn q_shared_strings_and_paths_match_c() {
    let mut rep = Report::new();
    // colortest + clamp
    for s in [
        &b""[..],
        b"^",
        b"^1",
        b"^a",
        b"^Z",
        b"^ ",
        b"x1",
        b"^_",
        b"\xff^1",
    ] {
        rep.eq(
            &format!("is_color {s:?}"),
            r::q_is_color_string(Some(s)),
            c::is_color_string(Some(s)),
        );
    }
    rep.eq(
        "is_color none",
        r::q_is_color_string(None),
        c::is_color_string(None),
    );
    for (mi, ma, v) in [
        (-1.0_f32, 1.0, 0.5),
        (0.0, 1.0, -2.0),
        (0.0, 1.0, 2.0),
        (-0.0, 1.0, 0.0),
    ] {
        rep.eq(
            "clamp",
            r::com_clamp(mi, ma, v).to_bits(),
            c::clamp(mi, ma, v).to_bits(),
        );
    }
    // path helpers
    for p in [
        &b""[..],
        b"models/foo/bar.md3",
        b"bar.md3",
        b"/foo/bar",
        b"foo.bar/baz",
        b"foo.tar.gz",
        b".hidden",
    ] {
        rep.eq(
            &format!("skip_path {p:?}"),
            r::com_skip_path(p).to_vec(),
            c::skip_path(p),
        );
        rep.eq(
            &format!("get_ext {p:?}"),
            r::com_get_extension(p).to_vec(),
            c::get_extension(p),
        );
        for destsize in [1_usize, 4, 10, 32] {
            let mut cb = vec![0xAA_u8; destsize];
            let mut rb = vec![0xAA_u8; destsize];
            c::strip_extension(p, &mut cb);
            let _ = r::com_strip_extension_into(p, &mut rb);
            rep.eq(&format!("strip {p:?} size{destsize}"), rb, cb);
        }
        for ext in [&b"[.]md3"[..], b"md3", b"", b".gz", b"GZ"] {
            rep.eq(
                &format!("cmp_ext {p:?} {ext:?}"),
                r::com_compare_extension(p, ext),
                c::compare_extension(p, ext),
            );
        }
        for ext in [&b".md3"[..], b".txt"] {
            let mut cb = p.to_vec();
            cb.push(0);
            let mut rb = p.to_vec();
            rb.push(0);
            c::default_extension(&mut cb, ext);
            let _ = r::com_default_extension(&mut rb, ext);
            rep.eq(&format!("default_ext {p:?} {ext:?}"), rb, cb);
        }
    }
    // byte order
    for l in [0_i16, 1, -1, 0x1234, -0x1234, i16::MIN, i16::MAX] {
        rep.eq("short_swap", r::short_swap(l), c::short_swap(l));
        rep.eq("short_no_swap", r::short_no_swap(l), c::short_no_swap(l));
    }
    for l in [0_i32, 1, -1, 0x1234_5678, -0x1234_5678, i32::MIN, i32::MAX] {
        rep.eq("long_swap", r::long_swap(l), c::long_swap(l));
        rep.eq("long_no_swap", r::long_no_swap(l), c::long_no_swap(l));
        rep.eq(
            "float_swap",
            r::float_swap(f32::from_bits(l.cast_unsigned())).to_bits(),
            c::float_swap(f32::from_bits(l.cast_unsigned())).to_bits(),
        );
        rep.eq(
            "float_no_swap",
            r::float_no_swap(f32::from_bits(l.cast_unsigned())).to_bits(),
            c::float_no_swap(f32::from_bits(l.cast_unsigned())).to_bits(),
        );
    }
    let bytes = [1_u8, 2, 3, 4, 5, 6, 7, 8];
    rep.eq(
        "long64_swap",
        r::long64_swap(r::QInt64 { bytes }).bytes,
        c::long64_swap(bytes),
    );
    rep.eq(
        "long64_no_swap",
        r::long64_no_swap(r::QInt64 { bytes }).bytes,
        c::long64_no_swap(bytes),
    );
    let mut rd = [0_u8; 4];
    let mut cd = [0_u8; 4];
    r::copy_long_swap(&mut rd, &bytes);
    c::copy_long_swap(&mut cd, &bytes);
    rep.eq("copy_long_swap", rd, cd);
    let mut rd2 = [0_u8; 2];
    let mut cd2 = [0_u8; 2];
    r::copy_short_swap(&mut rd2, &bytes);
    c::copy_short_swap(&mut cd2, &bytes);
    rep.eq("copy_short_swap", rd2, cd2);

    // char classes / numbers / comparisons / strings
    for ch in [
        -1_i32, 0, 0x1f, 0x20, 0x30, 0x41, 0x5a, 0x61, 0x7a, 0x7e, 0x7f, 0x80, 255,
    ] {
        rep.eq("isprint", r::q_isprint(ch), c::isprint(ch));
        rep.eq("islower", r::q_islower(ch), c::islower(ch));
        rep.eq("isupper", r::q_isupper(ch), c::isupper(ch));
        rep.eq("isalpha", r::q_isalpha(ch), c::isalpha(ch));
    }
    for s in [
        &b""[..],
        b"0",
        b"123",
        b"-12.5e2",
        b" 1.5",
        b"abc",
        b"1abc",
        b"nan",
        b"inf",
    ] {
        rep.eq(
            &format!("isanumber {s:?}"),
            r::q_isanumber(s),
            c::isanumber(s),
        );
    }
    for f in [
        0.0_f32,
        -0.0,
        1.0,
        -1.0,
        1.5,
        -1.5,
        12345.0,
        f32::NAN,
        f32::INFINITY,
    ] {
        rep.eq(
            &format!("isintegral {f}"),
            r::q_isintegral(f),
            c::isintegral(f),
        );
    }
    for (a, b) in [
        (&b"abc"[..], &b"ABC"[..]),
        (b"abc", b"abd"),
        (b"", b""),
        (b"a", b"B"),
        (b"\x80", b"a"),
        (b"hello", b"HELLOworld"),
    ] {
        for n in [0_i32, 1, 2, 3, 99] {
            rep.eq(
                &format!("stricmpn {a:?} {b:?} {n}"),
                r::q_stricmpn(Some(a), Some(b), n),
                c::stricmpn(a, b, n),
            );
            rep.eq(
                &format!("strncmp {a:?} {b:?} {n}"),
                r::q_strncmp(a, b, n),
                c::strncmp(a, b, n),
            );
        }
        rep.eq(
            &format!("stricmp {a:?} {b:?}"),
            r::q_stricmp(Some(a), Some(b)),
            c::stricmp(a, b),
        );
    }
    rep.eq("stricmp none", r::q_stricmp(None, None), -1);
    for s in [&b"Hello World"[..], b"^1RED^7", b"MiXeD\xff"] {
        let mut rb = s.to_vec();
        rb.push(0);
        let mut cb = s.to_vec();
        cb.push(0);
        r::q_strlwr(&mut rb);
        c::strlwr(&mut cb);
        rep.eq(&format!("strlwr {s:?}"), rb, cb);
        let mut rb = s.to_vec();
        rb.push(0);
        let mut cb = s.to_vec();
        cb.push(0);
        r::q_strupr(&mut rb);
        c::strupr(&mut cb);
        rep.eq(&format!("strupr {s:?}"), rb, cb);
    }
    for (s, find) in [
        (&b"Hello World"[..], &b"world"[..]),
        (b"abc", b""),
        (b"abc", b"d"),
        (b"aaaa", b"aa"),
        (b"", b"a"),
    ] {
        let rv = r::q_stristr(s, find)
            .map(|suf| i32::try_from(s.len() - suf.len()).unwrap_or(-1))
            .unwrap_or(-1);
        rep.eq(&format!("stristr {s:?} {find:?}"), rv, c::stristr(s, find));
    }
    let mut rb = vec![0xAA_u8; 8];
    let mut cb = vec![0xAA_u8; 8];
    c::strncpyz(&mut cb, b"abcdef");
    let _ = r::q_strncpyz_into(b"abcdef", &mut rb);
    rep.eq("strncpyz trunc", rb, cb);
    let mut rb = vec![0xAA_u8; 16];
    let mut cb = vec![0xAA_u8; 16];
    c::strncpyz(&mut cb, b"abc");
    let _ = r::q_strncpyz_into(b"abc", &mut rb);
    rep.eq("strncpyz pad", rb, cb);
    let mut rb = b"hello\0".to_vec();
    rb.resize(16, 0);
    let mut cb = rb.clone();
    c::strcat(&mut cb, b" world");
    let _ = r::q_strcat_into(&mut rb, b" world");
    rep.eq("strcat", rb, cb);
    for s in [&b""[..], b"abc", b"^1red^7text", b"^xnotcolor", b"a^1b"] {
        rep.eq(
            &format!("print_strlen {s:?}"),
            r::q_print_strlen(Some(s)),
            c::print_strlen(Some(s)),
        );
        let mut rb = s.to_vec();
        rb.push(0);
        rb.resize(rb.len() + 4, 0xAA);
        let mut cb = rb.clone();
        let rl = r::q_clean_str(&mut rb);
        c::clean_str(&mut cb);
        let cl = cb.iter().position(|&b| b == 0).unwrap_or(cb.len());
        rep.eq(&format!("clean_str {s:?}"), rb, cb);
        rep.eq(&format!("clean_len {s:?}"), rl, cl);
    }
    rep.eq("print_strlen none", r::q_print_strlen(None), 0);
    rep.eq(
        "count_char",
        r::q_count_char(b"a\\b\\a\0ignored", b'a'),
        c::count_char(b"a\\b\\a", b'a'),
    );
    for s in [
        &b"short"[..],
        b"exactly64characterstring............................................",
        b"1234567890123456789012345678901234567890123456789012345678901234567890",
    ] {
        let mut rb = vec![0xAA_u8; 64];
        let mut cb = vec![0xAA_u8; 64];
        c::truncate_long_string(&mut cb, s);
        let _ = r::com_truncate_long_string(s, &mut rb);
        rep.eq(&format!("truncate_long len{}", s.len()), rb, cb);
    }
    for s in [
        &b""[..],
        b"0x1",
        b"0X1",
        b"0xff",
        b"0xGG",
        b"0x",
        b"10",
        b"0x7fffffff",
    ] {
        rep.eq(
            &format!("hex {s:?}"),
            r::com_hex_str_to_int(Some(s)),
            c::hex_str_to_int(s),
        );
    }
    rep.finish("q_shared strings/paths");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single scenario covering q_shared info and parser surface"
)]
fn q_shared_info_and_parser_match_c() {
    let mut rep = Report::new();
    // info strings
    let info = b"\\name\\player\\team\\red\\score\\42";
    for key in [&b"name"[..], b"TEAM", b"score", b"missing", b""] {
        rep.eq(
            &format!("info_value {key:?}"),
            r::info_value_for_key(info, key).unwrap_or_default(),
            c::info_value(info, key),
        );
    }
    let mut cur = &info[..];
    let (k1, v1) = r::info_next_pair(&mut cur);
    rep.eq("next_pair k1", k1, b"name".to_vec());
    rep.eq("next_pair v1", v1, b"player".to_vec());
    let (k2, v2) = r::info_next_pair(&mut cur);
    rep.eq("next_pair k2", k2, b"team".to_vec());
    rep.eq("next_pair v2", v2, b"red".to_vec());
    for (base, key) in [
        (info.to_vec(), &b"team"[..]),
        (info.to_vec(), b"MISSING"),
        (info.to_vec(), b"name"),
        (b"no_backslashes".to_vec(), b"x"),
    ] {
        let mut rb = base.clone();
        let _ = r::info_remove_key(&mut rb, key);
        let cv = c::info_remove(base, key, false);
        rep.eq(&format!("info_remove {key:?}"), rb, cv);
    }
    let big = b"\\a\\1\\b\\".to_vec();
    rep.eq(
        "info_remove_big emptyval",
        c::info_remove(big.clone(), b"a", true),
        {
            let mut b = big.clone();
            let _ = r::info_remove_key_big(&mut b, b"a");
            b
        },
    );
    for s in [
        &b"plain text"[..],
        b"with\"quote",
        b"semi;colon",
        b"\x01bad",
        b"",
    ] {
        rep.eq(
            &format!("validate {s:?}"),
            r::info_validate(s),
            c::info_validate(s),
        );
    }
    for (base, key, val) in [
        (b"\\old\\1".to_vec(), &b"key"[..], &b"value"[..]),
        (b"\\old\\1".to_vec(), &b"key"[..], &b""[..]),
        (b"\\old\\1".to_vec(), &b"bad\\key"[..], &b"v"[..]),
        (b"\\old\\1".to_vec(), &b"k"[..], &b"bad;v"[..]),
    ] {
        let mut rb = base.clone();
        let _ = r::info_set_value_for_key(&mut rb, key, val);
        let cv = c::info_set(base, key, val, false);
        rep.eq(&format!("info_set {key:?} {val:?}"), rb, cv);
    }
    let empty_val = b"\\old\\1".to_vec();
    let rbig = {
        let mut b = empty_val.clone();
        let _ = r::info_set_value_for_key_big(&mut b, b"k", b"");
        b
    };
    rep.eq(
        "info_set_big empty",
        rbig,
        c::info_set(empty_val, b"k", b"", true),
    );

    // compress
    for input in [
        &b"a  b\t c\r\nd"[..],
        b"// comment\nfoo bar // trailing\nbaz",
        b"/* block\ncomment */ x  y",
        b"\"quoted  string\"   next",
        b"a/*x*/b\n\n c",
    ] {
        let mut rb = input.to_vec();
        rb.push(0);
        rb.resize(rb.len() + 32, 0x55);
        let mut cb = rb.clone();
        let rn = r::com_compress(&mut rb);
        let cn = c::compress(&mut cb);
        rep.eq(
            &format!("compress len {input:?}"),
            rn,
            usize::try_from(cn).unwrap_or(0),
        );
        rep.eq(&format!("compress buf {input:?}"), rb, cb);
    }

    // parser tokens/lines/comments/quotes/truncation
    let scenarios: &[&[u8]] = &[
        b"abc def\n  player \"hello world\" // comment\n next /* big\ncomment */ end",
        b"one\ntwo\nthree",
        b"\"unterminated",
        b"\"a\\nb\" \"line\nbreak\"",
        b"foo/bar /*x*/ baz",
        b"/**/a",
    ];
    for (si, text) in scenarios.iter().enumerate() {
        c::parse_begin(b"test.map");
        let mut rcur: Option<&[u8]> = Some(text);
        let mut ccur = c::Cursor::new(text);
        let mut rp = r::Parser::new();
        rp.begin_parse_session(b"test.map");
        for step in 0..16 {
            let rt = rp.parse(&mut rcur);
            let ct = ccur.parse(true);
            let done = rt.is_empty() && ct.is_empty() && rcur.is_none();
            rep.eq(&format!("parse {si}.{step}"), rt, ct);
            rep.eq(
                &format!("line {si}.{step}"),
                rp.current_parse_line(),
                c::parse_line(),
            );
            if done {
                break;
            }
        }
    }
    // line-break control, skip rest, skip braced, matrices
    let text = b"{ outer { inner } } rest\nline2";
    let mut rc: Option<&[u8]> = Some(text);
    let mut cc = c::Cursor::new(text);
    let mut rp = r::Parser::new();
    rp.begin_parse_session(b"brace");
    c::parse_begin(b"brace");
    rep.eq(
        "skip braced",
        rp.skip_braced_section(&mut rc, 0),
        cc.skip_braced(0),
    );
    let rnext = rp.parse(&mut rc);
    let cnext = cc.parse(true);
    rep.eq("after brace token", rnext, cnext);
    let mut rest: &[u8] = b"skip me\nnext";
    rp.skip_rest_of_line(&mut rest);
    let mut crem = c::Cursor::new(b"skip me\nnext");
    crem.skip_rest();
    let mut rest_opt = Some(rest);
    rep.eq("skip rest token", rp.parse(&mut rest_opt), crem.parse(true));
    rep.eq("skip rest line", rp.current_parse_line(), c::parse_line());

    let mat = b"( ( 1 2 3 ) ( 4.5 -6 7e2 ) )";
    let mut rc: Option<&[u8]> = Some(mat);
    let rm = rp.parse_2d_matrix(&mut rc, 2, 3).unwrap_or_default();
    let mut cc2 = c::Cursor::new(mat);
    let cv = cc2.parse_2d(2, 3);
    rep.eq("parse_2d", rm, cv);
    let mat1 = b"( 1 2 3 )";
    let mut rc1: Option<&[u8]> = Some(mat1);
    let mut cc1 = c::Cursor::new(mat1);
    rep.eq(
        "parse_1d",
        rp.parse_1d_matrix(&mut rc1, 3).unwrap_or_default(),
        cc1.parse_1d(3),
    );
    let mat3 = b"( ( ( 1 2 ) ( 3 4 ) ) ( ( 5 6 ) ( 7 8 ) ) )";
    let mut rc3: Option<&[u8]> = Some(mat3);
    let mut cc3 = c::Cursor::new(mat3);
    rep.eq(
        "parse_3d",
        rp.parse_3d_matrix(&mut rc3, 2, 2, 2).unwrap_or_default(),
        cc3.parse_3d(2, 2, 2),
    );

    rep.finish("q_shared info/parser");
}
