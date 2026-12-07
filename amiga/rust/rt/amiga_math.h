/* floor, ceil, round and trunc for the runtime, using the FPU's fintrz where the 68080 gets it
 * right. Rust's own versions are compiler_builtins' integer bit-twiddling, ~100 cycles each on
 * the 68k, and gcc never emits fintrz for -m68060 (the 060 traps it to software).
 *
 * Measured on the V4 (core 12846, amiga/tools/probes/roundtest.c against libm, 2M values):
 *   - the FPU treats denormals as zero, so floor(-1e-308) came out -0, not -1;
 *   - fintrz is not exact for large values: trunc(-962338977813632), already whole, gave ...634;
 *   - nor are subtraction and compare on doubles past about 2^46 (x - trunc(x) came out 0 for a
 *     fraction of 0.39), and libm, which uses the FPU here, is wrong there as well.
 * So the FPU handles only normal values with 1 <= |x| < 2^31. Below 1 the answer depends only on
 * the sign and on x being zero, taken from the bits without loading x into the FPU; from 2^31 to
 * 2^52 it is all integer work on the bits: clear the fraction, and to step the magnitude up by
 * one add a unit at the integer position (a carry into the exponent is right as it stands); past
 * 2^52 (2^23 for floats) x is already whole (or inf/NaN).
 * The functions take the argument's bits so a denormal never passes through an FPU register:
 * a double or float on the stack is laid out as these integers are. The results are bit-identical
 * to libm's, -0.0 and NaN included. */
#ifndef AMIGA_MATH_H
#define AMIGA_MATH_H

#include <string.h>

typedef unsigned long long am_u64;

static inline double am_d(am_u64 b) { double x; memcpy(&x, &b, 8); return x; }
static inline float am_f(unsigned b) { float x; memcpy(&x, &b, 4); return x; }

static inline double am_fintrz(double x)
{
    double r;
    __asm__("fintrz.x %1,%0" : "=f"(r) : "f"(x));
    return r;
}

enum { AM_FLOOR, AM_CEIL, AM_ROUND, AM_TRUNC };

/* The whole number next to t (= trunc x) that `op` picks, given x's fraction's sign and size. */
static inline double am_step(int op, double t, double x)
{
    double d = x - t; /* exact: the fraction of x */
    switch (op) {
    case AM_FLOOR: return d < 0 ? t - 1.0 : t;
    case AM_CEIL: return d > 0 ? t + 1.0 : t;
    case AM_ROUND: return d >= 0.5 ? t + 1.0 : d <= -0.5 ? t - 1.0 : t;
    default: return t;
    }
}

/* |x| < 1, from the bits: neg is the sign, zero whether x is +-0, half whether |x| >= 0.5. */
static inline double am_small(int op, int neg, int zero, int half)
{
    double z = neg ? -0.0 : 0.0, one = neg ? -1.0 : 1.0;
    switch (op) {
    case AM_FLOOR: return neg && !zero ? -1.0 : z;
    case AM_CEIL: return !neg && !zero ? 1.0 : z;
    case AM_ROUND: return half ? one : z;
    default: return z;
    }
}

static inline double am_round_d(int op, am_u64 b)
{
    int e = (int)(b >> 52) & 0x7ff;
    if (e < 0x3ff)
        return am_small(op, (int)(b >> 63), (b << 1) == 0, e == 0x3fe);
    double x = am_d(b);
    if (e < 0x41e)
        return am_step(op, am_fintrz(x), x);
    if (e >= 0x433)
        return x;
    am_u64 unit = 1ull << (0x433 - e), frac = b & (unit - 1), t = b - frac;
    int neg = (int)(b >> 63), up; /* up: the magnitude steps up by one */
    switch (op) {
    case AM_FLOOR: up = neg && frac; break;
    case AM_CEIL: up = !neg && frac; break;
    case AM_ROUND: up = frac >= (unit >> 1); break;
    default: up = 0;
    }
    return am_d(up ? t + unit : t);
}

static inline float am_round_f(int op, unsigned b)
{
    int e = (int)(b >> 23) & 0xff;
    if (e < 0x7f)
        return (float)am_small(op, (int)(b >> 31), (b << 1) == 0, e == 0x7e);
    float x = am_f(b);
    if (e >= 0x96)
        return x;
    return (float)am_step(op, am_fintrz(x), x);
}

#endif
