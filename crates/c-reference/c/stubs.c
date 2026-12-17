#include "q_shared.h"
#include "qcommon.h"

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

cvar_t *cl_shownet = NULL;

void QDECL Com_Printf(const char *fmt, ...) {
    (void)fmt;
}

void QDECL Com_Error(int code, const char *fmt, ...) {
    va_list ap;
    (void)code;
    va_start(ap, fmt);
    fprintf(stderr, "C reference Com_Error: ");
    vfprintf(stderr, fmt, ap);
    fprintf(stderr, "\n");
    va_end(ap);
    abort();
}

static FILE *ref_files[256];
long FS_BaseDir_FOpenFileRead(const char *filename, fileHandle_t *fp) {
    FILE *file = fopen(filename, "rb");
    long len;
    int i;
    if (file == NULL) { if (fp) *fp = 0; return 0; }
    fseek(file, 0, SEEK_END);
    len = ftell(file);
    fseek(file, 0, SEEK_SET);
    for (i = 0; i < 256; i++) {
        if (ref_files[i] == NULL) { ref_files[i] = file; if (fp) *fp = i + 1; return len; }
    }
    fclose(file);
    if (fp) *fp = 0;
    return 0;
}

void FS_FCloseFile(fileHandle_t f) {
    if (f > 0 && f <= 256 && ref_files[f - 1] != NULL) {
        fclose(ref_files[f - 1]);
        ref_files[f - 1] = NULL;
    }
}

int FS_Read(void *buffer, int len, fileHandle_t f) {
    if (f > 0 && f <= 256 && ref_files[f - 1] != NULL) {
        return (int)fread(buffer, 1, (size_t)len, ref_files[f - 1]);
    }
    return 0;
}


cvar_t *com_sv_running = NULL;
cvar_t *com_cl_running = NULL;
void *S_MallocDebug(int size, char *label, char *file, int line) { (void)label; (void)file; (void)line; return malloc(size > 0 ? (size_t)size : 1); }
void Z_Free(void *ptr) { free(ptr); }
char *CopyString(const char *in) {
    size_t len;
    char *out;
    if (!in) return NULL;
    len = strlen(in) + 1;
    out = (char *)malloc(len);
    if (out) memcpy(out, in, len);
    return out;
}
qboolean CL_GameCommand(void) { return qfalse; }
qboolean SV_GameCommand(void) { return qfalse; }
qboolean UI_GameCommand(void) { return qfalse; }
void CL_ForwardCommandToServer(const char *string) { (void)string; }
long FS_ReadFile(const char *qpath, void **buffer) { (void)qpath; if (buffer) *buffer = NULL; return -1; }
void FS_FreeFile(void *buffer) { free(buffer); }
int FS_Write(const void *buffer, int len, fileHandle_t f) { (void)buffer; (void)len; (void)f; return 0; }
int Com_Filter(char *filter, char *name, int casesensitive) { (void)filter; (void)name; (void)casesensitive; return 1; }
void QDECL Com_DPrintf(const char *fmt, ...) { (void)fmt; }
void Field_CompleteFilename(const char *dir, const char *ext, char *p1, qboolean p2, qboolean p3) { (void)dir; (void)ext; (void)p1; (void)p2; (void)p3; }
void Field_CompleteCommand(char *cmd, qboolean p1, qboolean p2) { (void)cmd; (void)p1; (void)p2; }

qboolean com_errorEntered = qfalse;

void *GetMemory(unsigned long size) { return malloc((size_t)size); }
void *GetClearedMemory(unsigned long size) { void *p = calloc(1, (size_t)size); return p; }
void FreeMemory(void *ptr) { free(ptr); }
void *Z_MallocDebug(int size, char *label, char *file, int line) {
    (void)label; (void)file; (void)line;
    return calloc(1, size > 0 ? (size_t)size : 1);
}
void *Hunk_AllocDebug(int size, ha_pref preference, char *label, char *file, int line) {
    (void)preference; (void)label; (void)file; (void)line;
    return calloc(1, size > 0 ? (size_t)size : 1);
}
