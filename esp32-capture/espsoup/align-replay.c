/* Host replay of the subframe-grid tracker in cv2x_detect.h (align.patch) on recorded 20 MS/s ITSQ windows. As in the
 * firmware, each window with a selector ratio of 30 or more and a burst onset feeds v2g_onset with the onset's local
 * time (header uptime is the first sample sent, so onset time = uptime + onset sample / 20 us), and the tracker state
 * carries across files. Give the files of one session in time order.
 *   cc -O2 -I <espsoup>/main/families/c5_c6_c61 -o align-replay align-replay.c
 *   ./align-replay proto/[0-9]*\/raw.bin > grid.csv
 * Columns: file, record index, uptime, header start sample, samples, header flags, top ratio x10, strongest sub-channel,
 * onset slice sample, fine onset sample (both 0 when none), locked before this window, predicted phase (ns) of subframe
 * starts at uptime before this window (-1 when unlocked), locked after, drift (ns/s). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cv2x_detect.h"

static uint32_t words[32768];
static v2g_t g;

int main(int argc, char **argv) {
    printf("file,idx,uptime,start,n,flags,top,m,onset,fine,lock0,phase0,lock1,drift\n");
    for (int a = 1; a < argc; a++) {
        FILE *f = fopen(argv[a], "rb");
        if (!f) return 1;
        fseek(f, 0, SEEK_END);
        long sz = ftell(f);
        fseek(f, 0, SEEK_SET);
        uint8_t *buf = malloc(sz ? sz : 1);
        if (!buf || (sz && fread(buf, 1, sz, f) != (size_t)sz)) return 1;
        fclose(f);
        long idx = 0;
        for (long s = 0; s + 44 <= sz;) {
            if (memcmp(buf + s, "ITSQ", 4)) { s++; continue; }
            unsigned n = buf[s + 32] | buf[s + 33] << 8;
            if (s + 44 + n > sz) break;
            uint32_t fs, up;
            memcpy(&fs, buf + s + 24, 4);
            memcpy(&up, buf + s + 12, 4);
            unsigned start = buf[s + 40] | buf[s + 41] << 8, flags = buf[s + 23];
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
            unsigned r[V2D_NSUB], top = v2d_select(words, n, r), m = 0;
            for (unsigned k = 1; k < V2D_NSUB; k++) if (r[k] > r[m]) m = k;
            unsigned sl = v2d_onset(m), fine = v2d_onset_fine(words, m);
            int lock0 = g.lock && (int64_t)up - g.last <= V2G_LOST_US, lock1 = lock0;
            int32_t ph = lock0 ? v2g_phase(&g, up) : -1;
            if (top >= 300 && fine) lock1 = v2g_onset(&g, (int64_t)up + fine / V2D_SPU, fine % V2D_SPU * 50);
            printf("%s,%ld,%u,%u,%u,%u,%u,%u,%u,%u,%d,%d,%d,%d\n", argv[a], me, up, start, n, flags, top, m,
                   sl * V2D_SLICE, fine, lock0, ph, lock1, g.rate);
        }
        free(buf);
    }
    return 0;
}
