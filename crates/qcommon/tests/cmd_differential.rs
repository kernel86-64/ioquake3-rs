//! Differential tests: Rust `cmd` core vs unmodified C `cmd.c`.

use ioq3_c_reference::cmd as c;
use ioq3_qcommon::cmd::CmdSystem;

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

fn log_command(cmd: &mut CmdSystem) {
    let mut out = b"CMD:".to_vec();
    out.extend_from_slice(cmd.cmd_cmd());
    out.extend_from_slice(format!("|ARGC:{}", cmd.argc()).as_bytes());
    for i in 0..cmd.argc() {
        out.push(b'|');
        out.extend_from_slice(cmd.argv(i));
    }
    out.extend_from_slice(b"|ARGS:");
    out.extend_from_slice(&cmd.args());
    out.extend_from_slice(b"|FROM2:");
    out.extend_from_slice(&cmd.args_from(2));
    out.push(b'\n');
    // Forward to C by executing a raw marker command? Keep a readable marker in argv-independent path:
    // The C side produces the same format independently; here we compare via exposed log storage.
    let _ = out;
    // store in thread-local via a static? Simpler: use a global Mutex.
    RUST_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend_from_slice(&out);
}

static RUST_LOG: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

fn rust_log() -> Vec<u8> {
    RUST_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}
fn rust_log_clear() {
    RUST_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering cmd tokenize/buffer/registry"
)]
fn cmd_tokenization_and_cbuf_match_c() {
    let mut rep = Report::new();
    c::reset();
    let mut r = CmdSystem::new();
    r.cbuf_init();
    c::register_test(b"logcmd");
    r.add_command(b"logcmd", Some(Box::new(log_command)));
    rep.eq("find", r.find_command(b"LOGCMD"), c::find(b"LOGCMD"));
    rep.eq("find missing", r.find_command(b"nope"), c::find(b"nope"));

    let inputs: &[&[u8]] = &[
        b"",
        b"   ",
        b"one two three",
        b"  one\t two  three  ",
        b"\"quoted string\" next",
        b"cmd \"a b\" 'c'",
        b"cmd a//comment rest",
        b"cmd a /* comment */ b",
        b"cmd /* multi\nline */ next",
        b"cmd // only comment",
        b"cmd \"unterminated quote",
        b"cmd \"with ; and \\\" not escape\"",
        b"cmd;other\nnext",
        b"cmd \"quoted\"tail",
        b"cmd a/b/c",
        b"cmd a\"b\"c",
        b"\xffhigh bytes\x80",
        b"cmd\nline\rnext",
    ];
    for (idx, text) in inputs.iter().enumerate() {
        for ignore in [false, true] {
            c::tokenize(text, ignore);
            if ignore {
                r.tokenize_string_ignore_quotes(Some(text));
            } else {
                r.tokenize_string(Some(text));
            }
            rep.eq(&format!("argc {idx} {ignore}"), r.argc(), c::argc());
            for arg in -1..5 {
                rep.eq(
                    &format!("argv {idx} {ignore} {arg}"),
                    r.argv(arg).to_vec(),
                    c::argv(arg),
                );
            }
            rep.eq(&format!("args {idx} {ignore}"), r.args(), c::args());
            for cap in [1_usize, 2, 3, 7, 64] {
                let mut rb = vec![0xAA_u8; cap];
                let mut cb = vec![0xAA_u8; cap];
                r.argv_buffer(1, &mut rb);
                c::argv_buffer(1, &mut cb);
                let rn = rb.iter().position(|&b| b == 0).unwrap_or(cap);
                let cn = cb.iter().position(|&b| b == 0).unwrap_or(cap);
                rep.eq(
                    &format!("argvBuffer {idx} {ignore} cap{cap}"),
                    rb[..=rn.min(cap - 1)].to_vec(),
                    cb[..=cn.min(cap - 1)].to_vec(),
                );
                let mut rb = vec![0xAA_u8; cap];
                let mut cb = vec![0xAA_u8; cap];
                r.args_buffer(&mut rb);
                c::args_buffer(&mut cb);
                let rn = rb.iter().position(|&b| b == 0).unwrap_or(cap);
                let cn = cb.iter().position(|&b| b == 0).unwrap_or(cap);
                rep.eq(
                    &format!("argsBuffer {idx} {ignore} cap{cap}"),
                    rb[..=rn.min(cap - 1)].to_vec(),
                    cb[..=cn.min(cap - 1)].to_vec(),
                );
            }
            for arg in [-2, 0, 1, 2, 5] {
                rep.eq(
                    &format!("args_from {idx} {ignore} {arg}"),
                    r.args_from(arg),
                    c::args_from(arg),
                );
            }
            rep.eq(
                &format!("cmd_cmd {idx} {ignore}"),
                r.cmd_cmd().to_vec(),
                c::cmd_cmd(),
            );
        }
    }

    // Args sanitize.
    for text in [
        &b"cmd arg1 arg2"[..],
        b"cmd a;b c\nd e\rf",
        b"cmd \"quoted ; value\" tail",
    ] {
        c::tokenize(text, false);
        r.tokenize_string(Some(text));
        c::args_sanitize();
        r.args_sanitize();
        for arg in 0..=c::argc() {
            rep.eq(
                &format!("sanitize argv {text:?} {arg}"),
                r.argv(arg).to_vec(),
                c::argv(arg),
            );
        }
        rep.eq(&format!("sanitize args {text:?}"), r.args(), c::args());
    }

    // Cbuf add / insert / wait / execute with registered callback.
    c::reset();
    r.cbuf_init();
    r.set_wait(0);
    c::register_test(b"logcmd");
    r.add_command(b"logcmd", Some(Box::new(log_command)));
    rust_log_clear();
    let script = b"logcmd one two \"three four\"\nlogcmd a;logcmd b\n// comment line\nlogcmd c /* block */ d\nlogcmd e; logcmd f\n";
    c::add_text(script);
    r.cbuf_add_text(script);
    rep.eq("buf size add", r.buffer_size(), c::buffer_size());
    rep.eq("buf bytes add", r.buffer().to_vec(), c::buffer());
    c::insert_text(b"logcmd inserted");
    r.cbuf_insert_text(b"logcmd inserted");
    rep.eq("buf size insert", r.buffer_size(), c::buffer_size());
    rep.eq("buf bytes insert", r.buffer().to_vec(), c::buffer());

    // Wait pauses after one command.
    c::execute();
    r.cbuf_execute();
    rep.eq("buf size after exec", r.buffer_size(), c::buffer_size());
    rep.eq("buf after exec", r.buffer().to_vec(), c::buffer());
    rep.eq("log after exec", rust_log(), c::log());

    // Wait behavior via set_wait.
    c::reset();
    r.cbuf_init();
    rust_log_clear();
    c::register_test(b"logcmd");
    r.add_command(b"logcmd", Some(Box::new(log_command)));
    c::set_wait(2);
    r.set_wait(2);
    c::add_text(b"logcmd wait1\nlogcmd wait2\nlogcmd wait3\n");
    r.cbuf_add_text(b"logcmd wait1\nlogcmd wait2\nlogcmd wait3\n");
    for step in 0..4 {
        c::execute();
        r.cbuf_execute();
        rep.eq(
            &format!("wait size {step}"),
            r.buffer_size(),
            c::buffer_size(),
        );
        rep.eq(
            &format!("wait buf {step}"),
            r.buffer().to_vec(),
            c::buffer(),
        );
        rep.eq(&format!("wait log {step}"), rust_log(), c::log());
    }

    // Cmd_Wait_f argument parsing.
    for args in [
        &b""[..],
        b"wait",
        b"wait 3",
        b"wait -5",
        b"wait 0",
        b"wait abc",
    ] {
        c::tokenize(args, false);
        r.tokenize_string(Some(args));
        c::wait_f();
        r.wait_f();
        rep.eq(&format!("wait_f {args:?}"), r.wait(), c::wait());
    }

    // Direct execute_string dispatch and case-insensitive lookup.
    c::reset();
    r.cbuf_init();
    rust_log_clear();
    c::register_test(b"logcmd");
    r.add_command(b"logcmd", Some(Box::new(log_command)));
    c::execute_string(b"LOGCMD direct arg");
    r.execute_string(b"LOGCMD direct arg");
    rep.eq("direct log", rust_log(), c::log());
    rep.eq("direct argv0", r.argv(0).to_vec(), c::argv(0));

    rep.finish("cmd core");
}
