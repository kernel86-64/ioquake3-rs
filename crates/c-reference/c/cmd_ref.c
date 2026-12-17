#include "q_shared.h"
#include "qcommon.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { byte *data; int maxsize; int cursize; } ref_cmd_t;
extern int cmd_wait;
extern ref_cmd_t cmd_text;
void Cmd_Wait_f(void);
void *Cmd_FindCommand(const char *cmd_name);
void Cbuf_InsertText(const char *text);

static char ref_log[65536];
static int ref_log_len;
static void ref_log_clear(void) { ref_log_len = 0; ref_log[0] = 0; }
static void ref_log_add(const char *s) {
    int len = (int)strlen(s);
    if (ref_log_len + len >= (int)sizeof(ref_log) - 1) len = (int)sizeof(ref_log) - 1 - ref_log_len;
    memcpy(ref_log + ref_log_len, s, (size_t)len);
    ref_log_len += len;
    ref_log[ref_log_len] = 0;
}
static void ref_test_cmd(void) {
    int i;
    ref_log_add("CMD:");
    ref_log_add(Cmd_Cmd());
    ref_log_add("|ARGC:");
    {
        char buf[32];
        snprintf(buf, sizeof(buf), "%d", Cmd_Argc());
        ref_log_add(buf);
    }
    for (i = 0; i < Cmd_Argc(); i++) {
        ref_log_add("|");
        ref_log_add(Cmd_Argv(i));
    }
    ref_log_add("|ARGS:");
    ref_log_add(Cmd_Args());
    ref_log_add("|FROM2:");
    ref_log_add(Cmd_ArgsFrom(2));
    ref_log_add("\n");
}

void ref_cmd_reset(void) {
    Cbuf_Init();
    cmd_wait = 0;
    ref_log_clear();
}
void ref_cmd_register_test(const char *name) { Cmd_AddCommand(name, ref_test_cmd); }
void ref_cmd_remove(const char *name) { Cmd_RemoveCommand(name); }
int ref_cmd_find(const char *name) { return Cmd_FindCommand(name) != NULL; }
void ref_cmd_add_text(const char *text) { Cbuf_AddText(text); }
void ref_cmd_insert_text(const char *text) { Cbuf_InsertText(text); }
void ref_cmd_execute(void) { Cbuf_Execute(); }
void ref_cmd_execute_string(const char *text) { Cmd_ExecuteString(text); }
int ref_cmd_buffer_size(void) { return cmd_text.cursize; }
void ref_cmd_buffer_copy(char *out, int cap) {
    int n = cmd_text.cursize;
    if (n >= cap) n = cap - 1;
    memcpy(out, cmd_text.data, (size_t)n);
    out[n] = 0;
}
int ref_cmd_debug_cursize(void) { return cmd_text.cursize; }
void ref_cmd_set_cursize(int n) { cmd_text.cursize = n; }
int ref_cmd_wait_get(void) { return cmd_wait; }
void ref_cmd_wait_set(int v) { cmd_wait = v; }
void ref_cmd_tokenize(const char *text, int ignore_quotes) {
    if (ignore_quotes) Cmd_TokenizeStringIgnoreQuotes(text);
    else Cmd_TokenizeString(text);
}
int ref_cmd_argc(void) { return Cmd_Argc(); }
void ref_cmd_argv(int arg, char *out, int cap) {
    const char *v = Cmd_Argv(arg);
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cmd_args(char *out, int cap) {
    const char *v = Cmd_Args();
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cmd_args_from(int arg, char *out, int cap) {
    const char *v = Cmd_ArgsFrom(arg);
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cmd_cmd(char *out, int cap) {
    const char *v = Cmd_Cmd();
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cmd_args_sanitize(void) { Cmd_Args_Sanitize(); }
void ref_cmd_log(char *out, int cap) {
    int n = ref_log_len;
    if (n >= cap) n = cap - 1;
    memcpy(out, ref_log, (size_t)n); out[n] = 0;
}
void ref_cmd_log_clear(void) { ref_log_clear(); }
void ref_cmd_wait_f(void) { Cmd_Wait_f(); }

void ref_cmd_argv_buffer(int arg, char *out, int cap) { Cmd_ArgvBuffer(arg, out, cap); }
void ref_cmd_args_buffer(char *out, int cap) { Cmd_ArgsBuffer(out, cap); }

void ref_cmd_add_null(const char *name) { Cmd_AddCommand(name, NULL); }
void ref_cmd_remove_safe(const char *name) { Cmd_RemoveCommandSafe(name); }
