/* Host replay of v2d_wide from wide.patch: scores every 20 MS/s ITSQ record (4000+ samples) with v2d_select.
 *   cc -O2 -I <espsoup>/main/families/c5_c6_c61 -o wide-replay wide-replay.c
 *   ./wide-replay raw.bin   # prints seq,flags,samples,old wide (4 adjacent at 10x),v2d_wide,ratio10 x 10 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cv2x_detect.h"
/* The rule wide.patch replaced: widest run of adjacent sub-channels at or above k10 (wide at 4). */
static unsigned v2d_width(const unsigned ratio10[V2D_NSUB], unsigned k10) {
    unsigned best = 0, cur = 0;
    for (int m = 0; m < V2D_NSUB; m++) { cur = ratio10[m] >= k10 ? cur + 1 : 0; if (cur > best) best = cur; }
    return best;
}
static uint32_t words[32768];
int main(int argc, char **argv) {
    FILE *f = fopen(argv[1], "rb"); if (!f) return 1;
    fseek(f, 0, SEEK_END); long sz = ftell(f); fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc(sz); if (fread(buf, 1, sz, f) != (size_t)sz) return 1;
    for (long s = 0; s + 44 <= sz;) {
        if (memcmp(buf + s, "ITSQ", 4)) { s++; continue; }
        unsigned n = buf[s + 32] | buf[s + 33] << 8; if (s + 44 + n > sz) break;
        uint32_t fs, seq; memcpy(&fs, buf + s + 24, 4); memcpy(&seq, buf + s + 8, 4);
        const uint8_t *iq = buf + s + 44; unsigned fl = buf[s + 23]; s += 44 + n;
        if (fs != 20000000 || n > 32768 || n < 4000) continue;
        for (unsigned j = 0; j < n; j++) {
            int i = iq[j] >> 4, q = iq[j] & 15; if (i > 7) i -= 16; if (q > 7) q -= 16;
            words[j] = ((uint32_t)(i * 64) & 1023u) | (((uint32_t)(q * 64) & 1023u) << 10);
        }
        unsigned r[V2D_NSUB]; v2d_select(words, n, r);
        printf("%u,%u,%u,%d,%d", seq, fl, n, v2d_width(r, 100) >= 4, v2d_wide(r)); for (int k = 0; k < V2D_NSUB; k++) printf(",%u", r[k]); printf("\n");
    }
    return 0;
}
