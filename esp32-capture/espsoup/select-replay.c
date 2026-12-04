/* Host replay of cv2x_detect.h from select.patch (the firmware's window selector, unchanged) on recorded 20 MS/s ITSQ
 * windows: the 4-bit nibbles are re-expanded to RF-dump words (x 64) and v2d_select is run on each window. Recorded
 * windows were packed to 4 bits on the board, so the ratios approximate what the firmware sees on 10-bit samples.
 *   cc -O2 -I <espsoup>/main/families/c5_c6_c61 -o select-replay select-replay.c
 *   ./select-replay raw.bin > ratios.csv      # idx,seq,n,top,r0..r9 (ratios x10); selected when top >= 100
 *   ./select-replay raw.bin out.bin [all]     # also write every record to out.bin, with the selected 20 MS/s windows
 *                                             # (all of them with "all") cut to v2d_trim as usb.patch sends them;
 *                                             # the record CRC is left as recorded */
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
    FILE *out = argc > 2 ? fopen(argv[2], "wb") : NULL;
    int all = argc > 3 && !strcmp(argv[3], "all");
    if (argc > 2 && !out) return 1;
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
        const uint8_t *rec = buf + s;
        s += 44 + n;
        if (fs != 20000000 || n > 32768) {
            if (out) fwrite(rec, 1, 44 + n, out);
            continue;
        }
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
        if (out) {
            unsigned m = 0, start = 0, len = n;
            for (unsigned k = 1; k < V2D_NSUB; k++) if (r[k] > r[m]) m = k;
            if (all || top >= 100) len = v2d_trim(m, n, &start);
            uint8_t h[44];
            uint32_t up;
            memcpy(h, rec, 44);
            memcpy(&up, h + 12, 4);
            up += start / V2D_SPU;
            memcpy(h + 12, &up, 4);
            h[32] = len & 255; h[33] = len >> 8;
            h[40] = start & 255; h[41] = start >> 8;
            fwrite(h, 1, 44, out);
            fwrite(iq + start, 1, len, out);
        }
    }
    if (out) fclose(out);
    return 0;
}
