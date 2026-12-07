/* scrtest: m2view's start-up steps one at a time, printed and flushed (no Maggie, no SAGA
 * writes): the EClock, the mode lookup, opening and closing a 640x480 16-bit screen. */
#include <exec/types.h>
#include <devices/timer.h>
#include <intuition/intuition.h>
#include <intuition/screens.h>
#include <graphics/modeid.h>
#include <graphics/displayinfo.h>
#include <proto/exec.h>
#include <proto/dos.h>
#include <proto/intuition.h>
#include <proto/graphics.h>
#include <proto/timer.h>
#include <stdio.h>
#include <string.h>

struct IntuitionBase *IntuitionBase;
struct GfxBase *GfxBase;
struct Device *TimerBase;

#define STEP(...) do { printf(__VA_ARGS__); fflush(stdout); } while (0)

int main(void)
{
    struct timerequest tr;
    struct EClockVal ev;
    ULONG mode, freq;
    struct Screen *s;
    memset(&tr, 0, sizeof tr);
    STEP("open timer.device ECLOCK: ");
    if (OpenDevice((CONST_STRPTR)TIMERNAME, UNIT_ECLOCK, (struct IORequest *)&tr, 0)) {
        STEP("failed\n");
        return 10;
    }
    TimerBase = tr.tr_node.io_Device;
    freq = ReadEClock(&ev);
    STEP("freq %lu hi %lu lo %lu\n", (unsigned long)freq, (unsigned long)ev.ev_hi, (unsigned long)ev.ev_lo);
    freq = ReadEClock(&ev);
    STEP("again freq %lu\n", (unsigned long)freq);
    CloseDevice((struct IORequest *)&tr);
    IntuitionBase = (struct IntuitionBase *)OpenLibrary((CONST_STRPTR)"intuition.library", 39);
    GfxBase = (struct GfxBase *)OpenLibrary((CONST_STRPTR)"graphics.library", 39);
    STEP("libs %p %p\n", (void *)IntuitionBase, (void *)GfxBase);
    if (!IntuitionBase || !GfxBase)
        return 10;
    mode = BestModeID(BIDTAG_NominalWidth, 640, BIDTAG_NominalHeight, 480, BIDTAG_Depth, 16, TAG_DONE);
    STEP("BestModeID %08lx\n", (unsigned long)mode);
    if (mode == (ULONG)INVALID_ID)
        return 10;
    STEP("OpenScreenTags...\n");
    s = OpenScreenTags(NULL, SA_DisplayID, mode, SA_Depth, 16, SA_Width, 640, SA_Height, 480,
                       SA_ShowTitle, FALSE, SA_Quiet, TRUE, SA_Type, CUSTOMSCREEN, TAG_DONE);
    STEP("screen %p", (void *)s);
    if (s)
        STEP(" %dx%d plane0 %p saga %08lx\n", s->Width, s->Height, (void *)s->BitMap.Planes[0],
             (unsigned long)*(volatile ULONG *)0xDFE1EC);
    else
        STEP("\n");
    Delay(100);
    if (s)
        CloseScreen(s);
    STEP("closed\n");
    CloseLibrary((struct Library *)GfxBase);
    CloseLibrary((struct Library *)IntuitionBase);
    return 0;
}
