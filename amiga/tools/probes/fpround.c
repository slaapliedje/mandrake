/* Do the 68040-style single-precision FPU forms round their result to single on the 68080?
 * a = 1 + 2^-20 (exact in single); a*a = 1 + 2^-19 + 2^-40 exactly. Rounded to single it is
 * 1 + 2^-19. Subtract 1 + 2^-19 in extended precision: 0 if rounded, 2^-40 if not. */
#include <stdio.h>
static double probe(int which)
{
    double r;
    float a = 1.0f + 1.0f / 1048576.0f;
    float b = 1.0f + 1.0f / 524288.0f;
    switch (which) {
    case 0: __asm__ volatile("fmove.s %1,%%fp0\n\tfsmul.x %%fp0,%%fp0\n\tfsub.s %2,%%fp0\n\tfmove.d %%fp0,%0" : "=m"(r) : "m"(a), "m"(b) : "fp0"); break;
    case 1: __asm__ volatile("fmove.s %1,%%fp0\n\tfsglmul.x %%fp0,%%fp0\n\tfsub.s %2,%%fp0\n\tfmove.d %%fp0,%0" : "=m"(r) : "m"(a), "m"(b) : "fp0"); break;
    case 2: __asm__ volatile("fmove.s %1,%%fp0\n\tfmul.x %%fp0,%%fp0\n\tfsub.s %2,%%fp0\n\tfmove.d %%fp0,%0" : "=m"(r) : "m"(a), "m"(b) : "fp0"); break;
    case 3: /* fsadd: (1 + 2^-20) + 2^-40 */ {
        float c = 1.0f / 1099511627776.0f;
        __asm__ volatile("fmove.s %1,%%fp0\n\tfsadd.s %2,%%fp0\n\tfsub.s %1,%%fp0\n\tfmove.d %%fp0,%0" : "=m"(r) : "m"(a), "m"(c) : "fp0"); break; }
    case 4: /* fsdiv: 1 / 3 in single, then minus single(1/3) */ {
        float one = 1.0f, three = 3.0f, third = 1.0f / 3.0f;
        __asm__ volatile("fmove.s %1,%%fp0\n\tfsdiv.s %2,%%fp0\n\tfsub.s %3,%%fp0\n\tfmove.d %%fp0,%0" : "=m"(r) : "m"(one), "m"(three), "m"(third) : "fp0"); break; }
    case 5: /* fsmove: extended 1 + 2^-40 through fsmove, minus 1 */ {
        float one = 1.0f, c = 1.0f / 1099511627776.0f;
        __asm__ volatile("fmove.s %1,%%fp0\n\tfadd.s %2,%%fp0\n\tfsmove.x %%fp0,%%fp1\n\tfsub.s %1,%%fp1\n\tfmove.d %%fp1,%0" : "=m"(r) : "m"(one), "m"(c) : "fp0", "fp1"); break; }
    }
    return r;
}
int main(void)
{
    const char *n[] = { "fsmul", "fsglmul", "fmul (extended, reference)", "fsadd", "fsdiv", "fsmove" };
    printf("== single-precision rounding of the 68040 FPU forms (0 = rounded to single)\n");
    for (int i = 0; i < 6; i++) {
        double r = probe(i);
        printf("  %-28s residue %s%g (2^%d)\n", n[i], r < 0 ? "-" : "", r < 0 ? -r : r, r == 0 ? 0 : (int)__builtin_logb(r < 0 ? -r : r));
    }
    return 0;
}
