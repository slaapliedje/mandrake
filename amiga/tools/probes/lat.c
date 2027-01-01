/* lat: cycles per step of a pointer chase (random order, 64-byte lines) over growing blocks, a
 * sequential read, and straight-line code of growing size (instruction cache) */
#include <proto/exec.h>
#include <exec/memory.h>
#include <stdio.h>
static unsigned long ccc(void) { unsigned long c; __asm__ volatile(".short 0x4e7a,0x0809\n\tmove.l %%d0,%0" : "=d"(c) : : "d0"); return c; }
static unsigned long rnd = 12345; static unsigned long r(void) { rnd = rnd * 1103515245UL + 12345UL; return rnd >> 8; }
static volatile unsigned long sink;
int main(void)
{
    unsigned long max = 4UL << 20, sz, i, k; char *raw = AllocMem(max + 64, MEMF_ANY), *m; unsigned long *ord = AllocMem((max / 64) * 4, MEMF_ANY);
    if (!raw || !ord) return 20;
    m = (char *)(((unsigned long)raw + 63) & ~63UL);
    for (sz = 4096; sz <= max; sz <<= 1) {
        unsigned long n = sz / 64, steps = 65536, best = ~0UL; void **p = 0;
        for (i = 0; i < n; i++) ord[i] = i;
        for (i = n - 1; i; i--) { unsigned long j = r() % (i + 1), t = ord[i]; ord[i] = ord[j]; ord[j] = t; }
        for (i = 0; i < n; i++) *(void **)(m + ord[i] * 64) = m + ord[(i + 1) % n] * 64;
        for (k = 0; k < 4; k++) { unsigned long a, t; p = (void **)m; a = ccc(); for (i = 0; i < steps; i += 8) { p = *p; p = *p; p = *p; p = *p; p = *p; p = *p; p = *p; p = *p; } t = ccc() - a; if (t < best) best = t; sink = (unsigned long)p; }
        printf("chase %5lu KB: %lu.%02lu cycles a step\n", sz >> 10, best / steps, best % steps * 100 / steps);
    }
    for (sz = 16384; sz <= max; sz <<= 4) {
        unsigned long best = ~0UL, s = 0;
        for (k = 0; k < 5; k++) { unsigned long *q = (unsigned long *)m, *e = (unsigned long *)(m + sz), a = ccc(), t; while (q < e) { s += *q++; s += *q++; s += *q++; s += *q++; } t = ccc() - a; if (t < best) best = t; }
        sink = s; printf("read  %5lu KB: %lu.%02lu cycles a long\n", sz >> 10, best / (sz / 4), best % (sz / 4) * 100 / (sz / 4));
    }
    for (sz = 4096; sz <= 262144; sz <<= 1) {
        unsigned short *c = (unsigned short *)m; unsigned long best = ~0UL;
        for (i = 0; i < sz / 2; i++) c[i] = 0xD481; /* add.l d1,d2 */
        c[sz / 2 - 1] = 0x4E75; CacheClearU();
        for (k = 0; k < 6; k++) { unsigned long a, t; register char *j __asm__("a0") = m; a = ccc(); __asm__ volatile("jsr (%0)" : : "a"(j) : "d1", "d2", "cc"); t = ccc() - a; if (t < best) best = t; }
        printf("code  %5lu KB: %lu.%02lu cycles an add\n", sz >> 10, best / (sz / 2), best % (sz / 2) * 100 / (sz / 2));
    }
    FreeMem(ord, (max / 64) * 4); FreeMem(raw, max + 64); return 0;
}
