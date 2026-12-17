//! Port of QVM bytecode interpretation from `code/qcommon/vm_interpreted.c`.
//!
//! This implements the portable interpreter path (`VM_PrepareInterpreter` and
//! `VM_CallInterpreted`); native JIT compilation in `vm.c` is a later slice.

use std::fmt;

/// Maximum arguments passed to `vmMain`.
pub const MAX_VMMAIN_ARGS: usize = 13;
/// Maximum arguments to a system call.
pub const MAX_VMSYSCALL_ARGS: usize = 16;
/// Interpreter operand stack size.
pub const OPSTACK_SIZE: usize = 1024;
/// QVM opcodes from `opcode_t` in `vm_local.h`.
pub const OP_UNDEF: i32 = 0;
pub const OP_IGNORE: i32 = 1;
pub const OP_BREAK: i32 = 2;
pub const OP_ENTER: i32 = 3;
pub const OP_LEAVE: i32 = 4;
pub const OP_CALL: i32 = 5;
pub const OP_PUSH: i32 = 6;
pub const OP_POP: i32 = 7;
pub const OP_CONST: i32 = 8;
pub const OP_LOCAL: i32 = 9;
pub const OP_JUMP: i32 = 10;
pub const OP_EQ: i32 = 11;
pub const OP_NE: i32 = 12;
pub const OP_LTI: i32 = 13;
pub const OP_LEI: i32 = 14;
pub const OP_GTI: i32 = 15;
pub const OP_GEI: i32 = 16;
pub const OP_LTU: i32 = 17;
pub const OP_LEU: i32 = 18;
pub const OP_GTU: i32 = 19;
pub const OP_GEU: i32 = 20;
pub const OP_EQF: i32 = 21;
pub const OP_NEF: i32 = 22;
pub const OP_LTF: i32 = 23;
pub const OP_LEF: i32 = 24;
pub const OP_GTF: i32 = 25;
pub const OP_GEF: i32 = 26;
pub const OP_LOAD1: i32 = 27;
pub const OP_LOAD2: i32 = 28;
pub const OP_LOAD4: i32 = 29;
pub const OP_STORE1: i32 = 30;
pub const OP_STORE2: i32 = 31;
pub const OP_STORE4: i32 = 32;
pub const OP_ARG: i32 = 33;
pub const OP_BLOCK_COPY: i32 = 34;
pub const OP_SEX8: i32 = 35;
pub const OP_SEX16: i32 = 36;
pub const OP_NEGI: i32 = 37;
pub const OP_ADD: i32 = 38;
pub const OP_SUB: i32 = 39;
pub const OP_DIVI: i32 = 40;
pub const OP_DIVU: i32 = 41;
pub const OP_MODI: i32 = 42;
pub const OP_MODU: i32 = 43;
pub const OP_MULI: i32 = 44;
pub const OP_MULU: i32 = 45;
pub const OP_BAND: i32 = 46;
pub const OP_BOR: i32 = 47;
pub const OP_BXOR: i32 = 48;
pub const OP_BCOM: i32 = 49;
pub const OP_LSH: i32 = 50;
pub const OP_RSHI: i32 = 51;
pub const OP_RSHU: i32 = 52;
pub const OP_NEGF: i32 = 53;
pub const OP_ADDF: i32 = 54;
pub const OP_SUBF: i32 = 55;
pub const OP_DIVF: i32 = 56;
pub const OP_MULF: i32 = 57;
pub const OP_CVIF: i32 = 58;
pub const OP_CVFI: i32 = 59;

/// Error from QVM preparation or interpretation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmError {
    /// Bytecode or jump target outside valid range.
    BadProgramCounter,
    /// Operand stack or program stack overflow/invalid alignment.
    StackError,
    /// Data address outside data mask.
    DataOutOfRange,
    /// Invalid opcode or invalid prepared instruction.
    BadInstruction(i32),
    /// Arithmetic error (division/modulo by zero).
    DivideByZero,
    /// Malformed QVM header or truncated image.
    BadHeader,
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadProgramCounter => write!(f, "VM program counter out of range"),
            Self::StackError => write!(f, "VM stack error"),
            Self::DataOutOfRange => write!(f, "VM data address out of range"),
            Self::BadInstruction(op) => write!(f, "Bad VM instruction {op}"),
            Self::DivideByZero => write!(f, "VM division by zero"),
            Self::BadHeader => write!(f, "bad QVM header"),
        }
    }
}
impl std::error::Error for VmError {}

/// Interpreted QVM state (the subset of `vm_t` used by `vm_interpreted.c`).
#[derive(Clone, Debug, Default)]
pub struct Vm {
    /// Expanded int-aligned code (`codeBase`).
    pub code_base: Vec<i32>,
    /// Instruction index -> expanded code index (`instructionPointers`).
    pub instruction_pointers: Vec<usize>,
    /// Original byte-code length.
    pub code_length: usize,
    /// Number of instructions in the header.
    pub instruction_count: usize,
    /// Data/base memory (`dataBase`).
    pub data_base: Vec<u8>,
    /// Power-of-two data mask (`dataMask`).
    pub data_mask: u32,
    /// Program stack pointer (`programStack`).
    pub program_stack: i32,
    /// Low-water stack guard (`stackBottom`).
    pub stack_bottom: i32,
    /// Break counter used by `OP_BREAK`.
    pub break_count: u32,
    /// Allocated data size (`dataAlloc`), including the 4-byte guard tail.
    pub data_alloc: usize,
    /// VER2 jump table targets (native ints).
    pub jump_table_targets: Vec<i32>,
    /// Parsed VM symbol table (from `vm/<name>.map`).
    pub symbols: Vec<VmSymbol>,
}

/// One QVM map symbol (`vmSymbol_t`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VmSymbol {
    /// Code offset or raw non-instruction value.
    pub sym_value: i32,
    /// Profiling hit count.
    pub profile_count: i32,
    /// Symbol name.
    pub sym_name: String,
}

/// Parsed QVM image (header + initialized data + code + jump table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QvmImage {
    /// Magic value (`VM_MAGIC` or `VM_MAGIC_VER2`).
    pub magic: u32,
    /// Header instruction count.
    pub instruction_count: usize,
    /// Header code length in bytes.
    pub code_length: usize,
    /// Raw bytecode bytes (`codeOffset..codeOffset+codeLength`).
    pub code: Vec<u8>,
    /// Data buffer including initialized/literal data, zeroed bss, and guard tail.
    pub data_base: Vec<u8>,
    /// Data mask (`dataLength` rounded to power of two, minus 1).
    pub data_mask: u32,
    /// Allocated data buffer length (`dataLengthPow2 + 4`).
    pub data_alloc: usize,
    /// VER2 jump table targets as native ints.
    pub jump_table_targets: Vec<i32>,
}

fn read_i32(image: &[u8], addr: usize) -> Result<i32, VmError> {
    let end = addr.checked_add(4).ok_or(VmError::DataOutOfRange)?;
    let bytes = image.get(addr..end).ok_or(VmError::DataOutOfRange)?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn write_i32(image: &mut [u8], addr: usize, value: i32) -> Result<(), VmError> {
    let end = addr.checked_add(4).ok_or(VmError::DataOutOfRange)?;
    image
        .get_mut(addr..end)
        .ok_or(VmError::DataOutOfRange)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn read_u16(image: &[u8], addr: usize) -> Result<u16, VmError> {
    let end = addr.checked_add(2).ok_or(VmError::DataOutOfRange)?;
    let bytes = image.get(addr..end).ok_or(VmError::DataOutOfRange)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn write_u16(image: &mut [u8], addr: usize, value: u16) -> Result<(), VmError> {
    let end = addr.checked_add(2).ok_or(VmError::DataOutOfRange)?;
    image
        .get_mut(addr..end)
        .ok_or(VmError::DataOutOfRange)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn f32_bits(value: f32) -> i32 {
    i32::from_ne_bytes(value.to_bits().to_ne_bytes())
}

fn bits_f32(value: i32) -> f32 {
    f32::from_ne_bytes(value.to_ne_bytes())
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C OP_CVIF converts int opStack word to float"
)]
fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C OP_CVFI uses Q_ftol (lrintf) then stores int"
)]
fn f32_to_i32(value: f32) -> i32 {
    value.round_ties_even() as i32
}

impl Vm {
    /// Create empty VM state with a zero-initialized data buffer.
    #[must_use]
    pub fn new(data_size: usize, program_stack: i32, stack_bottom: i32) -> Self {
        Self {
            data_base: vec![0_u8; data_size],
            data_mask: u32::try_from(data_size.saturating_sub(1)).unwrap_or(0),
            program_stack,
            stack_bottom,
            ..Self::default()
        }
    }

    /// `VM_PrepareInterpreter`: expand bytecode into int words and translate
    /// comparison jump operands from instruction indices to code offsets.
    ///
    /// # Errors
    ///
    /// Returns [`VmError::BadProgramCounter`] when bytecode ends early or a
    /// comparison targets an instruction beyond `instruction_count`.
    pub fn prepare_interpreter(
        &mut self,
        code: &[u8],
        instruction_count: usize,
    ) -> Result<(), VmError> {
        self.code_length = code.len();
        self.instruction_count = instruction_count;
        self.instruction_pointers = vec![0; instruction_count];
        let mut code_base = vec![0_i32; code.len()];
        let mut byte_pc = 0_usize;
        let mut int_pc = 0_usize;
        let mut instruction = 0_usize;
        while instruction < instruction_count {
            self.instruction_pointers[instruction] = int_pc;
            instruction += 1;
            let op = code
                .get(byte_pc)
                .copied()
                .ok_or(VmError::BadProgramCounter)?;
            code_base
                .get_mut(int_pc)
                .ok_or(VmError::BadProgramCounter)?;
            code_base[int_pc] = i32::from(op);
            byte_pc += 1;
            int_pc += 1;
            match i32::from(op) {
                OP_ENTER | OP_CONST | OP_LOCAL | OP_LEAVE | OP_EQ | OP_NE | OP_LTI | OP_LEI
                | OP_GTI | OP_GEI | OP_LTU | OP_LEU | OP_GTU | OP_GEU | OP_EQF | OP_NEF
                | OP_LTF | OP_LEF | OP_GTF | OP_GEF | OP_BLOCK_COPY => {
                    let end = byte_pc.checked_add(4).ok_or(VmError::BadProgramCounter)?;
                    let bytes = code.get(byte_pc..end).ok_or(VmError::BadProgramCounter)?;
                    let bytes = [bytes[0], bytes[1], bytes[2], bytes[3]];
                    code_base
                        .get_mut(int_pc)
                        .ok_or(VmError::BadProgramCounter)?;
                    code_base[int_pc] = i32::from_le_bytes(bytes);
                    byte_pc = end;
                    int_pc += 1;
                }
                OP_ARG => {
                    let operand = code
                        .get(byte_pc)
                        .copied()
                        .ok_or(VmError::BadProgramCounter)?;
                    code_base
                        .get_mut(int_pc)
                        .ok_or(VmError::BadProgramCounter)?;
                    code_base[int_pc] = i32::from(operand);
                    byte_pc += 1;
                    int_pc += 1;
                }
                _ => {}
            }
        }
        let mut int_pc = 0_usize;
        let mut instruction = 0_usize;
        while instruction < instruction_count {
            let op = *code_base.get(int_pc).ok_or(VmError::BadProgramCounter)?;
            instruction += 1;
            int_pc += 1;
            match op {
                OP_EQ | OP_NE | OP_LTI | OP_LEI | OP_GTI | OP_GEI | OP_LTU | OP_LEU | OP_GTU
                | OP_GEU | OP_EQF | OP_NEF | OP_LTF | OP_LEF | OP_GTF | OP_GEF => {
                    let target = *code_base.get(int_pc).ok_or(VmError::BadProgramCounter)?;
                    if target < 0
                        || usize::try_from(target).unwrap_or(usize::MAX) > instruction_count
                    {
                        return Err(VmError::BadProgramCounter);
                    }
                    let translated = *self
                        .instruction_pointers
                        .get(usize::try_from(target).unwrap_or(usize::MAX))
                        .ok_or(VmError::BadProgramCounter)?;
                    code_base[int_pc] = i32::try_from(translated).unwrap_or(i32::MAX);
                    int_pc += 1;
                }
                OP_ENTER | OP_CONST | OP_LOCAL | OP_LEAVE | OP_BLOCK_COPY | OP_ARG => int_pc += 1,
                _ => {}
            }
        }
        self.code_base = code_base;
        Ok(())
    }
}

fn u32_bits(value: i32) -> u32 {
    u32::from_ne_bytes(value.to_ne_bytes())
}

fn masked_addr(value: i32, mask: u32) -> usize {
    usize::try_from(u32_bits(value) & mask).unwrap_or(0)
}

fn raw_addr(value: i32) -> Result<usize, VmError> {
    match usize::try_from(value) {
        Ok(addr) => Ok(addr),
        Err(_) => Err(VmError::DataOutOfRange),
    }
}

fn pc_addr(value: i32) -> Result<usize, VmError> {
    match usize::try_from(value) {
        Ok(addr) => Ok(addr),
        Err(_) => Err(VmError::BadProgramCounter),
    }
}

const OPSTACK_SENTINEL: i32 = i32::from_ne_bytes(0xDEAD_BEEF_u32.to_ne_bytes());

impl Vm {
    /// `VM_CallInterpreted`: run the prepared QVM entry point with `args` and
    /// invoke `system_call` for negative PC system calls.
    ///
    /// `system_call` receives the 16 stack words beginning with the syscall
    /// number (`parms[0]`) and arguments (`parms[1..]`), matching the 64-bit C
    /// `intptr_t argarr[MAX_VMSYSCALL_ARGS]` copy.
    ///
    /// # Errors
    ///
    /// Returns a [`VmError`] for invalid program counters, stack misuse,
    /// out-of-range data access, or division by zero.
    #[expect(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "direct port of the VM_CallInterpreted opcode switch with C numeric semantics"
    )]
    pub fn call_interpreted_mem(
        &mut self,
        args: &[i32],
        mut system_call: impl FnMut(&mut [i32; MAX_VMSYSCALL_ARGS], &mut [u8]) -> i32,
    ) -> Result<i32, VmError> {
        let mut image = self.data_base.clone();
        let code_image = self.code_base.clone();
        let instruction_pointers = self.instruction_pointers.clone();
        let data_mask = self.data_mask;
        let stack_on_entry = self.program_stack;
        let mut program_stack =
            stack_on_entry - (8 + 4 * i32::try_from(MAX_VMMAIN_ARGS).unwrap_or(0));
        for arg in 0..MAX_VMMAIN_ARGS {
            let value = args.get(arg).copied().unwrap_or(0);
            write_i32(
                &mut image,
                raw_addr(program_stack + 8 + i32::try_from(arg * 4).unwrap_or(0))?,
                value,
            )?;
        }
        write_i32(&mut image, raw_addr(program_stack + 4)?, 0)?;
        write_i32(&mut image, raw_addr(program_stack)?, -1)?;
        let mut op_stack = [0_i32; OPSTACK_SIZE + 15];
        op_stack[0] = OPSTACK_SENTINEL;
        let mut op_stack_ofs: u8 = 0;
        let mut program_counter: i32 = 0;
        let mut call_level: i32 = 0;
        let mut break_count = 0_u32;
        let result = 'run: loop {
            let pc_index = pc_addr(program_counter)?;
            let opcode = *code_image.get(pc_index).ok_or(VmError::BadProgramCounter)?;
            program_counter = program_counter.wrapping_add(1);
            let ofs_index = usize::from(op_stack_ofs);
            let r0 = op_stack[ofs_index];
            let r1 = op_stack[usize::from(op_stack_ofs.wrapping_sub(1))];
            let r2 = || {
                usize::try_from(program_counter)
                    .ok()
                    .and_then(|i| code_image.get(i).copied())
                    .ok_or(VmError::BadProgramCounter)
            };
            match opcode {
                OP_BREAK => {
                    break_count = break_count.wrapping_add(1);
                }
                OP_CONST => {
                    op_stack_ofs = op_stack_ofs.wrapping_add(1);
                    op_stack[usize::from(op_stack_ofs)] = r2()?;
                    program_counter = program_counter.wrapping_add(1);
                }
                OP_LOCAL => {
                    op_stack_ofs = op_stack_ofs.wrapping_add(1);
                    op_stack[usize::from(op_stack_ofs)] = r2()?.wrapping_add(program_stack);
                    program_counter = program_counter.wrapping_add(1);
                }
                OP_LOAD4 => {
                    let addr = masked_addr(r0, data_mask);
                    let value = read_i32(&image, addr)?;
                    op_stack[usize::from(op_stack_ofs)] = value;
                }
                OP_LOAD2 => {
                    let addr = masked_addr(r0, data_mask);
                    let value = i32::from(read_u16(&image, addr)?);
                    op_stack[usize::from(op_stack_ofs)] = value;
                }
                OP_LOAD1 => {
                    let addr = masked_addr(r0, data_mask);
                    let value = image.get(addr).copied().ok_or(VmError::DataOutOfRange)?;
                    op_stack[usize::from(op_stack_ofs)] = i32::from(value);
                }
                OP_STORE4 => {
                    write_i32(&mut image, masked_addr(r1, data_mask), r0)?;
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                }
                OP_STORE2 => {
                    write_u16(
                        &mut image,
                        masked_addr(r1, data_mask),
                        u16::try_from(r0 & 0xffff).unwrap_or(0),
                    )?;
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                }
                OP_STORE1 => {
                    let addr = masked_addr(r1, data_mask);
                    let slot = image.get_mut(addr).ok_or(VmError::DataOutOfRange)?;
                    *slot = u8::try_from(r0 & 0xff).unwrap_or(0);
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                }
                OP_ARG => {
                    let offset = r2()?;
                    let addr = masked_addr(offset.wrapping_add(program_stack), data_mask);
                    write_i32(&mut image, addr, r0)?;
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    program_counter = program_counter.wrapping_add(1);
                }
                OP_BLOCK_COPY => {
                    let n = r2()?;
                    let dest = u32_bits(r1);
                    let src = u32_bits(r0);
                    let n_u32 = u32::try_from(n.max(0)).unwrap_or(0);
                    if (dest & data_mask) != dest
                        || (src & data_mask) != src
                        || ((dest.wrapping_add(n_u32)) & data_mask) != dest.wrapping_add(n_u32)
                        || ((src.wrapping_add(n_u32)) & data_mask) != src.wrapping_add(n_u32)
                    {
                        return Err(VmError::DataOutOfRange);
                    }
                    let dest_u = usize::try_from(dest).unwrap_or(0);
                    let src_u = usize::try_from(src).unwrap_or(0);
                    let n_u = usize::try_from(n_u32).unwrap_or(0);
                    if dest_u.checked_add(n_u).is_none_or(|e| e > image.len())
                        || src_u.checked_add(n_u).is_none_or(|e| e > image.len())
                    {
                        return Err(VmError::DataOutOfRange);
                    }
                    let copy = image[src_u..src_u + n_u].to_vec();
                    image[dest_u..dest_u + n_u].copy_from_slice(&copy);
                    program_counter = program_counter.wrapping_add(1);
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                }
                OP_CALL => {
                    write_i32(&mut image, raw_addr(program_stack)?, program_counter)?;
                    program_counter = r0;
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    if program_counter < 0 {
                        let syscall_number = (-1_i32).wrapping_sub(program_counter);
                        write_i32(&mut image, raw_addr(program_stack + 4)?, syscall_number)?;
                        let mut parms = [0_i32; MAX_VMSYSCALL_ARGS];
                        for (i, slot) in parms.iter_mut().enumerate() {
                            let addr = program_stack + 4 + i32::try_from(i * 4).unwrap_or(0);
                            *slot = read_i32(&image, raw_addr(addr)?)?;
                        }
                        let r = system_call(&mut parms, &mut image);
                        op_stack_ofs = op_stack_ofs.wrapping_add(1);
                        op_stack[usize::from(op_stack_ofs)] = r;
                        program_counter = read_i32(&image, raw_addr(program_stack)?)?;
                    } else {
                        let target = pc_addr(program_counter)?;
                        if target >= self.instruction_count {
                            return Err(VmError::BadProgramCounter);
                        }
                        program_counter = i32::try_from(
                            *instruction_pointers
                                .get(target)
                                .ok_or(VmError::BadProgramCounter)?,
                        )
                        .unwrap_or(i32::MAX);
                    }
                }
                OP_PUSH => op_stack_ofs = op_stack_ofs.wrapping_add(1),
                OP_POP => op_stack_ofs = op_stack_ofs.wrapping_sub(1),
                OP_ENTER => {
                    let frame = r2()?;
                    program_counter = program_counter.wrapping_add(1);
                    program_stack = program_stack.wrapping_sub(frame);
                    call_level += 1;
                }
                OP_LEAVE => {
                    let frame = r2()?;
                    program_stack = program_stack.wrapping_add(frame);
                    program_counter = read_i32(&image, raw_addr(program_stack)?)?;
                    call_level = call_level.saturating_sub(1);
                    if program_counter == -1 {
                        break 'run op_stack[usize::from(op_stack_ofs)];
                    }
                    let pc_u = pc_addr(program_counter)?;
                    if pc_u >= code_image.len() {
                        return Err(VmError::BadProgramCounter);
                    }
                }
                OP_JUMP => {
                    let target = pc_addr(r0)?;
                    if target >= self.instruction_count {
                        return Err(VmError::BadProgramCounter);
                    }
                    program_counter = i32::try_from(
                        *instruction_pointers
                            .get(target)
                            .ok_or(VmError::BadProgramCounter)?,
                    )
                    .unwrap_or(i32::MAX);
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                }
                OP_EQ | OP_NE | OP_LTI | OP_LEI | OP_GTI | OP_GEI | OP_LTU | OP_LEU | OP_GTU
                | OP_GEU => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                    let cond = match opcode {
                        OP_EQ => r1 == r0,
                        OP_NE => r1 != r0,
                        OP_LTI => r1 < r0,
                        OP_LEI => r1 <= r0,
                        OP_GTI => r1 > r0,
                        OP_GEI => r1 >= r0,
                        OP_LTU => u32_bits(r1) < u32_bits(r0),
                        OP_LEU => u32_bits(r1) <= u32_bits(r0),
                        OP_GTU => u32_bits(r1) > u32_bits(r0),
                        OP_GEU => u32_bits(r1) >= u32_bits(r0),
                        _ => false,
                    };
                    if cond {
                        program_counter = r2()?;
                    } else {
                        program_counter = program_counter.wrapping_add(1);
                    }
                }
                OP_EQF | OP_NEF | OP_LTF | OP_LEF | OP_GTF | OP_GEF => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(2);
                    let f1 = bits_f32(r1);
                    let f0 = bits_f32(r0);
                    let cond = match opcode {
                        OP_EQF => f1 == f0,
                        OP_NEF => f1 != f0,
                        OP_LTF => f1 < f0,
                        OP_LEF => f1 <= f0,
                        OP_GTF => f1 > f0,
                        OP_GEF => f1 >= f0,
                        _ => false,
                    };
                    if cond {
                        program_counter = r2()?;
                    } else {
                        program_counter = program_counter.wrapping_add(1);
                    }
                }
                OP_NEGI => {
                    op_stack[usize::from(op_stack_ofs)] = r0.wrapping_neg();
                }
                OP_ADD => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_add(r0);
                }
                OP_SUB => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_sub(r0);
                }
                OP_DIVI => {
                    if r0 == 0 {
                        return Err(VmError::DivideByZero);
                    }
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_div(r0);
                }
                OP_DIVU => {
                    let a = u32_bits(r1);
                    let b = u32_bits(r0);
                    if b == 0 {
                        return Err(VmError::DivideByZero);
                    }
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = i32::from_ne_bytes((a / b).to_ne_bytes());
                }
                OP_MODI => {
                    if r0 == 0 {
                        return Err(VmError::DivideByZero);
                    }
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_rem(r0);
                }
                OP_MODU => {
                    let a = u32_bits(r1);
                    let b = u32_bits(r0);
                    if b == 0 {
                        return Err(VmError::DivideByZero);
                    }
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = i32::from_ne_bytes((a % b).to_ne_bytes());
                }
                OP_MULI => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_mul(r0);
                }
                OP_MULU => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes(u32_bits(r1).wrapping_mul(u32_bits(r0)).to_ne_bytes());
                }
                OP_BAND => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes((u32_bits(r1) & u32_bits(r0)).to_ne_bytes());
                }
                OP_BOR => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes((u32_bits(r1) | u32_bits(r0)).to_ne_bytes());
                }
                OP_BXOR => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes((u32_bits(r1) ^ u32_bits(r0)).to_ne_bytes());
                }
                OP_BCOM => {
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes((!u32_bits(r0)).to_ne_bytes());
                }
                OP_LSH => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_shl(u32_bits(r0) & 31);
                }
                OP_RSHI => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] = r1.wrapping_shr(u32_bits(r0) & 31);
                }
                OP_RSHU => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from_ne_bytes((u32_bits(r1) >> (u32_bits(r0) & 31)).to_ne_bytes());
                }
                OP_NEGF => {
                    let value = -bits_f32(r0);
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(value);
                }
                OP_ADDF => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    let value = bits_f32(r1) + bits_f32(r0);
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(value);
                }
                OP_SUBF => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    let value = bits_f32(r1) - bits_f32(r0);
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(value);
                }
                OP_DIVF => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    let value = bits_f32(r1) / bits_f32(r0);
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(value);
                }
                OP_MULF => {
                    op_stack_ofs = op_stack_ofs.wrapping_sub(1);
                    let value = bits_f32(r1) * bits_f32(r0);
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(value);
                }
                OP_CVIF => {
                    op_stack[usize::from(op_stack_ofs)] = f32_bits(i32_to_f32(r0));
                }
                OP_CVFI => {
                    op_stack[usize::from(op_stack_ofs)] = f32_to_i32(bits_f32(r0));
                }
                OP_SEX8 => {
                    let byte = u8::try_from(r0 & 0xff).unwrap_or(0);
                    op_stack[usize::from(op_stack_ofs)] = i32::from(i8::from_ne_bytes([byte]));
                }
                OP_SEX16 => {
                    let bits = u16::try_from(r0 & 0xffff).unwrap_or(0);
                    op_stack[usize::from(op_stack_ofs)] =
                        i32::from(i16::from_ne_bytes(bits.to_ne_bytes()));
                }
                _ => {}
            }
        };
        if op_stack_ofs != 1 || op_stack[0] != OPSTACK_SENTINEL {
            return Err(VmError::StackError);
        }
        self.data_base = image;
        self.break_count = break_count;
        self.program_stack = stack_on_entry;
        let _ = call_level;
        Ok(result)
    }
}

/// QVM magic for 1.32b images.
pub const VM_MAGIC: u32 = 0x1272_1444;
/// QVM magic for VER2 images.
pub const VM_MAGIC_VER2: u32 = 0x1272_1445;
/// `PROGRAM_STACK_SIZE` from `vm_local.h`.
pub const PROGRAM_STACK_SIZE: i32 = 0x10000;

fn read_header_i32(image: &[u8], off: usize) -> Result<i32, VmError> {
    let end = off.checked_add(4).ok_or(VmError::BadHeader)?;
    let bytes = image.get(off..end).ok_or(VmError::BadHeader)?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn checked_len(value: i32) -> Result<usize, VmError> {
    if value < 0 {
        return Err(VmError::BadHeader);
    }
    match usize::try_from(value) {
        Ok(len) => Ok(len),
        Err(_) => Err(VmError::BadHeader),
    }
}

impl Vm {
    /// Parse a QVM image (`VM_LoadQVM`): validate/swap the 9-int header, copy
    /// and byte-swap initialized data, zero bss to the next power of two, and
    /// load VER2 jump-table targets.
    ///
    /// # Errors
    ///
    /// Returns [`VmError::BadHeader`] for unknown magic, invalid lengths, or
    /// truncated code/data/jump-table blocks.
    pub fn parse_qvm(image: &[u8]) -> Result<QvmImage, VmError> {
        let magic = read_header_i32(image, 0)?;
        let magic = u32::try_from(magic).unwrap_or(u32::MAX);
        if magic != VM_MAGIC && magic != VM_MAGIC_VER2 {
            return Err(VmError::BadHeader);
        }
        let instruction_count = read_header_i32(image, 4)?;
        let code_offset_i = read_header_i32(image, 8)?;
        let code_length_i = read_header_i32(image, 12)?;
        let data_offset_i = read_header_i32(image, 16)?;
        let data_length_i = read_header_i32(image, 20)?;
        let lit_length_i = read_header_i32(image, 24)?;
        let bss_length_i = read_header_i32(image, 28)?;
        let jtrg_length_i = if magic == VM_MAGIC_VER2 {
            read_header_i32(image, 32)?
        } else {
            0
        };
        if instruction_count < 0 || code_length_i <= 0 {
            return Err(VmError::BadHeader);
        }
        if data_length_i < 0 || lit_length_i < 0 || bss_length_i < 0 || jtrg_length_i < 0 {
            return Err(VmError::BadHeader);
        }
        let code_offset = checked_len(code_offset_i)?;
        let code_length = checked_len(code_length_i)?;
        let data_offset = checked_len(data_offset_i)?;
        let data_length = checked_len(data_length_i)?;
        let lit_length = checked_len(lit_length_i)?;
        let bss_length = checked_len(bss_length_i)?;
        let mut jtrg_length = checked_len(jtrg_length_i)?;
        let code_end = code_offset
            .checked_add(code_length)
            .ok_or(VmError::BadHeader)?;
        let code = image
            .get(code_offset..code_end)
            .ok_or(VmError::BadHeader)?
            .to_vec();
        let init_len = data_length
            .checked_add(lit_length)
            .ok_or(VmError::BadHeader)?;
        let init_end = data_offset
            .checked_add(init_len)
            .ok_or(VmError::BadHeader)?;
        let init_data = image.get(data_offset..init_end).ok_or(VmError::BadHeader)?;
        let raw_data_len = init_len.checked_add(bss_length).ok_or(VmError::BadHeader)?;
        let mut data_length_pow2 = 1_usize;
        while data_length_pow2 < raw_data_len {
            data_length_pow2 = data_length_pow2.checked_shl(1).ok_or(VmError::BadHeader)?;
        }
        let data_alloc = data_length_pow2.checked_add(4).ok_or(VmError::BadHeader)?;
        let mut data_base = vec![0_u8; data_alloc];
        data_base
            .get_mut(..init_len)
            .ok_or(VmError::BadHeader)?
            .copy_from_slice(init_data);
        // Byte-swap initialized longs (little-endian file to host layout).
        for i in (0..data_length).step_by(4) {
            let end = i.checked_add(4).ok_or(VmError::BadHeader)?;
            let bytes = data_base.get(i..end).ok_or(VmError::BadHeader)?;
            let value = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            data_base
                .get_mut(i..end)
                .ok_or(VmError::BadHeader)?
                .copy_from_slice(&value.to_ne_bytes());
        }
        let mut jump_table_targets = Vec::new();
        if magic == VM_MAGIC_VER2 {
            jtrg_length &= !3;
            let jtrg_start = init_end;
            let jtrg_end = jtrg_start
                .checked_add(jtrg_length)
                .ok_or(VmError::BadHeader)?;
            let raw_targets = image.get(jtrg_start..jtrg_end).ok_or(VmError::BadHeader)?;
            jump_table_targets.reserve(jtrg_length / 4);
            let (chunks, _) = raw_targets.as_chunks::<4>();
            for chunk in chunks {
                let value = i32::from_le_bytes(*chunk);
                jump_table_targets.push(i32::from_ne_bytes(value.to_ne_bytes()));
            }
        }
        let info = QvmImage {
            magic,
            instruction_count: match usize::try_from(instruction_count) {
                Ok(v) => v,
                Err(_) => return Err(VmError::BadHeader),
            },
            code_length,
            code,
            data_base,
            data_mask: match u32::try_from(data_length_pow2 - 1) {
                Ok(mask) => mask,
                Err(_) => return Err(VmError::BadHeader),
            },
            data_alloc,
            jump_table_targets,
        };
        Ok(info)
    }

    /// Create and prepare a VM from a QVM file image (`VM_LoadQVM` plus
    /// `VM_PrepareInterpreter`); `programStack`/`stackBottom` follow `VM_Create`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError::BadHeader`] for malformed images or errors from
    /// [`Vm::prepare_interpreter`].
    pub fn from_qvm(image: &[u8]) -> Result<Self, VmError> {
        let parsed = Self::parse_qvm(image)?;
        let program_stack = i32::try_from(parsed.data_mask + 1).unwrap_or(i32::MAX);
        let mut vm = Self {
            data_base: parsed.data_base,
            data_mask: parsed.data_mask,
            data_alloc: parsed.data_alloc,
            program_stack,
            stack_bottom: program_stack.saturating_sub(PROGRAM_STACK_SIZE),
            jump_table_targets: parsed.jump_table_targets,
            ..Self::default()
        };
        vm.prepare_interpreter(&parsed.code, parsed.instruction_count)?;
        vm.code_length = parsed.code_length;
        Ok(vm)
    }
}

/// `ParseHex`: accumulate hex digits, ignoring non-hex characters.
#[must_use]
pub fn parse_hex(text: &[u8]) -> i32 {
    let mut value = 0_i32;
    for &c in text {
        let digit = match c {
            b'0'..=b'9' => i32::from(c - b'0'),
            b'a'..=b'f' => i32::from(c - b'a') + 10,
            b'A'..=b'F' => i32::from(c - b'A') + 10,
            _ => continue,
        };
        value = value.wrapping_mul(16).wrapping_add(digit);
    }
    value
}

impl Vm {
    /// `VM_SymbolToValue`.
    #[must_use]
    pub fn symbol_to_value(&self, symbol: &str) -> i32 {
        self.symbols
            .iter()
            .find(|s| s.sym_name == symbol)
            .map_or(0, |s| s.sym_value)
    }

    /// `VM_ValueToFunctionSymbol`; returns `None` when there are no symbols.
    #[must_use]
    pub fn value_to_function_symbol(&self, value: i32) -> Option<&VmSymbol> {
        let mut selected = self.symbols.first()?;
        for symbol in self.symbols.iter().skip(1) {
            if symbol.sym_value <= value {
                selected = symbol;
            } else {
                break;
            }
        }
        Some(selected)
    }

    /// `VM_ValueToSymbol`.
    #[must_use]
    pub fn value_to_symbol(&self, value: i32) -> String {
        let Some(symbol) = self.value_to_function_symbol(value) else {
            return "NO SYMBOLS".to_string();
        };
        if value == symbol.sym_value {
            symbol.sym_name.clone()
        } else {
            format!("{}+{}", symbol.sym_name, value - symbol.sym_value)
        }
    }

    /// Parse a `vm/<name>.map` text through `COM_Parse`, mirroring the token
    /// and code-instruction conversion in `VM_LoadSymbols`.
    pub fn load_symbols_text(&mut self, text: &[u8]) -> usize {
        let mut parser = crate::q_shared::Parser::new();
        parser.begin_parse_session(b"vmsymbols");
        let mut cursor: Option<&[u8]> = Some(text);
        let mut count = 0_usize;
        loop {
            let segment_token = parser.parse(&mut cursor);
            if segment_token.is_empty() {
                break;
            }
            let segment = parse_hex(&segment_token);
            if segment != 0 {
                let _ = parser.parse(&mut cursor);
                let _ = parser.parse(&mut cursor);
                continue;
            }
            let value_token = parser.parse(&mut cursor);
            if value_token.is_empty() {
                break;
            }
            let mut value = parse_hex(&value_token);
            let name_token = parser.parse(&mut cursor);
            if name_token.is_empty() {
                break;
            }
            if value >= 0
                && let Ok(index) = usize::try_from(value)
                && index < self.instruction_count
                && let Some(&offset) = self.instruction_pointers.get(index)
            {
                value = i32::try_from(offset).unwrap_or(i32::MAX);
            }
            self.symbols.push(VmSymbol {
                sym_value: value,
                profile_count: 0,
                sym_name: String::from_utf8_lossy(&name_token).into_owned(),
            });
            count += 1;
        }
        count
    }

    /// `VM_BlockCopy`: validated copy within the masked data space.
    ///
    /// # Errors
    ///
    /// Returns [`VmError::DataOutOfRange`] when source/destination or the
    /// range exceed the data mask/buffer.
    pub fn block_copy(&mut self, dest: u32, src: u32, n: usize) -> Result<(), VmError> {
        let mask = self.data_mask;
        let Ok(n_u32) = u32::try_from(n) else {
            return Err(VmError::DataOutOfRange);
        };
        let src_end = src.wrapping_add(n_u32);
        let dest_end = dest.wrapping_add(n_u32);
        if (dest & mask) != dest
            || (src & mask) != src
            || (dest_end & mask) != dest_end
            || (src_end & mask) != src_end
        {
            return Err(VmError::DataOutOfRange);
        }
        let Ok(dest_u) = usize::try_from(dest) else {
            return Err(VmError::DataOutOfRange);
        };
        let Ok(src_u) = usize::try_from(src) else {
            return Err(VmError::DataOutOfRange);
        };
        let Ok(n) = usize::try_from(n_u32) else {
            return Err(VmError::DataOutOfRange);
        };
        if dest_u
            .checked_add(n)
            .is_none_or(|e| e > self.data_base.len())
            || src_u
                .checked_add(n)
                .is_none_or(|e| e > self.data_base.len())
        {
            return Err(VmError::DataOutOfRange);
        }
        let copy = self.data_base[src_u..src_u + n].to_vec();
        self.data_base[dest_u..dest_u + n].copy_from_slice(&copy);
        Ok(())
    }

    /// `VM_CallInterpreted` with a syscall callback that only sees the 16
    /// parameter words (compatibility wrapper around [`Self::call_interpreted_mem`]).
    ///
    /// # Errors
    ///
    /// Returns a [`VmError`] for invalid program counters, stack misuse,
    /// out-of-range data access, or division by zero.
    pub fn call_interpreted(
        &mut self,
        args: &[i32],
        mut system_call: impl FnMut(&mut [i32; MAX_VMSYSCALL_ARGS]) -> i32,
    ) -> Result<i32, VmError> {
        self.call_interpreted_mem(args, |parms, _image| system_call(parms))
    }

    /// `VM_CallInterpreted` while exposing VM data memory to the syscall
    /// callback (needed for pointer arguments such as strings/structs).
    ///
    /// # Errors
    ///
    /// Returns a [`VmError`] from [`Self::call_interpreted_mem`].
    pub fn call_mem(
        &mut self,
        callnum: i32,
        args: &[i32; MAX_VMMAIN_ARGS - 1],
        system_call: impl FnMut(&mut [i32; MAX_VMSYSCALL_ARGS], &mut [u8]) -> i32,
    ) -> Result<i32, VmError> {
        let mut full = [0_i32; MAX_VMMAIN_ARGS];
        full[0] = callnum;
        full[1..].copy_from_slice(args);
        self.call_interpreted_mem(&full, system_call)
    }

    /// `VM_Call` convenience: `args[0]` is `callnum`, followed by up to 12
    /// `vmMain` arguments; the prepared interpreter receives all 13 words.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from [`Vm::call_interpreted`].
    pub fn call(
        &mut self,
        callnum: i32,
        args: &[i32; MAX_VMMAIN_ARGS - 1],
        system_call: impl FnMut(&mut [i32; MAX_VMSYSCALL_ARGS]) -> i32,
    ) -> Result<i32, VmError> {
        let mut full = [0_i32; MAX_VMMAIN_ARGS];
        full[0] = callnum;
        full[1..].copy_from_slice(args);
        self.call_interpreted(&full, system_call)
    }
}
