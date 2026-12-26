#!/usr/bin/env python3
"""Find GCC's bad reads of saved float registers (amiga/rust/bugs/caller-saves.md).

xfspill.py DISASSEMBLY: the output of `m68k-amigaos-objdump -d --no-show-raw-insn rust.o` (- for
standard input). `amiga/rust/m68k-amigaos-link` runs it on every link. A float register saved with `fmovex` fills 12 bytes;
a 4-byte read at +8 of them gets the low half of the mantissa. Only slots addressed from the
frame pointer are checked: offsets from sp move with every push. Exit code 1 if any is found.
"""
import re
import sys

SAVE = re.compile(r'fmovex %fp\d,a6@\((-?\d+)\)$')
functions, name = {}, None
source = sys.stdin if sys.argv[1] == '-' else open(sys.argv[1], errors='replace')
for line in source:
    if m := re.match(r'^[0-9a-f]+ <(.*)>:', line):
        name = m[1]
        functions[name] = []
    elif name and (m := re.match(r'^\s*([0-9a-f]+):\t(.*)', line)):
        functions[name].append((m[1], m[2].strip()))
found = 0
for name, code in functions.items():
    saves = {int(m[1]): at for at, text in code if (m := SAVE.match(text))}
    for at, text in code:
        for slot, saved in saves.items():
            if f'a6@({slot + 8}),' in text:
                found += 1
                print(f'{name}\n    saved at {saved}, read at {at}: {text}')
print(f'{found} bad reads')
sys.exit(found > 0)
