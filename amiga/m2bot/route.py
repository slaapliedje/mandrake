#!/usr/bin/env python3
"""route.py ACTIONS X Y X Y...: waypoints for a plan (`march` lines) through the places given, over the
ground `m2bot --actions MESH > ACTIONS` prints. Water is avoided where the way round is short."""
import heapq
import sys

rows = [l.split()[2] for l in open(sys.argv[1]) if l.startswith("ground")]
H, W = len(rows), len(rows[0])
COST = {"0": 1.5, "1": 2, "2": 3}
BLOCKED = "#"


def cost(x, y):
    c = rows[y][x]
    if c in BLOCKED:
        return None
    # Keep off the edges of what cannot be walked on.
    near = any(
        rows[min(max(y + j, 0), H - 1)][min(max(x + i, 0), W - 1)] in BLOCKED
        for i in (-1, 0, 1)
        for j in (-1, 0, 1)
    )
    return COST.get(c, 1) + (2 if near else 0)


def route(a, b):
    best, back, heap = {a: 0}, {}, [(0, a)]
    while heap:
        d, p = heapq.heappop(heap)
        if p == b:
            break
        if d > best[p]:
            continue
        for i in (-1, 0, 1):
            for j in (-1, 0, 1):
                q = (p[0] + i, p[1] + j)
                if q == p or not (0 <= q[0] < W and 0 <= q[1] < H):
                    continue
                c = cost(*q)
                if c is None:
                    continue
                e = d + c * (1.41 if i and j else 1)
                if e < best.get(q, 1e9):
                    best[q], back[q] = e, p
                    heapq.heappush(heap, (e, q))
    if b not in best:
        sys.exit(f"no way from {a} to {b} (cells)")
    path = [b]
    while path[-1] != a:
        path.append(back[path[-1]])
    return path[::-1]


def clear(a, b):
    n = max(abs(a[0] - b[0]), abs(a[1] - b[1])) * 2
    return all(
        (cost(round(a[0] + (b[0] - a[0]) * k / n), round(a[1] + (b[1] - a[1]) * k / n)) or 9) < 4
        for k in range(1, n)
    )


v = [int(a) >> 9 for a in sys.argv[2:]]
places = list(zip(v[::2], v[1::2]))
for a, b in zip(places, places[1:]):
    path, i = route(a, b), 0
    while i < len(path) - 1:
        j = len(path) - 1
        while j > i + 1 and not clear(path[i], path[j]):
            j -= 1
        i = j
        print(f"march {path[i][0] * 512 + 256} {path[i][1] * 512 + 256}")
