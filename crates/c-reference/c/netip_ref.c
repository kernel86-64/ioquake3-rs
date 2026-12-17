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
