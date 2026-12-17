#include "q_shared.h"
#include "qcommon.h"

qboolean ref_real_NET_CompareBaseAdrMask(netadr_t a, netadr_t b, int netmask);
qboolean ref_real_NET_CompareAdr(netadr_t a, netadr_t b);
qboolean ref_real_NET_IsLocalAddress(netadr_t adr);

int ref_ip_compare_base_mask(int at, const unsigned char *aip, const unsigned char *aip6, unsigned short aport,
                             int bt, const unsigned char *bip, const unsigned char *bip6, unsigned short bport,
                             int netmask) {
    netadr_t a, b;
    memset(&a, 0, sizeof(a)); memset(&b, 0, sizeof(b));
    a.type = (netadrtype_t)at; b.type = (netadrtype_t)bt;
    memcpy(a.ip, aip, 4); memcpy(a.ip6, aip6, 16); a.port = aport;
    memcpy(b.ip, bip, 4); memcpy(b.ip6, bip6, 16); b.port = bport;
    return ref_real_NET_CompareBaseAdrMask(a, b, netmask) != 0;
}
int ref_ip_compare_adr(int at, const unsigned char *aip, const unsigned char *aip6, unsigned short aport,
                       int bt, const unsigned char *bip, const unsigned char *bip6, unsigned short bport) {
    netadr_t a, b;
    memset(&a, 0, sizeof(a)); memset(&b, 0, sizeof(b));
    a.type = (netadrtype_t)at; b.type = (netadrtype_t)bt;
    memcpy(a.ip, aip, 4); memcpy(a.ip6, aip6, 16); a.port = aport;
    memcpy(b.ip, bip, 4); memcpy(b.ip6, bip6, 16); b.port = bport;
    return ref_real_NET_CompareAdr(a, b) != 0;
}
int ref_ip_is_local(int type, const unsigned char *ip, const unsigned char *ip6, unsigned short port) {
    netadr_t a;
    memset(&a, 0, sizeof(a));
    a.type = (netadrtype_t)type;
    memcpy(a.ip, ip, 4); memcpy(a.ip6, ip6, 16); a.port = port;
    return ref_real_NET_IsLocalAddress(a) != 0;
}

const char *ref_ip_NET_AdrToString(netadr_t a);
const char *NET_AdrToStringwPort(netadr_t a);

static void ref_ip_make(int type, const unsigned char *ip, const unsigned char *ip6, unsigned short port, netadr_t *a) {
    memset(a, 0, sizeof(*a));
    a->type = (netadrtype_t)type;
    if (ip) memcpy(a->ip, ip, 4);
    if (ip6) memcpy(a->ip6, ip6, 16);
    a->port = port;
}
int ref_ip_adr_to_string(int type, const unsigned char *ip, const unsigned char *ip6, unsigned short port, int with_port, char *out, int cap) {
    netadr_t a;
    const char *s;
    int n;
    ref_ip_make(type, ip, ip6, port, &a);
    s = with_port ? NET_AdrToStringwPort(a) : ref_ip_NET_AdrToString(a);
    n = (int)strlen(s);
    if (n >= cap) n = cap - 1;
    memcpy(out, s, (size_t)n);
    out[n] = 0;
    return n;
}

qboolean Sys_IsLANAddress(netadr_t adr);
int ref_ip_is_lan(int type, const unsigned char *ip, const unsigned char *ip6, unsigned short port) {
    netadr_t a;
    memset(&a, 0, sizeof(a));
    a.type = (netadrtype_t)type;
    if (ip) memcpy(a.ip, ip, 4);
    if (ip6) memcpy(a.ip6, ip6, 16);
    a.port = port;
    return Sys_IsLANAddress(a) ? 1 : 0;
}

qboolean ref_ip_Sys_StringToAdr(const char *s, netadr_t *a, netadrtype_t family);
int ref_ip_string_to_adr(const char *s, int family, unsigned char *ip, unsigned char *ip6, int *out_type) {
    netadr_t a;
    memset(&a, 0, sizeof(a));
    if (!ref_ip_Sys_StringToAdr(s, &a, (netadrtype_t)family)) return 0;
    if (ip) memcpy(ip, a.ip, 4);
    if (ip6) memcpy(ip6, a.ip6, 16);
    *out_type = (int)a.type;
    return 1;
}
