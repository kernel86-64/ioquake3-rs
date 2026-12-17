//! Safe wrappers around the C `vm_interpreted.c` reference.
use std::ffi::c_int;

/// C interpreter reference keeps globals (`currentVM`, syscall log/mode), so
/// parallel test threads must serialize calls into `ref_vm_run`.
static VM_RUN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

unsafe extern "C" {
    fn ref_vm_prepare(
        code: *const u8,
        code_len: c_int,
        instruction_count: c_int,
        out_code: *mut c_int,
        code_cap: c_int,
        out_ptrs: *mut c_int,
        ptr_cap: c_int,
    ) -> c_int;
    fn ref_vm_run(
        code: *const u8,
        code_len: c_int,
        instruction_count: c_int,
        data_init: *const u8,
        data_len: c_int,
        program_stack: c_int,
        stack_bottom: c_int,
        args: *const c_int,
        syscall_mode: c_int,
        out_data: *mut u8,
        out_data_len: c_int,
        out_sys_log: *mut c_int,
        out_sys_cap: c_int,
        out_sys_calls: *mut c_int,
    ) -> c_int;
}

/// Prepared C VM code/base arrays.
#[must_use]
pub fn prepare(code: &[u8], instruction_count: usize) -> (Vec<i32>, Vec<i32>) {
    let mut out_code = vec![0_i32; code.len()];
    let mut out_ptrs = vec![0_i32; instruction_count];
    let code_len = c_int::try_from(code.len()).unwrap_or(0);
    let count = c_int::try_from(instruction_count).unwrap_or(0);
    // SAFETY: code has code_len bytes; output arrays have matching capacities.
    unsafe {
        ref_vm_prepare(
            code.as_ptr(),
            code_len,
            count,
            out_code.as_mut_ptr(),
            code_len,
            out_ptrs.as_mut_ptr(),
            count,
        );
    }
    (out_code, out_ptrs)
}

/// Run a QVM program through the C interpreter.
///
/// Returns `(result, final_data, syscall_log)` where each syscall log entry
/// holds the 16 stack words passed to `systemCall`.
#[must_use]
pub fn run(
    code: &[u8],
    instruction_count: usize,
    data_init: &[u8],
    program_stack: i32,
    stack_bottom: i32,
    args: &[i32; 13],
    syscall_mode: i32,
) -> (i32, Vec<u8>, Vec<[i32; 16]>) {
    let _guard = VM_RUN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out_data = vec![0_u8; data_init.len()];
    let mut sys_log = vec![0_i32; 256 * 16];
    let mut sys_calls = 0_i32;
    let code_len = c_int::try_from(code.len()).unwrap_or(0);
    let data_len = c_int::try_from(data_init.len()).unwrap_or(0);
    let count = c_int::try_from(instruction_count).unwrap_or(0);
    // SAFETY: all pointers are valid Rust buffers with lengths passed to C.
    let result = unsafe {
        ref_vm_run(
            code.as_ptr(),
            code_len,
            count,
            data_init.as_ptr(),
            data_len,
            program_stack,
            stack_bottom,
            args.as_ptr(),
            syscall_mode,
            out_data.as_mut_ptr(),
            data_len,
            sys_log.as_mut_ptr(),
            c_int::try_from(sys_log.len()).unwrap_or(0),
            &raw mut sys_calls,
        )
    };
    let calls = usize::try_from(sys_calls).unwrap_or(0).min(256);
    let mut parsed = Vec::with_capacity(calls);
    for call in 0..calls {
        let mut words = [0_i32; 16];
        words.copy_from_slice(&sys_log[call * 16..call * 16 + 16]);
        parsed.push(words);
    }
    (result, out_data, parsed)
}
