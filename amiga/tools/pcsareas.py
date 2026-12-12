#!/usr/bin/env python3
"""A pcsamp profile by area, with the time the CPU waits for Maggie.

    m68k-amigaos-objdump -d BINARY > DIS.txt
    pcsamp.py SAMPLES BINARY --rust-o rust.o --last 20 --top 0 --hot 0 --dump NAME.dump
    pcsareas.py DIS.txt NAME.dump [TITLE]

A span starts with a write to Maggie's start/length register, which waits while the previous
span is drawing. The write is posted, so the stall shows a few instructions later, at the next
memory access (in m2soft_mag_rows, half the function's samples sit on one compare two
instructions on). Maggie waits are therefore counted as the samples above the function's median
per instruction in the 8 instructions after each start write. The areas are name patterns
(AREAS below); generic code is counted where its name puts it, or as "other".
"""
import re, sys, collections
dis, dump = sys.argv[1], sys.argv[2]
# functions (label to label), their instructions, and the span-start writes in them
funcs, cur, base = [], None, None
for ln in open(dis).read().splitlines():
    if re.match(r'^[0-9a-f]+ [0-9a-f]+ \S+:$', ln):
        cur = []; funcs.append(cur); base = None
        continue
    p = ln.split('\t')
    if cur is None or len(p) < 3 or not p[0].strip().endswith(':'):
        continue
    a = int(p[0].strip()[:-1], 16); ins = p[2]
    m = re.match(r'lea dff250 .*,(a[0-6])$', ins)
    if m: base = m.group(1)
    start = bool(re.match(r'move\.w [^,]+,dff25e', ins) or (base and re.match(r'move\.w [^,]+,14\(%s\)$' % base, ins)))
    cur.append((a, start))
WINDOW = 8
AREAS = [
    ('landscape (Maggie path)', r'm2soft_(mag_rows|tri_setup|pend_row|vertices|draw_run|clear|radix|classify)|m2soft::fast'),
    ('models', r'm2soft_(model|z_rows)|m2soft::models'),
    ('sprite drawing', r'm2soft::sprites|m2soft_spr'),
    ('sprite list (billboards, sort, cull)', r'mandrake_view::billboard|m2view::run::\{closure|BillboardInstance|order_for_sprite|m2view::Scene|BlockState'),
    ('animator (client)', r'unit_anim|UnitAnimator|mandrake_sprites::idmap|EngineIdleModel'),
    ('other sprites crate', r'mandrake_sprites'),
    ('interface and map', r'm2view_map|m2view_layer|mandrake_hud|m2view::bars|m2view::map'),
    ('memory copy/set/compare', r'^(memcpy|memmove|memset|memcmp|bcopy)$|spec_extend|extend_from_slice'),
    ('allocator', r'MemMap|malloc|free|realloc|__rust_alloc|__rust_dealloc|alloc::alloc'),
    ('hashing and maps', r'hashbrown|RandomState|hash_one|btree|BTreeMap|HashMap'),
    ('simulation', r'mandrake_sim|mandrake_math|mandrake_tag|mandrake_rec'),
    ('runtime maths', r'^__(mul|div|mod|udiv|umod)di3|^__'),
    ('outside the program (OS, ROM)', r'^\(outside\)$'),
]
samples = [ln.rstrip('\n').split('\t', 1) for ln in open(dump)]
at = collections.Counter(int(o) for o, _ in samples)
# Maggie waits: in the WINDOW instructions after each span start, the samples above the
# function's median per instruction (the write is posted; the CPU stalls at a later access).
wait_left = collections.Counter()
nstarts = 0
for f in funcs:
    if not any(s_ for _, s_ in f): continue
    counts = sorted(at.get(a, 0) for a, _ in f)
    med = counts[len(counts) // 2]
    for k, (a, s_) in enumerate(f):
        if not s_: continue
        nstarts += 1
        for b, _ in f[k + 1:k + 1 + WINDOW]:
            wait_left[b] = max(wait_left[b], at.get(b, 0) - med)
byarea, byfn, waits = collections.Counter(), collections.Counter(), collections.Counter()
n = 0
for off, name in samples:
    off = int(off); n += 1
    byfn[name] += 1
    if wait_left[off] > 0:
        wait_left[off] -= 1
        waits[name] += 1
        byarea['Maggie wait'] += 1
        continue
    for area, pat in AREAS:
        if re.search(pat, name):
            byarea[area] += 1; break
    else:
        byarea['other'] += 1
title = sys.argv[3] if len(sys.argv) > 3 else dump
print('%s: %d samples, %d span-start writes found' % (title, n, nstarts))
for a, c in byarea.most_common():
    print('  %5.1f%%  %s' % (100 * c / n, a))
print('  Maggie waits by function:', ', '.join('%s %.1f%%' % (k, 100 * c / n) for k, c in waits.most_common(6)))
others = collections.Counter()
for name, c in byfn.items():
    if not any(re.search(p, name) for _, p in AREAS): others[name] += c
print('  largest "other":', '; '.join('%s %.1f%%' % (k[:70], 100 * c / n) for k, c in others.most_common(6)))
