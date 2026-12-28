/* vidregs: the display registers that can be read back (reads only), to compare a good picture
 * with a scrambled one. */
#include <stdio.h>
#define R16(a) (*(volatile unsigned short *)(a))
#define R32(a) (*(volatile unsigned long *)(a))
int main(void)
{
    printf("core %u board %04x\n", R16(0xDFF3EA), R16(0xDFF3FC));
    printf("gfxmode %04x modulo %04x pointer %08lx\n", R16(0xDFE1F4), R16(0xDFE1E6), R32(0xDFE1EC));
    printf("shift %04x bplcon0 %04x beamcon0 %04x fmode %04x\n", R16(0xDFF3EE), R16(0xDFE100),
           R16(0xDFE1DC), R16(0xDFE1FC));
    printf("diwstrt %04x diwstop %04x ddfstrt %04x ddfstop %04x dmacon %04x\n", R16(0xDFE08E),
           R16(0xDFE090), R16(0xDFE092), R16(0xDFE094), R16(0xDFF002));
    return 0;
}
