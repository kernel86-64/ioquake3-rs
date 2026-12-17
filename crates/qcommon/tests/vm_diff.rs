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

fn push_u32_le(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_i32_le(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn build_qvm(
    magic: u32,
    code: &[u8],
    data: &[i32],
    lit: &[i32],
    bss: i32,
    jtrg: &[i32],
) -> Vec<u8> {
    let header_len = if magic == VM_MAGIC_VER2 { 36 } else { 32 };
    let data_len = i32::try_from(data.len() * 4).unwrap_or(0);
    let lit_len = i32::try_from(lit.len() * 4).unwrap_or(0);
    let jtrg_len = if magic == VM_MAGIC_VER2 {
        i32::try_from(jtrg.len() * 4).unwrap_or(0)
    } else {
        0
    };
    let mut out = Vec::new();
    push_u32_le(&mut out, magic);
    push_i32_le(&mut out, 0); // patched instruction count later
    push_i32_le(&mut out, i32::try_from(header_len).unwrap_or(0));
    push_i32_le(&mut out, i32::try_from(code.len()).unwrap_or(0));
    push_i32_le(
        &mut out,
        i32::try_from(header_len + code.len()).unwrap_or(0),
    );
    push_i32_le(&mut out, data_len);
    push_i32_le(&mut out, lit_len);
    push_i32_le(&mut out, bss);
    if magic == VM_MAGIC_VER2 {
        push_i32_le(&mut out, jtrg_len);
    }
    out.extend_from_slice(code);
    for &v in data {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in lit {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in jtrg {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[test]
fn vm_qvm_loader_matches_loaded_interpreter() {
    // Program: CONST 0; LOAD4; CONST 5; ADD; LEAVE 0 -> data[0] + 5.
    let mut code = emit4(OP_CONST, 0);
    code.extend(emit0(OP_LOAD4));
    code.extend(emit4(OP_CONST, 5));
    code.extend(emit0(OP_ADD));
    code.extend(emit4(OP_LEAVE, 0));
    let instructions = 5_usize;
    let data = [100_i32];
    let lit = [0xCAFE_BABE_u32];
    let lit_i = [i32::from_ne_bytes(lit[0].to_ne_bytes())];
    let bss = 0x20000 - 8;
    let jtrg = [0x1122_3344_i32, -5_i32];
    let mut qvm = build_qvm(VM_MAGIC_VER2, &code, &data, &lit_i, bss, &jtrg);
    // Patch instructionCount at offset 4.
    let count = i32::try_from(instructions).unwrap_or(0);
    qvm[4..8].copy_from_slice(&count.to_le_bytes());

    let mut vm = Vm::from_qvm(&qvm).expect("parse QVM");
    let mut diffs = 0_usize;
    let mut cases = 0_usize;
    cases += 1;
    if vm.data_mask != 0x1_ffff || vm.data_alloc != 0x2_0004 {
        diffs += 1;
        eprintln!("DIFF qvm mask/alloc {} {}", vm.data_mask, vm.data_alloc);
    }
    cases += 1;
    if vm.jump_table_targets != jtrg {
        diffs += 1;
        eprintln!("DIFF qvm jtrg {:?}", vm.jump_table_targets);
    }
    let mut data_prefix = vm.data_base[..0x2_0000].to_vec();
    data_prefix[4..8].copy_from_slice(&lit_i[0].to_le_bytes());
    // Verify data init/literal bytes survived load.
    cases += 1;
    if vm.data_base[0..8] != data_prefix[0..8] {
        diffs += 1;
        eprintln!("DIFF qvm init data");
    }
    let rr = vm.call_interpreted(&[0; 13], |_| 0).expect("rust call");
    let (cr, cdata, _) = c::run(
        &code,
        instructions,
        &vm.data_base[..0x2_0000],
        0x2_0000,
        0x1_0000,
        &[0; 13],
        0,
    );
    cases += 1;
    if rr != cr || vm.data_base[..0x2_0000] != cdata {
        diffs += 1;
        eprintln!("DIFF qvm run response rust={rr} c={cr}");
    }
    // Unknown magic and truncated image rejected.
    cases += 1;
    let mut bad = qvm.clone();
    bad[0..4].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
    if Vm::parse_qvm(&bad) != Err(VmError::BadHeader) {
        diffs += 1;
        eprintln!("DIFF qvm bad magic accepted");
    }
    cases += 1;
    if Vm::parse_qvm(&qvm[..20]).is_ok() {
        diffs += 1;
        eprintln!("DIFF qvm truncated accepted");
    }
    // 1.32b header without jtrgLength.
    let qvm1 = build_qvm(VM_MAGIC, &code, &data, &[], bss + 4, &[]);
    let mut qvm1 = qvm1;
    qvm1[4..8].copy_from_slice(&count.to_le_bytes());
    let mut vm1 = Vm::from_qvm(&qvm1).expect("parse QVM1");
    let r1 = vm1.call_interpreted(&[0; 13], |_| 0).expect("run 1");
    cases += 1;
    if r1 != 105 || !vm1.jump_table_targets.is_empty() {
        diffs += 1;
        eprintln!("DIFF qvm1 result {r1} jt {:?}", vm1.jump_table_targets);
    }
    println!("vm qvm loader: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}

#[test]
fn vm_symbols_and_helpers() {
    assert_eq!(parse_hex(b"0"), 0);
    assert_eq!(parse_hex(b"1aF"), 0x1af);
    assert_eq!(parse_hex(b"zz12-34"), 0x1234);
    let mut vm = Vm::new(64, 32, 0);
    vm.data_base[0..4].copy_from_slice(&[1, 2, 3, 4]);
    assert_eq!(vm.block_copy(10, 0, 4), Ok(()));
    assert_eq!(&vm.data_base[10..14], &[1, 2, 3, 4]);
    assert_eq!(vm.block_copy(60, 0, 8), Err(VmError::DataOutOfRange));
    let (code, n) = unary_prog(OP_NEGI, 5);
    let mut vm = Vm::new(1024, 900, 100);
    vm.prepare_interpreter(&code, n).expect("prepare");
    let parsed = vm.load_symbols_text(b"00000000 00000000 zero\n00000000 00000002 at2\n");
    assert_eq!(parsed, 2);
    assert_eq!(vm.symbol_to_value("zero"), 0);
    assert_eq!(vm.symbol_to_value("at2"), 3);
    assert_eq!(vm.symbol_to_value("missing"), 0);
    assert_eq!(vm.value_to_symbol(0), "zero");
    assert_eq!(vm.value_to_symbol(2), "zero+2");
    assert_eq!(vm.value_to_symbol(3), "at2");
    assert_eq!(
        vm.value_to_function_symbol(3).map(|s| s.sym_name.as_str()),
        Some("at2")
    );
    let empty = Vm::new(16, 8, 0);
    assert_eq!(empty.value_to_symbol(1), "NO SYMBOLS");
    // VM_Call convenience: callnum + 12 args map to VM_CallInterpreted's 13 words.
    let (code, n) = binary_prog(OP_SUB, 100, 37);
    let mut r2 = Vm::new(1024, 900, 100);
    r2.prepare_interpreter(&code, n).expect("prepare");
    let rr = r2.call(7, &[25; 12], |_| 0).expect("rust call");
    let mut cargs = [0_i32; 13];
    cargs[0] = 7;
    cargs[1..].fill(25);
    let (cr, _, _) = c::run(&code, n, &vec![0_u8; 1024], 900, 100, &cargs, 0);
    assert_eq!(rr, cr);
    assert_eq!(rr, 63);
}
