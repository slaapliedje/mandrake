/* segfind TASKADDR: read-only; prints the code segments of a CLI process's loaded command, so a
 * crash PC can be turned into an offset in the executable. */
#include <exec/types.h>
#include <dos/dosextens.h>
#include <proto/exec.h>
#include <proto/dos.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    struct Process *p;
    struct CommandLineInterface *cli;
    BPTR seg;
    int n = 0;
    if (argc < 2)
        return 5;
    p = (struct Process *)strtoul(argv[1], NULL, 16);
    Forbid();
    printf("task %08lx name %s type %d\n", (unsigned long)p,
           p->pr_Task.tc_Node.ln_Name ? p->pr_Task.tc_Node.ln_Name : "?", p->pr_Task.tc_Node.ln_Type);
    cli = (struct CommandLineInterface *)BADDR(p->pr_CLI);
    seg = cli ? cli->cli_Module : 0;
    while (seg && n < 64) {
        ULONG *s = (ULONG *)BADDR(seg);
        printf("hunk %d at %08lx size %lu (code starts %08lx)\n", n, (unsigned long)s,
               (unsigned long)s[-1], (unsigned long)(s + 1));
        seg = (BPTR)s[0];
        n++;
    }
    Permit();
    return 0;
}
