/* Checks amiga/rust/rt/amiga_math.h against libm, bit for bit. Run in the emulator:
 *   m68k-amigaos-gcc -O2 -m68060 -mhard-float -I amiga/rust/rt -o roundtest roundtest.c -lm
 *   volamos --cpu 68040 --fpsp-emulate roundtest */
#include <math.h>
#include <stdio.h>
#include <string.h>
#include "amiga_math.h"

static am_u64 bits(double x) { am_u64 b; memcpy(&b, &x, 8); return b; }
static unsigned fbits(float x) { unsigned b; memcpy(&b, &x, 4); return b; }
static long bad, big_bad;

/* Past 2^31 the 68080's FPU, which libm uses, is not exact (see amiga_math.h): mismatches there
 * are counted apart. The emulator's FPU is exact, so check that range there. */
static int big(am_u64 b) { return ((int)(b >> 52) & 0x7ff) >= 0x41e && ((int)(b >> 52) & 0x7ff) < 0x7ff; }

/* libm's functions called with the argument's bits on the stack, as the runtime's are: passing a
 * double through an FPU register would turn a denormal into zero on the 68080. */
typedef double (*dfn)(am_u64);
typedef float (*ffn)(unsigned);
static const dfn ref_d[4] = {(dfn)floor, (dfn)ceil, (dfn)round, (dfn)trunc};
static const ffn ref_f[4] = {(ffn)floorf, (ffn)ceilf, (ffn)roundf, (ffn)truncf};
static const char *const name[4] = {"floor", "ceil", "round", "trunc"};

static void one_bits(am_u64 b)
{
    for (int k = 0; k < 4; k++) {
        double r = am_round_d(k, b), e = ref_d[k](b);
        if (bits(r) != bits(e) && !(isnan(r) && isnan(e)) && big(b))
            big_bad++;
        else if (bits(r) != bits(e) && !(isnan(r) && isnan(e)) && bad++ < 40)
            printf("%s(%016llx) got %016llx want %016llx\n", name[k], b, bits(r), bits(e));
    }
    unsigned fb = (unsigned)(b >> 32);
    for (int k = 0; k < 4; k++) {
        float r = am_round_f(k, fb), e = ref_f[k](fb);
        if (fbits(r) != fbits(e) && !(isnan(r) && isnan(e)) && bad++ < 40)
            printf("%sf(%08x) got %08x want %08x\n", name[k], fb, fbits(r), fbits(e));
    }
}

static void one(double x) { one_bits(bits(x)); }

int main(void)
{
    static const double edge[] = {0.0, -0.0, 0.5, -0.5, 0.49999999999999994, -0.49999999999999994,
        1.5, -1.5, 2.5, -2.5, 1.0, -1.0, 0.25, -0.75, 4503599627370495.5, -4503599627370495.5,
        4503599627370496.0, 9007199254740993.0, 8388607.5, -8388607.5, 8388608.0, 16777217.0,
        1e300, -1e300, 5e-324, -5e-324, 1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0};
    long n = 0;
    for (unsigned i = 0; i < sizeof edge / sizeof edge[0]; i++, n++)
        one(edge[i]);
    static const am_u64 denormal[] = {1, 0x8000000000000001ull, 0x000fffffffffffffull,
        0x800fffffffffffffull, 0x0000000100000000ull, 0x8000000100000000ull,
        0x007fffff00000000ull, 0x807fffff00000000ull};
    for (unsigned i = 0; i < sizeof denormal / sizeof denormal[0]; i++, n++)
        one_bits(denormal[i]);
    unsigned long long s = 0x9e3779b97f4a7c15ull;
    for (long i = 0; i < 1000000; i++, n++) {
        s ^= s << 13; s ^= s >> 7; s ^= s << 17;
        if (i & 1) /* exponents near the integer range, where rounding happens */
            one_bits((s & 0x800fffffffffffffull) | ((0x3f0ull + (s >> 52) % 0x60) << 52));
        else if (i & 2) /* float exponents near the integer range, in the top word */
            one_bits((s & 0x807fffffffffffffull) | ((0x78ull + (s >> 55) % 0x24) << 55));
        else
            one_bits(s);
        one((double)(long long)(s >> 40) / 4.0); /* exact quarters: half-way cases */
        n++;
    }
    printf("roundtest: %ld values, %ld mismatches; %ld more where |x| >= 2^31 (libm itself is"
           " inexact there on the 68080)\n", n, bad, big_bad);
    return bad != 0;
}
