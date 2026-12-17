#include "q_shared.h"
#include "qcommon.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern cvar_t *cvar_vars;
extern int cvar_modifiedFlags;
extern int cvar_numIndexes;
cvar_t *Cvar_Unset(cvar_t *cv);

void ref_cvar_reset_all(void) {
    while (cvar_vars) {
        Cvar_Unset(cvar_vars);
    }
    cvar_numIndexes = 0;
    cvar_modifiedFlags = 0;
    Cvar_Init();
}
void ref_cvar_get(const char *name, const char *value, int flags) { Cvar_Get(name, value, flags); }
void ref_cvar_set(const char *name, const char *value) { Cvar_Set(name, value); }
int ref_cvar_set2(const char *name, const char *value, int force) {
    return Cvar_Set2(name, value, force ? qtrue : qfalse) != NULL;
}
void ref_cvar_set_latched(const char *name, const char *value) { Cvar_SetLatched(name, value); }
void ref_cvar_set_value(const char *name, float value) { Cvar_SetValue(name, value); }
void ref_cvar_set_value_safe(const char *name, float value) { Cvar_SetValueSafe(name, value); }
void ref_cvar_reset(const char *name) { Cvar_Reset(name); }
void ref_cvar_force_reset(const char *name) { Cvar_ForceReset(name); }
void ref_cvar_set_cheat_state(void) { Cvar_SetCheatState(); }
void ref_cvar_restart(int unset_vm) { Cvar_Restart(unset_vm ? qtrue : qfalse); }
int ref_cvar_flags(const char *name) { return Cvar_Flags(name); }
float ref_cvar_value(const char *name) { return Cvar_VariableValue(name); }
int ref_cvar_integer(const char *name) { return Cvar_VariableIntegerValue(name); }
void ref_cvar_string(const char *name, char *out, int cap) {
    char *v = Cvar_VariableString(name);
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
int ref_cvar_find(const char *name) {
    return Cvar_VariableString(name)[0] != 0 || Cvar_Flags(name) != CVAR_NONEXISTENT;
}
void ref_cvar_reset_string(const char *name, char *out, int cap) {
    cvar_t *v;
    out[0] = 0;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) {
            int n = (int)strlen(v->resetString);
            if (n >= cap) n = cap - 1;
            memcpy(out, v->resetString, (size_t)n); out[n] = 0;
            return;
        }
    }
}
void ref_cvar_latched_string(const char *name, char *out, int cap) {
    cvar_t *v;
    out[0] = 0;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) {
            if (v->latchedString) {
                int n = (int)strlen(v->latchedString);
                if (n >= cap) n = cap - 1;
                memcpy(out, v->latchedString, (size_t)n); out[n] = 0;
            }
            return;
        }
    }
}
int ref_cvar_mod_count(const char *name) {
    cvar_t *v;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) return v->modificationCount;
    }
    return -1;
}
void ref_cvar_unset(const char *name) {
    cvar_t *v;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) { Cvar_Unset(v); return; }
    }
}
int ref_cvar_modified_flags(void) { return cvar_modifiedFlags; }
int ref_cvar_count(void) {
    int n = 0; cvar_t *v;
    for (v = cvar_vars; v; v = v->next) if (v->name) n++;
    return n;
}
void ref_cvar_set_description(const char *name, const char *desc) {
    cvar_t *v;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) { Cvar_SetDescription(v, desc); return; }
    }
}
void ref_cvar_check_range(const char *name, float minv, float maxv, int integral) {
    cvar_t *v;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) { Cvar_CheckRange(v, minv, maxv, integral ? qtrue : qfalse); return; }
    }
}
void ref_cvar_description(const char *name, char *out, int cap) {
    cvar_t *v;
    out[0] = 0;
    for (v = cvar_vars; v; v = v->next) {
        if (!Q_stricmp((char *)name, v->name)) {
            if (v->description) {
                int n = (int)strlen(v->description);
                if (n >= cap) n = cap - 1;
                memcpy(out, v->description, (size_t)n); out[n] = 0;
            }
            return;
        }
    }
}
void ref_cvar_info_string(int bit, char *out, int cap) {
    char *v = Cvar_InfoString(bit);
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cvar_info_string_big(int bit, char *out, int cap) {
    char *v = Cvar_InfoString_Big(bit);
    int n = (int)strlen(v);
    if (n >= cap) n = cap - 1;
    memcpy(out, v, (size_t)n); out[n] = 0;
}
void ref_cvar_list_names(char *out, int cap) {
    cvar_t *v;
    int len = 0;
    out[0] = 0;
    for (v = cvar_vars; v; v = v->next) {
        if (!v->name) continue;
        int n = (int)strlen(v->name);
        if (len + n + 2 >= cap) break;
        memcpy(out + len, v->name, (size_t)n); len += n;
        out[len++] = '\n'; out[len] = 0;
    }
    (void)out;
}
