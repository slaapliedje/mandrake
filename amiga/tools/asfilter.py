#!/usr/bin/env python3
"""asfilter.py: improve GCC's 68k assembly on its way to the assembler (m68k-linux syntax).

Reads assembly on stdin, writes it to stdout without `addq.l #N,%aX` directly undone by
`subq.l #N,%aX` (or the other way round): GCC 17's m68k backend leaves these between the moves of a
structure copy. Address registers set no flags. Hand-written code (between #APP and #NO_APP) is not
touched. `--stats` counts to stderr.

The assembler GCC calls has a fixed path, so the real one is wrapped there (amiga/rust/cg-gcc);
env.sh names this file in AMIGA_AS_FILTER, and AMIGA_AS_FILTER=off builds without it."""
import re
import sys

QUICK = re.compile(r'\t(addq|subq)\.l #(\d),%(a[0-6])$')


def filtered(lines):
    """The lines left, and how many undone pairs went."""
    out, app, undone = [], False, 0
    for l in lines:
        if l.startswith('#APP'):
            app = True
        elif l.startswith('#NO_APP'):
            app = False
        m = None if app else QUICK.match(l)
        p = QUICK.match(out[-1]) if m and out else None
        if p and p[1] != m[1] and p.groups()[1:] == m.groups()[1:]:
            out.pop()
            undone += 1
        else:
            out.append(l)
    return out, undone


if __name__ == '__main__':
    sys.stdin.reconfigure(encoding='latin-1')
    sys.stdout.reconfigure(encoding='latin-1')
    lines, undone = filtered(sys.stdin.read().split('\n'))
    sys.stdout.write('\n'.join(lines))
    if '--stats' in sys.argv:
        print('undone steps %d' % undone, file=sys.stderr)
