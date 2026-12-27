/* fpsat: what fmove.l and fintrz give for values a long cannot hold, and what a conversion costs.
 * (Rust's `as i32` saturates and gives 0 for NaN: three float compares a cast on this CPU. The
 * 68881 manual says an fmove to an integer saturates by itself.)
 * Build: m68k-amigaos-gcc -O2 -m68060 -mhard-float -noixemul -fbbb=- -Wall -Wno-format -o fpsat fpsat.c
 */
#include <stdio.h>

static long conv(double x)
{
    long r;
    asm volatile("fintrz.x %1,%%fp0; fmove.l %%fp0,%0" : "=d"(r) : "f"(x) : "fp0");
    return r;
}
static long direct(double x)
{
    long r;
    asm volatile("fmove.l %1,%0" : "=d"(r) : "f"(x));
    return r;
}
static unsigned long ccc(void)
{
    unsigned long r;
    asm volatile(".short 0x4e7a,0x0809; move.l %%d0,%0" : "=d"(r) : : "d0");
    return r;
}

int main(void)
{
    volatile double zero = 0.0;
    volatile float f = 3.7f;
    double v[] = {1.5, -1.5, 2147483647.0, 2147483647.5, 2147483648.0, 4294967296.0, 1e10, 1e300,
                  -2147483648.0, -2147483648.5, -2147483649.0, -1e10, -1e300, 1.0 / zero, -1.0 / zero,
                  zero / zero, -(zero / zero)};
    /* libnix's small printf has no floats. */
    static const char *n[] = {"1.5", "-1.5", "2^31 - 1", "2^31 - 0.5", "2^31", "2^32", "1e10", "1e300",
                              "-2^31", "-2^31 - 0.5", "-2^31 - 1", "-1e10", "-1e300", "inf", "-inf",
                              "NaN", "-NaN"};
    int i;
    unsigned long t0, t1, t2, s = 0;
    for (i = 0; i < sizeof v / sizeof *v; i++)
        printf("%-12s fintrz+fmove.l %08lx  fmove.l %08lx\n", n[i], conv(v[i]), direct(v[i]));
    t0 = ccc();
    for (i = 0; i < 10000; i++) {
        long r;
        asm volatile("fmove.s %1,%%fp0; fintrz.x %%fp0,%%fp0; fmove.l %%fp0,%0" : "=d"(r) : "m"(f) : "fp0");
        s += r;
    }
    t1 = ccc();
    for (i = 0; i < 10000; i++) {
        long r;
        asm volatile("fmove.s %1,%%fp0; fcmp.s #0xcf000000,%%fp0; fbolt 1f; fcmp.s #0x4effffff,%%fp0; fbogt 1f;"
                     "fcmp.x %%fp0,%%fp0; fbun 1f; fintrz.x %%fp0,%%fp0; fmove.l %%fp0,%0; 1:"
                     : "=d"(r) : "m"(f) : "fp0", "cc");
        s += r;
    }
    t2 = ccc();
    printf("cycles a conversion (with its loop): plain %lu.%02lu, checked %lu.%02lu  (%lu)\n",
           (t1 - t0) / 10000, (t1 - t0) % 10000 / 100, (t2 - t1) / 10000, (t2 - t1) % 10000 / 100, s);
    return 0;
}
