use std::fmt::Display;

use ioq3_qcommon::q3asm::{
    AssembledQvm, DEFAULT_STACK_SIZE, MapSymbolMode, Q3AsmOptions, QvmFormatVersion, assemble_qvm,
};
use ioq3_qcommon::vm::{VM_MAGIC, VM_MAGIC_VER2, Vm};
use ioq3_qcommon::vm_disasm::{
    QVM_HEADER_SIZE, QVM_HEADER_SIZE_VER2, QvmOpcode, disassemble_qvm, verify_qvm,
};

fn must<T, E: Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(val) => val,
        Err(err) => panic!("{ctx}: {err}"),
    }
}

fn find_symbol(assembled: &AssembledQvm, name: &str) -> usize {
    let found = assembled
        .symbols
        .iter()
        .find(|(_, sym)| sym == name)
        .map(|(addr, _)| usize::try_from(*addr).unwrap_or(0));
    match found {
        Some(addr) => addr,
        None => panic!("symbol `{name}` not found in assembled symbol table"),
    }
}

fn read_c_string(mem: &[u8], addr: usize) -> String {
    let mut out = Vec::new();
    let mut cursor = addr;
    while let Some(&b) = mem.get(cursor) {
        if b == 0 {
            break;
        }
        out.push(b);
        cursor += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_i32_le(mem: &[u8], addr: usize) -> i32 {
    let b0 = mem.get(addr).copied().unwrap_or(0);
    let b1 = mem.get(addr + 1).copied().unwrap_or(0);
    let b2 = mem.get(addr + 2).copied().unwrap_or(0);
    let b3 = mem.get(addr + 3).copied().unwrap_or(0);
    i32::from_le_bytes([b0, b1, b2, b3])
}

/// Realistic multi-function Q3A program:
/// - `equ trap_Print -1` (syscall 0)
/// - `vmMain(a, b, count)`:
///   1. calls `trap_Print(g_banner)`
///   2. loops `i = 0..count`, adding `add_mul(a + i, b)` into `g_total`
///      and writing `i + 10` into `g_buf[i]` (in BSS)
///   3. returns final `g_total`
/// - `add_mul(x, y)`: returns `(x + y) * 3`
const MULTI_FN_PROGRAM: &str = r#"
; Realistic Q3A QVM test module
file "test_game.c"
code
equ trap_Print -1

line 10
export vmMain
proc vmMain 4 8
; 1. Invoke engine syscall trap_Print(g_banner)
ADDRGP4 g_banner
ARGP4
ADDRGP4 trap_Print
CALLV
pop

; 2. local i (offset 0) = 0
ADDRLP4 0
CNSTI4 0
ASGNI4

LABELV $loop_head
ADDRLP4 0
INDIRI4
ADDRFP4 8
INDIRI4
GEI4 $loop_end

; g_total += add_mul(a + i, b)
ADDRGP4 g_total
ADDRGP4 g_total
INDIRI4
ADDRFP4 0
INDIRI4
ADDRLP4 0
INDIRI4
ADDI4
ARGI4
ADDRFP4 4
INDIRI4
ARGI4
ADDRGP4 add_mul
CALLI4
ADDI4
ASGNI4

; g_buf[i] = (byte)(i + 10)
ADDRGP4 g_buf
ADDRLP4 0
INDIRI4
ADDP4
ADDRLP4 0
INDIRI4
CNSTI4 10
ADDI4
ASGNI1

; i += 1
ADDRLP4 0
ADDRLP4 0
INDIRI4
CNSTI4 1
ADDI4
ASGNI4
ADDRGP4 $loop_head
JUMPV

LABELV $loop_end
ADDRGP4 g_total
INDIRI4
RETI4
endproc vmMain 4 8

line 50
export add_mul
proc add_mul 0 0
ADDRFP4 0
INDIRI4
ADDRFP4 4
INDIRI4
ADDI4
CNSTI4 3
MULI4
RETI4
endproc add_mul 0 0

data
align 4
export g_total
LABELV g_total
byte 4 100

lit
export g_banner
LABELV g_banner
byte 1 72
byte 1 101
byte 1 108
byte 1 108
byte 1 111
byte 1 32
byte 1 81
byte 1 86
byte 1 77
byte 1 0

bss
align 4
export g_buf
LABELV g_buf
skip 16
"#;

#[test]
fn multi_function_program_verifies_and_executes_on_vm() {
    let assembled = must(
        assemble_qvm(
            &[("test_game.asm", MULTI_FN_PROGRAM)],
            &Q3AsmOptions::default(),
        ),
        "assemble multi-function QVM",
    );

    // 1. Disassemble and statically verify with zero issues.
    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble multi-function QVM",
    );
    let report = verify_qvm(&info, &instructions);
    assert!(
        report.valid && report.issues.is_empty(),
        "expected valid QVM with 0 verification issues, got: {:?}",
        report.issues
    );
    assert_eq!(
        report.function_count, 2,
        "expected exactly 2 functions (vmMain and add_mul)"
    );
    assert_eq!(
        report.syscall_sites, 1,
        "expected exactly 1 static syscall site (trap_Print)"
    );

    // 2. Load and execute directly on Vm::from_qvm.
    let mut vm = must(
        Vm::from_qvm(&assembled.qvm_bytes),
        "load multi-function QVM",
    );
    let mut observed_syscalls: Vec<(i32, String)> = Vec::new();
    // a = 2, b = 5, count = 4:
    // i=0: (2+5)*3 = 21; i=1: 24; i=2: 27; i=3: 30; 100 + 21+24+27+30 = 202.
    let mut args = [0_i32; 12];
    args[0] = 5;
    args[1] = 4;
    let ret = must(
        vm.call_mem(2, &args, |parms, mem| {
            let syscall_num = parms[0];
            let str_ptr = usize::try_from(parms[1]).unwrap_or(0);
            observed_syscalls.push((syscall_num, read_c_string(mem, str_ptr)));
            0
        }),
        "execute multi-function QVM",
    );

    assert_eq!(ret, 202, "vmMain should return final g_total of 202");
    assert_eq!(
        observed_syscalls,
        vec![(0, String::from("Hello QVM"))],
        "trap_Print (-1) should invoke syscall 0 with lit banner string"
    );

    let g_total_addr = find_symbol(&assembled, "g_total");
    assert_eq!(
        read_i32_le(&vm.data_base, g_total_addr),
        202,
        "g_total in VM data memory should be mutated to 202"
    );

    let g_buf_addr = find_symbol(&assembled, "g_buf");
    assert_eq!(
        &vm.data_base[g_buf_addr..g_buf_addr + 4],
        &[10, 11, 12, 13],
        "g_buf in BSS should hold loop-written bytes [10, 11, 12, 13]"
    );
}

#[test]
fn ver1_and_ver2_format_and_jump_target_table() {
    let src = r"
code
export vmMain
proc vmMain 0 0
ADDRFP4 0
INDIRI4
CNSTI4 2
LSHI4
ADDRGP4 $jtab
ADDP4
INDIRP4
JUMPV

LABELV $case0
CNSTI4 111
RETI4

LABELV $case1
CNSTI4 222
RETI4

LABELV $case2
CNSTI4 333
RETI4
endproc vmMain 0 0

lit
align 4
LABELV $jtab
address $case0
address $case1
address $case2
";

    let opts_v1 = Q3AsmOptions {
        format: QvmFormatVersion::Ver1,
        stack_size: DEFAULT_STACK_SIZE,
        emit_map_symbols: MapSymbolMode::Omit,
    };
    let opts_v2 = Q3AsmOptions {
        format: QvmFormatVersion::Ver2,
        stack_size: DEFAULT_STACK_SIZE,
        emit_map_symbols: MapSymbolMode::Omit,
    };

    let qvm_v1 = must(
        assemble_qvm(&[("switch.asm", src)], &opts_v1),
        "assemble Ver1",
    );
    let qvm_v2 = must(
        assemble_qvm(&[("switch.asm", src)], &opts_v2),
        "assemble Ver2",
    );

    let (info_v1, insts_v1) = must(disassemble_qvm(&qvm_v1.qvm_bytes), "disassemble Ver1");
    let (info_v2, insts_v2) = must(disassemble_qvm(&qvm_v2.qvm_bytes), "disassemble Ver2");

    assert_eq!(
        info_v1.magic, VM_MAGIC,
        "Ver1 header magic must be VM_MAGIC"
    );
    assert_eq!(
        must(usize::try_from(info_v1.code_offset), "code_offset usize"),
        QVM_HEADER_SIZE,
        "Ver1 code_offset must be 32"
    );
    assert_eq!(qvm_v1.jtrg_length, 0, "Ver1 must not emit a jump table");

    assert_eq!(
        info_v2.magic, VM_MAGIC_VER2,
        "Ver2 header magic must be VM_MAGIC_VER2"
    );
    assert_eq!(
        must(usize::try_from(info_v2.code_offset), "code_offset usize"),
        QVM_HEADER_SIZE_VER2,
        "Ver2 code_offset must be 36"
    );
    assert_eq!(
        qvm_v2.jtrg_length, 12,
        "Ver2 jump target table should contain 3 four-byte PC entries"
    );

    assert!(
        verify_qvm(&info_v1, &insts_v1).valid,
        "Ver1 QVM must verify cleanly"
    );
    assert!(
        verify_qvm(&info_v2, &insts_v2).valid,
        "Ver2 QVM must verify cleanly"
    );

    let parsed_v2 = must(Vm::parse_qvm(&qvm_v2.qvm_bytes), "parse Ver2 QVM");
    assert_eq!(
        parsed_v2.jump_table_targets.len(),
        3,
        "Vm::parse_qvm should parse all 3 Ver2 jump targets"
    );

    let mut vm1 = must(Vm::from_qvm(&qvm_v1.qvm_bytes), "load Ver1 VM");
    let mut vm2 = must(Vm::from_qvm(&qvm_v2.qvm_bytes), "load Ver2 VM");
    for (case_idx, expected) in [(0, 111), (1, 222), (2, 333)] {
        assert_eq!(
            must(vm1.call(case_idx, &[0; 12], |_| 0), "run Ver1 switch arm"),
            expected,
            "Ver1 switch arm {case_idx} returned unexpected value"
        );
        assert_eq!(
            must(vm2.call(case_idx, &[0; 12], |_| 0), "run Ver2 switch arm"),
            expected,
            "Ver2 switch arm {case_idx} returned unexpected value"
        );
    }
}

const MULTI_FILE_MAIN: &str = r"
code
import clamp_val
import g_bias
export vmMain
proc vmMain 0 12
ADDRFP4 0
INDIRI4
CNSTI4 0
GEI4 $1
CNSTI4 -1
RETI4
LABELV $1
ADDRFP4 0
INDIRI4
ARGI4
CNSTI4 10
ARGI4
CNSTI4 20
ARGI4
ADDRGP4 clamp_val
CALLI4
ADDRGP4 g_bias
INDIRI4
ADDI4
ADDRGP4 $2
JUMPV
LABELV $2
RETI4
endproc vmMain 0 12
";

const MULTI_FILE_LIB: &str = r"
code
export clamp_val
proc clamp_val 0 0
ADDRFP4 0
INDIRI4
ADDRFP4 4
INDIRI4
GEI4 $1
ADDRFP4 4
INDIRI4
RETI4
LABELV $1
ADDRFP4 0
INDIRI4
ADDRFP4 8
INDIRI4
LEI4 $2
ADDRFP4 8
INDIRI4
RETI4
LABELV $2
ADDRFP4 0
INDIRI4
RETI4
endproc clamp_val 0 0

data
align 4
export g_bias
LABELV g_bias
byte 4 5
";

#[test]
fn multi_file_linking_export_import_and_scoped_local_labels() {
    let assembled = must(
        assemble_qvm(
            &[
                ("main.asm", MULTI_FILE_MAIN),
                ("math_lib.asm", MULTI_FILE_LIB),
            ],
            &Q3AsmOptions::default(),
        ),
        "assemble multi-file QVM",
    );

    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble multi-file QVM",
    );
    let report = verify_qvm(&info, &instructions);
    assert!(
        report.valid,
        "multi-file QVM must verify cleanly: {:?}",
        report.issues
    );

    let mut vm = must(Vm::from_qvm(&assembled.qvm_bytes), "load multi-file VM");
    assert_eq!(
        must(vm.call(-5, &[0; 12], |_| 0), "call(-5)"),
        -1,
        "negative input should short-circuit to -1"
    );
    assert_eq!(
        must(vm.call(3, &[0; 12], |_| 0), "call(3)"),
        15,
        "3 clamped to [10,20] + bias 5 = 15"
    );
    assert_eq!(
        must(vm.call(14, &[0; 12], |_| 0), "call(14)"),
        19,
        "14 clamped to [10,20] + bias 5 = 19"
    );
    assert_eq!(
        must(vm.call(99, &[0; 12], |_| 0), "call(99)"),
        25,
        "99 clamped to [10,20] + bias 5 = 25"
    );
}

#[test]
fn floating_point_arithmetic_conversions_and_branches() {
    let src = r"
code
export vmMain
proc vmMain 4 0
; local 0 = ((float)arg0 * 2.5 + 1.0) / 2.0
ADDRLP4 0
ADDRFP4 0
INDIRI4
CVIF4 4
CNSTF4 2.5
MULF4
CNSTF4 1065353216
ADDF4
CNSTF4 1073741824
DIVF4
ASGNF4

ADDRLP4 0
INDIRF4
CNSTF4 10.0
LTF4 $less_than_ten

ADDRLP4 0
INDIRF4
CVFI4 4
RETI4

LABELV $less_than_ten
ADDRLP4 0
INDIRF4
NEGF4
CVFI4 4
RETI4
endproc vmMain 4 0
";

    let assembled = must(
        assemble_qvm(&[("float_ops.asm", src)], &Q3AsmOptions::default()),
        "assemble float QVM",
    );
    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble float QVM",
    );
    let report = verify_qvm(&info, &instructions);
    assert!(
        report.valid,
        "float QVM must verify cleanly: {:?}",
        report.issues
    );

    let mut vm = must(Vm::from_qvm(&assembled.qvm_bytes), "load float VM");
    // x = 4: (4 * 2.5 + 1.0) / 2.0 = 5.5 -> < 10.0 -> -5.5 -> round_ties_even = -6
    assert_eq!(
        must(vm.call(4, &[0; 12], |_| 0), "call(4)"),
        -6,
        "float branch < 10.0 should negate and convert -5.5 to -6"
    );
    // x = 10: (10 * 2.5 + 1.0) / 2.0 = 13.0 -> >= 10.0 -> 13
    assert_eq!(
        must(vm.call(10, &[0; 12], |_| 0), "call(10)"),
        13,
        "float branch >= 10.0 should convert 13.0 to 13"
    );
}

#[test]
fn data_emission_align_skip_byte_1_2_4_and_address() {
    let src = r"
code
export vmMain
proc vmMain 0 0
ADDRGP4 g_ptr
INDIRP4
INDIRI4
ADDRGP4 g_u16
INDIRU2
ADDI4
ADDRGP4 g_u8
INDIRU1
ADDI4
ADDRGP4 g_arr+8
INDIRI4
ADDI4
RETI4
endproc vmMain 0 0

data
align 4
LABELV g_target
byte 4 1000

align 4
LABELV g_ptr
address g_target

align 4
LABELV g_unsigned_word
byte 4 3735928559

align 8
LABELV g_arr
byte 4 10
skip 4
byte 4 30

align 4
LABELV g_u16
byte 2 515

lit
LABELV g_u8
byte 1 7
";

    let assembled = must(
        assemble_qvm(&[("data_test.asm", src)], &Q3AsmOptions::default()),
        "assemble data layout QVM",
    );
    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble data layout QVM",
    );
    assert!(
        verify_qvm(&info, &instructions).valid,
        "data layout test QVM must verify cleanly"
    );

    let g_target_addr = find_symbol(&assembled, "g_target");
    let g_unsigned_addr = find_symbol(&assembled, "g_unsigned_word");
    let g_arr_addr = find_symbol(&assembled, "g_arr");
    assert_eq!(
        g_target_addr, 4,
        "first data symbol must start at offset 4 (after 4-byte NULL guard)"
    );
    assert_eq!(
        g_arr_addr % 8,
        0,
        "g_arr after `align 8` must be 8-byte aligned"
    );

    let mut vm = must(Vm::from_qvm(&assembled.qvm_bytes), "load data layout VM");
    assert_eq!(
        u32::from_ne_bytes(read_i32_le(&vm.data_base, g_unsigned_addr).to_ne_bytes()),
        0xDEAD_BEEF,
        "byte 4 must accept large unsigned decimal 3735928559 (0xDEADBEEF)"
    );
    assert_eq!(
        must(vm.call(0, &[0; 12], |_| 0), "execute data layout VM"),
        1552,
        "vmMain should sum g_ptr deref, g_u16, g_u8, and g_arr+8"
    );
}

#[test]
fn integer_bitwise_shift_div_mod_and_sign_extension() {
    let src = r"
code
export vmMain
proc vmMain 0 0
CNSTI4 255
CVII4 1
CNSTI4 65534
CVII4 2
ADDI4
NEGI4
CNSTI4 4
LSHI4
CNSTI4 5
BORI4
CNSTI4 1
BXORI4
CVIU4 4
CVUI4 4
CNSTI4 5
DIVI4
CNSTI4 52
CNSTI4 5
MODI4
ADDI4
CNSTI4 15
BANDI4
CNSTI4 24
CNSTI4 2
RSHI4
ADDI4
RETI4
endproc vmMain 0 0
";

    let assembled = must(
        assemble_qvm(&[("arith.asm", src)], &Q3AsmOptions::default()),
        "assemble arith QVM",
    );
    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble arith QVM",
    );
    assert!(
        verify_qvm(&info, &instructions).valid,
        "integer/bitwise QVM must verify cleanly"
    );
    assert!(
        instructions.iter().any(|i| i.opcode == QvmOpcode::Sex8),
        "CVII4 1 must assemble to OP_SEX8"
    );
    assert!(
        instructions.iter().any(|i| i.opcode == QvmOpcode::Sex16),
        "CVII4 2 must assemble to OP_SEX16"
    );

    let mut vm = must(Vm::from_qvm(&assembled.qvm_bytes), "load arith VM");
    assert_eq!(
        must(vm.call(0, &[0; 12], |_| 0), "execute arith VM"),
        18,
        "arithmetic/bitwise/sign-extension expression should evaluate to 18"
    );
}

#[test]
fn block_copy_direct_load_store_retv_and_break() {
    let src = r"
code
export vmMain
proc vmMain 0 0
BREAK
ADDRGP4 copy_helper
CALLV
POP
ADDRGP4 dst_struct
LOAD4
ADDRGP4 dst_struct+4
LOAD4
ADDI4
RETI4
endproc vmMain 0 0

export copy_helper
proc copy_helper 0 0
ADDRGP4 dst_struct
ADDRGP4 src_struct
INDIRB
ASGNB 6
RETV
endproc copy_helper 0 0

data
align 4
LABELV src_struct
byte 4 40
byte 4 2

bss
align 4
LABELV dst_struct
skip 8
";

    let assembled = must(
        assemble_qvm(&[("block.asm", src)], &Q3AsmOptions::default()),
        "assemble block copy QVM",
    );
    let (info, instructions) = must(
        disassemble_qvm(&assembled.qvm_bytes),
        "disassemble block copy QVM",
    );
    let report = verify_qvm(&info, &instructions);
    assert!(
        report.valid,
        "block copy + RETV QVM must verify cleanly: {:?}",
        report.issues
    );
    let block_copy_op = instructions
        .iter()
        .find(|i| i.opcode == QvmOpcode::BlockCopy);
    assert!(
        block_copy_op.is_some(),
        "expected OP_BLOCK_COPY instruction in disassembled output"
    );
    if let Some(op) = block_copy_op {
        assert_eq!(
            op.operand,
            Some(8),
            "ASGNB 6 must round block copy size up to 8 (4-byte multiple)"
        );
    }

    let mut vm = must(Vm::from_qvm(&assembled.qvm_bytes), "load block copy VM");
    let result = must(vm.call(0, &[0; 12], |_| 0), "execute block copy VM");
    assert_eq!(
        result, 42,
        "block copy should transfer 40 and 2 into dst_struct"
    );
    assert_eq!(
        vm.break_count, 1,
        "BREAK instruction should increment break_count"
    );
}

#[test]
fn map_symbol_table_generation_and_vm_load_symbols() {
    let src = r"
code
equ trap_Print -1
export vmMain
proc vmMain 0 0
ADDRGP4 helper
CALLI4
ADDRGP4 $local_exit
JUMPV
LABELV $local_exit
RETI4
endproc vmMain 0 0

export helper
proc helper 0 0
CNSTI4 7
RETI4
endproc helper 0 0

data
align 4
LABELV g_val
byte 4 99
";

    let omitted = must(
        assemble_qvm(&[("sym.asm", src)], &Q3AsmOptions::default()),
        "assemble with MapSymbolMode::Omit",
    );
    assert!(
        omitted.map_file.is_none(),
        "MapSymbolMode::Omit must leave map_file as None"
    );

    let opts = Q3AsmOptions {
        format: QvmFormatVersion::Ver2,
        stack_size: DEFAULT_STACK_SIZE,
        emit_map_symbols: MapSymbolMode::Emit,
    };
    let emitted = must(
        assemble_qvm(&[("sym.asm", src)], &opts),
        "assemble with MapSymbolMode::Emit",
    );
    assert!(
        emitted.map_file.is_some(),
        "MapSymbolMode::Emit must populate map_file"
    );
    let map_text = emitted.map_file.as_deref().unwrap_or("");

    assert!(
        !map_text.contains("$local_exit"),
        ".map file must omit `$`-prefixed local labels"
    );
    assert!(map_text.contains("vmMain"), ".map file must include vmMain");
    assert!(map_text.contains("helper"), ".map file must include helper");
    assert!(
        map_text.contains("g_val"),
        ".map file must include data symbol g_val"
    );
    assert!(
        map_text.contains("_stackStart") && map_text.contains("_stackEnd"),
        ".map file must include _stackStart and _stackEnd"
    );

    let mut vm = must(Vm::from_qvm(&emitted.qvm_bytes), "load VM for map symbols");
    let loaded = vm.load_symbols_text(map_text.as_bytes());
    assert!(
        loaded >= 2,
        "Vm::load_symbols_text should parse code symbols from emitted .map"
    );
    assert_eq!(
        vm.value_to_symbol(0),
        "vmMain",
        "code offset 0 should resolve to vmMain"
    );
    assert!(
        vm.symbol_to_value("helper") > 0,
        "helper should resolve to a positive code offset"
    );
}

#[test]
fn error_undefined_symbol_reports_file_and_line() {
    let src = "code\nproc vmMain 0 0\nADDRGP4 missing_symbol\nCALLI4\nRETI4\nendproc vmMain 0 0\n";
    let res = assemble_qvm(&[("broken.asm", src)], &Q3AsmOptions::default());
    assert!(res.is_err(), "undefined symbol must fail assembly");
    if let Err(err) = res {
        assert_eq!(err.file, "broken.asm", "error must report offending file");
        assert_eq!(err.line, 3, "error must report 1-based offending line");
        assert!(
            err.message.contains("missing_symbol"),
            "error message should name the undefined symbol, got: {}",
            err.message
        );
        assert!(
            err.to_string().starts_with("broken.asm:3:"),
            "Display impl should format as `file:line: message`, got: {err}"
        );
    }
}

#[test]
fn error_duplicate_export_across_files() {
    let unit_a =
        "code\nexport shared_fn\nproc shared_fn 0 0\nCNSTI4 1\nRETI4\nendproc shared_fn 0 0\n";
    let unit_b = "code\nexport shared_fn\n";
    let res = assemble_qvm(
        &[("a.asm", unit_a), ("b.asm", unit_b)],
        &Q3AsmOptions::default(),
    );
    assert!(res.is_err(), "duplicate export across files must error");
    if let Err(err) = res {
        assert_eq!(
            err.file, "b.asm",
            "duplicate export should point to second file"
        );
        assert_eq!(err.line, 2, "duplicate export should point to line 2");
        assert!(
            err.message.contains("duplicate export"),
            "unexpected error message: {}",
            err.message
        );
    }
}

#[test]
fn error_duplicate_symbol_definition() {
    let src = "code\nproc dup 0 0\nCNSTI4 0\nRETI4\nendproc dup 0 0\nproc dup 0 0\nCNSTI4 1\nRETI4\nendproc dup 0 0\n";
    let res = assemble_qvm(&[("dup.asm", src)], &Q3AsmOptions::default());
    assert!(res.is_err(), "duplicate proc definition must error");
    if let Err(err) = res {
        assert_eq!(
            err.line, 6,
            "duplicate definition error should report line 6"
        );
        assert!(
            err.message.contains("duplicate symbol"),
            "unexpected error message: {}",
            err.message
        );
    }
}

#[test]
fn error_bad_directive_and_undef_opcode() {
    let bad_dir = "code\nBOGUS_DIRECTIVE 42\n";
    let res_dir = assemble_qvm(&[("bad.asm", bad_dir)], &Q3AsmOptions::default());
    assert!(res_dir.is_err(), "unknown directive must error");
    if let Err(err) = res_dir {
        assert_eq!(err.file, "bad.asm", "should report bad.asm");
        assert_eq!(err.line, 2, "should report line 2");
        assert!(
            err.message.contains("unknown"),
            "expected unknown directive error, got: {}",
            err.message
        );
    }

    let undef_op = "code\nproc vmMain 0 0\nCVFF4 4\nendproc vmMain 0 0\n";
    let res_undef = assemble_qvm(&[("undef.asm", undef_op)], &Q3AsmOptions::default());
    assert!(res_undef.is_err(), "OP_UNDEF mnemonic (CVFF4) must error");
    if let Err(err) = res_undef {
        assert_eq!(err.line, 3, "CVFF4 error should be on line 3");
        assert!(
            err.message.contains("undefined opcode"),
            "expected undefined opcode error, got: {}",
            err.message
        );
    }
}

#[test]
fn error_invalid_operands_byte_align_skip_cvii4() {
    let cases = [
        ("data\nbyte 3 42\n", "unsupported `byte` width"),
        ("data\nalign 3\n", "power of two"),
        ("bss\nskip -4\n", "negative skip"),
        (
            "code\nproc f 0 0\nCVII4 4\nendproc f 0 0\n",
            "sign extension",
        ),
    ];
    for (src, expected_substr) in cases {
        let res = assemble_qvm(&[("invalid.asm", src)], &Q3AsmOptions::default());
        assert!(res.is_err(), "expected assembly failure for `{src}`");
        if let Err(err) = res {
            assert!(
                err.message.contains(expected_substr),
                "expected `{expected_substr}` in error message, got: {}",
                err.message
            );
        }
    }
}

#[test]
fn error_frame_size_and_arg_offset_limits() {
    let big_frame = "code\nproc huge 32768 0\nendproc huge 32768 0\n";
    let res_frame = assemble_qvm(&[("frame.asm", big_frame)], &Q3AsmOptions::default());
    assert!(res_frame.is_err(), "frame >= 32767 must error");

    let mut many_args = String::from("code\nproc vmMain 0 256\n");
    for _ in 0..63 {
        many_args.push_str("CNSTI4 0\nARGI4\n");
    }
    many_args.push_str("endproc vmMain 0 256\n");
    let res_args = assemble_qvm(&[("args.asm", &many_args)], &Q3AsmOptions::default());
    assert!(
        res_args.is_err(),
        "63rd ARGI4 (offset 8 + 62*4 = 256) must error"
    );
}

#[test]
fn custom_stack_size_and_null_guard_reservation() {
    let src = r"
code
export vmMain
proc vmMain 0 0
CNSTI4 0
RETI4
endproc vmMain 0 0

data
align 4
LABELV first_global
byte 4 123

bss
align 4
LABELV first_bss
skip 12
";
    let opts = Q3AsmOptions {
        format: QvmFormatVersion::Ver2,
        stack_size: 4096,
        emit_map_symbols: MapSymbolMode::Emit,
    };
    let assembled = must(
        assemble_qvm(&[("stack.asm", src)], &opts),
        "assemble custom stack QVM",
    );

    assert_eq!(
        find_symbol(&assembled, "first_global"),
        4,
        "NULL guard must occupy addresses 0..4"
    );
    assert_eq!(
        assembled.bss_length,
        12 + 4096,
        "bss_length must include aligned bss data plus custom stack_size"
    );
    let stack_start = find_symbol(&assembled, "_stackStart");
    let stack_end = find_symbol(&assembled, "_stackEnd");
    assert_eq!(
        stack_end - stack_start,
        4096,
        "_stackEnd - _stackStart must equal configured stack_size"
    );
}
