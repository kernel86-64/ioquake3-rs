#include "md5.c"

void ref_md5(const unsigned char *data, unsigned int len, unsigned char *out) {
    MD5_CTX ctx;
    MD5Init(&ctx);
    MD5Update(&ctx, data, len);
    MD5Final(&ctx, out);
}

void ref_md5_file(const char *path, int length, const char *prefix, int prefix_len, char *out, int cap) {
    char *r = Com_MD5File(path, length, prefix, prefix_len);
    int n = (int)strlen(r);
    if (n >= cap) n = cap - 1;
    memcpy(out, r, (size_t)n);
    out[n] = 0;
}
