#include "q_shared.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

short ShortSwap(short l);
short ShortNoSwap(short l);
int LongSwap(int l);
int LongNoSwap(int l);
qint64 Long64Swap(qint64 ll);
qint64 Long64NoSwap(qint64 ll);
float FloatSwap(const float *f);
float FloatNoSwap(const float *f);
void CopyShortSwap(void *dest, void *src);
void CopyLongSwap(void *dest, void *src);

int ref_shared_is_color_string(const char *p) { return Q_IsColorString(p); }
float ref_shared_clamp(float min, float max, float value) { return Com_Clamp(min, max, value); }

int ref_shared_skip_path(const char *path, char *out, int cap) {
    const char *r = COM_SkipPath((char *)path);
    int len = (int)strlen(r);
    if (len >= cap) len = cap - 1;
    memcpy(out, r, (size_t)len);
    out[len] = 0;
    return len;
}

int ref_shared_get_extension(const char *name, char *out, int cap) {
    const char *r = COM_GetExtension(name);
    int len = (int)strlen(r);
    if (len >= cap) len = cap - 1;
    memcpy(out, r, (size_t)len);
    out[len] = 0;
    return len;
}

void ref_shared_strip_extension(const char *in, char *out, int destsize) {
    COM_StripExtension(in, out, destsize);
}

int ref_shared_compare_extension(const char *in, const char *ext) {
    return COM_CompareExtension(in, ext);
}

void ref_shared_default_extension(char *path, int maxsize, const char *ext) {
    COM_DefaultExtension(path, maxsize, ext);
}

void ref_shared_copy_short_swap(unsigned char *dest, const unsigned char *src) { CopyShortSwap(dest, (void *)src); }
void ref_shared_copy_long_swap(unsigned char *dest, const unsigned char *src) { CopyLongSwap(dest, (void *)src); }
int ref_shared_short_swap(int l) { return ShortSwap((short)l); }
int ref_shared_short_no_swap(int l) { return ShortNoSwap((short)l); }
int ref_shared_long_swap(int l) { return LongSwap(l); }
int ref_shared_long_no_swap(int l) { return LongNoSwap(l); }
void ref_shared_long64_swap(const unsigned char *in, unsigned char *out) {
    qint64 a, b;
    memcpy(&a, in, 8);
    b = Long64Swap(a);
    memcpy(out, &b, 8);
}
void ref_shared_long64_no_swap(const unsigned char *in, unsigned char *out) {
    qint64 a, b;
    memcpy(&a, in, 8);
    b = Long64NoSwap(a);
    memcpy(out, &b, 8);
}
float ref_shared_float_swap(float f) { return FloatSwap(&f); }
float ref_shared_float_no_swap(float f) { return FloatNoSwap(&f); }

int ref_shared_isprint(int c) { return Q_isprint(c); }
int ref_shared_islower(int c) { return Q_islower(c); }
int ref_shared_isupper(int c) { return Q_isupper(c); }
int ref_shared_isalpha(int c) { return Q_isalpha(c); }
int ref_shared_isanumber(const char *s) { return Q_isanumber(s); }
int ref_shared_isintegral(float f) { return Q_isintegral(f); }

int ref_shared_stricmpn(const char *s1, const char *s2, int n) { return Q_stricmpn(s1, s2, n); }
int ref_shared_strncmp(const char *s1, const char *s2, int n) { return Q_strncmp(s1, s2, n); }
int ref_shared_stricmp(const char *s1, const char *s2) { return Q_stricmp(s1, s2); }
void ref_shared_strlwr(char *s) { Q_strlwr(s); }
void ref_shared_strupr(char *s) { Q_strupr(s); }
int ref_shared_stristr(const char *s, const char *find) {
    const char *r = Q_stristr(s, find);
    if (r == NULL) return -1;
    return (int)(r - s);
}
void ref_shared_strncpyz(char *dest, int destsize, const char *src) { Q_strncpyz(dest, src, destsize); }
void ref_shared_strcat(char *dest, int size, const char *src) { Q_strcat(dest, size, src); }
int ref_shared_print_strlen(const char *s) { return Q_PrintStrlen(s); }
void ref_shared_clean_str(char *s) { Q_CleanStr(s); }
int ref_shared_count_char(const char *s, int c) { return Q_CountChar(s, (char)c); }
void ref_shared_truncate_long_string(char *buf, const char *s) { Com_TruncateLongString(buf, s); }
int ref_shared_hex_str_to_int(const char *s) { return Com_HexStrToInt(s); }

int ref_shared_compress(char *data) { return COM_Compress(data); }

void ref_shared_parse_begin(const char *name) { COM_BeginParseSession(name); }
int ref_shared_parse_line(void) { return COM_GetCurrentParseLine(); }

typedef struct ref_cursor {
    char *base;
    char *cur;
} ref_cursor;

ref_cursor *ref_cursor_new(const char *s) {
    ref_cursor *c = (ref_cursor *)calloc(1, sizeof(*c));
    size_t len;
    if (c == NULL) return NULL;
    len = strlen(s) + 1;
    c->base = (char *)malloc(len);
    if (c->base == NULL) { free(c); return NULL; }
    memcpy(c->base, s, len);
    c->cur = c->base;
    return c;
}
void ref_cursor_free(ref_cursor *c) { if (c) { free(c->base); free(c); } }
int ref_cursor_parse(ref_cursor *c, int allow_line_breaks, unsigned char *out, int cap) {
    char *p = c->cur;
    char *tok;
    int len;
    if (p == NULL) {
        if (cap > 0) out[0] = 0;
        return 0;
    }
    tok = COM_ParseExt(&p, allow_line_breaks ? qtrue : qfalse);
    c->cur = p;
    len = (int)strlen(tok);
    if (len >= cap) len = cap - 1;
    memcpy(out, tok, (size_t)len);
    out[len] = 0;
    return len;
}
int ref_cursor_skip_braced(ref_cursor *c, int depth) {
    char *p = c->cur;
    qboolean ok = SkipBracedSection(&p, depth);
    c->cur = p;
    return ok;
}
void ref_cursor_skip_rest(ref_cursor *c) {
    char *p = c->cur;
    SkipRestOfLine(&p);
    c->cur = p;
}
int ref_cursor_parse_1d(ref_cursor *c, int x, float *out) {
    char *p = c->cur;
    Parse1DMatrix(&p, x, out);
    c->cur = p;
    return 0;
}
int ref_cursor_parse_2d(ref_cursor *c, int y, int x, float *out) {
    char *p = c->cur;
    Parse2DMatrix(&p, y, x, out);
    c->cur = p;
    return 0;
}
int ref_cursor_parse_3d(ref_cursor *c, int z, int y, int x, float *out) {
    char *p = c->cur;
    Parse3DMatrix(&p, z, y, x, out);
    c->cur = p;
    return 0;
}

int ref_shared_info_value(const char *s, const char *key, char *out, int cap) {
    char *r = Info_ValueForKey(s, key);
    int len = (int)strlen(r);
    if (len >= cap) len = cap - 1;
    memcpy(out, r, (size_t)len);
    out[len] = 0;
    return len;
}
void ref_shared_info_remove(char *s, const char *key) { Info_RemoveKey(s, key); }
void ref_shared_info_remove_big(char *s, const char *key) { Info_RemoveKey_Big(s, key); }
int ref_shared_info_validate(const char *s) { return Info_Validate(s); }
void ref_shared_info_set(char *s, const char *key, const char *value) { Info_SetValueForKey(s, key, value); }
void ref_shared_info_set_big(char *s, const char *key, const char *value) { Info_SetValueForKey_Big(s, key, value); }

typedef struct ref_info_cursor { const char *cur; } ref_info_cursor;
ref_info_cursor *ref_info_cursor_new(const char *s) {
    ref_info_cursor *c = (ref_info_cursor *)calloc(1, sizeof(*c));
    if (c) c->cur = s;
    return c;
}
void ref_info_cursor_free(ref_info_cursor *c) { free(c); }
void ref_info_cursor_next(ref_info_cursor *c, char *key, int kcap, char *value, int vcap) {
    char k[8192], v[8192];
    const char *p = c->cur;
    Info_NextPair(&p, k, v);
    c->cur = p;
    {
        int klen = (int)strlen(k); int vlen = (int)strlen(v);
        if (klen >= kcap) klen = kcap - 1;
        if (vlen >= vcap) vlen = vcap - 1;
        memcpy(key, k, (size_t)klen); key[klen] = 0;
        memcpy(value, v, (size_t)vlen); value[vlen] = 0;
    }
}

long ref_com_skip_charset(const char *s, const char *sep) {
    return (long)(Com_SkipCharset((char *)s, (char *)sep) - s);
}
long ref_com_skip_tokens(const char *s, int numTokens, const char *sep) {
    return (long)(Com_SkipTokens((char *)s, numTokens, (char *)sep) - s);
}
