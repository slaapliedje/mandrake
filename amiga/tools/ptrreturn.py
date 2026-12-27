#!/usr/bin/env python3
"""ptrreturn.py BINARY [OBJDUMP_DIR]: calls whose result the caller reads from a0 although the callee is C.

gcc (the C runtime) returns pointers in d0, Rust's m68k ABI reads them from a0: a C function declared
in Rust as returning a pointer yields whatever a0 held. Declare such functions as returning usize.
Checks calls to the runtime's functions (__amiga_*, v4_*): a0 read before it is written.
Prints each offender and exits with 1 if there are any."""
import re, subprocess, sys

objdump = '/m68k-amigaos-objdump' if len(sys.argv) > 2 else 'm68k-amigaos-objdump'
objdump = (sys.argv[2] if len(sys.argv) > 2 else '') + objdump
listing = subprocess.run([objdump, '-d', sys.argv[1]], capture_output=True, text=True, check=True).stdout
code = [(p[0].strip(' :'), p[2]) for p in (l.split('\t') for l in listing.splitlines()) if len(p) > 2]
A0 = re.compile(r'(?<![0-9a-z])a0(?![0-9a-z])')
bad = calls = 0
for i, (at, text) in enumerate(code):
    m = re.match(r'jsr .* _((?:__amiga_|v4_)\w+)$', text)
    if not m:
        continue
    calls += 1
    for _, t in code[i + 1:i + 9]:
        op, _, args = t.partition(' ')
        source, _, target = args.rpartition(',')
        if op[:3] in ('jsr', 'bsr', 'rts', 'bra', 'jmp') or t == 'suba.l a0,a0':
            break
        if op != 'pea' and A0.search(source) or A0.search(target) and target != 'a0' or op == 'tst.l' and args == 'a0':
            print(f'{at}: result of {m[1]} read from a0: {t}')
            bad += 1
            break
        if target == 'a0':
            break
print(f'{calls} calls to the C runtime, {bad} read a0')
sys.exit(bad > 0)
