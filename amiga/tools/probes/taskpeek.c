/* taskpeek: where another program is, for one that hangs while the machine still answers.
 *
 *   taskpeek NAME [LONGS]
 *
 * Finds the tasks and CLI processes whose name or command contains NAME and prints each one's
 * state, signals, saved stack pointer, code segments and the top LONGS (default 512) longs of its
 * stack, those that point into its code marked with segment:offset. A task that is not running
 * keeps its registers there (exec's switch frame: PC, SR, d0-a6), so its PC is among the first.
 * tools/taskpeek.py turns the offsets into functions.
 * Everything is copied under Forbid and printed after.
 * Build: m68k-amigaos-gcc -O2 -m68060 -mhard-float -noixemul -fbbb=- -Wall -Wno-format
 *        -o taskpeek taskpeek.c
 */
#include <exec/execbase.h>
#include <exec/memory.h>
#include <exec/tasks.h>
#include <dos/dosextens.h>
#include <proto/exec.h>
#include <proto/dos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern struct ExecBase *SysBase;

#define MAXT 8
#define MAXSEG 16
#define MAXL 4096

struct Snap {
    struct Task *task;
    char name[64], cmd[96];
    UBYTE type, state;
    BYTE pri, idnest, tdnest;
    ULONG wait, recvd, sp, lower, upper;
    ULONG seg[MAXSEG], len[MAXSEG];
    int segs, longs;
    ULONG *stack;
};

static struct Snap snaps[MAXT];
static int count, want = 512;
static const char *key;

static int has(const char *s, int n)
{
    int k = strlen(key), i;
    for (i = 0; i + k <= n; i++)
        if (!strncmp(s + i, key, k)) return 1;
    return 0;
}

static void look(struct Task *t)
{
    struct Snap *s = &snaps[count];
    const char *name = t->tc_Node.ln_Name ? t->tc_Node.ln_Name : "";
    BPTR seg = 0;
    if (count >= MAXT || t == SysBase->ThisTask) return;
    s->cmd[0] = 0;
    if (t->tc_Node.ln_Type == NT_PROCESS) {
        struct Process *p = (struct Process *)t;
        struct CommandLineInterface *c = BADDR(p->pr_CLI);
        if (c) {
            UBYTE *b = BADDR(c->cli_CommandName);
            if (b) { int n = b[0] > 95 ? 95 : b[0]; memcpy(s->cmd, b + 1, n); s->cmd[n] = 0; }
            seg = c->cli_Module;
        }
    }
    if (!has(name, strlen(name)) && !has(s->cmd, strlen(s->cmd))) return;
    strncpy(s->name, name, 63);
    s->task = t; s->type = t->tc_Node.ln_Type; s->state = t->tc_State; s->pri = t->tc_Node.ln_Pri;
    s->idnest = t->tc_IDNestCnt; s->tdnest = t->tc_TDNestCnt;
    s->wait = t->tc_SigWait; s->recvd = t->tc_SigRecvd;
    s->sp = (ULONG)t->tc_SPReg; s->lower = (ULONG)t->tc_SPLower; s->upper = (ULONG)t->tc_SPUpper;
    for (s->segs = 0; seg && s->segs < MAXSEG; s->segs++) {
        ULONG *p = BADDR(seg);
        s->seg[s->segs] = (ULONG)(p + 1);
        s->len[s->segs] = p[-1] - 8;
        seg = p[0];
    }
    s->longs = want;
    if (s->sp < s->upper && s->sp >= s->lower && s->sp + 4 * want > s->upper)
        s->longs = (s->upper - s->sp) / 4;
    if (s->sp & 1) s->longs = 0;
    if (s->longs) CopyMem((APTR)s->sp, s->stack, 4 * s->longs);
    count++;
}

static void list(struct List *l)
{
    struct Node *n;
    for (n = l->lh_Head; n->ln_Succ; n = n->ln_Succ) look((struct Task *)n);
}

int main(int argc, char **argv)
{
    int i, k, j;
    if (argc < 2) { printf("usage: taskpeek NAME [LONGS]\n"); return 5; }
    key = argv[1];
    if (argc > 2) want = atoi(argv[2]);
    if (want < 16) want = 16;
    if (want > MAXL) want = MAXL;
    for (i = 0; i < MAXT; i++)
        if (!(snaps[i].stack = AllocVec(4 * want, MEMF_ANY | MEMF_CLEAR))) return 20;
    /* The lists change under interrupts too (Signal), so Disable, briefly. */
    Disable();
    list(&SysBase->TaskReady);
    list(&SysBase->TaskWait);
    Enable();
    printf("dispatches %lu, idle %lu\n", SysBase->DispCount, SysBase->IdleCount);
    for (i = 0; i < count; i++) {
        struct Snap *s = &snaps[i];
        printf("task %08lx \"%s\" command \"%s\" type %d state %d (3 ready, 4 waiting) pri %d "
               "idnest %d tdnest %d\n  waits %08lx has %08lx sp %08lx stack %08lx..%08lx\n",
               (ULONG)s->task, s->name, s->cmd, s->type, s->state, s->pri, s->idnest, s->tdnest,
               s->wait, s->recvd, s->sp, s->lower, s->upper);
        for (k = 0; k < s->segs; k++) printf("  segment %d: %08lx size %lu\n", k, s->seg[k], s->len[k]);
        for (j = 0; j < s->longs; j++) {
            /* Return addresses lie at any even address. */
            ULONG v = s->stack[j], h = j ? (s->stack[j - 1] << 16) | (v >> 16) : 0;
            if (j < 40) printf("  +%04x %08lx\n", 4 * j, v);
            for (k = 0; k < s->segs; k++) {
                if (v - s->seg[k] < s->len[k] && !(v & 1))
                    printf("  +%04x code %d:%06lx\n", 4 * j, k, v - s->seg[k]);
                if (j && h - s->seg[k] < s->len[k] && !(h & 1))
                    printf("  +%04x code %d:%06lx\n", 4 * j - 2, k, h - s->seg[k]);
            }
        }
    }
    if (!count) printf("no task has \"%s\" in its name\n", key);
    for (i = 0; i < MAXT; i++) FreeVec(snaps[i].stack);
    return 0;
}
