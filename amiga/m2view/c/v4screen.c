/* The V4 display of m2view: a 16-bit screen whose picture comes from the program's own frame
 * buffers (64-byte aligned, any RAM), shown by writing SAGA's display pointer ($DFF1EC, read back at $DFE1EC; it latches at the next
 * vertical blank). P96 screen buffers flicker on vampiregfx (vampire-v4-dev skill, "Screens").
 * Input: Esc or F10 quits; the files RAM:m2quit and RAM:m2shot (deleted when seen) ask for a quit
 * and a screenshot, for remote runs. Keys (raw codes), pointer moves and buttons are queued for
 * v4_screen_event. */
#include <exec/memory.h>
#include <devices/inputevent.h>
#include <intuition/intuition.h>
#include <intuition/screens.h>
#include <graphics/modeid.h>
#include <graphics/displayinfo.h>
#include <proto/exec.h>
#include <proto/dos.h>
#include <proto/intuition.h>
#include <proto/graphics.h>
#include <stdio.h>

#define SAGA_PTR ((volatile ULONG *)0xDFF1EC)
#define SAGA_PTR_R ((volatile ULONG *)0xDFE1EC)

struct IntuitionBase *IntuitionBase;
struct GfxBase *GfxBase;
static struct Screen *scr;
static struct Window *win;
static UWORD *blank;
static ULONG old_ptr;
static int polls;
/* The USB mouse wheel's counter (SAGA $DFF212, bits 0-7, signed): its last value, once read. */
static UBYTE wheel_last;
static int wheel_seen;

/* kind: 1 key down, 2 key up (code = raw key), 3 pointer moved, 4 button down, 5 button up
 * (code 0 left, 1 right, 2 middle); x, y: the pointer in screen pixels. */
struct v4_event {
    UBYTE kind, code;
    WORD x, y;
};
#define EVENTS 128
static struct v4_event events[EVENTS];
static int ev_head, ev_tail;

static void push_event(UBYTE kind, UBYTE code, WORD x, WORD y)
{
    int last = (ev_tail + EVENTS - 1) % EVENTS;
    /* Moves only matter for where the pointer ends: replace a queued move. */
    if (kind == 3 && ev_tail != ev_head && events[last].kind == 3) {
        events[last].x = x;
        events[last].y = y;
        return;
    }
    if ((ev_tail + 1) % EVENTS == ev_head)
        return; /* full: drop */
    events[ev_tail].kind = kind;
    events[ev_tail].code = code;
    events[ev_tail].x = x;
    events[ev_tail].y = y;
    ev_tail = (ev_tail + 1) % EVENTS;
}

/* The next queued event into *e: 1, or 0 when there is none. */
int v4_screen_event(struct v4_event *e)
{
    if (ev_head == ev_tail)
        return 0;
    *e = events[ev_head];
    ev_head = (ev_head + 1) % EVENTS;
    return 1;
}

void v4_screen_close(void);

/* 0 when open; < 0 for the step that failed. mode 0: the best 16-bit mode of w x h. first is
 * shown until the first v4_screen_show. */
int v4_screen_open(int w, int h, unsigned long mode, UWORD *first)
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
                         WA_ReportMouse, TRUE,
                         WA_IDCMP, IDCMP_RAWKEY | IDCMP_MOUSEMOVE | IDCMP_MOUSEBUTTONS, TAG_DONE);
    if (win) {
        blank = (UWORD *)AllocVec(6 * sizeof(UWORD), MEMF_CHIP | MEMF_CLEAR);
        if (blank)
            SetPointer(win, blank, 1, 16, 0, 0);
    }
    if ((ULONG)first & 63) {
        v4_screen_close();
        return -5;
    }
    old_ptr = *SAGA_PTR_R;
    *SAGA_PTR = (ULONG)first;
    return 0;
}

/* The game's pointer, once v4_screen_set_pointer has run: SAGA's 32x32 sprite (at $DFD000, two
 * bytes a pixel: colour index, then $FF opaque or $00 half see-through; written as longs, as word
 * or byte writes miss pixels) and its palette ($DFF3A8 index, then the colour at $DFF3AA). The
 * system is given a one-colour outline with the hot spot, so it places the sprite; the colour
 * image is written over what it uploads. */
static ULONG ptr_image[512];
static ULONG ptr_palette[255];
static UWORD ptr_mask[16];
static int ptr_set, ptr_colours, ptr_hot_x, ptr_hot_y;
static UWORD *ptr_shape; /* the outline in chip RAM while a screen shows it */

void v4_screen_set_pointer(const ULONG *image, const ULONG *palette, int colours, const UWORD *mask,
                           int hot_x, int hot_y)
{
    int i;
    for (i = 0; i < 512; i++)
        ptr_image[i] = image[i];
    ptr_colours = colours > 255 ? 255 : colours;
    for (i = 0; i < ptr_colours; i++)
        ptr_palette[i] = palette[i];
    for (i = 0; i < 16; i++)
        ptr_mask[i] = mask[i];
    ptr_hot_x = hot_x;
    ptr_hot_y = hot_y;
    ptr_set = 1;
}

static void saga_pointer_write(void)
{
    volatile ULONG *d = (volatile ULONG *)0xDFD000;
    int i;
    for (i = 0; i < 512; i++)
        d[i] = ptr_image[i];
    for (i = 0; i < ptr_colours; i++) {
        *(volatile UWORD *)0xDFF3A8 = (UWORD)(i + 1);
        *(volatile ULONG *)0xDFF3AA = ptr_palette[i];
    }
}

/* Pointer palette entries 1-3 back to the Workbench's pointer colours (its colour map 17-19). */
static void saga_pointer_restore(void)
{
    struct Screen *s = LockPubScreen(NULL);
    ULONG t[9];
    int i;
    if (!s)
        return;
    GetRGB32(s->ViewPort.ColorMap, 17, 3, t);
    for (i = 0; i < 3; i++) {
        *(volatile UWORD *)0xDFF3A8 = (UWORD)(i + 1);
        *(volatile ULONG *)0xDFF3AA =
            ((t[i * 3] >> 24) << 16) | ((t[i * 3 + 1] >> 24) << 8) | (t[i * 3 + 2] >> 24);
    }
    UnlockPubScreen(NULL, s);
}

/* Show the pointer (visible) or hide it. */
void v4_screen_pointer(int visible)
{
    int i;
    if (!win)
        return;
    if (visible && ptr_set && !ptr_shape) {
        ptr_shape = (UWORD *)AllocVec((2 + 16 * 2 + 2) * sizeof(UWORD), MEMF_CHIP | MEMF_CLEAR);
        if (ptr_shape)
            for (i = 0; i < 16; i++)
                ptr_shape[2 + 2 * i] = ptr_mask[i];
    }
    if (visible && ptr_shape) {
        SetPointer(win, ptr_shape, 16, 16, -ptr_hot_x, -ptr_hot_y);
        WaitTOF();
        saga_pointer_write();
    } else if (visible)
        ClearPointer(win);
    else if (blank)
        SetPointer(win, blank, 1, 16, 0, 0);
}

/* Show a frame (64-byte aligned, w x h) from the next vertical blank; only while our screen is in
 * front. The caller keeps three frames, so the one it draws into next is never on display. */
void v4_screen_show(UWORD *frame)
{
    if (IntuitionBase->FirstScreen == scr && !((ULONG)frame & 63))
        *SAGA_PTR = (ULONG)frame;
}

/* Deletes a file; nonzero if it was there. Only the low word of DeleteFile's answer counts:
 * ApolloOS R9.9.21-beta leaves rubbish in the high one, so remove() says 0 for a missing file. */
static int deleted(const char *name) { return (WORD)DeleteFile((CONST_STRPTR)name) != 0; }

/* Bit 0: quit asked for (F10, RAM:m2quit); bit 1: a screenshot asked for; bit 2: Esc pressed. */
unsigned long v4_screen_poll(void)
{
    unsigned long r = 0;
    struct IntuiMessage *m;
    while (win && (m = (struct IntuiMessage *)GetMsg(win->UserPort))) {
        WORD x = m->MouseX, y = m->MouseY;
        UWORD code = m->Code;
        if (m->Class == IDCMP_RAWKEY) {
            if (!(code & 0x80) && code == 0x59)
                r |= 1;
            if (!(code & 0x80) && code == 0x45)
                r |= 4;
            /* Key codes are below 0x78 (higher ones are not keys); skip auto-repeats. */
            if ((code & 0x7f) < 0x78 && !(m->Qualifier & IEQUALIFIER_REPEAT))
                push_event(code & 0x80 ? 2 : 1, code & 0x7f, x, y);
        } else if (m->Class == IDCMP_MOUSEMOVE) {
            push_event(3, 0, x, y);
        } else if (m->Class == IDCMP_MOUSEBUTTONS) {
            switch (code) {
            case SELECTDOWN: push_event(4, 0, x, y); break;
            case SELECTUP: push_event(5, 0, x, y); break;
            case MENUDOWN: push_event(4, 1, x, y); break;
            case MENUUP: push_event(5, 1, x, y); break;
            case MIDDLEDOWN: push_event(4, 2, x, y); break;
            case MIDDLEUP: push_event(5, 2, x, y); break;
            }
        }
        ReplyMsg((struct Message *)m);
    }
    /* The wheel: the counter's change since the last poll, as signed notches. Only while our
     * screen is in front (and only with SAGA: old_ptr was read from its display pointer). */
    if (old_ptr && win && IntuitionBase->FirstScreen == scr) {
        UBYTE w = (UBYTE)*(volatile UWORD *)0xDFF212;
        if (wheel_seen && w != wheel_last)
            push_event(6, (UBYTE)(w - wheel_last), win->MouseX, win->MouseY);
        wheel_last = w;
        wheel_seen = 1;
    } else
        wheel_seen = 0;
    if (++polls % 15 == 0) {
        if (deleted("RAM:m2quit"))
            r |= 1;
        if (deleted("RAM:m2shot"))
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
    if (ptr_shape) {
        saga_pointer_restore();
        FreeVec(ptr_shape);
        ptr_shape = NULL;
    }
    if (blank) {
        FreeVec(blank);
        blank = NULL;
    }
    if (GfxBase)
        CloseLibrary((struct Library *)GfxBase);
    if (IntuitionBase)
        CloseLibrary((struct Library *)IntuitionBase);
    GfxBase = NULL;
    IntuitionBase = NULL;
}
