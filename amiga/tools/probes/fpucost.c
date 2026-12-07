/* Cycles per FPU instruction on the 68080 (CCC counter), 1000 in a row, best of 5. */
#include <stdio.h>
#include <proto/exec.h>
static inline unsigned long ccc(void) { unsigned long v; __asm__ volatile(".short 0x4e7a,0x0809\n\tmove.l %%d0,%0" : "=d"(v) : : "d0"); return v; }
#define R10(x) x x x x x x x x x x
#define R1000(x) R10(R10(R10(x)))
#define BENCH(name, setup, body) { unsigned long best = ~0ul; for (int k = 0; k < 5; k++) { Disable(); \
    __asm__ volatile(setup ::: "fp0","fp1","fp2","d0","d1"); unsigned long a = ccc(); \
    __asm__ volatile(R1000(body) ::: "fp0","fp1","fp2","d0","d1","memory"); unsigned long b = ccc(); Enable(); \
    if (b - a < best) best = b - a; } printf("  %-36s %4lu.%02lu cycles\n", name, best / 1000, (best % 1000) / 10); }
int main(void)
{
    printf("== FPU instruction costs (1000 in a row, dependent unless noted)\n");
    BENCH("fintrz.x fp0,fp0", "fmove.l #12345,%%fp0\n\t", "fintrz.x %%fp0,%%fp0\n\t");
    BENCH("fmove.l fp0,d0 (float to int)", "fmove.l #12345,%%fp0\n\t", "fmove.l %%fp0,%%d0\n\t");
    BENCH("fintrz + fmove.l d0 (C cast)", "fmove.l #12345,%%fp0\n\t", "fintrz.x %%fp0,%%fp1\n\tfmove.l %%fp1,%%d0\n\t");
    BENCH("fmul.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fmul.x %%fp1,%%fp0\n\t");
    BENCH("fsmul.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fsmul.x %%fp1,%%fp0\n\t");
    BENCH("fsglmul.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fsglmul.x %%fp1,%%fp0\n\t");
    BENCH("fsadd.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fsadd.x %%fp1,%%fp0\n\t");
    BENCH("fsmove.x fp1,fp0", "fmove.l #1,%%fp1\n\t", "fsmove.x %%fp1,%%fp0\n\t");
    BENCH("fsmove.s d1,fp0 (from a data reg)", "move.l #0x3f800000,%%d1\n\t", "fsmove.s %%d1,%%fp0\n\t");
    BENCH("fmove.s fp0,d0", "fmove.l #1,%%fp0\n\t", "fmove.s %%fp0,%%d0\n\t");
    BENCH("fsdiv.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fsdiv.x %%fp1,%%fp0\n\t");
    BENCH("fdiv.x fp1,fp0", "fmove.l #1,%%fp0\n\tfmove.l #1,%%fp1\n\t", "fdiv.x %%fp1,%%fp0\n\t");
    BENCH("fsmove.s (sp)+ / fmove.s -(sp)", "", "fmove.s %%fp0,-(%%sp)\n\tfsmove.s (%%sp)+,%%fp0\n\t");
    BENCH("fmove.l d0,fp0 (int to float)", "moveq #7,%%d0\n\t", "fmove.l %%d0,%%fp0\n\t");
    BENCH("muls.l d1,d0", "moveq #3,%%d0\n\tmoveq #1,%%d1\n\t", "muls.l %%d1,%%d0\n\t");
    return 0;
}
