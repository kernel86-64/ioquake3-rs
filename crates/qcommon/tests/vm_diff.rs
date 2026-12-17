use ioq3_c_reference::vm as c;
use ioq3_qcommon::vm::*;

fn f32_bits(value: f32) -> i32 {
    i32::from_ne_bytes(value.to_bits().to_ne_bytes())
}

fn emit0(op: i32) -> Vec<u8> {
    vec![u8::try_from(op).unwrap_or(0)]
}
fn emit4(op: i32, value: i32) -> Vec<u8> {
    let mut v = vec![u8::try_from(op).unwrap_or(0)];
    v.extend_from_slice(&value.to_le_bytes());
    v
}
fn emit1(op: i32, value: u8) -> Vec<u8> {
    vec![u8::try_from(op).unwrap_or(0), value]
}

#[expect(
    clippy::too_many_arguments,
    reason = "differential helper mirrors VM program/run inputs for C and Rust"
)]
fn run_pair(
    code: &[u8],
    instructions: usize,
    data_init: &[u8],
    syscall_mode: i32,
    args: &[i32; 13],
    cases: &mut usize,
    diffs: &mut usize,
    label: &str,
) {
    let (rcode, cptrs) = c::prepare(code, instructions);
    let mut vm = Vm::new(data_init.len(), 900, 100);
    *cases += 1;
    match vm.prepare_interpreter(code, instructions) {
        Ok(()) => {
            let rptrs: Vec<i32> = vm
                .instruction_pointers
                .iter()
                .map(|&p| i32::try_from(p).unwrap_or(-1))
                .collect();
            if vm.code_base != rcode || rptrs != cptrs {
                *diffs += 1;
                eprintln!(
                    "DIFF prepare {label}\nrust={:?}\nc={:?}",
                    vm.code_base, rcode
                );
            }
        }
        Err(e) => {
            *diffs += 1;
            eprintln!("DIFF prepare error {label}: {e}");
        }
    }
    vm.data_base.copy_from_slice(data_init);
    let mut slog = Vec::new();
    let sys_mode = syscall_mode;
    let rr = vm.call_interpreted(args, |parms| {
        slog.push(*parms);
        match sys_mode {
            0 => parms[0] * 3 + parms[1],
            1 => parms[1] + parms[2],
            2 => parms[1] - parms[2] + parms[0],
            _ => parms[0],
        }
    });
    let (cr, cdata, clog) = c::run(code, instructions, data_init, 900, 100, args, syscall_mode);
    *cases += 1;
    match rr {
        Ok(r) => {
            if r != cr || vm.data_base != cdata || slog != clog {
                *diffs += 1;
                eprintln!(
                    "DIFF run {label}: rust=({r},{:?}) c=({cr},{})",
                    slog,
                    clog.len()
                );
            }
        }
        Err(e) => {
            *diffs += 1;
            eprintln!("DIFF run error {label}: {e}");
        }
    }
}

#[test]
fn vm_interpreter_matches_c() {
    let data_init = vec![0_u8; 1024];
    let args = [25_i32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;

    // Basic arithmetic + LEAVE.
    let mut add = emit4(OP_CONST, 1234);
    add.extend(emit4(OP_CONST, 4321));
    add.push(u8::try_from(OP_ADD).unwrap_or(0));
    add.extend(emit4(OP_LEAVE, 0));
    run_pair(&add, 4, &data_init, 0, &args, &mut cases, &mut diffs, "add");

    // Signed/unsigned comparisons with translated branch targets.
    let mut cmp = emit4(OP_CONST, 5);
    cmp.extend(emit4(OP_CONST, 9));
    cmp.extend(emit4(OP_LTI, 5)); // instruction index 5
    cmp.extend(emit4(OP_CONST, 0));
    cmp.extend(emit4(OP_LEAVE, 0));
    cmp.extend(emit4(OP_CONST, 1));
    cmp.extend(emit4(OP_LEAVE, 0));
    run_pair(&cmp, 7, &data_init, 0, &args, &mut cases, &mut diffs, "cmp");

    // System call through OP_CALL with main frame via OP_ENTER/OP_LEAVE.
    let mut sys = emit4(OP_ENTER, 8);
    sys.extend(emit4(OP_CONST, -8)); // syscall number 7
    sys.extend(emit0(OP_CALL));
    sys.extend(emit4(OP_LEAVE, 8));
    run_pair(
        &sys, 4, &data_init, 0, &args, &mut cases, &mut diffs, "syscall",
    );

    // Internal function call and float arithmetic.
    // main: ENTER 8; CONST target=6; CALL; LEAVE 8
    // fn (instr 4): ENTER 0; CONST f 2.5; CONST f 4.0; MULF; CVFI; LEAVE 0
    let mut call = emit4(OP_ENTER, 8);
    call.extend(emit4(OP_CONST, 4));
    call.extend(emit0(OP_CALL));
    call.extend(emit4(OP_LEAVE, 8));
    call.extend(emit4(OP_ENTER, 0));
    call.extend(emit4(OP_CONST, f32_bits(2.5)));
    call.extend(emit4(OP_CONST, f32_bits(4.0)));
    call.extend(emit0(OP_MULF));
    call.extend(emit0(OP_CVFI));
    call.extend(emit4(OP_LEAVE, 0));
    run_pair(
        &call,
        10,
        &data_init,
        0,
        &args,
        &mut cases,
        &mut diffs,
        "call_float",
    );

    // Data load/store + local address + ARG byte operand.
    let mut mem = emit4(OP_ENTER, 16);
    // store 0x11223344 at local0 via OP_LOCAL 0, CONST value, STORE4
    mem.extend(emit4(OP_LOCAL, 0));
    mem.extend(emit4(OP_CONST, 0x1122_3344));
    mem.extend(emit0(OP_STORE4));
    // load4 local0 back
    mem.extend(emit4(OP_LOCAL, 0));
    mem.extend(emit0(OP_LOAD4));
    // OP_ARG 0 writes r0 into arg slot 0 (offset 8 from frame base)
    mem.extend(emit1(OP_ARG, 8));
    // load4 from local0 again and leave
    mem.extend(emit4(OP_LOCAL, 0));
    mem.extend(emit0(OP_LOAD4));
    mem.extend(emit4(OP_LEAVE, 16));
    run_pair(
        &mem, 10, &data_init, 0, &args, &mut cases, &mut diffs, "mem",
    );
    println!("vm interpreter: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}

fn unary_prog(op: i32, a: i32) -> (Vec<u8>, usize) {
    let mut c = emit4(OP_CONST, a);
    c.extend(emit0(op));
    c.extend(emit4(OP_LEAVE, 0));
    (c, 3)
}

fn binary_prog(op: i32, a: i32, b: i32) -> (Vec<u8>, usize) {
    let mut c = emit4(OP_CONST, a);
    c.extend(emit4(OP_CONST, b));
    c.extend(emit0(op));
    c.extend(emit4(OP_LEAVE, 0));
    (c, 4)
}

fn branch_prog(op: i32, a: i32, b: i32) -> (Vec<u8>, usize) {
    let mut c = emit4(OP_CONST, a);
    c.extend(emit4(OP_CONST, b));
    c.extend(emit4(op, 5));
    c.extend(emit4(OP_CONST, 0));
    c.extend(emit4(OP_LEAVE, 0));
    c.extend(emit4(OP_CONST, 1));
    c.extend(emit4(OP_LEAVE, 0));
    (c, 7)
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "opcode differential matrix covers VM instruction groups"
)]
fn vm_interpreter_opcodes_match_c() {
    let data_init = vec![0_u8; 1024];
    let args = [25_i32, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;

    for (label, op) in [
        ("neg", OP_NEGI),
        ("bcom", OP_BCOM),
        ("sex8", OP_SEX8),
        ("sex16", OP_SEX16),
        ("cvif", OP_CVIF),
    ] {
        for value in [
            0_i32,
            1,
            -1,
            7,
            -7,
            0x1234_5678,
            -0x1234_5678,
            0x7f,
            0x80,
            0x7fff,
            0x8000,
        ] {
            let (code, n) = unary_prog(op, value);
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    // Float unary tests (values interpreted as f32 bits).
    for value in [0.0_f32, 1.5, -2.25, 2.5, -2.5, 3.5, 1000.75] {
        for (label, op) in [("negf", OP_NEGF), ("cvfi", OP_CVFI)] {
            let (code, n) = unary_prog(op, f32_bits(value));
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    for (label, op) in [
        ("add", OP_ADD),
        ("sub", OP_SUB),
        ("divi", OP_DIVI),
        ("divu", OP_DIVU),
        ("modi", OP_MODI),
        ("modu", OP_MODU),
        ("muli", OP_MULI),
        ("mulu", OP_MULU),
        ("band", OP_BAND),
        ("bor", OP_BOR),
        ("bxor", OP_BXOR),
        ("lsh", OP_LSH),
        ("rshi", OP_RSHI),
        ("rshu", OP_RSHU),
    ] {
        for (a, b) in [
            (100, 7),
            (-100, 7),
            (100, -7),
            (-100, -7),
            (1, 31),
            (0, 5),
            (0x7fff, 3),
        ] {
            if matches!(op, OP_LSH | OP_RSHI | OP_RSHU) && !(0..=31).contains(&b) {
                continue;
            }
            let (code, n) = binary_prog(op, a, b);
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    for (label, op) in [
        ("addf", OP_ADDF),
        ("subf", OP_SUBF),
        ("divf", OP_DIVF),
        ("mulf", OP_MULF),
    ] {
        for (a, b) in [
            (1.5_f32, 2.25_f32),
            (-7.0, 3.0),
            (0.0, 5.0),
            (1000.5, -0.25),
        ] {
            let (code, n) = binary_prog(op, f32_bits(a), f32_bits(b));
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    for (label, op) in [
        ("eq", OP_EQ),
        ("ne", OP_NE),
        ("lti", OP_LTI),
        ("lei", OP_LEI),
        ("gti", OP_GTI),
        ("gei", OP_GEI),
        ("ltu", OP_LTU),
        ("leu", OP_LEU),
        ("gtu", OP_GTU),
        ("geu", OP_GEU),
    ] {
        for (a, b) in [(5, 9), (9, 5), (5, 5), (-1, 1), (1, -1)] {
            let (code, n) = branch_prog(op, a, b);
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    for (label, op) in [
        ("eqf", OP_EQF),
        ("nef", OP_NEF),
        ("ltf", OP_LTF),
        ("lef", OP_LEF),
        ("gtf", OP_GTF),
        ("gef", OP_GEF),
    ] {
        for (a, b) in [(1.5_f32, 2.5_f32), (2.5, 1.5), (2.5, 2.5), (-1.0, 1.0)] {
            let (code, n) = branch_prog(op, f32_bits(a), f32_bits(b));
            run_pair(
                &code, n, &data_init, 0, &args, &mut cases, &mut diffs, label,
            );
        }
    }
    // OP_JUMP indirect and OP_PUSH/OP_POP/OP_BREAK.
    let mut jump = emit4(OP_CONST, 2);
    jump.extend(emit0(OP_JUMP));
    jump.extend(emit4(OP_CONST, 7));
    jump.extend(emit4(OP_LEAVE, 0));
    run_pair(
        &jump, 4, &data_init, 0, &args, &mut cases, &mut diffs, "jump",
    );

    let mut stack_ops = emit4(OP_CONST, 10);
    stack_ops.extend(emit0(OP_PUSH));
    stack_ops.extend(emit0(OP_PUSH));
    stack_ops.extend(emit0(OP_POP));
    stack_ops.extend(emit0(OP_POP));
    stack_ops.extend(emit0(OP_BREAK));
    stack_ops.extend(emit4(OP_LEAVE, 0));
    run_pair(
        &stack_ops,
        7,
        &data_init,
        0,
        &args,
        &mut cases,
        &mut diffs,
        "stack_ops",
    );

    // OP_BLOCK_COPY and STORE1/2/4 + LOAD1/2/4.
    let mut data_copy = vec![0_u8; 1024];
    for (i, slot) in data_copy[100..116].iter_mut().enumerate() {
        *slot = u8::try_from((i * 7 + 3) % 256).unwrap_or(0);
    }
    let mut block = emit4(OP_CONST, 200);
    block.extend(emit4(OP_CONST, 100));
    block.extend(emit4(OP_BLOCK_COPY, 16));
    block.extend(emit4(OP_CONST, 200));
    block.extend(emit0(OP_LOAD4));
    block.extend(emit4(OP_LEAVE, 0));
    run_pair(
        &block,
        6,
        &data_copy,
        0,
        &args,
        &mut cases,
        &mut diffs,
        "block_copy",
    );

    for (label, store_op, load_op, value) in [
        ("mem1", OP_STORE1, OP_LOAD1, -1_i32),
        ("mem2", OP_STORE2, OP_LOAD2, -1_i32),
        ("mem4", OP_STORE4, OP_LOAD4, 0x1234_5678),
        ("mem2b", OP_STORE2, OP_LOAD2, 0x1234_abcd),
    ] {
        let mut mem = emit4(OP_CONST, 300);
        mem.extend(emit4(OP_CONST, value));
        mem.extend(emit0(store_op));
        mem.extend(emit4(OP_CONST, 300));
        mem.extend(emit0(load_op));
        mem.extend(emit4(OP_LEAVE, 0));
        run_pair(&mem, 6, &data_init, 0, &args, &mut cases, &mut diffs, label);
    }
    // Syscall modes with differing argument layouts.
    let mut sys = emit4(OP_ENTER, 8);
    sys.extend(emit4(OP_CONST, -8));
    sys.extend(emit0(OP_CALL));
    sys.extend(emit4(OP_LEAVE, 8));
    for mode in [0_i32, 1, 2, 7] {
        run_pair(
            &sys,
            4,
            &data_init,
            mode,
            &args,
            &mut cases,
            &mut diffs,
            "syscall_modes",
        );
    }
    println!("vm opcodes: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
