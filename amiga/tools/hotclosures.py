#!/usr/bin/env python3
"""Do hot-order.txt's numbered closures still name the functions they were taken from?

    hotclosures.py RUST.O NM [--write]

rustc numbers the closures of a function (`run`'s are `...6m2view3runs1J_0...`), so one closure
added or removed in m2view's `run` renames all that follow it. The entries of hot-order.txt then
match other functions, and hot ones land among the cold code: 22da lost 0.7 fps that way with
nothing reported. This compares each such entry's size with the one in hot-closures.txt and exits
with 1 when one is missing or is off by more than a quarter. m68k-amigaos-link runs it.

If it fails: write the new code without a closure in `run` (a method, a loop), or move the numbers
in hot-order.txt to the closures' new ones. If only a closure's own code has changed, or
hot-order.txt has been made anew: --write.
"""
import os
import re
import subprocess
import sys

RUST = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'rust')
KEPT = os.path.join(RUST, 'hot-closures.txt')

obj, nm = sys.argv[1:3]
syms = []
for line in subprocess.run([nm, '-n', obj], capture_output=True, text=True, check=True).stdout.splitlines():
    w = line.split()
    if len(w) == 3 and w[1] in 'tT':
        syms.append((int(w[0], 16), w[2]))
if not any('_6m2view3run' in n for _, n in syms):
    sys.exit(0)  # another program
starts = sorted({a for a, _ in syms})
after = dict(zip(starts, starts[1:]))
size = {n.lstrip('_'): after.get(a, a) - a for a, n in syms}

now = {}
with open(os.path.join(RUST, 'hot-order.txt')) as f:
    for line in f:
        entry = line.strip()
        if not re.search(r'NCNvCs\*_6m2view3runs[0-9A-Za-z]*_0', entry):
            continue
        pattern = re.escape(entry.removeprefix('.text._')).replace(r'\*', r'\w*')
        found = [s for n, s in size.items() if re.fullmatch(pattern, n)]
        now[entry] = max(found, default=0)

if '--write' in sys.argv:
    with open(KEPT, 'w') as f:
        f.writelines(f'{s} {e}\n' for e, s in now.items())
    sys.exit(0)
with open(KEPT) as f:
    kept = {e: int(s) for s, e in (line.split() for line in f)}
bad = [(e, kept.get(e), s) for e, s in now.items()
       if e not in kept or s == 0 or abs(s - kept[e]) * 4 > kept[e]]
for e, was, s in bad:
    print(f'{e}: {was} bytes when listed, {s} now')
sys.exit(1 if bad else 0)
