/* scrgrab: read-only remote look at a V4's display. Lists Intuition's screens and their windows
 * (a requester shows up by title), and copies the frame SAGA is showing to a file.
 *   scrgrab OUTFILE [W H BYTES_PER_PIXEL]
 * Without a size it takes the front screen's. Writes a header line "W H BPP GFXMODE ADDR\n". */
#include <exec/types.h>
#include <intuition/intuitionbase.h>
#include <intuition/screens.h>
#include <proto/exec.h>
#include <proto/dos.h>
#include <proto/intuition.h>
#include <stdio.h>
#include <stdlib.h>

struct IntuitionBase *IntuitionBase;

int main(int argc, char **argv)
{
    ULONG addr = *(volatile ULONG *)0xDFE1EC;
    UWORD gfx = *(volatile UWORD *)0xDFE1F4;
    UWORD modulo = *(volatile UWORD *)0xDFE1E6;
    int w = 0, h = 0, bpp = 2;
    FILE *f;
    ULONG lock;
    struct Screen *s;
    IntuitionBase = (struct IntuitionBase *)OpenLibrary((CONST_STRPTR)"intuition.library", 36);
    if (!IntuitionBase)
        return 20;
    printf("SAGA display %08lx gfxmode %04x modulo %u\n", (unsigned long)addr, gfx, modulo);
    lock = LockIBase(0);
    for (s = IntuitionBase->FirstScreen; s; s = s->NextScreen) {
        struct Window *win;
        printf("screen \"%s\" %dx%d depth %d bitmap plane0 %08lx%s\n",
               s->Title ? (char *)s->Title : "", s->Width, s->Height, s->BitMap.Depth,
               (unsigned long)s->BitMap.Planes[0],
               s == IntuitionBase->FirstScreen ? " (front)" : "");
        for (win = s->FirstWindow; win; win = win->NextWindow)
            printf("  window \"%s\" %dx%d at %d,%d\n", win->Title ? (char *)win->Title : "",
                   win->Width, win->Height, win->LeftEdge, win->TopEdge);
        if (s == IntuitionBase->FirstScreen) {
            w = s->Width;
            h = s->Height;
        }
    }
    UnlockIBase(lock);
    if (argc >= 5) {
        w = atoi(argv[2]);
        h = atoi(argv[3]);
        bpp = atoi(argv[4]);
    }
    if (argc < 2 || !addr || w <= 0 || h <= 0 || w > 1920 || h > 1200)
        return 0;
    f = fopen(argv[1], "wb");
    if (!f)
        return 10;
    fprintf(f, "%d %d %d %04x %08lx\n", w, h, bpp, gfx, (unsigned long)addr);
    {
        int y;
        const UBYTE *p = (const UBYTE *)addr;
        for (y = 0; y < h; y++)
            fwrite(p + (ULONG)y * (w * bpp + modulo), 1, w * bpp, f);
    }
    fclose(f);
    printf("wrote %dx%d x%d\n", w, h, bpp);
    CloseLibrary((struct Library *)IntuitionBase);
    return 0;
}
