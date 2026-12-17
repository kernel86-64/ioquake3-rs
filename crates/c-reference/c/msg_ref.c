#include "msg.c"

typedef struct ref_msg {
    msg_t m;
    unsigned char *buf;
} ref_msg_t;

ref_msg_t *ref_msg_new(int maxsize, int oob) {
    ref_msg_t *r;
    int alloc;
    alloc = maxsize > 0 ? maxsize : 1;
    r = (ref_msg_t *)calloc(1, sizeof(*r));
    if (r == NULL) {
        return NULL;
    }
    r->buf = (unsigned char *)calloc((size_t)alloc, 1);
    if (r->buf == NULL) {
        free(r);
        return NULL;
    }
    if (oob) {
        MSG_InitOOB(&r->m, r->buf, maxsize);
    } else {
        MSG_Init(&r->m, r->buf, maxsize);
    }
    return r;
}

void ref_msg_free(ref_msg_t *r) {
    if (r == NULL) {
        return;
    }
    free(r->buf);
    free(r);
}

unsigned char *ref_msg_data(ref_msg_t *r) {
    return r->m.data;
}

int ref_msg_maxsize(ref_msg_t *r) {
    return r->m.maxsize;
}

int ref_msg_cursize(ref_msg_t *r) {
    return r->m.cursize;
}

int ref_msg_readcount(ref_msg_t *r) {
    return r->m.readcount;
}

int ref_msg_bit(ref_msg_t *r) {
    return r->m.bit;
}

int ref_msg_overflowed(ref_msg_t *r) {
    return r->m.overflowed;
}

int ref_msg_oob(ref_msg_t *r) {
    return r->m.oob;
}

void ref_msg_clear(ref_msg_t *r) {
    MSG_Clear(&r->m);
}

void ref_msg_bitstream(ref_msg_t *r) {
    MSG_Bitstream(&r->m);
}

void ref_msg_begin_reading(ref_msg_t *r) {
    MSG_BeginReading(&r->m);
}

void ref_msg_begin_reading_oob(ref_msg_t *r) {
    MSG_BeginReadingOOB(&r->m);
}

void ref_msg_write_bits(ref_msg_t *r, int value, int bits) {
    MSG_WriteBits(&r->m, value, bits);
}

int ref_msg_read_bits(ref_msg_t *r, int bits) {
    return MSG_ReadBits(&r->m, bits);
}

void ref_msg_write_char(ref_msg_t *r, int c) {
    MSG_WriteChar(&r->m, c);
}

void ref_msg_write_byte(ref_msg_t *r, int c) {
    MSG_WriteByte(&r->m, c);
}

void ref_msg_write_short(ref_msg_t *r, int c) {
    MSG_WriteShort(&r->m, c);
}

void ref_msg_write_long(ref_msg_t *r, int c) {
    MSG_WriteLong(&r->m, c);
}

void ref_msg_write_float(ref_msg_t *r, float f) {
    MSG_WriteFloat(&r->m, f);
}

void ref_msg_write_string(ref_msg_t *r, const char *s) {
    MSG_WriteString(&r->m, s);
}

void ref_msg_write_bigstring(ref_msg_t *r, const char *s) {
    MSG_WriteBigString(&r->m, s);
}

void ref_msg_write_angle16(ref_msg_t *r, float f) {
    MSG_WriteAngle16(&r->m, f);
}

void ref_msg_write_data(ref_msg_t *r, const void *data, int length) {
    MSG_WriteData(&r->m, data, length);
}

int ref_msg_read_char(ref_msg_t *r) {
    return MSG_ReadChar(&r->m);
}

int ref_msg_read_byte(ref_msg_t *r) {
    return MSG_ReadByte(&r->m);
}

int ref_msg_read_short(ref_msg_t *r) {
    return MSG_ReadShort(&r->m);
}

int ref_msg_read_long(ref_msg_t *r) {
    return MSG_ReadLong(&r->m);
}

float ref_msg_read_float(ref_msg_t *r) {
    return MSG_ReadFloat(&r->m);
}

const char *ref_msg_read_string(ref_msg_t *r) {
    return MSG_ReadString(&r->m);
}

const char *ref_msg_read_bigstring(ref_msg_t *r) {
    return MSG_ReadBigString(&r->m);
}

const char *ref_msg_read_string_line(ref_msg_t *r) {
    return MSG_ReadStringLine(&r->m);
}

float ref_msg_read_angle16(ref_msg_t *r) {
    return MSG_ReadAngle16(&r->m);
}

void ref_msg_read_data(ref_msg_t *r, void *data, int len) {
    MSG_ReadData(&r->m, data, len);
}

int ref_msg_lookahead_byte(ref_msg_t *r) {
    return MSG_LookaheadByte(&r->m);
}

int ref_msg_hash_key(const char *string, int maxlen) {
    return MSG_HashKey(string, maxlen);
}

void ref_msg_write_delta_usercmd_key(ref_msg_t *r, int key, const usercmd_t *from, const usercmd_t *to) {
    usercmd_t f = *from;
    usercmd_t t = *to;
    MSG_WriteDeltaUsercmdKey(&r->m, key, &f, &t);
}

void ref_msg_read_delta_usercmd_key(ref_msg_t *r, int key, const usercmd_t *from, usercmd_t *to) {
    usercmd_t f = *from;
    MSG_ReadDeltaUsercmdKey(&r->m, key, &f, to);
}

void ref_msg_write_delta_entity(ref_msg_t *r, const int *from_words, const int *to_words, int force) {
    entityState_t from, to;
    memcpy(&from, from_words, sizeof(from));
    if (to_words != NULL) {
        memcpy(&to, to_words, sizeof(to));
        MSG_WriteDeltaEntity(&r->m, &from, &to, force ? qtrue : qfalse);
    } else {
        MSG_WriteDeltaEntity(&r->m, &from, NULL, force ? qtrue : qfalse);
    }
}

void ref_msg_read_delta_entity(ref_msg_t *r, const int *from_words, int *to_words, int number) {
    entityState_t from, to;
    memcpy(&from, from_words, sizeof(from));
    memset(&to, 0, sizeof(to));
    MSG_ReadDeltaEntity(&r->m, &from, &to, number);
    memcpy(to_words, &to, sizeof(to));
}

void ref_msg_write_delta_playerstate(ref_msg_t *r, const int *from_words, const int *to_words, int has_from) {
    playerState_t from, to;
    if (has_from && from_words != NULL) memcpy(&from, from_words, sizeof(from));
    memcpy(&to, to_words, sizeof(to));
    MSG_WriteDeltaPlayerstate(&r->m, (has_from && from_words != NULL) ? &from : NULL, &to);
}

void ref_msg_read_delta_playerstate(ref_msg_t *r, const int *from_words, int *to_words, int has_from) {
    playerState_t from, to;
    if (has_from && from_words != NULL) memcpy(&from, from_words, sizeof(from));
    memset(&to, 0, sizeof(to));
    MSG_ReadDeltaPlayerstate(&r->m, (has_from && from_words != NULL) ? &from : NULL, &to);
    memcpy(to_words, &to, sizeof(to));
}

void ref_msg_write_delta_key(ref_msg_t *r, int key, int oldV, int newV, int bits) {
    MSG_WriteDeltaKey(&r->m, key, oldV, newV, bits);
}
int ref_msg_read_delta_key(ref_msg_t *r, int key, int oldV, int bits) {
    return MSG_ReadDeltaKey(&r->m, key, oldV, bits);
}
void ref_msg_write_delta_key_float(ref_msg_t *r, int key, float oldV, float newV) {
    MSG_WriteDeltaKeyFloat(&r->m, key, oldV, newV);
}
float ref_msg_read_delta_key_float(ref_msg_t *r, int key, float oldV) {
    return MSG_ReadDeltaKeyFloat(&r->m, key, oldV);
}
void ref_msg_write_angle(ref_msg_t *r, float f) {
    MSG_WriteAngle(&r->m, f);
}

void ref_msg_copy(ref_msg_t *dst, ref_msg_t *src) {
    MSG_Copy(&dst->m, dst->buf, dst->m.maxsize, &src->m);
}
