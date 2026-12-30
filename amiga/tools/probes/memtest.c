/* memtest SECONDS [LOG]: fills most of the free fast RAM with patterns, reads it back and reports
 * every wrong word, for a V4 that may have memory or bus errors. Opens no screen and uses no
 * SAGA registers. A wrong word is read again after the caches have been displaced, which tells a
 * bad read (now right) from a bad cell or write (still wrong). Break (C) stops it.
 * Build: m68k-amigaos-gcc -O2 -m68060 -mhard-float -noixemul -fbbb=- -o memtest memtest.c */
#include <stdio.h>
#include <stdlib.h>
#include <exec/memory.h>
#include <dos/dos.h>
#include <proto/exec.h>
#include <proto/dos.h>

/* ULONG is unsigned int here, the same 32 bits as the long that %lx names. */
#pragma GCC diagnostic ignored "-Wformat"

#define CHUNK (32UL << 20)
#define KEEP (64UL << 20)
#define MAXCH 32

/* libnix would end the program at Break inside a printf, without the FreeMem below. */
void __chkabort(void) {}

extern int __argc;
extern char **__argv;

static ULONG *ch[MAXCH];
static int nch;
static ULONG errors, reads_bad, cells_bad, shown;
static const char *logname;

static ULONG seconds(void)
{
    struct DateStamp d;
    DateStamp(&d);
    return d.ds_Days * 86400UL + d.ds_Minute * 60UL + d.ds_Tick / 50;
}

static void say(const char *s)
{
    fputs(s, stdout);
    fflush(stdout);
    if (logname) {
        FILE *f = fopen(logname, "a");
        if (f) {
            fputs(s, f);
            fclose(f);
        }
    }
}

/* Read 1 MB elsewhere, so the next read of the wrong word comes from memory. */
static void displace(int c)
{
    volatile ULONG *p = ch[(c + 1) % nch];
    ULONG i;
    for (i = 0; i < (1UL << 18); i += 4)
        (void)p[i];
}

static void wrong(int c, ULONG i, ULONG got, ULONG want, const char *what, int pass)
{
    ULONG again;
    char b[200];
    errors++;
    displace(c);
    again = ((volatile ULONG *)ch[c])[i];
    if (again == want)
        reads_bad++;
    else
        cells_bad++;
    if (shown < 40) {
        shown++;
        sprintf(b, "WRONG pass %d %s at %08lx: got %08lx want %08lx xor %08lx, again %08lx (%s)\n",
                pass, what, (ULONG)&ch[c][i], got, want, got ^ want, again,
                again == want ? "bad read" : "stays wrong");
        say(b);
    }
}

static int stop(ULONG end)
{
    return (SetSignal(0, 0) & SIGBREAKF_CTRL_C) || seconds() >= end;
}

#define WORDS (CHUNK / 4)
#define STEP(x) ((x) ^= (x) << 13, (x) ^= (x) >> 17, (x) ^= (x) << 5)

int main(void)
{
    ULONG secs = __argc > 1 ? strtoul(__argv[1], 0, 10) : 60;
    ULONG start = seconds(), end = start + secs, i;
    int c, pass = 0;
    char b[200];

    if (__argc > 2)
        logname = __argv[2];
    SetTaskPri(FindTask(0), -1);
    while (nch < MAXCH && AvailMem(MEMF_FAST) > KEEP + CHUNK) {
        ULONG *p = AllocMem(CHUNK, MEMF_FAST);
        if (!p)
            break;
        ch[nch++] = p;
    }
    if (nch < 2) {
        say("not enough memory\n");
        if (nch)
            FreeMem(ch[0], CHUNK);
        return 10;
    }
    sprintf(b, "memtest: %d blocks of 32 MB, %08lx to %08lx, %lu s\n", nch, (ULONG)ch[0],
            (ULONG)ch[nch - 1], secs);
    say(b);

    while (!stop(end)) {
        static const char *const names[4] = { "fixed", "address", "random", "copy" };
        static const ULONG fixed[6] = { 0, 0xFFFFFFFF, 0xAAAAAAAA, 0x55555555, 0x00FF00FF, 0xFF00FF00 };
        int kind = pass & 3;
        ULONG v = fixed[(pass >> 2) % 6], inv = (pass & 4) ? 0xFFFFFFFF : 0;
        ULONG seed = 0x9E3779B9UL * (pass + 1) | 1;

        for (c = 0; c < nch; c++) {
            ULONG *p = ch[c], x = seed + c * 2;
            if (kind == 0)
                for (i = 0; i < WORDS; i++)
                    p[i] = v;
            else if (kind == 1)
                for (i = 0; i < WORDS; i++)
                    p[i] = (ULONG)&p[i] ^ inv;
            else if (kind == 2 || c == 0)
                for (i = 0; i < WORDS; i++) {
                    STEP(x);
                    p[i] = x;
                }
            else
                CopyMem(ch[c - 1], p, CHUNK); /* an error is carried along the chain */
        }
        for (c = 0; c < nch; c++) {
            ULONG *p = ch[c], x = kind == 3 ? seed : seed + c * 2;
            for (i = 0; i < WORDS; i++) {
                ULONG want, got = p[i];
                if (kind == 0)
                    want = v;
                else if (kind == 1)
                    want = (ULONG)&p[i] ^ inv;
                else {
                    STEP(x);
                    want = x;
                }
                if (got != want)
                    wrong(c, i, got, want, names[kind], pass);
            }
        }
        pass++;
        if (pass % 16 == 0) {
            sprintf(b, "%lu s: %d passes, %lu wrong\n", seconds() - start, pass, errors);
            say(b);
        }
    }
    sprintf(b, "done: %lu s, %d passes over %d MB, %lu wrong (%lu bad reads, %lu stay wrong)\n",
            seconds() - start, pass, nch * 32, errors, reads_bad, cells_bad);
    say(b);
    for (c = 0; c < nch; c++)
        FreeMem(ch[c], CHUNK);
    return errors ? 5 : 0;
}
