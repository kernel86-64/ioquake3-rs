#include "q_shared.h"
#include "qcommon.h"
#include "qfiles.h"
#include "vm_local.h"
#include <stdlib.h>
#include <string.h>
#include <math.h>

vm_t *currentVM = NULL;
int vm_debugLevel = 0;
void VM_Debug(int level) { vm_debugLevel = level; }

long qftolsse(float f) { return lrintf(f); }

void VM_BlockCopy(unsigned int dest, unsigned int src, size_t n) {
    if (currentVM && currentVM->dataBase) {
        memmove(&currentVM->dataBase[dest], &currentVM->dataBase[src], n);
    }
}

static int ref_sys_mode;
static int ref_sys_log[256 * 16];
static int ref_sys_calls;

static intptr_t QDECL ref_vm_system_call(intptr_t *parms) {
    int number = (int)parms[0];
    if (ref_sys_calls < 256) {
        int base = ref_sys_calls * 16;
        int i;
        for (i = 0; i < 16; i++) ref_sys_log[base + i] = (int)parms[i];
        ref_sys_calls++;
    }
    switch (ref_sys_mode) {
    case 0: return number * 3 + (int)parms[1];
    case 1: return (int)parms[1] + (int)parms[2];
    case 2: return (int)parms[1] - (int)parms[2] + number;
    default: return number;
    }
}

int ref_vm_prepare(const unsigned char *code, int code_len, int instruction_count,
                   int *out_code, int code_cap, int *out_ptrs, int ptr_cap) {
    vm_t vm;
    vmHeader_t *h;
    unsigned char *buf;
    int i, n;
    memset(&vm, 0, sizeof(vm));
    buf = (unsigned char *)calloc(1, sizeof(vmHeader_t) + (size_t)code_len);
    if (!buf) return -1;
    h = (vmHeader_t *)buf;
    h->vmMagic = VM_MAGIC_VER2;
    h->instructionCount = instruction_count;
    h->codeOffset = (int)sizeof(vmHeader_t);
    h->codeLength = code_len;
    memcpy(buf + sizeof(vmHeader_t), code, (size_t)code_len);
    vm.codeLength = code_len;
    vm.instructionCount = instruction_count;
    vm.instructionPointers = (intptr_t *)calloc((size_t)instruction_count > 0 ? (size_t)instruction_count : 1, sizeof(intptr_t));
    VM_PrepareInterpreter(&vm, h);
    n = code_len;
    if (n > code_cap) n = code_cap;
    for (i = 0; i < n; i++) out_code[i] = ((int *)vm.codeBase)[i];
    n = instruction_count;
    if (n > ptr_cap) n = ptr_cap;
    for (i = 0; i < n; i++) out_ptrs[i] = (int)vm.instructionPointers[i];
    free(vm.codeBase);
    free(vm.instructionPointers);
    free(buf);
    return code_len;
}

int ref_vm_run(const unsigned char *code, int code_len, int instruction_count,
               const unsigned char *data_init, int data_len,
               int program_stack, int stack_bottom,
               const int *args, int syscall_mode,
               unsigned char *out_data, int out_data_len,
               int *out_sys_log, int out_sys_cap, int *out_sys_calls) {
    vm_t vm;
    vmHeader_t *h;
    unsigned char *buf;
    int result, i, n;
    int argarr[MAX_VMMAIN_ARGS];
    memset(&vm, 0, sizeof(vm));
    buf = (unsigned char *)calloc(1, sizeof(vmHeader_t) + (size_t)code_len);
    if (!buf) return -9999;
    h = (vmHeader_t *)buf;
    h->vmMagic = VM_MAGIC_VER2;
    h->instructionCount = instruction_count;
    h->codeOffset = (int)sizeof(vmHeader_t);
    h->codeLength = code_len;
    memcpy(buf + sizeof(vmHeader_t), code, (size_t)code_len);
    vm.codeLength = code_len;
    vm.instructionCount = instruction_count;
    vm.instructionPointers = (intptr_t *)calloc((size_t)instruction_count > 0 ? (size_t)instruction_count : 1, sizeof(intptr_t));
    VM_PrepareInterpreter(&vm, h);
    vm.dataBase = (byte *)calloc(1, (size_t)data_len);
    memcpy(vm.dataBase, data_init, (size_t)data_len);
    vm.dataAlloc = data_len;
    vm.dataMask = data_len - 1;
    vm.programStack = program_stack;
    vm.stackBottom = stack_bottom;
    vm.systemCall = ref_vm_system_call;
    memcpy(vm.name, "test", 5);
    ref_sys_mode = syscall_mode;
    ref_sys_calls = 0;
    memset(ref_sys_log, 0, sizeof(ref_sys_log));
    for (i = 0; i < MAX_VMMAIN_ARGS; i++) argarr[i] = args[i];
    currentVM = &vm;
    result = VM_CallInterpreted(&vm, argarr);
    currentVM = NULL;
    n = data_len;
    if (n > out_data_len) n = out_data_len;
    memcpy(out_data, vm.dataBase, (size_t)n);
    *out_sys_calls = ref_sys_calls;
    n = ref_sys_calls * 16;
    if (n > out_sys_cap) n = out_sys_cap;
    for (i = 0; i < n; i++) out_sys_log[i] = ref_sys_log[i];
    free(vm.dataBase);
    free(vm.codeBase);
    free(vm.instructionPointers);
    free(buf);
    return result;
}
