/* Host replay of cv2x_band.h from band.patch on recorded ITSQ windows: each selected narrow 20 MS/s record (header
 * byte 23 == 1) is re-expanded to RF-dump words (x 64), scored with v2d_select, shifted to the busy sub-channels,
 * decimated with v2b_apply and repacked as the firmware would send it. Other records are copied unchanged. The recorded
 * windows are already 4-bit, so this is a pessimistic stand-in for filtering the board's 10-bit samples.
 *   cc -O2 -I <espsoup>/main/families/c5_c6_c61 -o band-replay band-replay.c
 *   ./band-replay raw.bin out.bin [sign] [min_w]   # sign of the header offset (+1/-1, default -1); minimum run width
 *   prints: records, band records, bytes in, bytes out, then the count of records per decimation factor */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cv2x_detect.h"
#include "cv2x_band.h"

/* Copy of v2x_pack from cv2x_rx.h (mapprio.patch, boost 1), which needs ESP-IDF to include. */
static void v2x_pack(uint32_t *words, unsigned count) {
    int sum_i = 0, sum_q = 0;
    unsigned probes = 0;
    for (unsigned j = 0; j < count; j += 16) { sum_i += v2d_i(words[j]); sum_q += v2d_q(words[j]); probes++; }
    int dc_i = sum_i / (int)probes, dc_q = sum_q / (int)probes;
    unsigned peak = 0;
    for (unsigned j = 0; j < count; j += 16) {
        unsigned i = abs(v2d_i(words[j]) - dc_i), q = abs(v2d_q(words[j]) - dc_q);
        if (i > peak) peak = i;
        if (q > peak) peak = q;
    }
    unsigned shift = 0;
    while (peak > (7u << shift)) shift++;
    shift = shift > 1 ? shift - 1 : 0;
    uint8_t *out = (uint8_t *)words;
    for (unsigned j = 0; j < count; j++) {
        int i = (v2d_i(words[j]) - dc_i) >> shift, q = (v2d_q(words[j]) - dc_q) >> shift;
        i = i < -8 ? -8 : i > 7 ? 7 : i;
        q = q < -8 ? -8 : q > 7 ? 7 : q;
        out[j] = (uint8_t)((i & 15) << 4 | (q & 15));
    }
}

static uint32_t words[32768];

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    int sign = argc > 3 ? atoi(argv[3]) : -1;
    unsigned min_w = argc > 4 ? (unsigned)atoi(argv[4]) : 1;
    FILE *f = fopen(argv[1], "rb"), *out = fopen(argv[2], "wb");
    if (!f || !out) return 1;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc(sz);
    if (!buf || fread(buf, 1, sz, f) != (size_t)sz) return 1;
    fclose(f);
    long recs = 0, band = 0, bin = 0, bout = 0, byd[9] = {0};
    for (long s = 0; s + 44 <= sz;) {
        if (memcmp(buf + s, "ITSQ", 4)) { s++; continue; }
        unsigned n = buf[s + 32] | buf[s + 33] << 8;
        if (s + 44 + n > sz) break;
        uint32_t fs;
        memcpy(&fs, buf + s + 24, 4);
        const uint8_t *rec = buf + s, *iq = buf + s + 44;
        s += 44 + n;
        recs++;
        bin += 44 + n;
        unsigned d = 1, len = n;
        int c = 0;
        if (fs == 20000000 && rec[23] == 1 && n <= 32768) {
            for (unsigned j = 0; j < n; j++) {
                int i = iq[j] >> 4, q = iq[j] & 15;
                if (i > 7) i -= 16;
                if (q > 7) q -= 16;
                words[j] = ((uint32_t)(i * 64) & 1023u) | (((uint32_t)(q * 64) & 1023u) << 10);
            }
            unsigned r[V2D_NSUB], m = 0;
            v2d_select(words, n, r);
            for (unsigned k = 1; k < V2D_NSUB; k++) if (r[k] > r[m]) m = k;
            d = v2b_plan(r, m, 100, min_w, &c);
            if (d > 1) {
                len = v2b_apply(words, n, d, c);
                if (len != v2b_len(n, d)) return 3;
                v2x_pack(words, len);
            }
        }
        byd[d]++;
        if (d == 1) { fwrite(rec, 1, 44 + n, out); bout += 44 + n; continue; }
        band++;
        uint8_t h[44];
        memcpy(h, rec, 44);
        uint32_t nfs = fs / d;
        int32_t off = sign * c * 900000;
        memcpy(h + 24, &nfs, 4);
        memcpy(h + 28, &off, 4);
        h[22] = (uint8_t)d;
        h[32] = len & 255; h[33] = len >> 8;
        fwrite(h, 1, 44, out);
        fwrite(words, 1, len, out);
        bout += 44 + len;
    }
    fclose(out);
    printf("%ld %ld %ld %ld d1=%ld d2=%ld d4=%ld d8=%ld\n", recs, band, bin, bout, byd[1], byd[2], byd[4], byd[8]);
    return 0;
}
