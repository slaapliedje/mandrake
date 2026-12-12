#!/usr/bin/env python3
"""Histogram of a pcsamp file by function, for an unstripped amigaos binary.

Copied from quake2-v4/tools for Rust programs: names are demangled (v0 and legacy) with
binutils 2.45's c++filt, and generic hashes are dropped; --crate groups by crate.

    pcsamp.py SAMPLES BINARY.debug [--skip SEC] [--last SEC] [--top N] [--hot N] [--bucket B]

--skip drops the first SEC seconds (loading), --last keeps only the final SEC seconds, --span keeps
only SEC seconds from there.
--dump FILE writes every kept sample's offset and function, one per line.
--hot N lists, for the N heaviest functions, their heaviest B-byte address buckets (default 32)
with the disassembly of each, which separates inlined code inside a big function.
Samples outside the program's segments are counted as "outside" (ROM, libraries, interrupts).
"""
import argparse, bisect, struct, subprocess, sys

import os, re
TC = os.path.expanduser('~/dev/toolchains/amigaos/bin/m68k-amigaos-')
FILT = os.path.expanduser('~/dev/toolchains/rust-m68k/gccjit/install/bin/m68k-linux-gnu-c++filt')

ap = argparse.ArgumentParser()
ap.add_argument('samples'); ap.add_argument('binary')
ap.add_argument('--skip', type=float, default=0.0)
ap.add_argument('--last', type=float, default=0.0)
ap.add_argument('--near', help='keep only samples within --radius samples of one in a function matching this regex')
ap.add_argument('--radius', type=int, default=40)
ap.add_argument('--span', type=float, default=0.0, help='keep only SEC seconds from where the window starts')
ap.add_argument('--top', type=int, default=30)
ap.add_argument('--hot', type=int, default=3)
ap.add_argument('--bucket', type=int, default=32)
ap.add_argument('--rust-o', help='rust.o kept by the linker (AMIGA_LINK_KEEP=1): its local symbols name functions the final link dropped')
ap.add_argument('--crate', action='store_true', help='also total the samples by crate')
ap.add_argument('--dump', help='write each kept sample as "OFFSET<tab>FUNCTION" (OFFSET in hunk 0, -1 outside the program) for further analysis')
o = ap.parse_args()

data = open(o.samples, 'rb').read()
magic, rate, n, nsegs = struct.unpack('>4I', data[:16])
if magic != 0x50435331: sys.exit('not a pcsamp file')
segs = [struct.unpack('>2I', data[16 + 8 * i: 24 + 8 * i]) for i in range(nsegs)]
pcs = struct.unpack('>%dI' % n, data[16 + 8 * nsegs: 16 + 8 * nsegs + 4 * n])
first = int(o.skip * rate)
if o.last: first = max(first, n - int(o.last * rate))
pcs = pcs[first:first + int(o.span * rate)] if o.span else pcs[first:]
print('%d samples at %d Hz (%.1f s), using %d (%.1f s) from %.1f s' % (n, rate, n / rate, len(pcs), len(pcs) / rate, first / rate))

# code symbols, hunk 0 relative (the map and nm agree: .text starts at 0)
syms = []
raw = []
def nm(tool, path):
    out = []
    for line in subprocess.run([tool, '-n', path], capture_output=True, text=True).stdout.splitlines():
        p = line.split(' ', 2)
        if len(p) == 3 and p[0] and p[1] in 'tTwW':
            out.append((int(p[0], 16), p[2][1:] if p[2].startswith('_') else p[2]))
    return out
raw = nm(TC + 'nm', o.binary)
if o.rust_o:
    # rust.o is ELF (gcc16 binutils); its .text sits inside hunk 0 at a fixed offset: find it by main.
    ro = nm(os.path.expanduser('~/dev/toolchains/amigaos-gcc16/bin/m68k-amigaos-nm'), o.rust_o)
    # The link renames rust.o's main to __amiga_rust_main (the runtime's main swaps stacks), in
    # the kept rust.o too.
    bin_syms, ro_syms = dict((n, a) for a, n in raw), dict((n, a) for a, n in ro)
    key = '__amiga_rust_main' if '__amiga_rust_main' in ro_syms else 'main'
    shift = bin_syms[key] - ro_syms[key]
    lo, hi = shift, shift + max(a for a, _ in ro)
    raw = [(a, n) for a, n in raw if not lo <= a < hi] + [(a + shift, n) for a, n in ro]
names = subprocess.run([FILT], input='\n'.join(n for _, n in raw), capture_output=True, text=True).stdout.splitlines()
for (a, _), n in zip(raw, names):
    syms.append((a, re.sub(r'\[[0-9a-f]{16}\]', '', n)))
syms.sort()
addrs = [a for a, _ in syms]
text0, size0 = segs[0]

def fname(pc):
    off = pc - text0
    if not 0 <= off < size0: return None
    i = bisect.bisect_right(addrs, off) - 1
    return syms[i][1] if i >= 0 else '?'

if o.near:
    pat = re.compile(o.near)
    keep = [False] * len(pcs)
    for k, pc in enumerate(pcs):
        nm_ = fname(pc)
        if nm_ and pat.search(nm_):
            for j in range(max(0, k - o.radius), min(len(pcs), k + o.radius + 1)): keep[j] = True
    pcs = [pc for pc, kp in zip(pcs, keep) if kp]
    print('near /%s/: %d samples kept' % (o.near, len(pcs)))

byfn, outside, offs = {}, 0, []
for pc in pcs:
    off = pc - text0
    if 0 <= off < size0:
        i = bisect.bisect_right(addrs, off) - 1
        name = syms[i][1] if i >= 0 else '?'
        byfn[name] = byfn.get(name, 0) + 1
        offs.append(off)
    else:
        seg = next((k for k, (s, z) in enumerate(segs) if s <= pc < s + z), None)
        if seg is not None:
            key = '(segment %d)' % seg
            byfn[key] = byfn.get(key, 0) + 1
        else:
            outside += 1

if o.dump:
    with open(o.dump, 'w') as f:
        for pc in pcs:
            off = pc - text0
            f.write('%d\t%s\n' % ((off, fname(pc)) if 0 <= off < size0 else (-1, '(outside)')))

total = len(pcs) or 1
print('outside the program: %d (%.1f%%)' % (outside, 100.0 * outside / total))
ranked = sorted(byfn.items(), key=lambda kv: -kv[1])
for name, c in ranked[:o.top]:
    print('%6.2f%%  %7d  %s' % (100.0 * c / total, c, name))

if o.crate:
    bycrate = {}
    for name, c in byfn.items():
        m = re.search(r'([a-z_][a-z0-9_]*)::', name.lstrip('<&*'))
        k = m.group(1) if m else name
        bycrate[k] = bycrate.get(k, 0) + c
    print('\nby crate:')
    for k, c in sorted(bycrate.items(), key=lambda kv: -kv[1])[:15]:
        print('%6.2f%%  %s' % (100.0 * c / total, k))

starts = {name: a for a, name in syms}
for name, c in ranked[:o.hot]:
    if name not in starts: continue
    a0 = starts[name]
    i = addrs.index(a0)
    a1 = addrs[i + 1] if i + 1 < len(addrs) else a0 + 0x10000
    b = {}
    for off in offs:
        if a0 <= off < a1:
            k = (off - a0) // o.bucket
            b[k] = b.get(k, 0) + 1
    print('\n== %s (%d samples): heaviest %d-byte pieces' % (name, c, o.bucket))
    for k, cnt in sorted(b.items(), key=lambda kv: -kv[1])[:6]:
        lo = a0 + k * o.bucket
        print('-- +0x%x: %d samples (%.1f%% of the run)' % (lo - a0, cnt, 100.0 * cnt / total))
        dis = subprocess.run([TC + 'objdump', '-d', '--start-address=%d' % lo, '--stop-address=%d' % (lo + o.bucket), o.binary],
                             capture_output=True, text=True).stdout.splitlines()
        for line in dis:
            if line[:1] == ' ' and ':' in line:
                print('   ' + line.strip()[:90])
