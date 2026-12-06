/* Host test of the V2XC D2 staging ring: windows staged and averaged in pieces must equal the plain 2:1 average. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
#include <stdlib.h>
#define V2X_HEADER 40
#define PE_RING 57344u
#define PC_BANK1_SIZE 131072u
static uint8_t bank1[PC_BANK1_SIZE] __attribute__((aligned(64)));
#define PC_BANK1 bank1
static unsigned v2c_dec = 2;
typedef struct { uint8_t *ring; } pe_t;
static uint8_t usb[1 << 24]; static unsigned st_head, st_tail, st_ring_size = 57344;
static unsigned ring_used(void) { return st_head - st_tail; }
static void ring_put(const void *p, unsigned n) { memcpy(usb + st_head, p, n); st_head += n; }
static void ring_pump(void) {}
/* stage_part.h: cv2x_cont.h from "#define V2C_STAGE" up to "static void v2c_run" (see the README) */
#include "stage_part.h"
static int sv(int n) { n &= 15; return n < 8 ? n : n - 16; }
static uint8_t avg(uint8_t a, uint8_t b) {  /* plain formula: floor((x+y)/2) per nibble, two's complement */
    int i = (sv(a) + sv(b)) >> 1, q = (sv(a >> 4) + sv(b >> 4)) >> 1; return (uint8_t)((i & 15) | ((q & 15) << 4)); }
int main(void) {
    static uint8_t pe_ring[PE_RING]; pe_t e = { pe_ring };
    srand(1); for (unsigned i = 0; i < PE_RING; i++) pe_ring[i] = rand();
    unsigned n = 44000, queued = 0, lost = 0; uint64_t pos[64]; unsigned np = 0;
    v2c_st_head = v2c_st_tail = 0; v2c_pend_r = v2c_pend_w = 0; v2c_left = 0;
    for (int blk = 0; blk < 4000; blk++) {           /* a window every few blocks, irregular, from varying ring offsets */
        if (rand() % 6 == 0) {
            uint8_t h[V2X_HEADER]; memset(h, 0xA0 + (np & 15), sizeof h);
            uint64_t p = (uint64_t)(rand() % (PE_RING / 4)) * 4;
            if (v2c_queue(&e, h, p, n)) { if (np < 64) pos[np] = p; np++; queued++; } else lost++;
        }
        v2c_drain(V2C_DRAIN);
        st_tail = st_head > st_tail + 3500 ? st_tail + 3500 : st_head;   /* USB drains ~3.5 KB per block */
        if (np >= 64) break;
    }
    while (v2c_pend_r != v2c_pend_w || v2c_left) { v2c_drain(V2C_DRAIN); st_tail = st_head; }
    unsigned bad = 0, rec = 0; uint8_t *u = usb;
    for (unsigned k = 0; k < np && k < 64; k++, rec++) {
        if (u[0] != (uint8_t)(0xA0 + (k & 15))) { printf("header %u wrong\n", k); return 1; }
        u += V2X_HEADER;
        for (unsigned j = 0; j < n / 2; j++) {
            unsigned a = (pos[k] + 2 * j) % PE_RING, b = (pos[k] + 2 * j + 1) % PE_RING;
            if (u[j] != avg(pe_ring[a], pe_ring[b])) bad++;
        }
        u += n / 2;
    }
    printf("windows %u queued, %u lost, %u records checked, %u bad bytes, stage wrapped %u times\n", queued, lost, rec, bad, v2c_st_head / V2C_STAGE_SZ);
    return bad != 0;
}
