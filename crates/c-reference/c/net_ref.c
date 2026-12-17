#include "q_shared.h"
#include "qcommon.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define REF_MAX_PACKETLEN 1400
static int ref_time = 1000;
static byte ref_packets[128][REF_MAX_PACKETLEN];
static int ref_lengths[128];
static int ref_count;
static cvar_t ref_timescale;
static cvar_t ref_cl_packetdelay;
static cvar_t ref_sv_packetdelay;
cvar_t *com_timescale = &ref_timescale;
cvar_t *cl_packetdelay = &ref_cl_packetdelay;
cvar_t *sv_packetdelay = &ref_sv_packetdelay;

int Sys_Milliseconds(void) { return ref_time; }
void Sys_SendPacket(int length, const void *data, netadr_t to) {
    (void)to;
    if (ref_count >= 128) return;
    if (length > (int)sizeof(ref_packets[0])) length = (int)sizeof(ref_packets[0]);
    memcpy(ref_packets[ref_count], data, (size_t)length);
    ref_lengths[ref_count] = length;
    ref_count++;
}
const char *NET_AdrToString(netadr_t a) { (void)a; return "127.0.0.1"; }
qboolean Sys_StringToAdr(const char *s, netadr_t *a, netadrtype_t family) {
    (void)s; (void)a; (void)family; return qfalse;
}

void ref_net_init(int port) {
    ref_timescale.value = 1.0f; ref_timescale.integer = 1;
    ref_cl_packetdelay.integer = 0; ref_sv_packetdelay.integer = 0;
    Netchan_Init(port);
    ref_count = 0;
    ref_time = 1000;
}
void ref_net_set_time(int t) { ref_time = t; }
void ref_net_clear_capture(void) { ref_count = 0; }
int ref_net_capture_count(void) { return ref_count; }
int ref_net_capture_len(int i) { return (i >= 0 && i < ref_count) ? ref_lengths[i] : -1; }
void ref_net_capture_copy(int i, void *out, int cap) {
    int n;
    if (i < 0 || i >= ref_count) return;
    n = ref_lengths[i];
    if (n > cap) n = cap;
    memcpy(out, ref_packets[i], (size_t)n);
}

typedef struct ref_chan { netchan_t chan; } ref_chan_t;
ref_chan_t *ref_chan_new(void) { return (ref_chan_t *)calloc(1, sizeof(ref_chan_t)); }
void ref_chan_free(ref_chan_t *c) { free(c); }
void ref_chan_setup(ref_chan_t *c, int sock, int qport, int challenge, int compat) {
    netadr_t adr;
    memset(&adr, 0, sizeof(adr));
    adr.type = NA_IP;
    adr.ip[0] = 127; adr.ip[1] = 0; adr.ip[2] = 0; adr.ip[3] = 1;
    adr.port = 1234;
    Netchan_Setup((netsrc_t)sock, &c->chan, adr, qport, challenge, compat ? qtrue : qfalse);
}
void ref_chan_transmit(ref_chan_t *c, const void *data, int len) {
    Netchan_Transmit(&c->chan, len, (const byte *)data);
}
void ref_chan_transmit_next(ref_chan_t *c) {
    Netchan_TransmitNextFragment(&c->chan);
}
int ref_chan_process(ref_chan_t *c, const void *data, int len,
                     void *out_data, int cap, int *out_len,
                     int *out_cursize, int *out_readcount, int *out_bit, int *out_oob) {
    byte buf[MAX_MSGLEN * 2];
    msg_t msg;
    int ok;
    memset(buf, 0, sizeof(buf));
    if (len > (int)sizeof(buf)) len = (int)sizeof(buf);
    memcpy(buf, data, (size_t)len);
    MSG_Init(&msg, buf, sizeof(buf));
    msg.cursize = len;
    ok = Netchan_Process(&c->chan, &msg) ? 1 : 0;
    *out_cursize = msg.cursize;
    *out_readcount = msg.readcount;
    *out_bit = msg.bit;
    *out_oob = msg.oob ? 1 : 0;
    {
        int copy = msg.cursize;
        if (copy < 0) copy = 0;
        if (copy > cap) copy = cap;
        if (copy > (int)sizeof(buf)) copy = (int)sizeof(buf);
        memcpy(out_data, msg.data, (size_t)copy);
        *out_len = copy;
    }
    return ok;
}
#define GET_INT(name, field) int ref_chan_##name(ref_chan_t *c) { return c->chan.field; }
GET_INT(dropped, dropped)
GET_INT(incoming, incomingSequence)
GET_INT(outgoing, outgoingSequence)
GET_INT(fragment_sequence, fragmentSequence)
GET_INT(fragment_length, fragmentLength)
GET_INT(unsent_fragments, unsentFragments)
GET_INT(unsent_fragment_start, unsentFragmentStart)
GET_INT(unsent_length, unsentLength)
GET_INT(last_sent_time, lastSentTime)
GET_INT(last_sent_size, lastSentSize)
GET_INT(challenge, challenge)
GET_INT(qport, qport)
GET_INT(sock, sock)
GET_INT(compat, compat)

