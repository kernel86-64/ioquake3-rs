//! Safe, idiomatic Rust port of Quake III Arena's QVM assembler (`code/tools/asm/q3asm.c`).
//!
//! Performs a two-pass assembly over one or more LCC-generated (or hand-written) Q3A `.asm`
//! source units and emits executable `.qvm` binaries compatible with [`crate::vm::Vm`] and
//! [`crate::vm_disasm::verify_qvm`].
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::q3asm::{Q3AsmOptions, assemble_qvm};
//! use ioq3_qcommon::vm::Vm;
//! use ioq3_qcommon::vm_disasm::{disassemble_qvm, verify_qvm};
//!
//! let src = r#"
//! code
//! export vmMain
//! proc vmMain 0 0
//! CNSTI4 42
//! RETI4
//! endproc vmMain 0 0
//! "#;
//!
//! let assembled = assemble_qvm(&[("main.asm", src)], &Q3AsmOptions::default())?;
//! let (info, instructions) = disassemble_qvm(&assembled.qvm_bytes)?;
//! assert!(verify_qvm(&info, &instructions).valid);
//!
//! let mut vm = Vm::from_qvm(&assembled.qvm_bytes)?;
//! let result = vm.call(0, &[0; 12], |_| 0)?;
//! assert_eq!(result, 42);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};

use crate::vm::{
    OP_ADD, OP_ADDF, OP_ARG, OP_BAND, OP_BCOM, OP_BLOCK_COPY, OP_BOR, OP_BREAK, OP_BXOR, OP_CALL,
    OP_CONST, OP_CVFI, OP_CVIF, OP_DIVF, OP_DIVI, OP_DIVU, OP_ENTER, OP_EQ, OP_EQF, OP_GEF, OP_GEI,
    OP_GEU, OP_GTF, OP_GTI, OP_GTU, OP_JUMP, OP_LEAVE, OP_LEF, OP_LEI, OP_LEU, OP_LOAD1, OP_LOAD2,
    OP_LOAD4, OP_LOCAL, OP_LSH, OP_LTF, OP_LTI, OP_LTU, OP_MODI, OP_MODU, OP_MULF, OP_MULI,
    OP_MULU, OP_NE, OP_NEF, OP_NEGF, OP_NEGI, OP_POP, OP_PUSH, OP_RSHI, OP_RSHU, OP_SEX8, OP_SEX16,
    OP_STORE1, OP_STORE2, OP_STORE4, OP_SUB, OP_SUBF, VM_MAGIC, VM_MAGIC_VER2,
};

/// Default QVM program stack size reserved in the BSS segment (`64 KiB`, matching `q3asm.c`).
pub const DEFAULT_STACK_SIZE: u32 = 0x1_0000;

/// Maximum per-segment image size in bytes (`4 MiB`, matching `MAX_IMAGE` in `q3asm.c`).
pub const MAX_IMAGE_SIZE: usize = 0x40_0000;

/// Size in bytes of the 1.32b (`VM_MAGIC`) QVM header.
const HEADER_SIZE_VER1: usize = 32;

/// Size in bytes of the ioquake3 (`VM_MAGIC_VER2`) QVM header.
const HEADER_SIZE_VER2: usize = 36;

/// Maximum local + argument stack frame size allowed by `q3asm.c` (`32 KiB - 1`).
const MAX_FRAME_SIZE: i32 = 32_767;

/// Maximum outgoing `OP_ARG` byte offset (`u8::MAX`).
const MAX_ARG_OFFSET: i32 = 255;

const fn op_byte(op: i32) -> u8 {
    assert!(op >= 0 && op <= 255, "QVM opcode constant out of u8 range");
    op.to_le_bytes()[0]
}

/// Output `.qvm` binary format version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QvmFormatVersion {
    /// Quake III Arena 1.32b format (`VM_MAGIC`, 32-byte header, no jump target table).
    Ver1,
    /// Extended ioquake3 format (`VM_MAGIC_VER2`, 36-byte header, includes jump target table).
    #[default]
    Ver2,
}

impl QvmFormatVersion {
    /// Return the 32-bit header magic word for this format version.
    #[must_use]
    pub const fn magic(self) -> u32 {
        match self {
            Self::Ver1 => VM_MAGIC,
            Self::Ver2 => VM_MAGIC_VER2,
        }
    }

    /// Return the byte size of the serialized QVM header (`32` for `Ver1`, `36` for `Ver2`).
    #[must_use]
    pub const fn header_size(self) -> usize {
        match self {
            Self::Ver1 => HEADER_SIZE_VER1,
            Self::Ver2 => HEADER_SIZE_VER2,
        }
    }
}

/// Controls whether [`assemble_qvm`] generates a `.map` symbol table string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MapSymbolMode {
    /// Do not emit `.map` symbol text (`AssembledQvm::map_file` is `None`).
    #[default]
    Omit,
    /// Emit `.map` symbol text (`AssembledQvm::map_file` is `Some(...)`).
    Emit,
}

/// Configuration options for [`assemble_qvm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Q3AsmOptions {
    /// Output `.qvm` header and jump-table version (`Ver1` or `Ver2`).
    pub format: QvmFormatVersion,
    /// Stack size in bytes reserved at the end of the BSS segment.
    pub stack_size: u32,
    /// Whether to generate a `.map` symbol table string alongside the binary.
    pub emit_map_symbols: MapSymbolMode,
}

impl Default for Q3AsmOptions {
    fn default() -> Self {
        Self {
            format: QvmFormatVersion::Ver2,
            stack_size: DEFAULT_STACK_SIZE,
            emit_map_symbols: MapSymbolMode::Omit,
        }
    }
}

/// Diagnostic error produced during QVM assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Q3AsmError {
    /// Source unit name where the error occurred.
    pub file: String,
    /// One-based line number within `file` (`0` for post-assembly layout errors).
    pub line: usize,
    /// Human-readable error message.
    pub message: String,
}

impl fmt::Display for Q3AsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.message)
    }
}

impl std::error::Error for Q3AsmError {}

/// Output of assembling one or more Q3A `.asm` units into a `.qvm` binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssembledQvm {
    /// Complete serialized `.qvm` binary image (header + segments).
    pub qvm_bytes: Vec<u8>,
    /// Total number of QVM bytecode instructions emitted.
    pub instruction_count: u32,
    /// Byte length of the 4-byte-aligned code segment.
    pub code_length: u32,
    /// Byte length of the 4-byte-aligned initialized data segment.
    pub data_length: u32,
    /// Byte length of the 4-byte-aligned literal segment.
    pub lit_length: u32,
    /// Byte length of the 4-byte-aligned BSS segment (including reserved stack).
    pub bss_length: u32,
    /// Byte length of the `Ver2` jump target table (`0` for [`QvmFormatVersion::Ver1`]).
    pub jtrg_length: u32,
    /// Non-local symbols as `(resolved_value, name)` pairs ordered by segment and value.
    pub symbols: Vec<(u32, String)>,
    /// Optional `.map` symbol table text when [`MapSymbolMode::Emit`] is selected.
    pub map_file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Segment {
    Code,
    Data,
    Lit,
    Bss,
}

impl Segment {
    const ALL: [Self; 4] = [Self::Code, Self::Data, Self::Lit, Self::Bss];

    const fn index(self) -> u8 {
        match self {
            Self::Code => 0,
            Self::Data => 1,
            Self::Lit => 2,
            Self::Bss => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    First,
    Second,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SymbolScope {
    Global,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SymbolOrigin {
    SegmentRelative,
    AbsoluteEqu,
}

#[derive(Clone, Debug)]
struct SymbolEntry {
    name: String,
    segment: Segment,
    value: i32,
    scope: SymbolScope,
    origin: SymbolOrigin,
}

#[derive(Clone, Copy, Debug)]
enum OpKind {
    Simple(u8),
    Ignore,
    Undef,
    WordExpr(u8),
    FloatConst,
    BlockCopy,
    SignExtend,
    FloatConvert(u8),
}

fn lookup_op(mnemonic: &str) -> Option<OpKind> {
    let kind = match mnemonic {
        "BREAK" => OpKind::Simple(op_byte(OP_BREAK)),
        "PUSH" | "push" => OpKind::Simple(op_byte(OP_PUSH)),
        "CNSTF4" => OpKind::FloatConst,
        "CNSTI4" | "CNSTP4" | "CNSTU4" | "CNSTI2" | "CNSTU2" | "CNSTI1" | "CNSTU1" | "ADDRGP4" => {
            OpKind::WordExpr(op_byte(OP_CONST))
        }
        "ASGNB" | "BLOCK_COPY" => OpKind::BlockCopy,
        "ASGNF4" | "ASGNI4" | "ASGNP4" | "ASGNU4" | "STORE4" => OpKind::Simple(op_byte(OP_STORE4)),
        "ASGNI2" | "ASGNU2" | "STORE2" => OpKind::Simple(op_byte(OP_STORE2)),
        "ASGNI1" | "ASGNU1" | "STORE1" => OpKind::Simple(op_byte(OP_STORE1)),
        "INDIRB" | "CVII1" | "CVII2" | "CVIU4" | "CVIU2" | "CVIU1" | "CVPU4" | "CVPI4"
        | "CVIP4" | "CVUI4" | "CVUI2" | "CVUI1" | "CVUP4" | "CVUU4" | "CVUU2" | "CVUU1" => {
            OpKind::Ignore
        }
        "INDIRF4" | "INDIRI4" | "INDIRP4" | "INDIRU4" | "LOAD4" => {
            OpKind::Simple(op_byte(OP_LOAD4))
        }
        "INDIRI2" | "INDIRU2" | "LOAD2" => OpKind::Simple(op_byte(OP_LOAD2)),
        "INDIRI1" | "INDIRU1" | "LOAD1" => OpKind::Simple(op_byte(OP_LOAD1)),
        "CVFF4" | "LOADB4" | "LOADF4" | "LOADI4" | "LOADP4" | "LOADU4" => OpKind::Undef,
        "CVFI4" => OpKind::FloatConvert(op_byte(OP_CVFI)),
        "CVIF4" => OpKind::FloatConvert(op_byte(OP_CVIF)),
        "CVII4" => OpKind::SignExtend,
        "SEX8" => OpKind::Simple(op_byte(OP_SEX8)),
        "SEX16" => OpKind::Simple(op_byte(OP_SEX16)),
        "NEGF4" => OpKind::Simple(op_byte(OP_NEGF)),
        "NEGI4" => OpKind::Simple(op_byte(OP_NEGI)),
        "ADDF4" => OpKind::Simple(op_byte(OP_ADDF)),
        "ADDI4" | "ADDP4" | "ADDP" | "ADDU4" => OpKind::Simple(op_byte(OP_ADD)),
        "SUBF4" => OpKind::Simple(op_byte(OP_SUBF)),
        "SUBI4" | "SUBP4" | "SUBP" | "SUBU4" => OpKind::Simple(op_byte(OP_SUB)),
        "LSHI4" | "LSHU4" => OpKind::Simple(op_byte(OP_LSH)),
        "MODI4" => OpKind::Simple(op_byte(OP_MODI)),
        "MODU4" => OpKind::Simple(op_byte(OP_MODU)),
        "RSHI4" => OpKind::Simple(op_byte(OP_RSHI)),
        "RSHU4" => OpKind::Simple(op_byte(OP_RSHU)),
        "BANDI4" | "BANDU4" => OpKind::Simple(op_byte(OP_BAND)),
        "BCOMI4" | "BCOMU4" => OpKind::Simple(op_byte(OP_BCOM)),
        "BORI4" | "BORU4" => OpKind::Simple(op_byte(OP_BOR)),
        "BXORI4" | "BXORU4" => OpKind::Simple(op_byte(OP_BXOR)),
        "DIVF4" => OpKind::Simple(op_byte(OP_DIVF)),
        "DIVI4" => OpKind::Simple(op_byte(OP_DIVI)),
        "DIVU4" => OpKind::Simple(op_byte(OP_DIVU)),
        "MULF4" => OpKind::Simple(op_byte(OP_MULF)),
        "MULI4" => OpKind::Simple(op_byte(OP_MULI)),
        "MULU4" => OpKind::Simple(op_byte(OP_MULU)),
        "EQF4" => OpKind::WordExpr(op_byte(OP_EQF)),
        "EQI4" | "EQU4" => OpKind::WordExpr(op_byte(OP_EQ)),
        "GEF4" => OpKind::WordExpr(op_byte(OP_GEF)),
        "GEI4" => OpKind::WordExpr(op_byte(OP_GEI)),
        "GEU4" => OpKind::WordExpr(op_byte(OP_GEU)),
        "GTF4" => OpKind::WordExpr(op_byte(OP_GTF)),
        "GTI4" => OpKind::WordExpr(op_byte(OP_GTI)),
        "GTU4" => OpKind::WordExpr(op_byte(OP_GTU)),
        "LEF4" => OpKind::WordExpr(op_byte(OP_LEF)),
        "LEI4" => OpKind::WordExpr(op_byte(OP_LEI)),
        "LEU4" => OpKind::WordExpr(op_byte(OP_LEU)),
        "LTF4" => OpKind::WordExpr(op_byte(OP_LTF)),
        "LTI4" => OpKind::WordExpr(op_byte(OP_LTI)),
        "LTU4" => OpKind::WordExpr(op_byte(OP_LTU)),
        "NEF4" => OpKind::WordExpr(op_byte(OP_NEF)),
        "NEI4" | "NEU4" => OpKind::WordExpr(op_byte(OP_NE)),
        "JUMPV" => OpKind::Simple(op_byte(OP_JUMP)),
        _ => return None,
    };
    Some(kind)
}

struct LineCursor<'a> {
    rest: &'a str,
}

impl<'a> LineCursor<'a> {
    const fn new(line: &'a str) -> Self {
        Self { rest: line }
    }

    fn next_token(&mut self) -> Option<&'a str> {
        let bytes = self.rest.as_bytes();
        let mut start = 0_usize;
        while let Some(&b) = bytes.get(start) {
            if b <= b' ' {
                start += 1;
            } else {
                break;
            }
        }
        let remainder = self.rest.get(start..)?;
        if remainder.is_empty() || remainder.starts_with(';') {
            self.rest = "";
            return None;
        }
        let rem_bytes = remainder.as_bytes();
        let mut end = 0_usize;
        while let Some(&b) = rem_bytes.get(end) {
            if b <= b' ' || b == b';' {
                break;
            }
            end += 1;
        }
        let token = remainder.get(..end)?;
        self.rest = remainder.get(end..).unwrap_or("");
        Some(token)
    }
}

/// Parse a 32-bit integer matching `q3asm.c`'s `atoiNoCap` semantics:
/// accepts signed 32-bit decimal values (`-2^31..=2^31-1`), unsigned 32-bit
/// decimal values (`0..=2^32-1`, e.g. negative IEEE-754 float bit patterns
/// emitted by LCC), and optional `0x`/`-0x` hexadecimal literals.
fn parse_i32_nocap(raw: &str) -> Result<i32, String> {
    if raw.is_empty() {
        return Err("empty integer literal".to_string());
    }
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        let val = u32::from_str_radix(hex, 16)
            .map_err(|err| format!("invalid hex integer `{raw}`: {err}"))?;
        return Ok(i32::from_ne_bytes(val.to_ne_bytes()));
    }
    if let Some(hex) = raw.strip_prefix("-0x").or_else(|| raw.strip_prefix("-0X")) {
        let mag = i64::from_str_radix(hex, 16)
            .map_err(|err| format!("invalid hex integer `{raw}`: {err}"))?;
        let signed = mag
            .checked_neg()
            .ok_or_else(|| format!("integer out of 32-bit range: `{raw}`"))?;
        return i32::try_from(signed)
            .map_err(|err| format!("integer out of 32-bit range `{raw}`: {err}"));
    }

    let wide: i64 = raw
        .parse()
        .map_err(|err| format!("invalid integer `{raw}`: {err}"))?;
    if wide < 0 {
        i32::try_from(wide).map_err(|err| format!("integer out of 32-bit range `{raw}`: {err}"))
    } else {
        let unsigned = u32::try_from(wide)
            .map_err(|err| format!("integer out of 32-bit range `{raw}`: {err}"))?;
        Ok(i32::from_ne_bytes(unsigned.to_ne_bytes()))
    }
}

fn looks_like_float_literal(raw: &str) -> bool {
    let body = raw.strip_prefix('-').unwrap_or(raw);
    let starts_digit = body.as_bytes().first().is_some_and(u8::is_ascii_digit);
    if !starts_digit || body.starts_with("0x") || body.starts_with("0X") {
        return false;
    }
    body.contains('.') || body.contains('e') || body.contains('E')
}

struct ExprValue {
    value: i32,
    code_target: Option<i32>,
}

struct Assembler {
    code: Vec<u8>,
    data: Vec<u8>,
    lit: Vec<u8>,
    bss_len: usize,
    jtrg: Vec<u8>,
    lit_base: i32,
    bss_base: i32,
    current_segment: Segment,
    instruction_count: u32,
    current_locals: i32,
    current_args: i32,
    current_arg_offset: i32,
    symbols: Vec<SymbolEntry>,
    symbol_index: HashMap<String, usize>,
    exported_symbols: HashSet<String>,
    last_symbol_idx: Option<usize>,
    last_label_pos: Option<(Segment, usize)>,
    current_file_index: usize,
    current_file_name: String,
    current_line: usize,
    pass: Pass,
}

impl Assembler {
    fn new() -> Self {
        Self {
            code: Vec::new(),
            data: Vec::new(),
            lit: Vec::new(),
            bss_len: 0,
            jtrg: Vec::new(),
            lit_base: 0,
            bss_base: 0,
            current_segment: Segment::Code,
            instruction_count: 0,
            current_locals: 0,
            current_args: 0,
            current_arg_offset: 0,
            symbols: Vec::new(),
            symbol_index: HashMap::new(),
            exported_symbols: HashSet::new(),
            last_symbol_idx: None,
            last_label_pos: None,
            current_file_index: 0,
            current_file_name: String::new(),
            current_line: 0,
            pass: Pass::First,
        }
    }

    fn err(&self, message: impl Into<String>) -> Q3AsmError {
        Q3AsmError {
            file: self.current_file_name.clone(),
            line: self.current_line,
            message: message.into(),
        }
    }

    fn reset_segments_for_pass(&mut self, pass: Pass) {
        self.pass = pass;
        self.code.clear();
        // Reserve bytes 0..4 in DATASEG so NULL pointers never alias valid data (`q3asm.c`).
        self.data.clear();
        self.data.extend_from_slice(&[0_u8; 4]);
        self.lit.clear();
        self.bss_len = 0;
        self.jtrg.clear();
        self.instruction_count = 0;
        self.current_segment = Segment::Code;
        self.current_locals = 0;
        self.current_args = 0;
        self.current_arg_offset = 0;
        self.last_symbol_idx = None;
        self.last_label_pos = None;
    }

    fn segment_len(&self, seg: Segment) -> usize {
        match seg {
            Segment::Code => self.code.len(),
            Segment::Data => self.data.len(),
            Segment::Lit => self.lit.len(),
            Segment::Bss => self.bss_len,
        }
    }

    fn segment_base(&self, seg: Segment) -> i32 {
        match seg {
            Segment::Code | Segment::Data => 0,
            Segment::Lit => self.lit_base,
            Segment::Bss => self.bss_base,
        }
    }

    fn check_segment_limit(&self, seg: Segment, new_len: usize) -> Result<(), Q3AsmError> {
        if new_len > MAX_IMAGE_SIZE {
            return Err(self.err(format!(
                "segment {seg:?} exceeded maximum image size ({MAX_IMAGE_SIZE} bytes)"
            )));
        }
        Ok(())
    }

    fn emit_byte(&mut self, seg: Segment, byte: u8) -> Result<(), Q3AsmError> {
        let next_len = self.segment_len(seg).saturating_add(1);
        self.check_segment_limit(seg, next_len)?;
        match seg {
            Segment::Code => self.code.push(byte),
            Segment::Data => self.data.push(byte),
            Segment::Lit => self.lit.push(byte),
            Segment::Bss => self.bss_len = next_len,
        }
        Ok(())
    }

    fn emit_i32_le(&mut self, seg: Segment, value: i32) -> Result<(), Q3AsmError> {
        let next_len = self.segment_len(seg).saturating_add(4);
        self.check_segment_limit(seg, next_len)?;
        let bytes = value.to_le_bytes();
        match seg {
            Segment::Code => self.code.extend_from_slice(&bytes),
            Segment::Data => self.data.extend_from_slice(&bytes),
            Segment::Lit => self.lit.extend_from_slice(&bytes),
            Segment::Bss => self.bss_len = next_len,
        }
        Ok(())
    }

    fn emit_jtrg_i32(&mut self, value: i32) -> Result<(), Q3AsmError> {
        let next_len = self.jtrg.len().saturating_add(4);
        if next_len > MAX_IMAGE_SIZE {
            return Err(self.err(format!(
                "jump target table exceeded maximum image size ({MAX_IMAGE_SIZE} bytes)"
            )));
        }
        self.jtrg.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn pad_segment_zero(&mut self, seg: Segment, count: usize) -> Result<(), Q3AsmError> {
        let next_len = self
            .segment_len(seg)
            .checked_add(count)
            .ok_or_else(|| self.err("segment length overflow"))?;
        self.check_segment_limit(seg, next_len)?;
        match seg {
            Segment::Code => self.code.resize(next_len, 0),
            Segment::Data => self.data.resize(next_len, 0),
            Segment::Lit => self.lit.resize(next_len, 0),
            Segment::Bss => self.bss_len = next_len,
        }
        Ok(())
    }

    fn align_segment(&mut self, seg: Segment, alignment: usize) -> Result<(), Q3AsmError> {
        let len = self.segment_len(seg);
        let mask = alignment - 1;
        let aligned = len
            .checked_add(mask)
            .ok_or_else(|| self.err("alignment overflow"))?
            & !mask;
        let pad = aligned.saturating_sub(len);
        self.pad_segment_zero(seg, pad)
    }

    fn align_all_segments(&mut self) -> Result<(), Q3AsmError> {
        for seg in Segment::ALL {
            self.align_segment(seg, 4)?;
        }
        let jtrg_aligned = (self.jtrg.len().saturating_add(3)) & !3;
        self.jtrg.resize(jtrg_aligned, 0);
        Ok(())
    }

    fn increment_instruction_count(&mut self) -> Result<(), Q3AsmError> {
        self.instruction_count = self
            .instruction_count
            .checked_add(1)
            .ok_or_else(|| self.err("instruction count overflow"))?;
        Ok(())
    }

    fn scoped_name(&self, raw: &str) -> (String, SymbolScope) {
        if raw.starts_with('$') {
            (
                format!("{raw}_{}", self.current_file_index),
                SymbolScope::Local,
            )
        } else {
            (raw.to_string(), SymbolScope::Global)
        }
    }

    fn define_symbol(
        &mut self,
        raw_name: &str,
        segment: Segment,
        value: i32,
        origin: SymbolOrigin,
    ) -> Result<(), Q3AsmError> {
        if self.pass == Pass::Second {
            return Ok(());
        }
        let (key, scope) = self.scoped_name(raw_name);
        if self.symbol_index.contains_key(&key) {
            return Err(self.err(format!("duplicate symbol definition: {raw_name}")));
        }
        let idx = self.symbols.len();
        self.symbols.push(SymbolEntry {
            name: key.clone(),
            segment,
            value,
            scope,
            origin,
        });
        self.symbol_index.insert(key, idx);
        if origin == SymbolOrigin::SegmentRelative {
            self.last_symbol_idx = Some(idx);
        }
        Ok(())
    }

    fn lookup_symbol(&self, raw_name: &str) -> Result<(i32, Option<Segment>), Q3AsmError> {
        if self.pass == Pass::First {
            return Ok((0, None));
        }
        let (key, _) = self.scoped_name(raw_name);
        let Some(&idx) = self.symbol_index.get(&key) else {
            return Err(self.err(format!("undefined symbol: {raw_name}")));
        };
        let entry = &self.symbols[idx];
        let resolved = match entry.origin {
            SymbolOrigin::AbsoluteEqu => entry.value,
            SymbolOrigin::SegmentRelative => {
                self.segment_base(entry.segment).wrapping_add(entry.value)
            }
        };
        let seg = match entry.origin {
            SymbolOrigin::AbsoluteEqu => None,
            SymbolOrigin::SegmentRelative => Some(entry.segment),
        };
        Ok((resolved, seg))
    }

    /// Mirrors `HackToSegment` in `q3asm.c`, relocating the immediately preceding
    /// label if no bytes have been emitted after it yet.
    fn hack_to_segment(&mut self, target: Segment) -> Result<(), Q3AsmError> {
        if self.current_segment == target {
            return Ok(());
        }
        let prev_seg = self.current_segment;
        let prev_len = self.segment_len(prev_seg);
        let label_at_cursor = self.last_label_pos == Some((prev_seg, prev_len));
        self.current_segment = target;
        let new_len = self.segment_len(target);
        if label_at_cursor {
            self.last_label_pos = Some((target, new_len));
            if self.pass == Pass::First
                && let Some(idx) = self.last_symbol_idx
            {
                let new_val = i32::try_from(new_len).map_err(|err| {
                    self.err(format!("segment offset exceeds 32-bit signed range: {err}"))
                })?;
                if let Some(sym) = self.symbols.get_mut(idx) {
                    sym.segment = target;
                    sym.value = new_val;
                }
            }
        }
        Ok(())
    }

    fn parse_expression(&self, token: &str) -> Result<ExprValue, Q3AsmError> {
        if token.is_empty() {
            return Err(self.err("expected expression"));
        }
        let bytes = token.as_bytes();
        let mut split = usize::from(bytes.first() == Some(&b'-'));
        while let Some(&b) = bytes.get(split) {
            if b == b'+' || b == b'-' {
                break;
            }
            split += 1;
        }
        let head = &token[..split];
        let starts_numeric = head
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'-' || b.is_ascii_digit());

        let (mut value, primary_seg) = if starts_numeric {
            let parsed = parse_i32_nocap(head).map_err(|msg| self.err(msg))?;
            (parsed, None)
        } else {
            self.lookup_symbol(head)?
        };

        let mut pos = split;
        let mut has_offset = false;
        while let Some(&op) = bytes.get(pos) {
            has_offset = true;
            let mut next = pos + 1;
            while let Some(&b) = bytes.get(next) {
                if b == b'+' || b == b'-' {
                    break;
                }
                next += 1;
            }
            let rhs_str = &token[pos + 1..next];
            let rhs = parse_i32_nocap(rhs_str).map_err(|msg| self.err(msg))?;
            if op == b'+' {
                value = value.wrapping_add(rhs);
            } else {
                value = value.wrapping_sub(rhs);
            }
            pos = next;
        }

        let code_target =
            if !has_offset && token.starts_with('$') && primary_seg == Some(Segment::Code) {
                Some(value)
            } else {
                None
            };

        Ok(ExprValue { value, code_target })
    }

    fn parse_float_or_expr(&self, token: &str) -> Result<i32, Q3AsmError> {
        if looks_like_float_literal(token) {
            let f: f32 = token
                .parse()
                .map_err(|err| self.err(format!("invalid float literal `{token}`: {err}")))?;
            Ok(i32::from_ne_bytes(f.to_bits().to_ne_bytes()))
        } else {
            Ok(self.parse_expression(token)?.value)
        }
    }

    fn assemble_pass(&mut self, sources: &[(&str, &str)], pass: Pass) -> Result<(), Q3AsmError> {
        self.reset_segments_for_pass(pass);
        for (file_idx, &(file_name, content)) in sources.iter().enumerate() {
            self.current_file_index = file_idx;
            self.current_file_name = file_name.to_string();
            self.last_label_pos = None;
            self.last_symbol_idx = None;
            for (line_idx, raw_line) in content.lines().enumerate() {
                self.current_line = line_idx + 1;
                self.assemble_line(raw_line)?;
            }
        }
        self.align_all_segments()
    }

    fn assemble_line(&mut self, line: &str) -> Result<(), Q3AsmError> {
        let mut cursor = LineCursor::new(line);
        let Some(token) = cursor.next_token() else {
            return Ok(());
        };

        if let Some(op_kind) = lookup_op(token) {
            return self.assemble_op(token, op_kind, &mut cursor);
        }

        match token {
            "code" => {
                self.current_segment = Segment::Code;
                Ok(())
            }
            "data" => {
                self.current_segment = Segment::Data;
                Ok(())
            }
            "lit" => {
                self.current_segment = Segment::Lit;
                Ok(())
            }
            "bss" => {
                self.current_segment = Segment::Bss;
                Ok(())
            }
            "line" | "file" => Ok(()),
            "export" => self.handle_export(&mut cursor),
            "import" => self.handle_import(&mut cursor),
            "equ" => self.handle_equ(&mut cursor),
            "proc" => self.handle_proc(&mut cursor),
            "endproc" => self.handle_endproc(&mut cursor),
            "address" => self.handle_address(&mut cursor),
            "align" => self.handle_align(&mut cursor),
            "skip" => self.handle_skip(&mut cursor),
            "byte" => self.handle_byte(&mut cursor),
            "pop" | "POP" => {
                self.emit_byte(Segment::Code, op_byte(OP_POP))?;
                self.increment_instruction_count()
            }
            "CALLV" | "CALLI4" | "CALLU4" | "CALLP4" | "CALLF4" | "CALLB" | "CALL" => {
                self.emit_byte(Segment::Code, op_byte(OP_CALL))?;
                self.increment_instruction_count()?;
                self.current_arg_offset = 0;
                Ok(())
            }
            "ARGI4" | "ARGU4" | "ARGP4" | "ARGF4" | "ARGB" | "ARGI2" | "ARGU2" | "ARGI1"
            | "ARGU1" => self.handle_arg(),
            "RETI4" | "RETU4" | "RETP4" | "RETF4" => self.handle_ret_value(),
            "RETV" => self.handle_ret_void(),
            "ADDRFP4" | "ADDRFP" | "ADDRF" => self.handle_addrf(&mut cursor),
            "ADDRLP4" | "ADDRLP" | "ADDRL" => self.handle_addrl(&mut cursor),
            _ if token.starts_with("LABEL") => self.handle_label(&mut cursor),
            _ => Err(self.err(format!("unknown directive or opcode: {token}"))),
        }
    }

    fn assemble_op(
        &mut self,
        mnemonic: &str,
        kind: OpKind,
        cursor: &mut LineCursor<'_>,
    ) -> Result<(), Q3AsmError> {
        match kind {
            OpKind::Ignore => Ok(()),
            OpKind::Undef => Err(self.err(format!("undefined opcode: {mnemonic}"))),
            OpKind::Simple(opcode) => {
                self.emit_byte(Segment::Code, opcode)?;
                self.increment_instruction_count()
            }
            OpKind::FloatConvert(opcode) => {
                // LCC emits a size token (e.g. `CVFI4 4`) which QVM bytecode omits.
                let _ = cursor.next_token();
                self.emit_byte(Segment::Code, opcode)?;
                self.increment_instruction_count()
            }
            OpKind::SignExtend => {
                let width = cursor
                    .next_token()
                    .ok_or_else(|| self.err(format!("missing width operand for `{mnemonic}`")))?;
                let opcode = match width {
                    "1" => op_byte(OP_SEX8),
                    "2" => op_byte(OP_SEX16),
                    _ => return Err(self.err(format!("bad sign extension width: {width}"))),
                };
                self.emit_byte(Segment::Code, opcode)?;
                self.increment_instruction_count()
            }
            OpKind::WordExpr(opcode) => {
                let arg = cursor
                    .next_token()
                    .ok_or_else(|| self.err(format!("missing operand for `{mnemonic}`")))?;
                let expr = self.parse_expression(arg)?;
                self.emit_byte(Segment::Code, opcode)?;
                self.emit_i32_le(Segment::Code, expr.value)?;
                self.increment_instruction_count()
            }
            OpKind::FloatConst => {
                let arg = cursor
                    .next_token()
                    .ok_or_else(|| self.err(format!("missing operand for `{mnemonic}`")))?;
                let bits = self.parse_float_or_expr(arg)?;
                self.emit_byte(Segment::Code, op_byte(OP_CONST))?;
                self.emit_i32_le(Segment::Code, bits)?;
                self.increment_instruction_count()
            }
            OpKind::BlockCopy => {
                let arg = cursor
                    .next_token()
                    .ok_or_else(|| self.err(format!("missing byte count for `{mnemonic}`")))?;
                let count = self.parse_expression(arg)?.value;
                if count < 0 {
                    return Err(self.err(format!("negative block copy length: {count}")));
                }
                let rounded = count
                    .checked_add(3)
                    .ok_or_else(|| self.err("block copy length overflow"))?
                    & !3;
                self.emit_byte(Segment::Code, op_byte(OP_BLOCK_COPY))?;
                self.emit_i32_le(Segment::Code, rounded)?;
                self.increment_instruction_count()
            }
        }
    }

    fn handle_export(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let sym = cursor
            .next_token()
            .ok_or_else(|| self.err("missing symbol name after `export`"))?;
        if self.pass == Pass::First && !self.exported_symbols.insert(sym.to_string()) {
            return Err(self.err(format!("duplicate export: {sym}")));
        }
        Ok(())
    }

    fn handle_import(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let _sym = cursor
            .next_token()
            .ok_or_else(|| self.err("missing symbol name after `import`"))?;
        Ok(())
    }

    fn handle_equ(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let name = cursor
            .next_token()
            .ok_or_else(|| self.err("missing symbol name after `equ`"))?;
        let val_tok = cursor
            .next_token()
            .ok_or_else(|| self.err(format!("missing value for `equ {name}`")))?;
        let value = parse_i32_nocap(val_tok).map_err(|msg| self.err(msg))?;
        self.define_symbol(name, self.current_segment, value, SymbolOrigin::AbsoluteEqu)
    }

    fn handle_proc(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let name = cursor
            .next_token()
            .ok_or_else(|| self.err("missing function name after `proc`"))?;
        let locals_tok = cursor
            .next_token()
            .ok_or_else(|| self.err(format!("missing locals size for `proc {name}`")))?;
        let args_tok = cursor
            .next_token()
            .ok_or_else(|| self.err(format!("missing args size for `proc {name}`")))?;

        let raw_locals = parse_i32_nocap(locals_tok).map_err(|msg| self.err(msg))?;
        let raw_args = parse_i32_nocap(args_tok).map_err(|msg| self.err(msg))?;
        if raw_locals < 0 || raw_args < 0 {
            return Err(self.err(format!("negative stack frame size in `proc {name}`")));
        }

        let pc = i32::try_from(self.instruction_count).map_err(|err| {
            self.err(format!(
                "instruction count exceeds 32-bit signed range: {err}"
            ))
        })?;
        self.define_symbol(name, Segment::Code, pc, SymbolOrigin::SegmentRelative)?;

        let locals = raw_locals
            .checked_add(3)
            .ok_or_else(|| self.err(format!("locals overflow in `proc {name}`")))?
            & !3;
        let args = raw_args
            .checked_add(3)
            .ok_or_else(|| self.err(format!("args overflow in `proc {name}`")))?
            & !3;
        let frame = 8_i32
            .checked_add(locals)
            .and_then(|v| v.checked_add(args))
            .ok_or_else(|| self.err(format!("stack frame overflow in `proc {name}`")))?;
        if frame >= MAX_FRAME_SIZE {
            return Err(self.err(format!("locals + args exceed 32k limit in `proc {name}`")));
        }

        self.current_locals = locals;
        self.current_args = args;
        self.current_arg_offset = 0;

        self.emit_byte(Segment::Code, op_byte(OP_ENTER))?;
        self.emit_i32_le(Segment::Code, frame)?;
        self.increment_instruction_count()
    }

    fn handle_endproc(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let _name = cursor
            .next_token()
            .ok_or_else(|| self.err("missing function name after `endproc`"))?;
        if let Some(locals_tok) = cursor.next_token() {
            let _ = parse_i32_nocap(locals_tok).map_err(|msg| self.err(msg))?;
        }
        if let Some(args_tok) = cursor.next_token() {
            let _ = parse_i32_nocap(args_tok).map_err(|msg| self.err(msg))?;
        }

        let frame = 8_i32
            .checked_add(self.current_locals)
            .and_then(|v| v.checked_add(self.current_args))
            .ok_or_else(|| self.err("stack frame overflow in `endproc`"))?;

        // All QVM functions must leave one slot on the operand stack on return.
        self.emit_byte(Segment::Code, op_byte(OP_PUSH))?;
        self.increment_instruction_count()?;

        self.emit_byte(Segment::Code, op_byte(OP_LEAVE))?;
        self.emit_i32_le(Segment::Code, frame)?;
        self.increment_instruction_count()
    }

    fn handle_arg(&mut self) -> Result<(), Q3AsmError> {
        let offset = 8_i32
            .checked_add(self.current_arg_offset)
            .ok_or_else(|| self.err("argument offset overflow"))?;
        if offset > MAX_ARG_OFFSET {
            return Err(self.err(format!("argument offset {offset} >= 256")));
        }
        let offset_byte = u8::try_from(offset)
            .map_err(|err| self.err(format!("invalid argument offset {offset}: {err}")))?;
        self.emit_byte(Segment::Code, op_byte(OP_ARG))?;
        self.emit_byte(Segment::Code, offset_byte)?;
        self.increment_instruction_count()?;
        self.current_arg_offset = self
            .current_arg_offset
            .checked_add(4)
            .ok_or_else(|| self.err("argument offset overflow"))?;
        Ok(())
    }

    fn handle_ret_value(&mut self) -> Result<(), Q3AsmError> {
        let frame = 8_i32
            .checked_add(self.current_locals)
            .and_then(|v| v.checked_add(self.current_args))
            .ok_or_else(|| self.err("stack frame overflow in `RET`"))?;
        self.emit_byte(Segment::Code, op_byte(OP_LEAVE))?;
        self.emit_i32_le(Segment::Code, frame)?;
        self.increment_instruction_count()
    }

    fn handle_ret_void(&mut self) -> Result<(), Q3AsmError> {
        let frame = 8_i32
            .checked_add(self.current_locals)
            .and_then(|v| v.checked_add(self.current_args))
            .ok_or_else(|| self.err("stack frame overflow in `RETV`"))?;
        self.emit_byte(Segment::Code, op_byte(OP_PUSH))?;
        self.increment_instruction_count()?;
        self.emit_byte(Segment::Code, op_byte(OP_LEAVE))?;
        self.emit_i32_le(Segment::Code, frame)?;
        self.increment_instruction_count()
    }

    fn handle_addrf(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let arg = cursor
            .next_token()
            .ok_or_else(|| self.err("missing offset operand for `ADDRF`"))?;
        let offset = self.parse_expression(arg)?.value;
        let resolved = 16_i32
            .wrapping_add(self.current_args)
            .wrapping_add(self.current_locals)
            .wrapping_add(offset);
        self.emit_byte(Segment::Code, op_byte(OP_LOCAL))?;
        self.emit_i32_le(Segment::Code, resolved)?;
        self.increment_instruction_count()
    }

    fn handle_addrl(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let arg = cursor
            .next_token()
            .ok_or_else(|| self.err("missing offset operand for `ADDRL`"))?;
        let offset = self.parse_expression(arg)?.value;
        let resolved = 8_i32.wrapping_add(self.current_args).wrapping_add(offset);
        self.emit_byte(Segment::Code, op_byte(OP_LOCAL))?;
        self.emit_i32_le(Segment::Code, resolved)?;
        self.increment_instruction_count()
    }

    fn handle_label(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let name = cursor
            .next_token()
            .ok_or_else(|| self.err("missing label name after `LABEL`"))?;
        let seg = self.current_segment;
        let value = match seg {
            Segment::Code => i32::try_from(self.instruction_count).map_err(|err| {
                self.err(format!(
                    "instruction count exceeds 32-bit signed range: {err}"
                ))
            })?,
            Segment::Data | Segment::Lit | Segment::Bss => {
                let offset = self.segment_len(seg);
                self.last_label_pos = Some((seg, offset));
                i32::try_from(offset).map_err(|err| {
                    self.err(format!("segment offset exceeds 32-bit signed range: {err}"))
                })?
            }
        };
        self.define_symbol(name, seg, value, SymbolOrigin::SegmentRelative)
    }

    fn handle_address(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let arg = cursor
            .next_token()
            .ok_or_else(|| self.err("missing expression after `address`"))?;
        let expr = self.parse_expression(arg)?;
        self.hack_to_segment(Segment::Data)?;
        self.emit_i32_le(self.current_segment, expr.value)?;
        if self.pass == Pass::Second
            && let Some(target_pc) = expr.code_target
        {
            self.emit_jtrg_i32(target_pc)?;
        }
        Ok(())
    }

    fn handle_align(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let arg = cursor
            .next_token()
            .ok_or_else(|| self.err("missing alignment after `align`"))?;
        let raw = parse_i32_nocap(arg).map_err(|msg| self.err(msg))?;
        let align = usize::try_from(raw)
            .map_err(|err| self.err(format!("invalid negative alignment {raw}: {err}")))?;
        if align == 0 || !align.is_power_of_two() {
            return Err(self.err(format!("alignment must be a positive power of two: {raw}")));
        }
        self.align_segment(self.current_segment, align)
    }

    fn handle_skip(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let arg = cursor
            .next_token()
            .ok_or_else(|| self.err("missing byte count after `skip`"))?;
        let raw = parse_i32_nocap(arg).map_err(|msg| self.err(msg))?;
        let count = usize::try_from(raw)
            .map_err(|err| self.err(format!("negative skip count {raw}: {err}")))?;
        self.pad_segment_zero(self.current_segment, count)
    }

    fn handle_byte(&mut self, cursor: &mut LineCursor<'_>) -> Result<(), Q3AsmError> {
        let size_tok = cursor
            .next_token()
            .ok_or_else(|| self.err("missing size operand after `byte`"))?;
        let val_tok = cursor
            .next_token()
            .ok_or_else(|| self.err("missing value operand after `byte`"))?;
        let size = parse_i32_nocap(size_tok).map_err(|msg| self.err(msg))?;
        let value = parse_i32_nocap(val_tok).map_err(|msg| self.err(msg))?;

        let seg_len = self.segment_len(self.current_segment);
        let at_fresh_label = self.last_label_pos == Some((self.current_segment, seg_len))
            || self.last_label_pos.is_none();

        match size {
            1 => {
                if (self.current_segment != Segment::Lit && at_fresh_label)
                    || matches!(self.current_segment, Segment::Code | Segment::Bss)
                {
                    self.hack_to_segment(Segment::Lit)?;
                }
            }
            2 => {
                if matches!(self.current_segment, Segment::Code | Segment::Bss) {
                    self.hack_to_segment(Segment::Lit)?;
                }
            }
            4 => {
                if (self.current_segment != Segment::Data && at_fresh_label)
                    || matches!(self.current_segment, Segment::Code | Segment::Bss)
                {
                    self.hack_to_segment(Segment::Data)?;
                }
            }
            _ => {
                return Err(self.err(format!(
                    "unsupported `byte` width {size} (expected 1, 2, or 4)"
                )));
            }
        }

        let le_bytes = value.to_le_bytes();
        let width = usize::try_from(size)
            .map_err(|err| self.err(format!("invalid `byte` width {size}: {err}")))?;
        for &b in &le_bytes[..width] {
            self.emit_byte(self.current_segment, b)?;
        }
        Ok(())
    }

    fn reserve_stack(&mut self, stack_size: u32) -> Result<(), Q3AsmError> {
        self.current_file_name = String::from("<linker>");
        self.current_line = 0;

        let start_val = i32::try_from(self.bss_len)
            .map_err(|err| self.err(format!("BSS length exceeds 32-bit signed range: {err}")))?;
        if !self.symbol_index.contains_key("_stackStart") {
            self.symbols.push(SymbolEntry {
                name: String::from("_stackStart"),
                segment: Segment::Bss,
                value: start_val,
                scope: SymbolScope::Global,
                origin: SymbolOrigin::SegmentRelative,
            });
            self.symbol_index
                .insert(String::from("_stackStart"), self.symbols.len() - 1);
        }

        let stack_bytes = usize::try_from(stack_size)
            .map_err(|err| self.err(format!("stack_size does not fit in usize: {err}")))?;
        self.bss_len = self
            .bss_len
            .checked_add(stack_bytes)
            .ok_or_else(|| self.err("BSS + stack_size overflow"))?;
        let aligned_bss = self
            .bss_len
            .checked_add(3)
            .ok_or_else(|| self.err("BSS alignment overflow"))?
            & !3;
        self.bss_len = aligned_bss;

        let end_val = i32::try_from(self.bss_len).map_err(|err| {
            self.err(format!(
                "BSS + stack_size exceeds 32-bit signed range: {err}"
            ))
        })?;
        if !self.symbol_index.contains_key("_stackEnd") {
            self.symbols.push(SymbolEntry {
                name: String::from("_stackEnd"),
                segment: Segment::Bss,
                value: end_val,
                scope: SymbolScope::Global,
                origin: SymbolOrigin::SegmentRelative,
            });
            self.symbol_index
                .insert(String::from("_stackEnd"), self.symbols.len() - 1);
        }
        Ok(())
    }

    fn build_output(&self, options: Q3AsmOptions) -> Result<AssembledQvm, Q3AsmError> {
        let header_size = options.format.header_size();
        let code_offset = u32::try_from(header_size)
            .map_err(|err| self.err(format!("header size exceeds u32 range: {err}")))?;
        let code_length = u32::try_from(self.code.len())
            .map_err(|err| self.err(format!("code segment exceeds u32 range: {err}")))?;
        let data_offset = code_offset
            .checked_add(code_length)
            .ok_or_else(|| self.err("data offset overflow"))?;
        let data_length = u32::try_from(self.data.len())
            .map_err(|err| self.err(format!("data segment exceeds u32 range: {err}")))?;
        let lit_length = u32::try_from(self.lit.len())
            .map_err(|err| self.err(format!("lit segment exceeds u32 range: {err}")))?;
        let bss_length = u32::try_from(self.bss_len)
            .map_err(|err| self.err(format!("bss segment exceeds u32 range: {err}")))?;
        let jtrg_length = match options.format {
            QvmFormatVersion::Ver1 => 0,
            QvmFormatVersion::Ver2 => u32::try_from(self.jtrg.len())
                .map_err(|err| self.err(format!("jump target table exceeds u32 range: {err}")))?,
        };

        let jtrg_slice = match options.format {
            QvmFormatVersion::Ver1 => &[][..],
            QvmFormatVersion::Ver2 => &self.jtrg[..],
        };

        let total_size = header_size
            .saturating_add(self.code.len())
            .saturating_add(self.data.len())
            .saturating_add(self.lit.len())
            .saturating_add(jtrg_slice.len());
        let mut qvm_bytes = Vec::with_capacity(total_size);

        qvm_bytes.extend_from_slice(&options.format.magic().to_le_bytes());
        qvm_bytes.extend_from_slice(&self.instruction_count.to_le_bytes());
        qvm_bytes.extend_from_slice(&code_offset.to_le_bytes());
        qvm_bytes.extend_from_slice(&code_length.to_le_bytes());
        qvm_bytes.extend_from_slice(&data_offset.to_le_bytes());
        qvm_bytes.extend_from_slice(&data_length.to_le_bytes());
        qvm_bytes.extend_from_slice(&lit_length.to_le_bytes());
        qvm_bytes.extend_from_slice(&bss_length.to_le_bytes());
        if options.format == QvmFormatVersion::Ver2 {
            qvm_bytes.extend_from_slice(&jtrg_length.to_le_bytes());
        }

        qvm_bytes.extend_from_slice(&self.code);
        qvm_bytes.extend_from_slice(&self.data);
        qvm_bytes.extend_from_slice(&self.lit);
        qvm_bytes.extend_from_slice(jtrg_slice);

        let mut sorted: Vec<&SymbolEntry> = self
            .symbols
            .iter()
            .filter(|s| s.scope == SymbolScope::Global)
            .collect();
        sorted.sort_by(|a, b| {
            a.segment
                .index()
                .cmp(&b.segment.index())
                .then_with(|| a.value.cmp(&b.value))
                .then_with(|| a.name.cmp(&b.name))
        });

        let symbols: Vec<(u32, String)> = sorted
            .iter()
            .map(|sym| {
                let resolved = match sym.origin {
                    SymbolOrigin::AbsoluteEqu => sym.value,
                    SymbolOrigin::SegmentRelative => {
                        self.segment_base(sym.segment).wrapping_add(sym.value)
                    }
                };
                (u32::from_ne_bytes(resolved.to_ne_bytes()), sym.name.clone())
            })
            .collect();

        let map_file = match options.emit_map_symbols {
            MapSymbolMode::Omit => None,
            MapSymbolMode::Emit => {
                let mut text = String::new();
                for sym in &sorted {
                    let seg_idx = sym.segment.index();
                    let raw_hex = u32::from_ne_bytes(sym.value.to_ne_bytes());
                    let _ = writeln!(text, "{seg_idx} {raw_hex:8x} {}", sym.name);
                }
                Some(text)
            }
        };

        Ok(AssembledQvm {
            qvm_bytes,
            instruction_count: self.instruction_count,
            code_length,
            data_length,
            lit_length,
            bss_length,
            jtrg_length,
            symbols,
            map_file,
        })
    }
}

/// Assemble one or more Quake III Arena `.asm` source units into a `.qvm` binary image.
///
/// Each element of `sources` is `(unit_name, asm_source)`. Units are linked in order so
/// that the first `proc` (typically `vmMain`) is placed at instruction PC `0`, while
/// `$`-prefixed local labels remain scoped to their declaring source unit.
///
/// # Errors
///
/// Returns [`Q3AsmError`] with the offending file name and 1-based line number on unknown
/// directives or opcodes, undefined symbols, duplicate exports or symbol definitions,
/// invalid operands, or segment/frame size overflows.
pub fn assemble_qvm(
    sources: &[(&str, &str)],
    options: &Q3AsmOptions,
) -> Result<AssembledQvm, Q3AsmError> {
    let mut asm = Assembler::new();

    // Pass 1: compute segment sizes and define all symbols (`proc`, `LABEL*`, `equ`).
    asm.assemble_pass(sources, Pass::First)?;

    let lit_base = i32::try_from(asm.data.len()).map_err(|err| Q3AsmError {
        file: String::from("<linker>"),
        line: 0,
        message: format!("data segment exceeds 32-bit signed range: {err}"),
    })?;
    let lit_len_i32 = i32::try_from(asm.lit.len()).map_err(|err| Q3AsmError {
        file: String::from("<linker>"),
        line: 0,
        message: format!("lit segment exceeds 32-bit signed range: {err}"),
    })?;
    let bss_base = lit_base
        .checked_add(lit_len_i32)
        .ok_or_else(|| Q3AsmError {
            file: String::from("<linker>"),
            line: 0,
            message: String::from("data + lit segment size exceeds 32-bit signed range"),
        })?;

    asm.lit_base = lit_base;
    asm.bss_base = bss_base;

    // Pass 2: resolve all symbol references and emit final bytecode, data, lit, and jump table.
    asm.assemble_pass(sources, Pass::Second)?;

    // Reserve program stack at the end of BSS and record `_stackStart` / `_stackEnd`.
    asm.reserve_stack(options.stack_size)?;

    asm.build_output(*options)
}
