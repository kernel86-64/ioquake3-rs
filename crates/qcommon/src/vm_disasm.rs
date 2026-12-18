//! QVM bytecode disassembler, static verifier, and instruction profiler
//! (`code/qcommon/vm.c`, `code/qcommon/vm_interpreted.c`).
//!
//! Decodes Quake III Arena `.qvm` binaries (`VM_MAGIC` 1.32b and `VM_MAGIC_VER2`),
//! performs static control-flow, operand-stack, function-boundary, syscall-site,
//! and data-segment verification, and collects opcode frequency profiles.
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::vm_disasm::{
//!     QvmOpcode, assemble_qvm_for_test, disassemble_qvm, profile_qvm, verify_qvm,
//! };
//!
//! let qvm = assemble_qvm_for_test(
//!     &[
//!         (QvmOpcode::Enter, Some(8)),
//!         (QvmOpcode::Const, Some(42)),
//!         (QvmOpcode::Leave, Some(8)),
//!     ],
//!     &[],
//!     &[],
//!     64,
//! );
//! let (info, instructions) = disassemble_qvm(&qvm)?;
//! let report = verify_qvm(&info, &instructions);
//! let profile = profile_qvm(&instructions);
//! assert!(report.valid);
//! assert_eq!(report.function_count, 1);
//! assert_eq!(profile.total_instructions, 3);
//! # Ok::<(), ioq3_qcommon::vm_disasm::QvmDisasmError>(())
//! ```

use std::fmt;

use crate::vm::{
    OP_ADD, OP_ADDF, OP_ARG, OP_BAND, OP_BCOM, OP_BLOCK_COPY, OP_BOR, OP_BREAK, OP_BXOR, OP_CALL,
    OP_CONST, OP_CVFI, OP_CVIF, OP_DIVF, OP_DIVI, OP_DIVU, OP_ENTER, OP_EQ, OP_EQF, OP_GEF, OP_GEI,
    OP_GEU, OP_GTF, OP_GTI, OP_GTU, OP_IGNORE, OP_JUMP, OP_LEAVE, OP_LEF, OP_LEI, OP_LEU, OP_LOAD1,
    OP_LOAD2, OP_LOAD4, OP_LOCAL, OP_LSH, OP_LTF, OP_LTI, OP_LTU, OP_MODI, OP_MODU, OP_MULF,
    OP_MULI, OP_MULU, OP_NE, OP_NEF, OP_NEGF, OP_NEGI, OP_POP, OP_PUSH, OP_RSHI, OP_RSHU, OP_SEX8,
    OP_SEX16, OP_STORE1, OP_STORE2, OP_STORE4, OP_SUB, OP_SUBF, OP_UNDEF, VM_MAGIC, VM_MAGIC_VER2,
};

/// Total number of Quake III Arena QVM opcodes (`OP_UNDEF` through `OP_CVFI`).
pub const QVM_OPCODE_COUNT: usize = 60;

/// Size in bytes of a 1.32b `VM_MAGIC` header (`8 * sizeof(int)`).
pub const QVM_HEADER_SIZE: usize = 32;

/// Size in bytes of a `VM_MAGIC_VER2` header (`9 * sizeof(int)`).
pub const QVM_HEADER_SIZE_VER2: usize = 36;

/// Maximum combined `data + lit + bss` byte size whose power-of-two `data_mask + 1`
/// fits in signed 32-bit `vm->programStack` (`1 << 30`, matching `VM_LoadQVM` in `vm.c`).
pub const MAX_DATA_SEGMENT_SIZE: u32 = 1 << 30;

const fn op_byte(op: i32) -> u8 {
    assert!(op >= 0 && op <= 255, "QVM opcode constant out of u8 range");
    op.to_le_bytes()[0]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperandWidth {
    None,
    Byte,
    Word,
}

/// Complete Quake III Arena QVM opcode set (`opcode_t` in `code/qcommon/vm_local.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum QvmOpcode {
    /// `OP_UNDEF` (0): undefined / invalid sentinel opcode.
    Undef = op_byte(OP_UNDEF),
    /// `OP_IGNORE` (1): no-op.
    Ignore = op_byte(OP_IGNORE),
    /// `OP_BREAK` (2): debugger breakpoint counter increment.
    Break = op_byte(OP_BREAK),
    /// `OP_ENTER` (3): function prologue subtracting 4-byte frame size from `programStack`.
    Enter = op_byte(OP_ENTER),
    /// `OP_LEAVE` (4): function epilogue restoring 4-byte frame size and returning to caller.
    Leave = op_byte(OP_LEAVE),
    /// `OP_CALL` (5): invoke QVM function (`>= 0`) or engine syscall (`< 0`) popped from stack.
    Call = op_byte(OP_CALL),
    /// `OP_PUSH` (6): reserve one operand stack slot (e.g. void return value placeholder).
    Push = op_byte(OP_PUSH),
    /// `OP_POP` (7): discard top operand stack word.
    Pop = op_byte(OP_POP),
    /// `OP_CONST` (8): push 4-byte immediate constant onto operand stack.
    Const = op_byte(OP_CONST),
    /// `OP_LOCAL` (9): push `programStack + offset` local address onto operand stack.
    Local = op_byte(OP_LOCAL),
    /// `OP_JUMP` (10): unconditional jump to instruction index popped from operand stack.
    Jump = op_byte(OP_JUMP),
    /// `OP_EQ` (11): branch if `r1 == r0` (signed/integer equality).
    Eq = op_byte(OP_EQ),
    /// `OP_NE` (12): branch if `r1 != r0`.
    Ne = op_byte(OP_NE),
    /// `OP_LTI` (13): branch if `r1 < r0` (signed 32-bit).
    Lti = op_byte(OP_LTI),
    /// `OP_LEI` (14): branch if `r1 <= r0` (signed 32-bit).
    Lei = op_byte(OP_LEI),
    /// `OP_GTI` (15): branch if `r1 > r0` (signed 32-bit).
    Gti = op_byte(OP_GTI),
    /// `OP_GEI` (16): branch if `r1 >= r0` (signed 32-bit).
    Gei = op_byte(OP_GEI),
    /// `OP_LTU` (17): branch if `r1 < r0` (unsigned 32-bit).
    Ltu = op_byte(OP_LTU),
    /// `OP_LEU` (18): branch if `r1 <= r0` (unsigned 32-bit).
    Leu = op_byte(OP_LEU),
    /// `OP_GTU` (19): branch if `r1 > r0` (unsigned 32-bit).
    Gtu = op_byte(OP_GTU),
    /// `OP_GEU` (20): branch if `r1 >= r0` (unsigned 32-bit).
    Geu = op_byte(OP_GEU),
    /// `OP_EQF` (21): branch if `f1 == f0` (32-bit IEEE float).
    Eqf = op_byte(OP_EQF),
    /// `OP_NEF` (22): branch if `f1 != f0` (32-bit IEEE float).
    Nef = op_byte(OP_NEF),
    /// `OP_LTF` (23): branch if `f1 < f0` (32-bit IEEE float).
    Ltf = op_byte(OP_LTF),
    /// `OP_LEF` (24): branch if `f1 <= f0` (32-bit IEEE float).
    Lef = op_byte(OP_LEF),
    /// `OP_GTF` (25): branch if `f1 > f0` (32-bit IEEE float).
    Gtf = op_byte(OP_GTF),
    /// `OP_GEF` (26): branch if `f1 >= f0` (32-bit IEEE float).
    Gef = op_byte(OP_GEF),
    /// `OP_LOAD1` (27): load zero-extended byte from masked address on stack top.
    Load1 = op_byte(OP_LOAD1),
    /// `OP_LOAD2` (28): load zero-extended 16-bit word from masked address on stack top.
    Load2 = op_byte(OP_LOAD2),
    /// `OP_LOAD4` (29): load 32-bit word from masked address on stack top.
    Load4 = op_byte(OP_LOAD4),
    /// `OP_STORE1` (30): store low byte of `r0` to masked address `r1`.
    Store1 = op_byte(OP_STORE1),
    /// `OP_STORE2` (31): store low 16 bits of `r0` to masked address `r1`.
    Store2 = op_byte(OP_STORE2),
    /// `OP_STORE4` (32): store 32-bit word `r0` to masked address `r1`.
    Store4 = op_byte(OP_STORE4),
    /// `OP_ARG` (33): store `r0` into outgoing call argument slot at 1-byte `programStack` offset.
    Arg = op_byte(OP_ARG),
    /// `OP_BLOCK_COPY` (34): copy 4-byte immediate length from `r0` (src) to `r1` (dest).
    BlockCopy = op_byte(OP_BLOCK_COPY),
    /// `OP_SEX8` (35): sign-extend low 8 bits of `r0` to 32-bit signed integer.
    Sex8 = op_byte(OP_SEX8),
    /// `OP_SEX16` (36): sign-extend low 16 bits of `r0` to 32-bit signed integer.
    Sex16 = op_byte(OP_SEX16),
    /// `OP_NEGI` (37): two's-complement negate `r0`.
    Negi = op_byte(OP_NEGI),
    /// `OP_ADD` (38): integer add `r1 + r0`.
    Add = op_byte(OP_ADD),
    /// `OP_SUB` (39): integer subtract `r1 - r0`.
    Sub = op_byte(OP_SUB),
    /// `OP_DIVI` (40): signed integer divide `r1 / r0`.
    Divi = op_byte(OP_DIVI),
    /// `OP_DIVU` (41): unsigned integer divide `r1 / r0`.
    Divu = op_byte(OP_DIVU),
    /// `OP_MODI` (42): signed integer remainder `r1 % r0`.
    Modi = op_byte(OP_MODI),
    /// `OP_MODU` (43): unsigned integer remainder `r1 % r0`.
    Modu = op_byte(OP_MODU),
    /// `OP_MULI` (44): signed integer multiply `r1 * r0`.
    Muli = op_byte(OP_MULI),
    /// `OP_MULU` (45): unsigned integer multiply `r1 * r0`.
    Mulu = op_byte(OP_MULU),
    /// `OP_BAND` (46): bitwise AND `r1 & r0`.
    Band = op_byte(OP_BAND),
    /// `OP_BOR` (47): bitwise OR `r1 | r0`.
    Bor = op_byte(OP_BOR),
    /// `OP_BXOR` (48): bitwise XOR `r1 ^ r0`.
    Bxor = op_byte(OP_BXOR),
    /// `OP_BCOM` (49): bitwise complement `~r0`.
    Bcom = op_byte(OP_BCOM),
    /// `OP_LSH` (50): left shift `r1 << r0`.
    Lsh = op_byte(OP_LSH),
    /// `OP_RSHI` (51): arithmetic right shift `r1 >> r0`.
    Rshi = op_byte(OP_RSHI),
    /// `OP_RSHU` (52): logical right shift `r1 >> r0`.
    Rshu = op_byte(OP_RSHU),
    /// `OP_NEGF` (53): negate 32-bit float `-f0`.
    Negf = op_byte(OP_NEGF),
    /// `OP_ADDF` (54): float add `f1 + f0`.
    Addf = op_byte(OP_ADDF),
    /// `OP_SUBF` (55): float subtract `f1 - f0`.
    Subf = op_byte(OP_SUBF),
    /// `OP_DIVF` (56): float divide `f1 / f0`.
    Divf = op_byte(OP_DIVF),
    /// `OP_MULF` (57): float multiply `f1 * f0`.
    Mulf = op_byte(OP_MULF),
    /// `OP_CVIF` (58): convert signed 32-bit integer to 32-bit IEEE float.
    Cvif = op_byte(OP_CVIF),
    /// `OP_CVFI` (59): convert 32-bit IEEE float to signed 32-bit integer (`Q_ftol`).
    Cvfi = op_byte(OP_CVFI),
}

impl QvmOpcode {
    /// All 60 QVM opcodes in ascending numeric order (`0..60`).
    pub const ALL: [Self; QVM_OPCODE_COUNT] = [
        Self::Undef,
        Self::Ignore,
        Self::Break,
        Self::Enter,
        Self::Leave,
        Self::Call,
        Self::Push,
        Self::Pop,
        Self::Const,
        Self::Local,
        Self::Jump,
        Self::Eq,
        Self::Ne,
        Self::Lti,
        Self::Lei,
        Self::Gti,
        Self::Gei,
        Self::Ltu,
        Self::Leu,
        Self::Gtu,
        Self::Geu,
        Self::Eqf,
        Self::Nef,
        Self::Ltf,
        Self::Lef,
        Self::Gtf,
        Self::Gef,
        Self::Load1,
        Self::Load2,
        Self::Load4,
        Self::Store1,
        Self::Store2,
        Self::Store4,
        Self::Arg,
        Self::BlockCopy,
        Self::Sex8,
        Self::Sex16,
        Self::Negi,
        Self::Add,
        Self::Sub,
        Self::Divi,
        Self::Divu,
        Self::Modi,
        Self::Modu,
        Self::Muli,
        Self::Mulu,
        Self::Band,
        Self::Bor,
        Self::Bxor,
        Self::Bcom,
        Self::Lsh,
        Self::Rshi,
        Self::Rshu,
        Self::Negf,
        Self::Addf,
        Self::Subf,
        Self::Divf,
        Self::Mulf,
        Self::Cvif,
        Self::Cvfi,
    ];

    /// Decode a raw opcode byte (`0..=59`), returning `None` for unknown opcodes.
    #[must_use]
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match i32::from_le_bytes([byte, 0, 0, 0]) {
            OP_UNDEF => Some(Self::Undef),
            OP_IGNORE => Some(Self::Ignore),
            OP_BREAK => Some(Self::Break),
            OP_ENTER => Some(Self::Enter),
            OP_LEAVE => Some(Self::Leave),
            OP_CALL => Some(Self::Call),
            OP_PUSH => Some(Self::Push),
            OP_POP => Some(Self::Pop),
            OP_CONST => Some(Self::Const),
            OP_LOCAL => Some(Self::Local),
            OP_JUMP => Some(Self::Jump),
            OP_EQ => Some(Self::Eq),
            OP_NE => Some(Self::Ne),
            OP_LTI => Some(Self::Lti),
            OP_LEI => Some(Self::Lei),
            OP_GTI => Some(Self::Gti),
            OP_GEI => Some(Self::Gei),
            OP_LTU => Some(Self::Ltu),
            OP_LEU => Some(Self::Leu),
            OP_GTU => Some(Self::Gtu),
            OP_GEU => Some(Self::Geu),
            OP_EQF => Some(Self::Eqf),
            OP_NEF => Some(Self::Nef),
            OP_LTF => Some(Self::Ltf),
            OP_LEF => Some(Self::Lef),
            OP_GTF => Some(Self::Gtf),
            OP_GEF => Some(Self::Gef),
            OP_LOAD1 => Some(Self::Load1),
            OP_LOAD2 => Some(Self::Load2),
            OP_LOAD4 => Some(Self::Load4),
            OP_STORE1 => Some(Self::Store1),
            OP_STORE2 => Some(Self::Store2),
            OP_STORE4 => Some(Self::Store4),
            OP_ARG => Some(Self::Arg),
            OP_BLOCK_COPY => Some(Self::BlockCopy),
            OP_SEX8 => Some(Self::Sex8),
            OP_SEX16 => Some(Self::Sex16),
            OP_NEGI => Some(Self::Negi),
            OP_ADD => Some(Self::Add),
            OP_SUB => Some(Self::Sub),
            OP_DIVI => Some(Self::Divi),
            OP_DIVU => Some(Self::Divu),
            OP_MODI => Some(Self::Modi),
            OP_MODU => Some(Self::Modu),
            OP_MULI => Some(Self::Muli),
            OP_MULU => Some(Self::Mulu),
            OP_BAND => Some(Self::Band),
            OP_BOR => Some(Self::Bor),
            OP_BXOR => Some(Self::Bxor),
            OP_BCOM => Some(Self::Bcom),
            OP_LSH => Some(Self::Lsh),
            OP_RSHI => Some(Self::Rshi),
            OP_RSHU => Some(Self::Rshu),
            OP_NEGF => Some(Self::Negf),
            OP_ADDF => Some(Self::Addf),
            OP_SUBF => Some(Self::Subf),
            OP_DIVF => Some(Self::Divf),
            OP_MULF => Some(Self::Mulf),
            OP_CVIF => Some(Self::Cvif),
            OP_CVFI => Some(Self::Cvfi),
            _ => None,
        }
    }

    /// Return the raw bytecode tag (`0..=59`) for this opcode.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Undef => op_byte(OP_UNDEF),
            Self::Ignore => op_byte(OP_IGNORE),
            Self::Break => op_byte(OP_BREAK),
            Self::Enter => op_byte(OP_ENTER),
            Self::Leave => op_byte(OP_LEAVE),
            Self::Call => op_byte(OP_CALL),
            Self::Push => op_byte(OP_PUSH),
            Self::Pop => op_byte(OP_POP),
            Self::Const => op_byte(OP_CONST),
            Self::Local => op_byte(OP_LOCAL),
            Self::Jump => op_byte(OP_JUMP),
            Self::Eq => op_byte(OP_EQ),
            Self::Ne => op_byte(OP_NE),
            Self::Lti => op_byte(OP_LTI),
            Self::Lei => op_byte(OP_LEI),
            Self::Gti => op_byte(OP_GTI),
            Self::Gei => op_byte(OP_GEI),
            Self::Ltu => op_byte(OP_LTU),
            Self::Leu => op_byte(OP_LEU),
            Self::Gtu => op_byte(OP_GTU),
            Self::Geu => op_byte(OP_GEU),
            Self::Eqf => op_byte(OP_EQF),
            Self::Nef => op_byte(OP_NEF),
            Self::Ltf => op_byte(OP_LTF),
            Self::Lef => op_byte(OP_LEF),
            Self::Gtf => op_byte(OP_GTF),
            Self::Gef => op_byte(OP_GEF),
            Self::Load1 => op_byte(OP_LOAD1),
            Self::Load2 => op_byte(OP_LOAD2),
            Self::Load4 => op_byte(OP_LOAD4),
            Self::Store1 => op_byte(OP_STORE1),
            Self::Store2 => op_byte(OP_STORE2),
            Self::Store4 => op_byte(OP_STORE4),
            Self::Arg => op_byte(OP_ARG),
            Self::BlockCopy => op_byte(OP_BLOCK_COPY),
            Self::Sex8 => op_byte(OP_SEX8),
            Self::Sex16 => op_byte(OP_SEX16),
            Self::Negi => op_byte(OP_NEGI),
            Self::Add => op_byte(OP_ADD),
            Self::Sub => op_byte(OP_SUB),
            Self::Divi => op_byte(OP_DIVI),
            Self::Divu => op_byte(OP_DIVU),
            Self::Modi => op_byte(OP_MODI),
            Self::Modu => op_byte(OP_MODU),
            Self::Muli => op_byte(OP_MULI),
            Self::Mulu => op_byte(OP_MULU),
            Self::Band => op_byte(OP_BAND),
            Self::Bor => op_byte(OP_BOR),
            Self::Bxor => op_byte(OP_BXOR),
            Self::Bcom => op_byte(OP_BCOM),
            Self::Lsh => op_byte(OP_LSH),
            Self::Rshi => op_byte(OP_RSHI),
            Self::Rshu => op_byte(OP_RSHU),
            Self::Negf => op_byte(OP_NEGF),
            Self::Addf => op_byte(OP_ADDF),
            Self::Subf => op_byte(OP_SUBF),
            Self::Divf => op_byte(OP_DIVF),
            Self::Mulf => op_byte(OP_MULF),
            Self::Cvif => op_byte(OP_CVIF),
            Self::Cvfi => op_byte(OP_CVFI),
        }
    }

    /// Return the canonical uppercase QVM assembly mnemonic (e.g. `"ENTER"`, `"BLOCK_COPY"`).
    #[must_use]
    pub const fn mnemonic(self) -> &'static str {
        match self {
            Self::Undef => "UNDEF",
            Self::Ignore => "IGNORE",
            Self::Break => "BREAK",
            Self::Enter => "ENTER",
            Self::Leave => "LEAVE",
            Self::Call => "CALL",
            Self::Push => "PUSH",
            Self::Pop => "POP",
            Self::Const => "CONST",
            Self::Local => "LOCAL",
            Self::Jump => "JUMP",
            Self::Eq => "EQ",
            Self::Ne => "NE",
            Self::Lti => "LTI",
            Self::Lei => "LEI",
            Self::Gti => "GTI",
            Self::Gei => "GEI",
            Self::Ltu => "LTU",
            Self::Leu => "LEU",
            Self::Gtu => "GTU",
            Self::Geu => "GEU",
            Self::Eqf => "EQF",
            Self::Nef => "NEF",
            Self::Ltf => "LTF",
            Self::Lef => "LEF",
            Self::Gtf => "GTF",
            Self::Gef => "GEF",
            Self::Load1 => "LOAD1",
            Self::Load2 => "LOAD2",
            Self::Load4 => "LOAD4",
            Self::Store1 => "STORE1",
            Self::Store2 => "STORE2",
            Self::Store4 => "STORE4",
            Self::Arg => "ARG",
            Self::BlockCopy => "BLOCK_COPY",
            Self::Sex8 => "SEX8",
            Self::Sex16 => "SEX16",
            Self::Negi => "NEGI",
            Self::Add => "ADD",
            Self::Sub => "SUB",
            Self::Divi => "DIVI",
            Self::Divu => "DIVU",
            Self::Modi => "MODI",
            Self::Modu => "MODU",
            Self::Muli => "MULI",
            Self::Mulu => "MULU",
            Self::Band => "BAND",
            Self::Bor => "BOR",
            Self::Bxor => "BXOR",
            Self::Bcom => "BCOM",
            Self::Lsh => "LSH",
            Self::Rshi => "RSHI",
            Self::Rshu => "RSHU",
            Self::Negf => "NEGF",
            Self::Addf => "ADDF",
            Self::Subf => "SUBF",
            Self::Divf => "DIVF",
            Self::Mulf => "MULF",
            Self::Cvif => "CVIF",
            Self::Cvfi => "CVFI",
        }
    }

    const fn operand_width(self) -> OperandWidth {
        match self {
            Self::Enter
            | Self::Leave
            | Self::Const
            | Self::Local
            | Self::Eq
            | Self::Ne
            | Self::Lti
            | Self::Lei
            | Self::Gti
            | Self::Gei
            | Self::Ltu
            | Self::Leu
            | Self::Gtu
            | Self::Geu
            | Self::Eqf
            | Self::Nef
            | Self::Ltf
            | Self::Lef
            | Self::Gtf
            | Self::Gef
            | Self::BlockCopy => OperandWidth::Word,
            Self::Arg => OperandWidth::Byte,
            Self::Undef
            | Self::Ignore
            | Self::Break
            | Self::Call
            | Self::Push
            | Self::Pop
            | Self::Jump
            | Self::Load1
            | Self::Load2
            | Self::Load4
            | Self::Store1
            | Self::Store2
            | Self::Store4
            | Self::Sex8
            | Self::Sex16
            | Self::Negi
            | Self::Add
            | Self::Sub
            | Self::Divi
            | Self::Divu
            | Self::Modi
            | Self::Modu
            | Self::Muli
            | Self::Mulu
            | Self::Band
            | Self::Bor
            | Self::Bxor
            | Self::Bcom
            | Self::Lsh
            | Self::Rshi
            | Self::Rshu
            | Self::Negf
            | Self::Addf
            | Self::Subf
            | Self::Divf
            | Self::Mulf
            | Self::Cvif
            | Self::Cvfi => OperandWidth::None,
        }
    }

    /// Number of immediate operand bytes following this opcode in bytecode (`0`, `1`, or `4`).
    #[must_use]
    pub const fn operand_bytes(self) -> usize {
        match self.operand_width() {
            OperandWidth::None => 0,
            OperandWidth::Byte => 1,
            OperandWidth::Word => 4,
        }
    }

    /// Intra-procedural net operand-stack depth change (`-2`, `-1`, `0`, or `+1`).
    ///
    /// `CALL` has net delta `0` (pops target address and yields a single return value in
    /// both QVM and syscall invocations); `LEAVE` has delta `-1` (consumes the callee's
    /// return value on top of the operand stack).
    #[must_use]
    pub const fn stack_delta(self) -> i32 {
        match self {
            Self::Push | Self::Const | Self::Local => 1,
            Self::Leave
            | Self::Pop
            | Self::Jump
            | Self::Arg
            | Self::Add
            | Self::Sub
            | Self::Divi
            | Self::Divu
            | Self::Modi
            | Self::Modu
            | Self::Muli
            | Self::Mulu
            | Self::Band
            | Self::Bor
            | Self::Bxor
            | Self::Lsh
            | Self::Rshi
            | Self::Rshu
            | Self::Addf
            | Self::Subf
            | Self::Divf
            | Self::Mulf => -1,
            Self::Eq
            | Self::Ne
            | Self::Lti
            | Self::Lei
            | Self::Gti
            | Self::Gei
            | Self::Ltu
            | Self::Leu
            | Self::Gtu
            | Self::Geu
            | Self::Eqf
            | Self::Nef
            | Self::Ltf
            | Self::Lef
            | Self::Gtf
            | Self::Gef
            | Self::Store1
            | Self::Store2
            | Self::Store4
            | Self::BlockCopy => -2,
            Self::Undef
            | Self::Ignore
            | Self::Break
            | Self::Enter
            | Self::Call
            | Self::Load1
            | Self::Load2
            | Self::Load4
            | Self::Sex8
            | Self::Sex16
            | Self::Negi
            | Self::Bcom
            | Self::Negf
            | Self::Cvif
            | Self::Cvfi => 0,
        }
    }

    /// Minimum number of operand stack words required before executing this instruction (`0`, `1`, or `2`).
    #[must_use]
    pub const fn required_opstack(self) -> usize {
        match self {
            Self::Eq
            | Self::Ne
            | Self::Lti
            | Self::Lei
            | Self::Gti
            | Self::Gei
            | Self::Ltu
            | Self::Leu
            | Self::Gtu
            | Self::Geu
            | Self::Eqf
            | Self::Nef
            | Self::Ltf
            | Self::Lef
            | Self::Gtf
            | Self::Gef
            | Self::Store1
            | Self::Store2
            | Self::Store4
            | Self::BlockCopy
            | Self::Add
            | Self::Sub
            | Self::Divi
            | Self::Divu
            | Self::Modi
            | Self::Modu
            | Self::Muli
            | Self::Mulu
            | Self::Band
            | Self::Bor
            | Self::Bxor
            | Self::Lsh
            | Self::Rshi
            | Self::Rshu
            | Self::Addf
            | Self::Subf
            | Self::Divf
            | Self::Mulf => 2,
            Self::Leave
            | Self::Call
            | Self::Pop
            | Self::Jump
            | Self::Load1
            | Self::Load2
            | Self::Load4
            | Self::Arg
            | Self::Sex8
            | Self::Sex16
            | Self::Negi
            | Self::Bcom
            | Self::Negf
            | Self::Cvif
            | Self::Cvfi => 1,
            Self::Undef
            | Self::Ignore
            | Self::Break
            | Self::Enter
            | Self::Push
            | Self::Const
            | Self::Local => 0,
        }
    }

    /// Returns `true` for the 16 conditional branch opcodes (`EQ` through `GEF`).
    #[must_use]
    pub const fn is_conditional_branch(self) -> bool {
        matches!(
            self,
            Self::Eq
                | Self::Ne
                | Self::Lti
                | Self::Lei
                | Self::Gti
                | Self::Gei
                | Self::Ltu
                | Self::Leu
                | Self::Gtu
                | Self::Geu
                | Self::Eqf
                | Self::Nef
                | Self::Ltf
                | Self::Lef
                | Self::Gtf
                | Self::Gef
        )
    }
}

impl fmt::Display for QvmOpcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.mnemonic())
    }
}

impl From<QvmOpcode> for u8 {
    fn from(opcode: QvmOpcode) -> Self {
        opcode.to_u8()
    }
}

impl TryFrom<u8> for QvmOpcode {
    type Error = u8;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_u8(value).ok_or(value)
    }
}

/// One decoded QVM bytecode instruction with its program counter and byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedInstruction {
    /// Zero-based instruction index (`0..instruction_count`).
    pub pc: u32,
    /// Byte offset of this instruction from the start of the code segment.
    pub byte_offset: usize,
    /// Decoded opcode.
    pub opcode: QvmOpcode,
    /// Immediate operand (`Some` for 1-byte `ARG` and 4-byte opcodes, `None` otherwise).
    pub operand: Option<i32>,
}

impl fmt::Display for DecodedInstruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.operand {
            Some(value) => write!(f, "{:06}: {} {value}", self.pc, self.opcode.mnemonic()),
            None => write!(f, "{:06}: {}", self.pc, self.opcode.mnemonic()),
        }
    }
}

/// Parsed QVM header metadata (`vmHeader_t` from `code/qcommon/qfiles.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QvmModuleInfo {
    /// QVM header magic (`VM_MAGIC` or `VM_MAGIC_VER2`).
    pub magic: u32,
    /// Number of instructions in the bytecode stream (`instructionCount`).
    pub instruction_count: u32,
    /// File byte offset of the bytecode segment (`codeOffset`).
    pub code_offset: u32,
    /// Byte length of the bytecode segment (`codeLength`).
    pub code_length: u32,
    /// File byte offset of the initialized data segment (`dataOffset`).
    pub data_offset: u32,
    /// Byte length of 4-byte word-swapped initialized data (`dataLength`).
    pub data_length: u32,
    /// Byte length of unswapped literal data (`litLength`).
    pub lit_length: u32,
    /// Byte length of zero-initialized BSS data (`bssLength`).
    pub bss_length: u32,
    /// Byte length of the VER2 jump target table (`jtrgLength`; `0` for `VM_MAGIC`).
    pub jump_targets_length: u32,
}

impl QvmModuleInfo {
    /// Combined `data_length + lit_length + bss_length` in bytes.
    #[must_use]
    pub fn data_segment_size(&self) -> u64 {
        u64::from(self.data_length) + u64::from(self.lit_length) + u64::from(self.bss_length)
    }

    /// Compute the power-of-two `dataMask` matching `VM_LoadQVM` (`code/qcommon/vm.c`).
    ///
    /// Returns `None` if `data + lit + bss` exceeds [`MAX_DATA_SEGMENT_SIZE`].
    #[must_use]
    pub fn data_mask(&self) -> Option<u32> {
        let total = self.data_segment_size();
        if total > u64::from(MAX_DATA_SEGMENT_SIZE) {
            return None;
        }
        let pow2 = total.max(1).next_power_of_two();
        u32::try_from(pow2 - 1).ok()
    }

    /// Returns `true` when the header uses `VM_MAGIC_VER2`.
    #[must_use]
    pub const fn is_ver2(&self) -> bool {
        self.magic == VM_MAGIC_VER2
    }
}

/// Errors produced while parsing or disassembling a QVM image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QvmDisasmError {
    /// Image is shorter than the 32-byte (`VM_MAGIC`) or 36-byte (`VM_MAGIC_VER2`) header.
    TruncatedHeader,
    /// Header magic is neither `VM_MAGIC` (`0x12721444`) nor `VM_MAGIC_VER2` (`0x12721445`).
    InvalidMagic(u32),
    /// Code segment bounds are invalid or bytecode terminates mid-instruction.
    TruncatedCode,
    /// Bytecode contains an opcode byte outside `0..=59`.
    UnknownOpcode {
        /// Zero-based instruction index where the invalid opcode appeared.
        pc: u32,
        /// Invalid raw opcode byte.
        byte: u8,
    },
    /// Data, literal, BSS, or VER2 jump-table header bounds are negative or out of file bounds.
    InvalidDataBounds,
}

impl fmt::Display for QvmDisasmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => write!(f, "truncated QVM header"),
            Self::InvalidMagic(magic) => write!(f, "invalid QVM magic: 0x{magic:08x}"),
            Self::TruncatedCode => write!(f, "truncated QVM code segment"),
            Self::UnknownOpcode { pc, byte } => {
                write!(f, "unknown QVM opcode 0x{byte:02x} at pc {pc}")
            }
            Self::InvalidDataBounds => write!(f, "invalid QVM data segment bounds"),
        }
    }
}

impl std::error::Error for QvmDisasmError {}

/// Classification of a static verification issue in a decoded QVM module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyIssueKind {
    /// A conditional branch, static jump, or static call targets a `pc` outside `0..instruction_count`.
    BranchOutOfRange,
    /// An `ENTER` instruction is immediately followed by `LEAVE` with no body instructions.
    EmptyFunction,
    /// An instruction consumes or inspects more operand stack slots than are statically present.
    StackUnderflow,
    /// Missing `LEAVE`, `LEAVE` outside a function, or mismatched `ENTER`/`LEAVE` frame size.
    UnmatchedEnterLeave,
    /// Combined `data + lit + bss` exceeds the valid `data_mask` ceiling, or `BLOCK_COPY` overflows it.
    DataSegmentOverflow,
}

impl fmt::Display for VerifyIssueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::BranchOutOfRange => "branch target out of range",
            Self::EmptyFunction => "empty function body",
            Self::StackUnderflow => "operand stack underflow",
            Self::UnmatchedEnterLeave => "unmatched ENTER/LEAVE boundary",
            Self::DataSegmentOverflow => "data segment overflow",
        };
        f.write_str(label)
    }
}

/// One static verification finding at a specific program counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerificationIssue {
    /// Zero-based instruction index where the issue occurred (`0` for header-level issues).
    pub pc: u32,
    /// Kind of verification error.
    pub kind: VerifyIssueKind,
}

impl fmt::Display for VerificationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06}: {}", self.pc, self.kind)
    }
}

/// Static verification report produced by [`verify_qvm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QvmVerificationReport {
    /// `true` when [`Self::issues`] is empty.
    pub valid: bool,
    /// Total number of decoded instructions checked.
    pub instruction_count: usize,
    /// Total number of functions (`ENTER` instructions) encountered.
    pub function_count: usize,
    /// Total number of static syscall sites (`CONST <negative>` followed by `CALL`).
    pub syscall_sites: usize,
    /// Peak operand stack depth observed across the module.
    pub max_observed_opstack: usize,
    /// All verification issues discovered in detection order.
    pub issues: Vec<VerificationIssue>,
}

/// Static instruction-frequency profile produced by [`profile_qvm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QvmOpcodeProfile {
    /// Total number of instructions profiled.
    pub total_instructions: usize,
    /// Per-opcode instruction counts indexed by opcode tag (`0..60`).
    pub opcode_counts: [u64; QVM_OPCODE_COUNT],
    /// Non-zero `(opcode, count)` pairs sorted descending by count (ties broken by opcode tag).
    pub top_opcodes: Vec<(QvmOpcode, u64)>,
    /// Instruction indices (`pc`) of every `ENTER` instruction, in ascending order.
    pub function_entries: Vec<u32>,
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn non_negative_u32(value: i32, err: QvmDisasmError) -> Result<u32, QvmDisasmError> {
    let Ok(out) = u32::try_from(value) else {
        return Err(err);
    };
    Ok(out)
}

fn u32_to_usize(value: u32, err: QvmDisasmError) -> Result<usize, QvmDisasmError> {
    let Ok(out) = usize::try_from(value) else {
        return Err(err);
    };
    Ok(out)
}

fn parse_header(bytes: &[u8]) -> Result<QvmModuleInfo, QvmDisasmError> {
    if bytes.len() < QVM_HEADER_SIZE {
        return Err(QvmDisasmError::TruncatedHeader);
    }
    let magic = read_u32_le(bytes, 0).ok_or(QvmDisasmError::TruncatedHeader)?;
    if magic != VM_MAGIC && magic != VM_MAGIC_VER2 {
        return Err(QvmDisasmError::InvalidMagic(magic));
    }
    if magic == VM_MAGIC_VER2 && bytes.len() < QVM_HEADER_SIZE_VER2 {
        return Err(QvmDisasmError::TruncatedHeader);
    }

    let instruction_count_i = read_i32_le(bytes, 4).ok_or(QvmDisasmError::TruncatedHeader)?;
    let code_offset_i = read_i32_le(bytes, 8).ok_or(QvmDisasmError::TruncatedHeader)?;
    let code_length_i = read_i32_le(bytes, 12).ok_or(QvmDisasmError::TruncatedHeader)?;
    let data_offset_i = read_i32_le(bytes, 16).ok_or(QvmDisasmError::TruncatedHeader)?;
    let data_length_i = read_i32_le(bytes, 20).ok_or(QvmDisasmError::TruncatedHeader)?;
    let lit_length_i = read_i32_le(bytes, 24).ok_or(QvmDisasmError::TruncatedHeader)?;
    let bss_length_i = read_i32_le(bytes, 28).ok_or(QvmDisasmError::TruncatedHeader)?;
    let jtrg_length_i = if magic == VM_MAGIC_VER2 {
        read_i32_le(bytes, 32).ok_or(QvmDisasmError::TruncatedHeader)?
    } else {
        0
    };

    let instruction_count = non_negative_u32(instruction_count_i, QvmDisasmError::TruncatedCode)?;
    let code_offset = non_negative_u32(code_offset_i, QvmDisasmError::TruncatedCode)?;
    let code_length = non_negative_u32(code_length_i, QvmDisasmError::TruncatedCode)?;

    let data_offset = non_negative_u32(data_offset_i, QvmDisasmError::InvalidDataBounds)?;
    let data_length = non_negative_u32(data_length_i, QvmDisasmError::InvalidDataBounds)?;
    let lit_length = non_negative_u32(lit_length_i, QvmDisasmError::InvalidDataBounds)?;
    let bss_length = non_negative_u32(bss_length_i, QvmDisasmError::InvalidDataBounds)?;
    let jump_targets_length = non_negative_u32(jtrg_length_i, QvmDisasmError::InvalidDataBounds)?;

    let data_off_u = u32_to_usize(data_offset, QvmDisasmError::InvalidDataBounds)?;
    let data_len_u = u32_to_usize(data_length, QvmDisasmError::InvalidDataBounds)?;
    let lit_len_u = u32_to_usize(lit_length, QvmDisasmError::InvalidDataBounds)?;
    let init_len = data_len_u
        .checked_add(lit_len_u)
        .ok_or(QvmDisasmError::InvalidDataBounds)?;
    let init_end = data_off_u
        .checked_add(init_len)
        .ok_or(QvmDisasmError::InvalidDataBounds)?;
    if init_end > bytes.len() {
        return Err(QvmDisasmError::InvalidDataBounds);
    }
    if magic == VM_MAGIC_VER2 {
        let jtrg_len_u = u32_to_usize(jump_targets_length, QvmDisasmError::InvalidDataBounds)?;
        let jtrg_aligned = jtrg_len_u & !3;
        let jtrg_end = init_end
            .checked_add(jtrg_aligned)
            .ok_or(QvmDisasmError::InvalidDataBounds)?;
        if jtrg_end > bytes.len() {
            return Err(QvmDisasmError::InvalidDataBounds);
        }
    }

    Ok(QvmModuleInfo {
        magic,
        instruction_count,
        code_offset,
        code_length,
        data_offset,
        data_length,
        lit_length,
        bss_length,
        jump_targets_length,
    })
}

/// Parse a Quake III Arena `.qvm` header (`VM_MAGIC` or `VM_MAGIC_VER2`) and
/// disassemble every bytecode instruction with its zero-based `pc` and byte offset.
///
/// # Errors
///
/// Returns [`QvmDisasmError::TruncatedHeader`] when the header is incomplete,
/// [`QvmDisasmError::InvalidMagic`] for unrecognized magic numbers,
/// [`QvmDisasmError::InvalidDataBounds`] when data/literal/jump-table slices
/// fall outside the image or have negative lengths, [`QvmDisasmError::TruncatedCode`]
/// when the bytecode segment ends prematurely, and [`QvmDisasmError::UnknownOpcode`]
/// if an instruction byte exceeds `OP_CVFI` (`59`).
pub fn disassemble_qvm(
    bytes: &[u8],
) -> Result<(QvmModuleInfo, Vec<DecodedInstruction>), QvmDisasmError> {
    let info = parse_header(bytes)?;

    let code_off = u32_to_usize(info.code_offset, QvmDisasmError::TruncatedCode)?;
    let code_len = u32_to_usize(info.code_length, QvmDisasmError::TruncatedCode)?;
    let code_end = code_off
        .checked_add(code_len)
        .ok_or(QvmDisasmError::TruncatedCode)?;
    let code = bytes
        .get(code_off..code_end)
        .ok_or(QvmDisasmError::TruncatedCode)?;

    let count_usize = u32_to_usize(info.instruction_count, QvmDisasmError::TruncatedCode)?;
    let mut instructions = Vec::with_capacity(count_usize.min(code.len()));
    let mut offset = 0_usize;

    for pc in 0..info.instruction_count {
        let byte_offset = offset;
        let Some(&op_byte) = code.get(offset) else {
            return Err(QvmDisasmError::TruncatedCode);
        };
        let Some(opcode) = QvmOpcode::from_u8(op_byte) else {
            return Err(QvmDisasmError::UnknownOpcode { pc, byte: op_byte });
        };
        offset += 1;

        let operand = match opcode.operand_width() {
            OperandWidth::None => None,
            OperandWidth::Byte => {
                let Some(&arg_byte) = code.get(offset) else {
                    return Err(QvmDisasmError::TruncatedCode);
                };
                offset += 1;
                Some(i32::from(arg_byte))
            }
            OperandWidth::Word => {
                let Some(value) = read_i32_le(code, offset) else {
                    return Err(QvmDisasmError::TruncatedCode);
                };
                offset += 4;
                Some(value)
            }
        };

        instructions.push(DecodedInstruction {
            pc,
            byte_offset,
            opcode,
            operand,
        });
    }

    Ok((info, instructions))
}

#[derive(Clone, Copy, Debug)]
enum FunctionBoundary {
    Outside,
    Inside {
        enter_pc: u32,
        frame_size: i32,
        leave_count: usize,
    },
}

fn target_in_range(target: i32, instruction_count: usize) -> bool {
    usize::try_from(target).is_ok_and(|idx| idx < instruction_count)
}

struct VerifyState {
    instruction_count: usize,
    data_limit: Option<u64>,
    function_count: usize,
    syscall_sites: usize,
    max_observed_opstack: usize,
    opstack_depth: usize,
    fn_state: FunctionBoundary,
    prev_const: Option<i32>,
    issues: Vec<VerificationIssue>,
}

impl VerifyState {
    fn check_function_boundary(&mut self, inst: &DecodedInstruction) {
        match inst.opcode {
            QvmOpcode::Enter => {
                self.function_count += 1;
                if let FunctionBoundary::Inside {
                    enter_pc,
                    leave_count: 0,
                    ..
                } = self.fn_state
                {
                    self.issues.push(VerificationIssue {
                        pc: enter_pc,
                        kind: VerifyIssueKind::UnmatchedEnterLeave,
                    });
                }
                self.fn_state = FunctionBoundary::Inside {
                    enter_pc: inst.pc,
                    frame_size: inst.operand.unwrap_or(0),
                    leave_count: 0,
                };
                self.opstack_depth = 0;
            }
            QvmOpcode::Leave => match &mut self.fn_state {
                FunctionBoundary::Outside => {
                    self.issues.push(VerificationIssue {
                        pc: inst.pc,
                        kind: VerifyIssueKind::UnmatchedEnterLeave,
                    });
                }
                FunctionBoundary::Inside {
                    enter_pc,
                    frame_size,
                    leave_count,
                } => {
                    if inst.pc == enter_pc.saturating_add(1) {
                        self.issues.push(VerificationIssue {
                            pc: *enter_pc,
                            kind: VerifyIssueKind::EmptyFunction,
                        });
                    }
                    if inst.operand != Some(*frame_size) {
                        self.issues.push(VerificationIssue {
                            pc: inst.pc,
                            kind: VerifyIssueKind::UnmatchedEnterLeave,
                        });
                    }
                    *leave_count += 1;
                }
            },
            _ => {}
        }
    }

    fn check_control_and_memory(&mut self, inst: &DecodedInstruction) {
        if inst.opcode.is_conditional_branch() {
            let valid_target = inst
                .operand
                .is_some_and(|target| target_in_range(target, self.instruction_count));
            if !valid_target {
                self.issues.push(VerificationIssue {
                    pc: inst.pc,
                    kind: VerifyIssueKind::BranchOutOfRange,
                });
            }
        } else if inst.opcode == QvmOpcode::Call {
            if let Some(target) = self.prev_const {
                if target < 0 {
                    self.syscall_sites += 1;
                } else if !target_in_range(target, self.instruction_count) {
                    self.issues.push(VerificationIssue {
                        pc: inst.pc,
                        kind: VerifyIssueKind::BranchOutOfRange,
                    });
                }
            }
        } else if inst.opcode == QvmOpcode::Jump {
            if let Some(target) = self.prev_const
                && !target_in_range(target, self.instruction_count)
            {
                self.issues.push(VerificationIssue {
                    pc: inst.pc,
                    kind: VerifyIssueKind::BranchOutOfRange,
                });
            }
        } else if inst.opcode == QvmOpcode::BlockCopy {
            let copy_len = inst.operand.unwrap_or(0);
            let overflows = if let Ok(len_u64) = u64::try_from(copy_len) {
                self.data_limit.is_some_and(|limit| len_u64 > limit)
            } else {
                true
            };
            if overflows {
                self.issues.push(VerificationIssue {
                    pc: inst.pc,
                    kind: VerifyIssueKind::DataSegmentOverflow,
                });
            }
        }
    }

    fn update_opstack(&mut self, inst: &DecodedInstruction) {
        let required = inst.opcode.required_opstack();
        if self.opstack_depth < required {
            self.issues.push(VerificationIssue {
                pc: inst.pc,
                kind: VerifyIssueKind::StackUnderflow,
            });
        }
        let delta = inst.opcode.stack_delta();
        if let Ok(push_count) = usize::try_from(delta) {
            self.opstack_depth = self.opstack_depth.saturating_add(push_count);
            self.max_observed_opstack = self.max_observed_opstack.max(self.opstack_depth);
        } else {
            let pop_count = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
            self.opstack_depth = self.opstack_depth.saturating_sub(pop_count);
        }
    }
}

/// Statically verify a disassembled QVM module.
///
/// Checks:
/// - Data, literal, and BSS segment totals against the power-of-two `data_mask` ceiling
///   (plus `OP_BLOCK_COPY` byte lengths).
/// - All conditional branch targets (`EQ`..`GEF`), plus static `CONST` + `JUMP` and
///   non-negative `CONST` + `CALL` targets, against `0..instructions.len()`.
/// - `ENTER`/`LEAVE` function boundaries, frame-size agreement, and empty function bodies.
/// - Operand stack underflow and peak observed operand stack depth.
/// - Negative-constant syscall sites (`CONST <negative>` followed by `CALL`).
#[must_use]
pub fn verify_qvm(
    info: &QvmModuleInfo,
    instructions: &[DecodedInstruction],
) -> QvmVerificationReport {
    let mut issues = Vec::new();
    let data_limit = if let Some(mask) = info.data_mask() {
        let limit = u64::from(mask) + 1;
        if info.data_segment_size() > limit {
            issues.push(VerificationIssue {
                pc: 0,
                kind: VerifyIssueKind::DataSegmentOverflow,
            });
            None
        } else {
            Some(limit)
        }
    } else {
        issues.push(VerificationIssue {
            pc: 0,
            kind: VerifyIssueKind::DataSegmentOverflow,
        });
        None
    };

    let mut state = VerifyState {
        instruction_count: instructions.len(),
        data_limit,
        function_count: 0,
        syscall_sites: 0,
        max_observed_opstack: 0,
        opstack_depth: 0,
        fn_state: FunctionBoundary::Outside,
        prev_const: None,
        issues,
    };

    for inst in instructions {
        state.check_function_boundary(inst);
        state.check_control_and_memory(inst);
        state.update_opstack(inst);
        state.prev_const = if inst.opcode == QvmOpcode::Const {
            inst.operand
        } else {
            None
        };
    }

    if let FunctionBoundary::Inside {
        enter_pc,
        leave_count: 0,
        ..
    } = state.fn_state
    {
        state.issues.push(VerificationIssue {
            pc: enter_pc,
            kind: VerifyIssueKind::UnmatchedEnterLeave,
        });
    }

    QvmVerificationReport {
        valid: state.issues.is_empty(),
        instruction_count: state.instruction_count,
        function_count: state.function_count,
        syscall_sites: state.syscall_sites,
        max_observed_opstack: state.max_observed_opstack,
        issues: state.issues,
    }
}

/// Build an opcode-frequency and function-entry profile over decoded QVM instructions.
#[must_use]
pub fn profile_qvm(instructions: &[DecodedInstruction]) -> QvmOpcodeProfile {
    let mut opcode_counts = [0_u64; QVM_OPCODE_COUNT];
    let mut function_entries = Vec::new();

    for inst in instructions {
        let index = usize::from(inst.opcode.to_u8());
        if let Some(slot) = opcode_counts.get_mut(index) {
            *slot += 1;
        }
        if inst.opcode == QvmOpcode::Enter {
            function_entries.push(inst.pc);
        }
    }

    let mut top_opcodes: Vec<(QvmOpcode, u64)> = QvmOpcode::ALL
        .iter()
        .copied()
        .zip(opcode_counts)
        .filter(|&(_, count)| count > 0)
        .collect();
    top_opcodes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_u8().cmp(&b.0.to_u8())));

    QvmOpcodeProfile {
        total_instructions: instructions.len(),
        opcode_counts,
        top_opcodes,
        function_entries,
    }
}

/// Assemble a valid 1.32b (`VM_MAGIC`) QVM binary image for testing and round-trip verification.
///
/// Encodes each `(opcode, operand)` pair using the exact bytecode layout expected by
/// `VM_PrepareInterpreter` (0, 1, or 4 operand bytes), prepends a 32-byte `VM_MAGIC`
/// header, and appends `data` and `lit` bytes.
#[must_use]
pub fn assemble_qvm_for_test(
    instructions: &[(QvmOpcode, Option<i32>)],
    data: &[u8],
    lit: &[u8],
    bss_len: u32,
) -> Vec<u8> {
    let mut code = Vec::with_capacity(instructions.len().saturating_mul(2));
    for &(opcode, operand) in instructions {
        code.push(opcode.to_u8());
        match opcode.operand_width() {
            OperandWidth::None => {}
            OperandWidth::Byte => {
                let raw = operand.unwrap_or(0).to_le_bytes()[0];
                code.push(raw);
            }
            OperandWidth::Word => {
                let val = operand.unwrap_or(0);
                code.extend_from_slice(&val.to_le_bytes());
            }
        }
    }

    let instruction_count = u32::try_from(instructions.len()).unwrap_or(u32::MAX);
    let code_offset = u32::try_from(QVM_HEADER_SIZE).unwrap_or(32);
    let code_length = u32::try_from(code.len()).unwrap_or(u32::MAX);
    let data_offset = code_offset.saturating_add(code_length);
    let data_length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let lit_length = u32::try_from(lit.len()).unwrap_or(u32::MAX);

    let total_len = QVM_HEADER_SIZE
        .saturating_add(code.len())
        .saturating_add(data.len())
        .saturating_add(lit.len());
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&VM_MAGIC.to_le_bytes());
    out.extend_from_slice(&instruction_count.to_le_bytes());
    out.extend_from_slice(&code_offset.to_le_bytes());
    out.extend_from_slice(&code_length.to_le_bytes());
    out.extend_from_slice(&data_offset.to_le_bytes());
    out.extend_from_slice(&data_length.to_le_bytes());
    out.extend_from_slice(&lit_length.to_le_bytes());
    out.extend_from_slice(&bss_len.to_le_bytes());
    out.extend_from_slice(&code);
    out.extend_from_slice(data);
    out.extend_from_slice(lit);
    out
}
