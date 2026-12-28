#!/usr/bin/env python3
"""The game step's hot functions by phase, for the top of amiga/rust/hot-order.txt.

A tick runs the units, then what flies, then the rest, each many times over the same code. The
68080's instruction cache is 32 KB with few ways, so functions of one phase that lie a multiple of
that apart evict each other, and which do so changed with every edit. This puts each phase together,
its functions with the most samples per byte first.

    phaseorder.py PROFILE.pcs[,MORE.pcs] BINARY RUST.O [OLD-ORDER] > hot-order.txt

The files are those textorder.py takes; each profile counts alike. The lines of OLD-ORDER (the
present hot-order.txt) that it does not place itself follow."""
import bisect, collections, os, re, struct, subprocess, sys

NM = os.path.expanduser('~/dev/toolchains/amigaos-gcc16/bin/m68k-amigaos-nm')
HERE = os.path.dirname(os.path.abspath(__file__))
PHASES = ('22update_engine_monsters', '24update_projectile_flight')
LEAST = 0.0003      # share of a profile below which a function is left where it falls
profiles, binary, rust_o = sys.argv[1:4]
old = sys.argv[4] if len(sys.argv) > 4 else os.path.join(HERE, '..', 'rust', 'hot-order.txt')


def symbols(path):
    lines = (l.split(' ', 2) for l in subprocess.run([NM, '-n', path], capture_output=True, text=True).stdout.splitlines())
    return [(int(p[0], 16), p[2].removeprefix('_')) for p in lines if len(p) == 3 and p[0] and p[1] in 'tTwW']


syms = symbols(rust_o)
starts = [a for a, _ in syms]
linked = {n: a for a, n in symbols(binary)}
shift = collections.Counter(linked[n] - a for a, n in syms if n in linked).most_common(1)[0][0]
roots = {j: p for j, (_, n) in enumerate(syms) for p, r in enumerate(PHASES) if n.endswith(r)}
heat = collections.defaultdict(lambda: [0.0] * (len(PHASES) + 1))
for path in profiles.split(','):
    data = open(path, 'rb').read()
    rate, count, segments, depth = struct.unpack('>4I', data[4:20])
    base = struct.unpack('>I', data[20:24])[0]
    words = struct.unpack_from('>%dI' % (count * (1 + depth)), data, 20 + 8 * segments)

    def function(pc):
        pc -= base + shift
        return bisect.bisect_right(starts, pc) - 1 if 0 <= pc < starts[-1] else None

    for i in range(0, len(words), 1 + depth):
        f = function(words[i])
        if f is None:
            continue
        phase = roots.get(f, len(PHASES))
        for w in words[i + 1: i + 1 + depth]:
            if not w or phase < len(PHASES):
                break
            phase = roots.get(function(w), phase)
        heat[f][phase] += 1 / count
n_profiles = len(profiles.split(','))
size = lambda j: starts[j + 1] - starts[j]
pattern = lambda n: '.text.' + re.sub(r'Cs[0-9A-Za-z]{8,13}_', 'Cs*_', n)
done = set()
for phase in range(len(PHASES) + 1):
    mine = [j for j, h in heat.items() if 'mandrake_sim' in syms[j][1] and max(h) == h[phase] and sum(h) >= LEAST * n_profiles]
    print('phase %d: %d functions, %d bytes, %.1f%% of the samples' % (phase, len(mine), sum(map(size, mine)),
          100 * sum(sum(heat[j]) for j in mine) / n_profiles), file=sys.stderr)
    for j in sorted(mine, key=lambda j: -sum(heat[j]) / size(j)):
        name = pattern(syms[j][1])
        if name not in done:
            done.add(name)
            print(name)
for line in open(old):
    if line.strip() not in done:
        print(line.strip())
