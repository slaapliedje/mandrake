/* memcpytest: rt/amiga_memcpy.h's memcpy at every alignment of 16 x 16 for 0-300 bytes and a few
 * long ones, with guard bytes, both ways round (MOVE16 and plain); then cycles a call against
 * libnix's loop.
 * Build: m68k-amigaos-gcc -O2 -m68060 -mhard-float -noixemul -fbbb=- -fno-builtin -I../../rust/rt */
#include <proto/exec.h>
#include <exec/memory.h>
#include <stdio.h>
#include "amiga_memcpy.h"
static unsigned long ccc(void) { unsigned long c; __asm__ volatile(".short 0x4e7a,0x0809\n\tmove.l %%d0,%0" : "=d"(c) : : "d0"); return c; }
void *old(void *, const void *, unsigned long); /* libnix's main loop, aligned destination */
__asm__("   .text\n   .even\n_old:\n   move.l 4(sp),a0\n   move.l 8(sp),a1\n   move.l 12(sp),d1\n   cmpi.l #8,d1\n   bcs.w 9f\n   move.l a0,d0\n   neg.l d0\n   andi.l #3,d0\n   beq.w 1f\n"
        "1: move.l d1,d0\n   andi.l #3,d1\n   lsr.l #3,d0\n   bcc.w 2f\n   move.l (a1)+,(a0)+\n2: lsr.l #1,d0\n   bcc.w 5f\n   bra.w 4f\n3: move.l (a1)+,(a0)+\n   move.l (a1)+,(a0)+\n4: move.l (a1)+,(a0)+\n   move.l (a1)+,(a0)+\n5: dbf d0,3b\n   subi.l #65536,d0\n   bcc.w 3b\n   bra.w 9f\n8: move.b (a1)+,(a0)+\n9: dbf d1,8b\n   move.l 4(sp),d0\n   rts\n");
static unsigned char *s, *d;
static unsigned long wrong, done;
static void one(unsigned long so, unsigned long dof, unsigned long n)
{
    unsigned long i; unsigned char *to = d + 32 + dof; const unsigned char *from = s + 32 + so; int bad = 0;
    for (i = 0; i < n + 64 + dof; i++) d[i] = 0xA5;
    if (memcpy(to, from, n) != to) bad = 1;
    for (i = 0; i < 32 + dof; i++) if (d[i] != 0xA5) bad = 1;
    for (i = 0; i < n; i++) if (to[i] != from[i]) bad = 1;
    for (i = n; i < n + 32; i++) if (to[i] != 0xA5) bad = 1;
    done++; if (bad && wrong++ < 5) printf("  wrong: src+%lu dst+%lu %lu bytes\n", so, dof, n);
}
static unsigned long tm(void *(*f)(void *, const void *, unsigned long), unsigned long n)
{
    unsigned long best = ~0UL, a, t, r = n > 20000 ? 1 : 200, i, k;
    for (k = 0; k < 7; k++) { a = ccc(); for (i = 0; i < r; i++) f(d + 32, s + 32, n); t = ccc() - a; if (t < best) best = t; }
    return best / r;
}
int main(void)
{
    static const unsigned long big[] = {511, 512, 1024, 1037, 4096, 65535, 65552, 200003}, sz[] = {8, 12, 16, 24, 32, 40, 64, 100, 128, 256, 1024, 16384, 614400};
    unsigned long i, a, b, n; int mode;
    s = AllocMem(620000, MEMF_ANY); d = AllocMem(620000, MEMF_ANY); if (!s || !d) return 20;
    for (i = 0; i < 620000; i++) s[i] = (unsigned char)(i * 7 + (i >> 8));
    for (mode = 1; mode >= 0; mode--) {
        __amiga_rt_move16 = mode; wrong = done = 0;
        for (a = 0; a < 16; a++) for (b = 0; b < 16; b++) { for (n = 0; n <= 300; n += n < 80 ? 1 : 7) one(a, b, n); }
        for (i = 0; i < 8; i++) for (a = 0; a < 16; a += 5) for (b = 0; b < 16; b += 3) one(a, b, big[i]);
        printf("%s: %lu of %lu copies wrong\n", mode ? "move16" : "plain", wrong, done);
    }
    __amiga_rt_move16 = 1;
    for (i = 0; i < 13; i++) printf("%6lu bytes: old %lu, new %lu cycles\n", sz[i], tm(old, sz[i]), tm((void *)memcpy, sz[i]));
    FreeMem(s, 620000); FreeMem(d, 620000); return 0;
}
