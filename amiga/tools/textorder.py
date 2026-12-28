#!/usr/bin/env python3
"""Order the hot functions of a pcstack profile, for the linker (amiga/rust/hot-order.txt).

The 68080's instruction cache is 32 KB with few ways, so functions that run together evict each
other when the link happens to place them badly: identical code ran the game step 20% slower in one
build than in another. A fixed order makes timings of two builds comparable.

    textorder.py PROFILE.pcs[,MORE.pcs] BINARY RUST.O [--last SEC] [--cover PCT] > amiga/rust/hot-order.txt

Several profiles (of one binary, on different maps) count alike with the same --last. PROFILE.pcs, BINARY and RUST.O come from a frame-pointer build (AMIGA_FRAME_POINTER=1,
AMIGA_LINK_KEEP=1), as for pcsamp.py. The output is one section-name pattern a line: crate hashes
become '*', so the list survives rebuilds; a name that no longer exists is ignored by the linker.
The sim's functions are left out: phaseorder.py orders those, and goes last.
Each function is placed after its most frequent caller; the groups go by samples per byte.
"""
import argparse, bisect, os, re, struct, subprocess, sys
G16 = os.path.expanduser('~/dev/toolchains/amigaos-gcc16/bin/m68k-amigaos-')
TC = os.path.expanduser('~/dev/toolchains/amigaos/bin/m68k-amigaos-')
CACHE = 32 * 1024
# The projectiles' step, 32.6 KB that runs as one loop: left to the link order it may overlap itself
# in the cache and take twice the time (PLAN.md, "Upstream merge, v0.8.2").
PINNED = """_RNvMs3_NtCs*_12mandrake_sim6flightNtB*_10Simulation24update_projectile_flight
_RNvMs6_NtCs*_12mandrake_sim11projectilesNtB*_16FlightProjectile6update
_RNvNtCs*_12mandrake_sim11projectiles11move_object
_RNvMNtCs*_12mandrake_sim11projectilesNtB*_13FlightTerrain11height_with
_RNvMNtCs*_12mandrake_sim11projectilesNtB*_13FlightTerrain18move_crosses_media"""

ap = argparse.ArgumentParser()
ap.add_argument('samples'); ap.add_argument('binary'); ap.add_argument('rust_o')
ap.add_argument('--last', type=float, default=0.0)
ap.add_argument('--cover', type=float, default=95.0)
o = ap.parse_args()

def load(path):
    data = open(path, 'rb').read()
    magic, rate, n, nsegs = struct.unpack('>4I', data[:16])
    if magic != 0x50435332: sys.exit('needs a pcstack profile (PCS2)')
    rec = 1 + struct.unpack('>I', data[16:20])[0]
    text0 = struct.unpack('>I', data[20:24])[0]
    at = 20 + 8 * nsegs
    words = struct.unpack('>%dI' % (n * rec), data[at: at + 4 * n * rec])
    first = max(0, n - int(o.last * rate)) if o.last else 0
    return text0, [words[k * rec: (k + 1) * rec] for k in range(first, n)]
profiles = [load(p) for p in o.samples.split(',')]

def nm(tool, path):
    out = []
    for line in subprocess.run([tool, '-n', path], capture_output=True, text=True).stdout.splitlines():
        p = line.split(' ', 2)
        if len(p) == 3 and p[0] and p[1] in 'tTwW':
            out.append((int(p[0], 16), p[2][1:] if p[2].startswith('_') else p[2]))
    return out
rust = nm(G16 + 'nm', o.rust_o)
main = '__amiga_rust_main'
shift = dict((s, a) for a, s in nm(TC + 'nm', o.binary))[main] - dict((s, a) for a, s in rust)[main]
addrs = [a for a, _ in rust]
end = int(next(l.split()[2] for l in subprocess.run([G16 + 'objdump', '-h', o.rust_o],
          capture_output=True, text=True).stdout.splitlines() if ' .text ' in l), 16)

def fn(pc, text0):
    off = pc - text0 - shift
    if not 0 <= off < end: return None
    i = bisect.bisect_right(addrs, off) - 1
    return i if i >= 0 else None

hits, calls = {}, {}
for text0, samples in profiles:
    for sample in samples:
        f = fn(sample[0], text0)
        if f is None: continue
        hits[f] = hits.get(f, 0) + 1
        chain = [f]
        for w in sample[1:]:
            c = fn(w - 2, text0) if w else None
            if c is None: break
            chain.append(c)
        for callee, caller in set(zip(chain, chain[1:])):
            if callee != caller:
                by = calls.setdefault(callee, {})
                by[caller] = by.get(caller, 0) + 1

size = lambda f: (addrs[f + 1] if f + 1 < len(addrs) else end) - addrs[f]
total, kept, seen = sum(hits.values()), [], 0
for f, c in sorted(hits.items(), key=lambda kv: -kv[1]):
    if seen >= total * o.cover / 100: break
    seen += c
    kept.append(f)
# Heaviest first, each function's cluster joins the end of its most frequent caller's (the "C3"
# heuristic), while the two together still fit in the cache.
cluster = {f: [f] for f in kept}
bytes_of = lambda c: sum(map(size, c))
for f in kept:
    by = {c: w for c, w in calls.get(f, {}).items() if c in cluster}
    if not by: continue
    mine, to = cluster[f], cluster[max(by, key=by.get)]
    if mine is to or bytes_of(mine) + bytes_of(to) > CACHE: continue
    to += mine
    for g in mine: cluster[g] = to
groups = {id(c): c for c in cluster.values()}.values()
heat = lambda c: sum(hits[f] for f in c)
kept = [f for c in sorted(groups, key=lambda c: -heat(c) / bytes_of(c)) for f in c]
print('%d functions, %d bytes, %d clusters, %.1f%% of the samples in Rust code' % (len(kept),
      bytes_of(kept), len(groups), 100 * seen / total), file=sys.stderr)
for c in sorted(groups, key=lambda c: -heat(c))[:8]:
    print('%6d bytes %5.1f%%  %s' % (bytes_of(c), 100 * heat(c) / total,
          ' '.join(re.sub(r'.*\d', '', rust[f][1])[:24] for f in c[:6])), file=sys.stderr)
done = set()
for f in kept:
    name = rust[f][1]
    if not name.startswith(('_R', '_ZN')): continue   # assembly: not in a section of its own
    name = re.sub(r'Cs[0-9A-Za-z]{8,13}_', 'Cs*_', name)
    name = re.sub(r'17h[0-9a-f]{16}E', '17h*E', name)
    if 'mandrake_sim' in name: continue   # one codegen unit: its own order ran faster (PLAN.md)
    if name not in done:
        done.add(name)
        print('.text.' + name)
for name in PINNED.split():
    print('.text.' + name)
