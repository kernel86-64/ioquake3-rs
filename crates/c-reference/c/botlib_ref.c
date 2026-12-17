#include "q_shared.h"
#include "l_crc.h"
#include "l_libvar.h"
#include <string.h>
float LibVarStringValue(const char *string);
int GeneticSelection(int numranks, float *rankings);
int GeneticParentsAndChildSelection(int numranks, float *ranks, int *parent1, int *parent2, int *child);

void ref_crc_init(unsigned short *c) { CRC_Init(c); }
void ref_crc_process_byte(unsigned short *c, unsigned char d) { CRC_ProcessByte(c, d); }
unsigned short ref_crc_value(unsigned short c) { return CRC_Value(c); }
unsigned short ref_crc_process_string(const unsigned char *d, int len) { return CRC_ProcessString((unsigned char *)d, len); }
void ref_crc_continue(unsigned short *c, const char *d, int len) { CRC_ContinueProcessString(c, (char *)d, len); }

void ref_libvar_clear(void) { LibVarDeAllocAll(); }
float ref_libvar_string_value(const char *s) { return LibVarStringValue(s); }
void ref_libvar(const char *name, const char *value) { LibVar(name, value); }
void ref_libvar_set(const char *name, const char *value) { LibVarSet(name, value); }
void ref_libvar_get_string(const char *name, char *out, int cap) {
    char *s = LibVarGetString(name);
    int n = (int)strlen(s);
    if (n >= cap) n = cap - 1;
    memcpy(out, s, (size_t)n); out[n] = 0;
}
float ref_libvar_get_value(const char *name) { return LibVarGetValue(name); }
float ref_libvar_value(const char *name, const char *value) { return LibVarValue(name, value); }
int ref_libvar_exists(const char *name) { return LibVarGet(name) != NULL; }
int ref_libvar_changed(const char *name) { return LibVarChanged(name) != 0; }
void ref_libvar_set_not_modified(const char *name) { LibVarSetNotModified(name); }

#include "botlib.h"
static void QDECL ref_bot_print(int type, char *fmt, ...) { (void)type; (void)fmt; }
botlib_import_t botimport = { .Print = ref_bot_print };
int ref_genetic_selection(int numranks, const float *rankings) {
    float copy[256];
    int i;
    if (numranks <= 0 || numranks > 256) return -1;
    for (i = 0; i < numranks; i++) copy[i] = rankings[i];
    return GeneticSelection(numranks, copy);
}
int ref_genetic_parents_and_child(int numranks, const float *ranks, int *p1, int *p2, int *child) {
    float copy[256];
    int i;
    if (numranks <= 0 || numranks > 256) return -1;
    for (i = 0; i < numranks; i++) copy[i] = ranks[i];
    return GeneticParentsAndChildSelection(numranks, copy, p1, p2, child) ? 1 : 0;
}
