#!/usr/bin/env python3
"""Names the code offsets in taskpeek's output (tools/probes/taskpeek.c).

    taskpeek.py OUTPUT BINARY RUST.O

BINARY is the unstripped program that hung, RUST.O the one its link kept (AMIGA_LINK_KEEP=1).
The first code offset is usually the PC; later ones are return addresses, or stale values left on
the stack by earlier calls: only those just after a call instruction are marked "call".
"""
import bisect, os, re, subprocess, sys

HOME = os.path.expanduser('~/dev/toolchains/')
TC = HOME + 'amigaos/bin/m68k-amigaos-'
FILT = HOME + 'rust-m68k/gccjit/install/bin/m68k-linux-gnu-c++filt'

def nm(tool, path):
    out = []
    for line in subprocess.run([tool, '-n', path], capture_output=True, text=True).stdout.splitlines():
        p = line.split(' ', 2)
        if len(p) == 3 and p[0] and p[1] in 'tTwW':
            out.append((int(p[0], 16), p[2].removeprefix('_')))
    return out

out, binary, rust_o = sys.argv[1:4]
raw = nm(TC + 'nm', binary)
ro = nm(HOME + 'amigaos-gcc16/bin/m68k-amigaos-nm', rust_o)
b, r = {n: a for a, n in raw}, {n: a for a, n in ro}
key = '__amiga_rust_main' if '__amiga_rust_main' in r else 'main'
key_b = key if key in b else key.removeprefix('_')
shift = b[key_b] - r[key]
lo, hi = shift, shift + max(a for a, _ in ro)
syms = sorted([(a, n) for a, n in raw if not lo <= a < hi] + [(a + shift, n) for a, n in ro])
names = subprocess.run([FILT], input='\n'.join(n for _, n in syms), capture_output=True, text=True).stdout.splitlines()
names = [re.sub(r'\[[0-9a-f]{16}\]', '', n) for n in names]
addrs = [a for a, _ in syms]

def is_call(off):
    d = subprocess.run([TC + 'objdump', '-d', '--start-address=%d' % (off - 6), '--stop-address=%d' % off, binary],
                       capture_output=True, text=True).stdout
    return bool(re.search(r'\t(jsr|bsr)', d))

for line in open(out, errors='replace'):
    line = line.rstrip('\n')
    m = re.search(r'code 0:([0-9a-f]+)', line)
    if m:
        off = int(m[1], 16)
        i = bisect.bisect_right(addrs, off) - 1
        line += '  %s%s+0x%x' % ('call ' if is_call(off) else '', names[i][:130], off - addrs[i])
    print(line)
