#!/usr/bin/env python3
"""The game step's hottest functions that fit one block, for the top of amiga/rust/hot-order.txt.

textorder.py leaves mandrake_sim out (ordering all of it ran slower), so two of its hot functions can
land on the same lines of the 32 KB instruction cache whenever the crate changes size. This takes the
functions with the most samples per byte until LIMIT is full; side by side they cannot evict each other.

    simblock.py PROFILE.pcs[,MORE.pcs] BINARY RUST.O [LIMIT] > block.txt

The files are those textorder.py takes; each profile counts alike (its last 38 s). LIMIT: 30000 bytes."""
import bisect, collections, os, re, struct, subprocess, sys

NM = os.path.expanduser('~/dev/toolchains/amigaos-gcc16/bin/m68k-amigaos-nm')
profiles, binary, rust_o = sys.argv[1:4]
limit = int(sys.argv[4]) if len(sys.argv) > 4 else 30000


def symbols(path):
    lines = (l.split(' ', 2) for l in subprocess.run([NM, '-n', path], capture_output=True, text=True).stdout.splitlines())
    return [(int(p[0], 16), p[2].removeprefix('_')) for p in lines if len(p) == 3 and p[0] and p[1] in 'tTwW']


syms = symbols(rust_o)
starts = [a for a, _ in syms]
linked = {n: a for a, n in symbols(binary)}
shift = collections.Counter(linked[n] - a for a, n in syms if n in linked).most_common(1)[0][0]
heat = collections.Counter()
for path in profiles.split(','):
    data = open(path, 'rb').read()
    rate, count, segments, depth = struct.unpack('>4I', data[4:20])
    base = struct.unpack('>I', data[20:24])[0]
    first, record, used = 20 + 8 * segments, 4 * (1 + depth), min(count, 38 * rate)
    for i in range(count - used, count):
        pc = struct.unpack_from('>I', data, first + i * record)[0] - base - shift
        if 0 <= pc < starts[-1]:
            heat[bisect.bisect_right(starts, pc) - 1] += 1 / used
order = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'textorder.py')).read()
pinned = re.findall(r'\d+([a-z_]+)$', re.search(r'PINNED = """(.*?)"""', order, re.S)[1], re.M)
size = lambda j: starts[j + 1] - starts[j]
taken = 0
for j in sorted(heat, key=lambda j: -heat[j] / size(j)):
    name = syms[j][1]
    if 'mandrake_sim' not in name or heat[j] < 0.0004 or taken + size(j) > limit:
        continue
    if ('6flight' in name or '11projectiles' in name) and name.endswith(tuple(pinned)):
        continue
    taken += size(j)
    print('.text.' + re.sub(r'Cs[0-9A-Za-z]{8,13}_', 'Cs*_', name))
