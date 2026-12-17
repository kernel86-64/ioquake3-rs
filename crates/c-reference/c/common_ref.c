#include "q_shared.h"
#include "qcommon.h"
#include <string.h>

int ref_common_Com_Filter(char *filter, char *name, int casesensitive);
int ref_common_Com_FilterPath(char *filter, char *name, int casesensitive);
char *ref_common_Com_StringContains(char *str1, char *str2, int casesensitive);

int ref_common_filter(const char *filter, const char *name, int casesensitive) {
    char f[8192], n[8192];
    strncpy(f, filter, sizeof(f) - 1); f[sizeof(f) - 1] = 0;
    strncpy(n, name, sizeof(n) - 1); n[sizeof(n) - 1] = 0;
    return ref_common_Com_Filter(f, n, casesensitive);
}
int ref_common_filter_path(const char *filter, const char *name, int casesensitive) {
    char f[8192], n[8192];
    strncpy(f, filter, sizeof(f) - 1); f[sizeof(f) - 1] = 0;
    strncpy(n, name, sizeof(n) - 1); n[sizeof(n) - 1] = 0;
    return ref_common_Com_FilterPath(f, n, casesensitive);
}
int ref_common_string_contains(const char *str1, const char *str2, int casesensitive) {
    char a[8192], b[8192];
    char *p;
    strncpy(a, str1, sizeof(a) - 1); a[sizeof(a) - 1] = 0;
    strncpy(b, str2, sizeof(b) - 1); b[sizeof(b) - 1] = 0;
    p = ref_common_Com_StringContains(a, b, casesensitive);
    return p ? (int)(p - a) : -1;
}
