use std::path::Path;

use ioq3_qcommon::vfs::VirtualFs;
use ioq3_qcommon::vm::{
    OP_ADD, OP_ADDF, OP_ARG, OP_BAND, OP_BCOM, OP_BLOCK_COPY, OP_BOR, OP_BREAK, OP_BXOR, OP_CALL,
    OP_CONST, OP_CVFI, OP_CVIF, OP_DIVF, OP_DIVI, OP_DIVU, OP_ENTER, OP_EQ, OP_EQF, OP_GEF, OP_GEI,
    OP_GEU, OP_GTF, OP_GTI, OP_GTU, OP_IGNORE, OP_JUMP, OP_LEAVE, OP_LEF, OP_LEI, OP_LEU, OP_LOAD1,
    OP_LOAD2, OP_LOAD4, OP_LOCAL, OP_LSH, OP_LTF, OP_LTI, OP_LTU, OP_MODI, OP_MODU, OP_MULF,
    OP_MULI, OP_MULU, OP_NE, OP_NEF, OP_NEGF, OP_NEGI, OP_POP, OP_PUSH, OP_RSHI, OP_RSHU, OP_SEX8,
    OP_SEX16, OP_STORE1, OP_STORE2, OP_STORE4, OP_SUB, OP_SUBF, OP_UNDEF, OPSTACK_SIZE, VM_MAGIC,
    VM_MAGIC_VER2, Vm,
};
use ioq3_qcommon::vm_disasm::{
    DecodedInstruction, MAX_DATA_SEGMENT_SIZE, QVM_HEADER_SIZE, QVM_HEADER_SIZE_VER2,
    QVM_OPCODE_COUNT, QvmDisasmError, QvmModuleInfo, QvmOpcode, VerifyIssueKind,
    assemble_qvm_for_test, disassemble_qvm, profile_qvm, verify_qvm,
};

const REAL_Q3A_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a";

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive 60-opcode reference table verifies every Q3A opcode against vm.rs"
)]
#[test]
fn all_60_opcodes_metadata_and_roundtrip() {
    let expected: [(QvmOpcode, i32, &str, usize, i32); QVM_OPCODE_COUNT] = [
        (QvmOpcode::Undef, OP_UNDEF, "UNDEF", 0, 0),
        (QvmOpcode::Ignore, OP_IGNORE, "IGNORE", 0, 0),
        (QvmOpcode::Break, OP_BREAK, "BREAK", 0, 0),
        (QvmOpcode::Enter, OP_ENTER, "ENTER", 4, 0),
        (QvmOpcode::Leave, OP_LEAVE, "LEAVE", 4, -1),
        (QvmOpcode::Call, OP_CALL, "CALL", 0, 0),
        (QvmOpcode::Push, OP_PUSH, "PUSH", 0, 1),
        (QvmOpcode::Pop, OP_POP, "POP", 0, -1),
        (QvmOpcode::Const, OP_CONST, "CONST", 4, 1),
        (QvmOpcode::Local, OP_LOCAL, "LOCAL", 4, 1),
        (QvmOpcode::Jump, OP_JUMP, "JUMP", 0, -1),
        (QvmOpcode::Eq, OP_EQ, "EQ", 4, -2),
        (QvmOpcode::Ne, OP_NE, "NE", 4, -2),
        (QvmOpcode::Lti, OP_LTI, "LTI", 4, -2),
        (QvmOpcode::Lei, OP_LEI, "LEI", 4, -2),
        (QvmOpcode::Gti, OP_GTI, "GTI", 4, -2),
        (QvmOpcode::Gei, OP_GEI, "GEI", 4, -2),
        (QvmOpcode::Ltu, OP_LTU, "LTU", 4, -2),
        (QvmOpcode::Leu, OP_LEU, "LEU", 4, -2),
        (QvmOpcode::Gtu, OP_GTU, "GTU", 4, -2),
        (QvmOpcode::Geu, OP_GEU, "GEU", 4, -2),
        (QvmOpcode::Eqf, OP_EQF, "EQF", 4, -2),
        (QvmOpcode::Nef, OP_NEF, "NEF", 4, -2),
        (QvmOpcode::Ltf, OP_LTF, "LTF", 4, -2),
        (QvmOpcode::Lef, OP_LEF, "LEF", 4, -2),
        (QvmOpcode::Gtf, OP_GTF, "GTF", 4, -2),
        (QvmOpcode::Gef, OP_GEF, "GEF", 4, -2),
        (QvmOpcode::Load1, OP_LOAD1, "LOAD1", 0, 0),
        (QvmOpcode::Load2, OP_LOAD2, "LOAD2", 0, 0),
        (QvmOpcode::Load4, OP_LOAD4, "LOAD4", 0, 0),
        (QvmOpcode::Store1, OP_STORE1, "STORE1", 0, -2),
        (QvmOpcode::Store2, OP_STORE2, "STORE2", 0, -2),
        (QvmOpcode::Store4, OP_STORE4, "STORE4", 0, -2),
        (QvmOpcode::Arg, OP_ARG, "ARG", 1, -1),
        (QvmOpcode::BlockCopy, OP_BLOCK_COPY, "BLOCK_COPY", 4, -2),
        (QvmOpcode::Sex8, OP_SEX8, "SEX8", 0, 0),
        (QvmOpcode::Sex16, OP_SEX16, "SEX16", 0, 0),
        (QvmOpcode::Negi, OP_NEGI, "NEGI", 0, 0),
        (QvmOpcode::Add, OP_ADD, "ADD", 0, -1),
        (QvmOpcode::Sub, OP_SUB, "SUB", 0, -1),
        (QvmOpcode::Divi, OP_DIVI, "DIVI", 0, -1),
        (QvmOpcode::Divu, OP_DIVU, "DIVU", 0, -1),
        (QvmOpcode::Modi, OP_MODI, "MODI", 0, -1),
        (QvmOpcode::Modu, OP_MODU, "MODU", 0, -1),
        (QvmOpcode::Muli, OP_MULI, "MULI", 0, -1),
        (QvmOpcode::Mulu, OP_MULU, "MULU", 0, -1),
        (QvmOpcode::Band, OP_BAND, "BAND", 0, -1),
        (QvmOpcode::Bor, OP_BOR, "BOR", 0, -1),
        (QvmOpcode::Bxor, OP_BXOR, "BXOR", 0, -1),
        (QvmOpcode::Bcom, OP_BCOM, "BCOM", 0, 0),
        (QvmOpcode::Lsh, OP_LSH, "LSH", 0, -1),
        (QvmOpcode::Rshi, OP_RSHI, "RSHI", 0, -1),
        (QvmOpcode::Rshu, OP_RSHU, "RSHU", 0, -1),
        (QvmOpcode::Negf, OP_NEGF, "NEGF", 0, 0),
        (QvmOpcode::Addf, OP_ADDF, "ADDF", 0, -1),
        (QvmOpcode::Subf, OP_SUBF, "SUBF", 0, -1),
        (QvmOpcode::Divf, OP_DIVF, "DIVF", 0, -1),
        (QvmOpcode::Mulf, OP_MULF, "MULF", 0, -1),
        (QvmOpcode::Cvif, OP_CVIF, "CVIF", 0, 0),
        (QvmOpcode::Cvfi, OP_CVFI, "CVFI", 0, 0),
    ];

    assert_eq!(
        QvmOpcode::ALL.len(),
        QVM_OPCODE_COUNT,
        "QvmOpcode::ALL must list all 60 opcodes"
    );

    let mut program = Vec::with_capacity(QVM_OPCODE_COUNT);
    for (idx, &(op, vm_const, mnemonic, op_bytes, delta)) in expected.iter().enumerate() {
        let byte = u8::try_from(idx).expect("opcode index fits in u8");
        assert_eq!(
            QvmOpcode::ALL[idx],
            op,
            "QvmOpcode::ALL[{idx}] order mismatch"
        );
        assert_eq!(i32::from(op.to_u8()), vm_const, "{op:?} must match vm.rs");
        assert_eq!(u8::from(op), byte, "From<QvmOpcode> for u8 mismatch");
        assert_eq!(QvmOpcode::from_u8(byte), Some(op), "from_u8({byte}) failed");
        assert_eq!(
            QvmOpcode::try_from(byte),
            Ok(op),
            "TryFrom<u8> for {byte} failed"
        );
        assert_eq!(op.mnemonic(), mnemonic, "mnemonic mismatch for {op:?}");
        assert_eq!(op.to_string(), mnemonic, "Display mismatch for {op:?}");
        assert_eq!(
            op.operand_bytes(),
            op_bytes,
            "operand_bytes mismatch for {op:?}"
        );
        assert_eq!(op.stack_delta(), delta, "stack_delta mismatch for {op:?}");
        assert_eq!(
            op.is_conditional_branch(),
            (11..=26).contains(&idx),
            "is_conditional_branch mismatch for {op:?}"
        );

        let operand = match op_bytes {
            0 => None,
            1 => Some(0xAB),
            4 => Some(if idx % 2 == 0 {
                -1000 - i32::try_from(idx).expect("idx fits i32")
            } else {
                0x0010_0000 + i32::try_from(idx).expect("idx fits i32")
            }),
            other => panic!("unexpected operand width {other}"),
        };
        program.push((op, operand));
    }

    for unknown in 60_u8..=u8::MAX {
        assert_eq!(
            QvmOpcode::from_u8(unknown),
            None,
            "byte {unknown} must not decode to an opcode"
        );
        assert_eq!(
            QvmOpcode::try_from(unknown),
            Err(unknown),
            "TryFrom must reject unknown byte {unknown}"
        );
    }

    let data = [0x11_u8, 0x22, 0x33, 0x44];
    let lit = b"quake3\0";
    let image = assemble_qvm_for_test(&program, &data, lit, 256);
    let (info, decoded) = disassemble_qvm(&image).expect("round-trip disassemble must succeed");

    assert_eq!(info.magic, VM_MAGIC, "header magic must be VM_MAGIC");
    assert!(!info.is_ver2(), "1.32b header must not report is_ver2");
    assert_eq!(
        info.instruction_count,
        u32::try_from(QVM_OPCODE_COUNT).expect("60 fits u32"),
        "instruction_count must equal 60"
    );
    assert_eq!(
        info.code_offset,
        u32::try_from(QVM_HEADER_SIZE).expect("32 fits u32"),
        "code_offset must follow 32-byte header"
    );
    assert_eq!(info.data_length, 4, "data_length preserved");
    assert_eq!(info.lit_length, 7, "lit_length preserved");
    assert_eq!(info.bss_length, 256, "bss_length preserved");
    assert_eq!(info.jump_targets_length, 0, "v1 header has 0 jtrg length");
    assert_eq!(
        decoded.len(),
        QVM_OPCODE_COUNT,
        "all 60 instructions decoded"
    );

    let mut expected_byte_offset = 0_usize;
    for (idx, (inst, &(expected_op, expected_operand))) in
        decoded.iter().zip(program.iter()).enumerate()
    {
        assert_eq!(
            inst.pc,
            u32::try_from(idx).expect("idx fits u32"),
            "pc mismatch at {idx}"
        );
        assert_eq!(
            inst.byte_offset, expected_byte_offset,
            "byte_offset mismatch at pc {idx} ({expected_op})"
        );
        assert_eq!(inst.opcode, expected_op, "opcode mismatch at pc {idx}");
        assert_eq!(
            inst.operand, expected_operand,
            "operand mismatch at pc {idx} ({expected_op})"
        );
        expected_byte_offset += 1 + expected_op.operand_bytes();
    }
    assert_eq!(
        info.code_length,
        u32::try_from(expected_byte_offset).expect("code length fits u32"),
        "code_length matches exact encoded byte count"
    );
}

#[test]
fn decoded_instruction_display_formatting() {
    let cases = [
        (
            DecodedInstruction {
                pc: 42,
                byte_offset: 120,
                opcode: QvmOpcode::Enter,
                operand: Some(32),
            },
            "000042: ENTER 32",
        ),
        (
            DecodedInstruction {
                pc: 43,
                byte_offset: 125,
                opcode: QvmOpcode::Const,
                operand: Some(-1),
            },
            "000043: CONST -1",
        ),
        (
            DecodedInstruction {
                pc: 44,
                byte_offset: 130,
                opcode: QvmOpcode::Call,
                operand: None,
            },
            "000044: CALL",
        ),
        (
            DecodedInstruction {
                pc: 0,
                byte_offset: 0,
                opcode: QvmOpcode::Arg,
                operand: Some(12),
            },
            "000000: ARG 12",
        ),
        (
            DecodedInstruction {
                pc: 1_234_567,
                byte_offset: 4_000_000,
                opcode: QvmOpcode::BlockCopy,
                operand: Some(64),
            },
            "1234567: BLOCK_COPY 64",
        ),
    ];

    for (inst, expected) in cases {
        assert_eq!(
            inst.to_string(),
            expected,
            "Display formatting mismatch for {inst:?}"
        );
    }
}

#[test]
fn disassembler_rejects_malformed_headers_code_opcodes_and_data_bounds() {
    // Truncated headers (empty, partial v1, v2 missing jtrgLength).
    assert_eq!(
        disassemble_qvm(&[]),
        Err(QvmDisasmError::TruncatedHeader),
        "empty input must return TruncatedHeader"
    );
    assert_eq!(
        disassemble_qvm(&[0_u8; 31]),
        Err(QvmDisasmError::TruncatedHeader),
        "31-byte buffer must return TruncatedHeader"
    );

    let mut v2_short = vec![0_u8; QVM_HEADER_SIZE];
    v2_short[0..4].copy_from_slice(&VM_MAGIC_VER2.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&v2_short),
        Err(QvmDisasmError::TruncatedHeader),
        "32-byte VER2 header without jtrgLength must return TruncatedHeader"
    );

    // Invalid magic.
    let mut bad_magic = vec![0_u8; QVM_HEADER_SIZE];
    bad_magic[0..4].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&bad_magic),
        Err(QvmDisasmError::InvalidMagic(0x1234_5678)),
        "unrecognized magic must return InvalidMagic"
    );

    // Unknown opcode byte at pc = 1.
    let mut bad_op = assemble_qvm_for_test(
        &[
            (QvmOpcode::Enter, Some(8)),
            (QvmOpcode::Push, None),
            (QvmOpcode::Leave, Some(8)),
        ],
        &[],
        &[],
        64,
    );
    // Enter is 5 bytes (offset 32..37); pc=1 opcode is at byte 37.
    bad_op[QVM_HEADER_SIZE + 5] = 60;
    assert_eq!(
        disassemble_qvm(&bad_op),
        Err(QvmDisasmError::UnknownOpcode { pc: 1, byte: 60 }),
        "opcode byte 60 at pc 1 must return UnknownOpcode"
    );
    bad_op[QVM_HEADER_SIZE + 5] = 0xFF;
    assert_eq!(
        disassemble_qvm(&bad_op),
        Err(QvmDisasmError::UnknownOpcode { pc: 1, byte: 0xFF }),
        "opcode byte 0xFF at pc 1 must return UnknownOpcode"
    );

    // Truncated 4-byte operand inside code segment.
    let mut trunc_code = assemble_qvm_for_test(&[(QvmOpcode::Const, Some(1234))], &[], &[], 0);
    trunc_code.truncate(QVM_HEADER_SIZE + 3);
    // Adjust codeLength to 3 and dataOffset to 35 so data bounds stay valid, isolating TruncatedCode.
    trunc_code[12..16].copy_from_slice(&3_u32.to_le_bytes());
    trunc_code[16..20].copy_from_slice(&35_u32.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&trunc_code),
        Err(QvmDisasmError::TruncatedCode),
        "mid-operand EOF must return TruncatedCode"
    );

    // Truncated 1-byte ARG operand.
    let mut trunc_arg = assemble_qvm_for_test(&[(QvmOpcode::Arg, Some(8))], &[], &[], 0);
    trunc_arg.truncate(QVM_HEADER_SIZE + 1);
    trunc_arg[12..16].copy_from_slice(&1_u32.to_le_bytes());
    trunc_arg[16..20].copy_from_slice(&33_u32.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&trunc_arg),
        Err(QvmDisasmError::TruncatedCode),
        "missing ARG byte must return TruncatedCode"
    );

    // Declared instructionCount exceeds code bytes.
    let mut extra_count = assemble_qvm_for_test(&[(QvmOpcode::Push, None)], &[], &[], 0);
    extra_count[4..8].copy_from_slice(&5_u32.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&extra_count),
        Err(QvmDisasmError::TruncatedCode),
        "instructionCount past code end must return TruncatedCode"
    );

    // Invalid data bounds (dataLength exceeds file).
    let mut bad_data = assemble_qvm_for_test(&[(QvmOpcode::Push, None)], &[1, 2, 3, 4], &[], 0);
    bad_data[20..24].copy_from_slice(&1024_u32.to_le_bytes());
    assert_eq!(
        disassemble_qvm(&bad_data),
        Err(QvmDisasmError::InvalidDataBounds),
        "dataLength past EOF must return InvalidDataBounds"
    );

    // Negative bssLength in signed i32 header rejected as InvalidDataBounds.
    let mut neg_bss = assemble_qvm_for_test(&[(QvmOpcode::Push, None)], &[], &[], 0);
    neg_bss[28..32].copy_from_slice(&(-4_i32).to_le_bytes());
    assert_eq!(
        disassemble_qvm(&neg_bss),
        Err(QvmDisasmError::InvalidDataBounds),
        "negative bssLength must return InvalidDataBounds"
    );

    // Error Display messages are non-empty and descriptive.
    let err = QvmDisasmError::UnknownOpcode { pc: 7, byte: 0xFE };
    assert!(
        err.to_string().contains("0xfe") && err.to_string().contains('7'),
        "UnknownOpcode Display must report byte and pc"
    );
}

#[test]
fn disassembler_supports_ver2_and_padded_code_length() {
    // Build a valid VM_MAGIC_VER2 image with 2 jump targets and 4-byte padded code.
    let mut code = Vec::new();
    code.push(QvmOpcode::Enter.to_u8());
    code.extend_from_slice(&8_i32.to_le_bytes());
    code.push(QvmOpcode::Const.to_u8());
    code.extend_from_slice(&7_i32.to_le_bytes());
    code.push(QvmOpcode::Leave.to_u8());
    code.extend_from_slice(&8_i32.to_le_bytes());
    // Pad code from 15 bytes to 16 bytes (matching q3asm 4-byte code padding).
    code.push(0);

    let data = 0x1234_5678_i32.to_le_bytes();
    let lit = b"ver2";
    let jtrg = [0_i32, 2_i32];

    let mut image = Vec::new();
    image.extend_from_slice(&VM_MAGIC_VER2.to_le_bytes());
    image.extend_from_slice(&3_i32.to_le_bytes()); // instructionCount
    image.extend_from_slice(&(i32::try_from(QVM_HEADER_SIZE_VER2).expect("36")).to_le_bytes());
    image.extend_from_slice(&(i32::try_from(code.len()).expect("16")).to_le_bytes());
    image.extend_from_slice(
        &(i32::try_from(QVM_HEADER_SIZE_VER2 + code.len()).expect("52")).to_le_bytes(),
    );
    image.extend_from_slice(&4_i32.to_le_bytes()); // dataLength
    image.extend_from_slice(&4_i32.to_le_bytes()); // litLength
    image.extend_from_slice(&56_i32.to_le_bytes()); // bssLength (total 64 -> mask 63)
    image.extend_from_slice(&8_i32.to_le_bytes()); // jtrgLength
    image.extend_from_slice(&code);
    image.extend_from_slice(&data);
    image.extend_from_slice(lit);
    for target in jtrg {
        image.extend_from_slice(&target.to_le_bytes());
    }

    let (info, insts) = disassemble_qvm(&image).expect("VER2 image must disassemble");
    let vm_parsed = Vm::parse_qvm(&image).expect("vm.rs parse_qvm must agree");
    assert!(info.is_ver2(), "VER2 flag must be true");
    assert_eq!(info.magic, vm_parsed.magic, "magic matches vm.rs");
    assert_eq!(
        usize::try_from(info.instruction_count).expect("fits usize"),
        vm_parsed.instruction_count,
        "instruction_count matches vm.rs"
    );
    assert_eq!(
        usize::try_from(info.code_length).expect("fits usize"),
        vm_parsed.code_length,
        "code_length matches vm.rs"
    );
    assert_eq!(
        info.data_mask(),
        Some(vm_parsed.data_mask),
        "data_mask matches vm.rs"
    );
    assert_eq!(info.jump_targets_length, 8, "jump_targets_length preserved");
    assert_eq!(insts.len(), 3, "trailing padding byte ignored cleanly");

    let report = verify_qvm(&info, &insts);
    assert!(
        report.valid,
        "VER2 program must verify cleanly: {:?}",
        report.issues
    );

    // Truncating the VER2 jump target table must fail with InvalidDataBounds.
    let truncated_jtrg = &image[..image.len() - 4];
    assert_eq!(
        disassemble_qvm(truncated_jtrg),
        Err(QvmDisasmError::InvalidDataBounds),
        "truncated VER2 jump table must return InvalidDataBounds"
    );
}

#[test]
fn verifier_accepts_valid_multifunction_program_with_branches_and_syscalls() {
    // Function 0 (pc 0..16): calls helper at pc 16, performs two syscalls (-1 and -8),
    // branches conditionally with early return, and performs a valid BLOCK_COPY.
    // Function 1 (pc 16..23): computes (10 + 20 + 30) via stack depth 3 and returns.
    let program = [
        (QvmOpcode::Enter, Some(32)),     // 0
        (QvmOpcode::Const, Some(16)),     // 1 -> calls pc 16
        (QvmOpcode::Call, None),          // 2
        (QvmOpcode::Arg, Some(8)),        // 3
        (QvmOpcode::Const, Some(-1)),     // 4 -> syscall #0
        (QvmOpcode::Call, None),          // 5
        (QvmOpcode::Const, Some(0)),      // 6
        (QvmOpcode::Eq, Some(11)),        // 7 -> branch to pc 11
        (QvmOpcode::Const, Some(-8)),     // 8 -> syscall #7
        (QvmOpcode::Call, None),          // 9
        (QvmOpcode::Leave, Some(32)),     // 10 (early return)
        (QvmOpcode::Const, Some(0)),      // 11
        (QvmOpcode::Const, Some(16)),     // 12
        (QvmOpcode::BlockCopy, Some(16)), // 13
        (QvmOpcode::Push, None),          // 14
        (QvmOpcode::Leave, Some(32)),     // 15
        // Function 1 at pc 16:
        (QvmOpcode::Enter, Some(8)),  // 16
        (QvmOpcode::Const, Some(10)), // 17 (depth 1)
        (QvmOpcode::Const, Some(20)), // 18 (depth 2)
        (QvmOpcode::Const, Some(30)), // 19 (depth 3 -> peak)
        (QvmOpcode::Add, None),       // 20 (depth 2)
        (QvmOpcode::Add, None),       // 21 (depth 1)
        (QvmOpcode::Leave, Some(8)),  // 22 (depth 0)
    ];

    let qvm = assemble_qvm_for_test(&program, &[0_u8; 32], b"ok\0\0", 128);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble valid program");
    let report = verify_qvm(&info, &insts);

    assert!(
        report.valid,
        "valid program must pass verification: {:?}",
        report.issues
    );
    assert!(report.issues.is_empty(), "valid program must have 0 issues");
    assert_eq!(report.instruction_count, 23, "instruction_count");
    assert_eq!(report.function_count, 2, "function_count");
    assert_eq!(report.syscall_sites, 2, "two negative-const syscall sites");
    assert_eq!(
        report.max_observed_opstack, 3,
        "peak operand stack depth must be 3"
    );

    // Cross-check with Vm::from_qvm to ensure full binary compatibility with vm.rs.
    let vm = Vm::from_qvm(&qvm).expect("assembled QVM must also load in Vm::from_qvm");
    assert_eq!(
        vm.instruction_count,
        usize::try_from(info.instruction_count).expect("fits usize"),
        "Vm::from_qvm instruction_count matches"
    );
    assert_eq!(
        Some(vm.data_mask),
        info.data_mask(),
        "Vm::from_qvm data_mask matches"
    );
}

#[test]
fn verifier_catches_branch_jump_and_call_out_of_range() {
    let branch_ops = [
        QvmOpcode::Eq,
        QvmOpcode::Ne,
        QvmOpcode::Lti,
        QvmOpcode::Lei,
        QvmOpcode::Gti,
        QvmOpcode::Gei,
        QvmOpcode::Ltu,
        QvmOpcode::Leu,
        QvmOpcode::Gtu,
        QvmOpcode::Geu,
        QvmOpcode::Eqf,
        QvmOpcode::Nef,
        QvmOpcode::Ltf,
        QvmOpcode::Lef,
        QvmOpcode::Gtf,
        QvmOpcode::Gef,
    ];

    for op in branch_ops {
        for bad_target in [-1_i32, 6, 999] {
            let program = [
                (QvmOpcode::Enter, Some(8)),
                (QvmOpcode::Const, Some(1)),
                (QvmOpcode::Const, Some(2)),
                (op, Some(bad_target)),
                (QvmOpcode::Const, Some(0)),
                (QvmOpcode::Leave, Some(8)),
            ];
            let qvm = assemble_qvm_for_test(&program, &[], &[], 64);
            let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
            let report = verify_qvm(&info, &insts);
            assert!(
                !report.valid,
                "{op} targeting {bad_target} must fail verification"
            );
            assert_eq!(
                report.issues.len(),
                1,
                "{op} targeting {bad_target} should produce exactly 1 issue"
            );
            assert_eq!(
                report.issues[0].pc, 3,
                "branch error must point to pc 3 for {op}"
            );
            assert_eq!(
                report.issues[0].kind,
                VerifyIssueKind::BranchOutOfRange,
                "expected BranchOutOfRange for {op}"
            );
        }
    }

    // Static CONST + JUMP out of range and positive CONST + CALL out of range.
    let bad_jump_call = [
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Const, Some(99)),
        (QvmOpcode::Jump, None),
        (QvmOpcode::Const, Some(100)),
        (QvmOpcode::Call, None),
        (QvmOpcode::Leave, Some(8)),
    ];
    let qvm = assemble_qvm_for_test(&bad_jump_call, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "bad static JUMP/CALL must fail");
    let branch_pcs: Vec<u32> = report
        .issues
        .iter()
        .filter(|i| i.kind == VerifyIssueKind::BranchOutOfRange)
        .map(|i| i.pc)
        .collect();
    assert_eq!(
        branch_pcs,
        vec![2, 4],
        "expected BranchOutOfRange at JUMP (pc 2) and CALL (pc 4)"
    );
}

#[test]
fn verifier_catches_enter_leave_empty_function_and_stack_underflow() {
    // 1. Empty function: ENTER immediately followed by LEAVE.
    let empty_fn = [(QvmOpcode::Enter, Some(8)), (QvmOpcode::Leave, Some(8))];
    let qvm = assemble_qvm_for_test(&empty_fn, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "empty function must fail verification");
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.pc == 0 && i.kind == VerifyIssueKind::EmptyFunction),
        "expected EmptyFunction at pc 0, got {:?}",
        report.issues
    );

    // 2. ENTER without LEAVE at EOF.
    let missing_leave = [(QvmOpcode::Enter, Some(8)), (QvmOpcode::Const, Some(1))];
    let qvm = assemble_qvm_for_test(&missing_leave, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "unclosed ENTER must fail");
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.pc == 0 && i.kind == VerifyIssueKind::UnmatchedEnterLeave),
        "expected UnmatchedEnterLeave at pc 0, got {:?}",
        report.issues
    );

    // 3. LEAVE outside any function.
    let stray_leave = [(QvmOpcode::Const, Some(0)), (QvmOpcode::Leave, Some(8))];
    let qvm = assemble_qvm_for_test(&stray_leave, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "stray LEAVE must fail");
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.pc == 1 && i.kind == VerifyIssueKind::UnmatchedEnterLeave),
        "expected UnmatchedEnterLeave at pc 1, got {:?}",
        report.issues
    );

    // 4. Mismatched ENTER/LEAVE frame sizes.
    let bad_frame = [
        (QvmOpcode::Enter, Some(16)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Leave, Some(8)),
    ];
    let qvm = assemble_qvm_for_test(&bad_frame, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "mismatched frame size must fail");
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.pc == 2 && i.kind == VerifyIssueKind::UnmatchedEnterLeave),
        "expected UnmatchedEnterLeave at pc 2, got {:?}",
        report.issues
    );

    // 4b. ENTER followed by another ENTER before any LEAVE.
    let nested_enter = [
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Const, Some(1)),
        (QvmOpcode::Leave, Some(8)),
    ];
    let qvm = assemble_qvm_for_test(&nested_enter, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "missing LEAVE before next ENTER must fail");
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.pc == 0 && i.kind == VerifyIssueKind::UnmatchedEnterLeave),
        "expected UnmatchedEnterLeave at pc 0, got {:?}",
        report.issues
    );

    // 5. Stack underflow on binary ADD with only one operand and POP on empty stack.
    let underflow_prog = [
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Pop, None),      // pc 1: depth 0 < 1
        (QvmOpcode::Const, Some(5)), // pc 2: depth 1
        (QvmOpcode::Add, None),      // pc 3: depth 1 < 2
        (QvmOpcode::Const, Some(0)), // pc 4: depth 1
        (QvmOpcode::Leave, Some(8)), // pc 5: depth 0
    ];
    let qvm = assemble_qvm_for_test(&underflow_prog, &[], &[], 64);
    let (info, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "stack underflow must fail verification");
    let uf_pcs: Vec<u32> = report
        .issues
        .iter()
        .filter(|i| i.kind == VerifyIssueKind::StackUnderflow)
        .map(|i| i.pc)
        .collect();
    assert_eq!(
        uf_pcs,
        vec![1, 3],
        "expected StackUnderflow at pc 1 (POP) and pc 3 (ADD)"
    );
}

#[test]
fn verifier_catches_data_segment_overflow() {
    // 1. bssLength exceeding MAX_DATA_SEGMENT_SIZE (1 << 30) overflows power-of-two data_mask.
    let valid_body = [
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Leave, Some(8)),
    ];
    let qvm = assemble_qvm_for_test(&valid_body, &[], &[], MAX_DATA_SEGMENT_SIZE + 1);
    let (info, insts) = disassemble_qvm(&qvm).expect("non-negative i32 bss disassembles");
    assert_eq!(
        info.data_mask(),
        None,
        "oversized data+lit+bss must yield None data_mask"
    );
    let report = verify_qvm(&info, &insts);
    assert!(!report.valid, "oversized data segment must fail");
    assert_eq!(
        report.issues.len(),
        1,
        "expected single DataSegmentOverflow issue"
    );
    assert_eq!(
        report.issues[0].kind,
        VerifyIssueKind::DataSegmentOverflow,
        "expected DataSegmentOverflow"
    );
    assert!(
        report.issues[0]
            .to_string()
            .contains("data segment overflow"),
        "VerificationIssue Display mentions data segment overflow"
    );

    // 2. Direct QvmModuleInfo where data + lit + bss overflows 32-bit range.
    let huge_info = QvmModuleInfo {
        magic: VM_MAGIC,
        instruction_count: 3,
        code_offset: 32,
        code_length: 15,
        data_offset: 47,
        data_length: 0x3000_0000,
        lit_length: 0x1000_0000,
        bss_length: 4,
        jump_targets_length: 0,
    };
    let report_huge = verify_qvm(&huge_info, &insts);
    assert!(
        report_huge
            .issues
            .iter()
            .any(|i| i.kind == VerifyIssueKind::DataSegmentOverflow),
        "combined data+lit+bss > 1<<30 must trigger DataSegmentOverflow"
    );

    // 3. BLOCK_COPY exceeding data_mask + 1 or negative length.
    let bad_bcopy = [
        (QvmOpcode::Enter, Some(8)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::BlockCopy, Some(128)), // data_mask + 1 is 64 -> overflow!
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::BlockCopy, Some(-4)), // negative length -> overflow!
        (QvmOpcode::Const, Some(0)),
        (QvmOpcode::Leave, Some(8)),
    ];
    let qvm_bcopy = assemble_qvm_for_test(&bad_bcopy, &[], &[], 64);
    let (info_bcopy, insts_bcopy) = disassemble_qvm(&qvm_bcopy).expect("disassemble");
    let report_bcopy = verify_qvm(&info_bcopy, &insts_bcopy);
    assert!(
        !report_bcopy.valid,
        "oversized/negative BLOCK_COPY must fail"
    );
    let overflow_pcs: Vec<u32> = report_bcopy
        .issues
        .iter()
        .filter(|i| i.kind == VerifyIssueKind::DataSegmentOverflow)
        .map(|i| i.pc)
        .collect();
    assert_eq!(
        overflow_pcs,
        vec![3, 6],
        "expected DataSegmentOverflow at pc 3 and pc 6"
    );
}

#[test]
fn profiler_counts_opcodes_sorts_top_opcodes_and_records_function_entries() {
    // Empty input yields zeroed profile.
    let empty_profile = profile_qvm(&[]);
    assert_eq!(empty_profile.total_instructions, 0, "empty total");
    assert!(
        empty_profile.opcode_counts.iter().all(|&c| c == 0),
        "all counts zero"
    );
    assert!(empty_profile.top_opcodes.is_empty(), "no top opcodes");
    assert!(
        empty_profile.function_entries.is_empty(),
        "no function entries"
    );

    let program = [
        (QvmOpcode::Enter, Some(8)),  // pc 0
        (QvmOpcode::Const, Some(1)),  // pc 1
        (QvmOpcode::Const, Some(2)),  // pc 2
        (QvmOpcode::Const, Some(3)),  // pc 3
        (QvmOpcode::Add, None),       // pc 4
        (QvmOpcode::Add, None),       // pc 5
        (QvmOpcode::Leave, Some(8)),  // pc 6
        (QvmOpcode::Enter, Some(16)), // pc 7
        (QvmOpcode::Const, Some(4)),  // pc 8
        (QvmOpcode::Leave, Some(16)), // pc 9
    ];
    let qvm = assemble_qvm_for_test(&program, &[], &[], 64);
    let (_, insts) = disassemble_qvm(&qvm).expect("disassemble");
    let profile = profile_qvm(&insts);

    assert_eq!(profile.total_instructions, 10, "10 total instructions");
    assert_eq!(
        profile.opcode_counts[usize::from(QvmOpcode::Const.to_u8())],
        4,
        "4 CONST instructions"
    );
    assert_eq!(
        profile.opcode_counts[usize::from(QvmOpcode::Enter.to_u8())],
        2,
        "2 ENTER instructions"
    );
    assert_eq!(
        profile.opcode_counts[usize::from(QvmOpcode::Leave.to_u8())],
        2,
        "2 LEAVE instructions"
    );
    assert_eq!(
        profile.opcode_counts[usize::from(QvmOpcode::Add.to_u8())],
        2,
        "2 ADD instructions"
    );
    assert_eq!(
        profile.top_opcodes,
        vec![
            (QvmOpcode::Const, 4),
            (QvmOpcode::Enter, 2),
            (QvmOpcode::Leave, 2),
            (QvmOpcode::Add, 2),
        ],
        "top_opcodes sorted descending by count with ascending opcode tie-break"
    );
    assert_eq!(
        profile.function_entries,
        vec![0, 7],
        "function_entries records ENTER pcs in order"
    );
}

fn assert_real_qvm_valid(
    pak_basename: &str,
    qvm_path: &str,
    info: &QvmModuleInfo,
    insts: &[DecodedInstruction],
    vm_parsed: &ioq3_qcommon::vm::QvmImage,
) {
    assert_eq!(
        info.magic, vm_parsed.magic,
        "{pak_basename}/{qvm_path}: magic matches vm.rs"
    );
    assert_eq!(
        usize::try_from(info.instruction_count),
        Ok(vm_parsed.instruction_count),
        "{pak_basename}/{qvm_path}: instruction_count matches vm.rs"
    );
    assert_eq!(
        usize::try_from(info.code_length),
        Ok(vm_parsed.code_length),
        "{pak_basename}/{qvm_path}: code_length matches vm.rs"
    );
    assert_eq!(
        info.data_mask(),
        Some(vm_parsed.data_mask),
        "{pak_basename}/{qvm_path}: data_mask matches vm.rs"
    );
    assert_eq!(
        insts.len(),
        vm_parsed.instruction_count,
        "{pak_basename}/{qvm_path}: decoded instruction count"
    );
    assert!(
        insts[0].to_string().starts_with("000000: ENTER "),
        "{pak_basename}/{qvm_path}: entry point starts with ENTER"
    );

    let report = verify_qvm(info, insts);
    assert!(
        report.valid && report.issues.is_empty(),
        "{pak_basename}/{qvm_path}: expected 0 verification issues, got {:?}",
        report.issues
    );
    assert!(
        report.function_count > 400,
        "{pak_basename}/{qvm_path}: expected > 400 functions, got {}",
        report.function_count
    );
    assert!(
        report.syscall_sites > 500,
        "{pak_basename}/{qvm_path}: expected > 500 syscall sites, got {}",
        report.syscall_sites
    );
    assert!(
        report.max_observed_opstack > 0 && report.max_observed_opstack <= OPSTACK_SIZE,
        "{pak_basename}/{qvm_path}: max_observed_opstack {} within 1..={OPSTACK_SIZE}",
        report.max_observed_opstack
    );

    let profile = profile_qvm(insts);
    assert_eq!(
        profile.total_instructions,
        insts.len(),
        "{pak_basename}/{qvm_path}: profile total_instructions"
    );
    assert_eq!(
        profile.function_entries.len(),
        report.function_count,
        "{pak_basename}/{qvm_path}: function_entries matches function_count"
    );
    let sum: u64 = profile.opcode_counts.iter().sum();
    assert_eq!(
        u64::try_from(insts.len()),
        Ok(sum),
        "{pak_basename}/{qvm_path}: opcode_counts sum equals instruction count"
    );
    assert!(
        profile.top_opcodes.len() >= 50,
        "{pak_basename}/{qvm_path}: real QVM uses >= 50 distinct opcodes, got {}",
        profile.top_opcodes.len()
    );
    assert!(
        profile.top_opcodes.windows(2).all(|w| w[0].1 >= w[1].1),
        "{pak_basename}/{qvm_path}: top_opcodes sorted descending"
    );
}

#[test]
fn real_q3a_pk3_qvms_disassemble_verify_and_profile() {
    let base = Path::new(REAL_Q3A_DIR);
    if !base.join("baseq3/pak0.pk3").is_file() || !base.join("baseq3/pak8.pk3").is_file() {
        return;
    }

    let mut vfs =
        VirtualFs::startup(base, None, "baseq3").expect("startup VirtualFs on real Q3A assets");
    let pak_targets: Vec<(String, String, i32)> = ["pak0", "pak8"]
        .into_iter()
        .map(|pak_basename| {
            let pak_desc = vfs
                .paks()
                .into_iter()
                .find(|p| p.pak_basename == pak_basename)
                .expect("expected official id pak present");
            (
                pak_basename.to_string(),
                format!("{}/{}", pak_desc.pak_gamedir, pak_desc.pak_basename),
                pak_desc.checksum,
            )
        })
        .collect();

    let mut total_real_instructions = 0_usize;

    for (pak_basename, pak_full_name, checksum) in pak_targets {
        vfs.set_pure_server_paks(&[checksum], &[pak_full_name]);

        for qvm_path in ["vm/ui.qvm", "vm/cgame.qvm", "vm/qagame.qvm"] {
            let bytes = vfs
                .read_file(qvm_path)
                .expect("read real QVM from pk3")
                .expect("QVM entry must exist in pk3");
            let (info, insts) = disassemble_qvm(&bytes).expect("real Q3A QVM must disassemble");
            let vm_parsed = Vm::parse_qvm(&bytes).expect("vm.rs parse_qvm must parse real Q3A QVM");
            assert_real_qvm_valid(&pak_basename, qvm_path, &info, &insts, &vm_parsed);
            total_real_instructions += insts.len();
        }
    }

    assert!(
        total_real_instructions > 500_000,
        "expected > 500,000 total verified instructions across pak0+pak8 QVMs, got {total_real_instructions}"
    );
}
