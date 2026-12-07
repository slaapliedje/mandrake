/* The V4 display of m2view: a 16-bit screen whose picture comes from three buffers of our own,
 * shown by writing SAGA's display pointer ($DFF1EC, read back at $DFE1EC; it latches at the next
 * vertical blank). P96 screen buffers flicker on vampiregfx (vampire-v4-dev skill, "Screens").
 * Input: Esc or F10 quits; the files RAM:m2quit and RAM:m2shot (deleted when seen) ask for a quit
 * and a screenshot, for remote runs. */
#include <exec/memory.h>
#include <intuition/intuition.h>
#include <intuition/screens.h>
#include <graphics/modeid.h>
#include <graphics/displayinfo.h>
#include <proto/exec.h>
#include <proto/intuition.h>
#include <proto/graphics.h>
#include <stdio.h>

#define SAGA_PTR ((volatile ULONG *)0xDFF1EC)
#define SAGA_PTR_R ((volatile ULONG *)0xDFE1EC)
#define NBUF 3

struct IntuitionBase *IntuitionBase;
struct GfxBase *GfxBase;
static struct Screen *scr;
static struct Window *win;
static UBYTE *mem;
static UWORD *buf[NBUF];
static UWORD *blank;
static ULONG old_ptr;
static int back, polls;

void v4_screen_close(void);

/* 0 when open; < 0 for the step that failed. mode 0: the best 16-bit mode of w x h. */
int v4_screen_open(int w, int h, unsigned long mode)
{
    IntuitionBase = (struct IntuitionBase *)OpenLibrary((CONST_STRPTR)"intuition.library", 39);
    GfxBase = (struct GfxBase *)OpenLibrary((CONST_STRPTR)"graphics.library", 39);
    if (!IntuitionBase || !GfxBase)
        return -1;
    if (!mode)
        mode = BestModeID(BIDTAG_NominalWidth, w, BIDTAG_NominalHeight, h, BIDTAG_Depth, 16, TAG_DONE);
    if (mode == (unsigned long)INVALID_ID)
        return -2;
    scr = OpenScreenTags(NULL, SA_DisplayID, mode, SA_Depth, 16, SA_Width, w, SA_Height, h,
                         SA_ShowTitle, FALSE, SA_Quiet, TRUE, SA_Type, CUSTOMSCREEN, TAG_DONE);
    if (!scr)
        return -3;
    if (scr->Width != w || scr->Height != h) {
        v4_screen_close();
        return -4;
    }
    win = OpenWindowTags(NULL, WA_CustomScreen, (ULONG)scr, WA_Width, w, WA_Height, h,
                         WA_Flags, WFLG_ACTIVATE | WFLG_RMBTRAP | WFLG_BACKDROP | WFLG_BORDERLESS,
                         WA_IDCMP, IDCMP_RAWKEY, TAG_DONE);
    if (win) {
        blank = (UWORD *)AllocVec(6 * sizeof(UWORD), MEMF_CHIP | MEMF_CLEAR);
        if (blank)
            SetPointer(win, blank, 1, 16, 0, 0);
    }
    ULONG size = ((ULONG)w * 2 * h + 63) & ~63UL;
    mem = (UBYTE *)AllocVec(size * NBUF + 64, MEMF_ANY | MEMF_CLEAR);
    if (!mem) {
        v4_screen_close();
        return -5;
    }
    for (int i = 0; i < NBUF; i++)
        buf[i] = (UWORD *)((((ULONG)mem + 63) & ~63UL) + i * size);
    old_ptr = *SAGA_PTR_R;
    *SAGA_PTR = (ULONG)buf[NBUF - 1];
    back = 0;
    return 0;
}

/* The buffer to draw the next frame into (not shown, not waiting to be shown). */
UWORD *v4_screen_back(void) { return buf[back]; }

/* Show the back buffer from the next vertical blank; only while our screen is in front. */
void v4_screen_show(void)
{
    if (IntuitionBase->FirstScreen == scr)
        *SAGA_PTR = (ULONG)buf[back];
    back = (back + 1) % NBUF;
}

/* Bit 0: quit asked for; bit 1: a screenshot asked for. */
unsigned long v4_screen_poll(void)
{
    unsigned long r = 0;
    struct IntuiMessage *m;
    while (win && (m = (struct IntuiMessage *)GetMsg(win->UserPort))) {
        if (m->Class == IDCMP_RAWKEY && !(m->Code & 0x80) && (m->Code == 0x45 || m->Code == 0x59))
            r |= 1;
        ReplyMsg((struct Message *)m);
    }
    if (++polls % 15 == 0) {
        if (remove("RAM:m2quit") == 0)
            r |= 1;
        if (remove("RAM:m2shot") == 0)
            r |= 2;
    }
    return r;
}

void v4_screen_close(void)
{
    if (old_ptr) {
        *SAGA_PTR = old_ptr;
        WaitTOF();
        WaitTOF();
        old_ptr = 0;
    }
    if (win) {
        ClearPointer(win);
        CloseWindow(win);
        win = NULL;
    }
    if (scr) {
        CloseScreen(scr);
        scr = NULL;
    }
    if (blank) {
        FreeVec(blank);
        blank = NULL;
    }
    if (mem) {
        FreeVec(mem);
        mem = NULL;
    }
    if (GfxBase)
        CloseLibrary((struct Library *)GfxBase);
    if (IntuitionBase)
        CloseLibrary((struct Library *)IntuitionBase);
    GfxBase = NULL;
    IntuitionBase = NULL;
}
