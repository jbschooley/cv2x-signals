/* Host replay of cv2x_detect.h from select.patch (the firmware's window selector, unchanged) on recorded 20 MS/s ITSQ
 * windows: the 4-bit nibbles are re-expanded to RF-dump words (x 64) and v2d_select is run on each window. Recorded
 * windows were packed to 4 bits on the board, so the ratios approximate what the firmware sees on 10-bit samples.
 *   cc -O2 -I <espsoup>/main/families/c5_c6_c61 -o select-replay select-replay.c
 *   ./select-replay raw.bin > ratios.csv      # idx,seq,n,top,r0..r9 (ratios x10); selected when top >= 100 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cv2x_detect.h"

static uint32_t words[32768];

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 1;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc(sz);
    if (!buf || fread(buf, 1, sz, f) != (size_t)sz) return 1;
    fclose(f);
    printf("idx,seq,n,top");
    for (int m = 0; m < V2D_NSUB; m++) printf(",r%d", m);
    printf("\n");
    long idx = 0;
    for (long s = 0; s + 44 <= sz;) {
        if (memcmp(buf + s, "ITSQ", 4)) { s++; continue; }
        unsigned n = buf[s + 32] | buf[s + 33] << 8;
        if (s + 44 + n > sz) break;
        uint32_t fs, seq;
        memcpy(&fs, buf + s + 24, 4);
        memcpy(&seq, buf + s + 8, 4);
        const uint8_t *iq = buf + s + 44;
        long me = idx++;
        s += 44 + n;
        if (fs != 20000000 || n > 32768) continue;
        for (unsigned j = 0; j < n; j++) {
            int i = iq[j] >> 4, q = iq[j] & 15;
            if (i > 7) i -= 16;
            if (q > 7) q -= 16;
            words[j] = ((uint32_t)(i * 64) & 1023u) | (((uint32_t)(q * 64) & 1023u) << 10);
        }
        unsigned r[V2D_NSUB], top = v2d_select(words, n, r);
        printf("%ld,%u,%u,%u", me, seq, n, top);
        for (int m = 0; m < V2D_NSUB; m++) printf(",%u", r[m]);
        printf("\n");
    }
    return 0;
}
