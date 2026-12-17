#include "md4.c"

uint32_t ref_com_block_checksum(const void *buffer, int length) {
    return Com_BlockChecksum(buffer, length);
}

void ref_md4(const unsigned char *data, int len, unsigned char *out) {
    mdfour(out, (byte *)data, len);
}
