#include "huffman.c"

void ref_huff_compress(unsigned char *buf, int maxsize, int offset, int *cursize) {
    msg_t m;
    Com_Memset(&m, 0, sizeof(m));
    m.data = buf;
    m.maxsize = maxsize;
    m.cursize = *cursize;
    Huff_Compress(&m, offset);
    *cursize = m.cursize;
}

void ref_huff_decompress(unsigned char *buf, int maxsize, int offset, int *cursize) {
    msg_t m;
    Com_Memset(&m, 0, sizeof(m));
    m.data = buf;
    m.maxsize = maxsize;
    m.cursize = *cursize;
    Huff_Decompress(&m, offset);
    *cursize = m.cursize;
}

void ref_huff_compress_trace(const unsigned char *payload, int size, int *blocs) {
    huff_t huff;
    byte seq[65536];
    int i;
    int maxoffset = size << 3;
    Com_Memset(&huff, 0, sizeof(huff_t));
    Com_Memset(seq, 0, sizeof(seq));
    huff.tree = huff.lhead = huff.loc[NYT] = &(huff.nodeList[huff.blocNode++]);
    huff.tree->symbol = NYT;
    huff.tree->weight = 0;
    huff.lhead->next = huff.lhead->prev = NULL;
    huff.tree->parent = huff.tree->left = huff.tree->right = NULL;
    seq[0] = (byte)(size >> 8);
    seq[1] = (byte)(size & 0xff);
    bloc = 16;
    for (i = 0; i < size; i++) {
        Huff_transmit(&huff, payload[i], seq, maxoffset);
        Huff_addRef(&huff, payload[i]);
        blocs[i] = bloc;
    }
}
