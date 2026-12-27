#!/usr/bin/env python3
"""constcopy.py BINARY [MIN]: constants of MIN (64) bytes or more that the program copies to the stack.

rustc's GCC backend copies a `const` array to the stack each time it is indexed with a variable
(LLVM does not). In a hot loop that costs more than the look-up: declare such tables `static`.
Each line: call sites, size, address of the constant, first call site and the nearest symbol before
it (local functions have none, so it may name a neighbour). Texts of error messages show up too.
Needs m68k-amigaos-objdump and -nm in PATH (amiga/rust/env.sh)."""
import bisect, collections, re, subprocess, sys

binary, least = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 64


def run(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True, check=True).stdout.splitlines()


symbols = [l.split() for l in run('m68k-amigaos-nm', '-n', binary)]
symbols = [(int(p[0], 16), p[2]) for p in symbols if len(p) == 3 and p[1] in 'tT']
starts = [a for a, _ in symbols]
code = [p for p in (l.split('\t') for l in run('m68k-amigaos-objdump', '-d', binary)) if len(p) > 2]
code = [(p[0].strip(' :'), p[2]) for p in code]
sites = collections.defaultdict(list)
for i in range(len(code) - 4):
    size = re.match(r'pea ([0-9a-f]+) ', code[i][1])
    source = re.match(r'pea ([0-9a-f]{5,}) ', code[i + 1][1])
    if not size or not source or not least <= int(size[1], 16) <= 8192:
        continue
    for _, text in code[i + 2:i + 5]:
        if text.startswith('jsr'):
            if 'memcpy' in text or re.match(r'jsr \(a', text):
                sites[source[1], int(size[1], 16)].append(int(code[i][0], 16))
            break
for (source, size), at in sorted(sites.items(), key=lambda x: (-len(x[1]), -x[0][1])):
    near = symbols[bisect.bisect_right(starts, at[0]) - 1][1]
    print(f'{len(at)} x {size:5} bytes from {source} at {at[0]:x} {near[-70:]}')
