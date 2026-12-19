# Maggie: notes for the Apollo team from the Myth II port

Myth II on the V4 (`m2view`, 640x480 16-bit, all drawing through Maggie's registers or the CPU).
The first section is what we measured on core 12900-beta; the rest is the rain study from 12846.

## Core 12900-beta (2026-12-19)

### Z-tested spans are 4-7 times slower than on 12846

Spans with the z test cost about 200 ns a pixel on 12900, against about 49 on 12846. Spans
without z are unchanged (29 ns a pixel). It doesn't matter whether the depth passes or fails,
whether the z write is on, or whether the rows are scattered or consecutive:

```
magprobe zcost, core 12900, ns a span (4000 spans; 64x64 white DXT1 texture, light $FFFF)
                                    16 px   64 px  128 px
no z                                  530    1918    3769
z, depth passes, write  ($0006)      3576   13991   27879
z, depth fails          ($0006)      3225   12646   25214
z test only, passes     ($000e)      3232   12665   25262
z test only, fails      ($000e)      3229   12649   25209

magprobe deep5, core 12846, the same 128-px z span: 6.3 us (12900: 28.9 us)
```

Per span: `pixDest`, `depthDest`, then `startLength`; texture, mode and depth set once. In the
game, Willow Creek's 3D buildings (3,257 z-tested spans a frame) went from 10.8 to 12.4 ms a frame.
Part of that is our own code changing in between, and the CPU's work overlaps Maggie's, so the
game hides much of it. The probe program is `magprobe.c` (section `zcost`).

### Still no blending

`MAG_DRAWMODE_BLEND_ADD` / `_MUL` (mode bits 6 and 7): all 118 mode combinations still give the
plain copy pixel, in 16- and 32-bit output (`magprobe deep1`). What the port does instead, per
frame in the cr01 film, all on the CPU after Maggie has finished:

| Effect | Done instead with | CPU per frame |
|---|---|---|
| Distance fog over the landscape | an add pass over the frame, fog colour kept at quarter width | 3.3 ms |
| Unit shadows and glows (soft, darkening or lighting the ground) | a half-resolution level mask, then a pass over the covered pixels | 2.3 ms colouring (plus 3.0 ms making the mask, which blending would not remove) |
| Smoke | each sprite blended per pixel by the CPU | 244 ns a pixel (Maggie draws at 31) |

A blend mode would take all of these back to Maggie. Even one fixed mode would help, for example
`dest = dest * (1 - a) + texel * a` with the alpha from the texture's or the light's value, or
just `dest + texel * light` (saturating) and `dest * texel`.

## Rain on core 12846 (2026-12-12)

The cr01 film ran at **32.5 fps without rain and 17.0 with it**. This note says where rain's time goes and which Maggie features
would help, with the code as it is today and a sketch of what it could be.

### What rain is

Rain is the game's particle system: a field of drops kept around the camera, moved each tick.
Each drop is drawn as a thin textured streak, a parallelogram stretched along its motion, about **2 pixels
wide and 10-30 rows tall**. There are a few hundred on screen. Every streak is depth-tested against
the 3D models, so the z-buffer is on. On the PC the drops fade out with distance (their tint
carries an alpha); on the V4 they are drawn opaque, because Maggie does not blend on the cores we
have probed. Near drops are almost opaque anyway, so for rain this is a small difference.

### Where the time goes (V4 profile, cr01 with rain)

| Work | Share of CPU | Can hardware help? |
|---|---|---|
| Which map cells are visible (rain only falls where you can see it) | 5.8% | No: game logic |
| Placing the drops (`ParticleField::surfaces`) | 4.9% | No |
| Streak set-up: projecting corners, edge slopes (`world_quad`) | ~7% | Yes, with a polygon walker (3 below) |
| Writing Maggie's registers for each row (`m2soft_mag_rows` and the streak loop) | ~12%, shared with the landscape | Yes (2 and 3) |

The pixels themselves cost almost nothing. A 20-row streak is 20 spans of 2 pixels. With the costs
measured on core 12846 (`magprobe deep`):

```
per span: ~190 ns  CPU register writes (5 writes per row, below)
          ~225 ns  Maggie's fixed cost per span with z
           ~96 ns  2 pixels at 48 ns with z
→ ~10 µs a streak, of which ~1 µs is pixels.
```

So rain on Maggie is bound by the **number of spans**, not pixels.

### Today's code, per streak row

Set once per streak (texture, deltas, light, mode `0x000e` = 16-bit + z), then for each row:

```c
/* MAGGIE = (volatile struct MaggieRegs *)0xDFF250, 16-bit output, z test+write */
for (y = ya; y < yb; y++) {
    /* CPU: walk the parallelogram's edges, 16.16 */
    xl = ...; xr = ...;              /* left/right edge at this row          */
    x0 = ceil(xl - 0.5); x1 = ceil(xr - 0.5);
    if (x1 <= x0) continue;
    u = u_row + du * x0;  v = v_row + dv * x0;

    MAGGIE->depthDest   = zbuf  + y * zstride + x0;
    MAGGIE->pixDest     = frame + y * 640     + x0;
    MAGGIE->uCoord      = u;
    MAGGIE->vCoord      = v;
    MAGGIE->startLength = x1 - x0;   /* usually 2: waits if a span is still running */
}
```

We also tried drawing the streaks with the CPU (it can blend): 15.3 fps against Maggie's 17.1.
The streaks' quads are mostly transparent texels, which Maggie skips cheaply and the CPU cannot.

### What would help, most useful first

#### 1. Blending (the look, not speed)

`MAG_DRAWMODE_BLEND_ADD` / `_MUL` (mode bits 6/7) give the same pixels as a plain copy on core
12846, in 16- and 32-bit output (`magprobe deep`). Fog, smoke, fire, explosions, the selection
circles and distant rain all want it. Even a single fixed 50% mode would help:

```c
/* wished for: dest = (dest + texel * light) / 2, z tested, no z write */
MAGGIE->mode = MAG_MODE_16BIT | MAG_MODE_ZTEST | MAG_MODE_BLEND_HALF;
```

Today the only translucency is a screen-door stipple (one texel per pixel), which does not work for
a 2-pixel streak.

#### 2. A span list in memory (fewer CPU writes, no waiting)

Maggie holds one span; the next `startLength` write waits for it. For 2-pixel spans the CPU
spends more time writing registers and waiting than Maggie spends drawing. If Maggie could read
span descriptors from RAM, the CPU would write them at cache speed and go on with the next streak:

```c
/* wished for: one descriptor per span, 20 bytes */
struct MagSpan {
    APTR  pixDest;      /* frame address of the first pixel            */
    APTR  depthDest;    /* z-buffer address (ignored without z)        */
    ULONG uCoord;       /* 8:24, as the register                       */
    ULONG vCoord;       /* 8:24                                        */
    UWORD length;       /* pixels; 0 ends the list                     */
    UWORD light;        /* as the register                             */
};

/* the deltas, texture, light and mode stay in the registers as today */
MAGGIE->spanList  = list;          /* start: Maggie walks the list */
/* ... CPU builds the next list meanwhile ...                       */
while (MAGGIE->spanListBusy) ;     /* before reusing or reading back */
```

The descriptor's exact layout matters less than: per-span fields only (address, u, v, length,
optionally depth and light), everything else from the registers, and a busy flag to poll.

#### 3. A polygon walker (biggest win, biggest change)

Give Maggie the polygon's screen corners with u, v, z (and light) per corner and let it walk the
edges. The whole row loop and most of the set-up leave the CPU, and the per-span fixed cost
disappears into the hardware:

```c
/* wished for: up to 4 corners, convex, x/y 16.16 screen, u/v 8:24, z 16.16 */
struct MagCorner { LONG x, y, u, v, z; UWORD light, pad; };

MAGGIE->corners   = c;      /* address of 3 or 4 MagCorner */
MAGGIE->cornerCnt = 4;      /* writing this starts the polygon */
```

maggie.library already does this walk on the CPU (~90 µs a triangle, with its own transform);
Myth's landscape, models and sprites are all screen-space polygons, so they would all gain, not
only rain.

### What we measured, for reference

- Span fixed cost 80 ns without z, ~225 ns with z; 31 ns/pixel without z, 45-48 with.
- Only the `startLength` write waits for a running span; the other registers are latched at
  start, so the next span's registers can be written while one draws.
- Our probe program is `magprobe.c` (sections `scan`, `deep`, `stale`); we can share it.
