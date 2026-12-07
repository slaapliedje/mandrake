/* Per-triangle set-up for the Maggie path (m2soft `fast::tri_setup`): texture gradients, corner
 * sort, edges and the two halves' row state for m2soft_mag_rows. The same steps as the Rust
 * reference `tri_setup_ref`, written for the 68080: one divide for the gradients, sign and range
 * tests on the floats' bits instead of float compares (15 cycles each), independent operations
 * next to each other. Unsigned arithmetic where the Rust wraps. */
#include <stdint.h>

typedef struct {
    int32_t dxl, dxr, dudy, dvdy, row_bytes;
    uint16_t *row_end;
    int32_t w, xl, xr, ur, vr, dudx, dvdx;
    uint16_t *row;
} MagRows;

typedef struct { float c[3][4]; } TriIn; /* x, y, u, v (u, v 0..1) for each corner */

typedef struct {
    float tex_w, tex_h;
    int32_t w, h;
    uint16_t *base;
    int32_t u_origin, v_origin;
} TriCtx;

typedef struct {
    int32_t status; /* -2 degenerate (skip), -1 gradient too steep (float fill), else halves */
    int32_t dudx, dvdx;
    MagRows h[2];
} TriOut;

static inline uint32_t fbits(float f) { union { float f; uint32_t u; } x; x.f = f; return x.u; }
static inline float bitsf(uint32_t u) { union { float f; uint32_t u; } x; x.u = u; return x.f; }
static inline int32_t fx(float v) { return (int32_t)(v * 65536.0f); }

#define ABS_BITS(f) (fbits(f) & 0x7fffffffu)
#define MAX_GRAD_BITS 0x44800000u /* 1024.0f */

typedef struct { int32_t x, dx; } Edge;

static inline Edge edge(float xa, float ya, float xb, float yb, int32_t dy16, int32_t r)
{
    Edge e;
    float rc = (float)r + 0.5f;
    if (dy16 < 0x8000) {
        e.x = fx(xa + (xb - xa) * ((rc - ya) / (yb - ya)));
        e.dx = 0;
    } else {
        float s = (xb - xa) / (yb - ya);
        e.x = fx(xa + s * (rc - ya));
        e.dx = fx(s);
    }
    return e;
}

static inline int32_t step(float g)
{
    return fx(g + bitsf((fbits(g) & 0x80000000u) | 0x37000000u /* 0.5 / 65536 */));
}

static inline int32_t row_of(int32_t y16) { return (y16 + 0x7fff) >> 16; }

void m2soft_tri_setup(const TriIn *t, const TriCtx *k, TriOut *o)
{
    float ax = t->c[0][0], ay = t->c[0][1], bx = t->c[1][0], by = t->c[1][1];
    float cx = t->c[2][0], cy = t->c[2][1];
    float e1x = bx - ax, e1y = by - ay, e2x = cx - ax, e2y = cy - ay;
    float p1 = e1x * e2y, p2 = e2x * e1y;
    float su = k->tex_w, sv = k->tex_h;
    float fu = t->c[0][2], fv = t->c[0][3];
    /* Differences before scaling, as the Rust does: exact for nearby values. */
    float du1 = t->c[1][2] - fu, du2 = t->c[2][2] - fu;
    float dv1 = t->c[1][3] - fv, dv2 = t->c[2][3] - fv;
    float det = p1 - p2;
    float au = fu * su, av = fv * sv;
    du1 *= su; du2 *= su; dv1 *= sv; dv2 *= sv;
    if (ABS_BITS(det) < 0x2b8cbccc /* 1e-12f */) {
        o->status = -2;
        return;
    }
    float r = 1.0f / det;
    float a1 = du1 * e2y, a2 = du2 * e1y, a3 = du2 * e1x, a4 = du1 * e2x;
    float b1 = dv1 * e2y, b2 = dv2 * e1y, b3 = dv2 * e1x, b4 = dv1 * e2x;
    float gux = (a1 - a2) * r, guy = (a3 - a4) * r;
    float gvx = (b1 - b2) * r, gvy = (b3 - b4) * r;
    if ((ABS_BITS(gux) >= MAX_GRAD_BITS) | (ABS_BITS(guy) >= MAX_GRAD_BITS) |
        (ABS_BITS(gvx) >= MAX_GRAD_BITS) | (ABS_BITS(gvy) >= MAX_GRAD_BITS)) {
        o->status = -1;
        return;
    }
    float u0 = au - gux * ax - guy * ay;
    float v0f = av - gvx * ax - gvy * ay;

    /* Corners by height (16.16), ties kept in order. */
    float x0 = ax, y0 = ay, x1 = bx, y1 = by, x2 = cx, y2 = cy, tf;
    int32_t v0 = fx(ay), v1 = fx(by), v2 = fx(cy), ti;
#define SWAP(a, b, c, d, e, f) (tf = a, a = d, d = tf, tf = b, b = e, e = tf, ti = c, c = f, f = ti)
    if (v1 < v0) SWAP(x0, y0, v0, x1, y1, v1);
    if (v2 < v1) SWAP(x1, y1, v1, x2, y2, v2);
    if (v1 < v0) SWAP(x0, y0, v0, x1, y1, v1);
#undef SWAP
    int32_t y_start = row_of(v0), y_end = row_of(v2);
    if (y_start < 0) y_start = 0;
    if (y_end > k->h) y_end = k->h;
    o->status = 0;
    if (y_start >= y_end || v2 <= v0)
        return;
    int long_left = fbits((x2 - x0) * (y1 - y0) - (x1 - x0) * (y2 - y0)) >> 31;
    Edge lg = edge(x0, y0, x2, y2, v2 - v0, y_start);
    int32_t mid = row_of(v1);
    if (mid < y_start) mid = y_start;
    if (mid > y_end) mid = y_end;

    int32_t xa = (int32_t)x0;
    float xaf = (float)xa, ysf = (float)y_start;
    int32_t u_row = fx(u0 + gux * xaf + guy * ysf);
    int32_t v_row = fx(v0f + gvx * xaf + gvy * ysf);
    int32_t dudx = step(gux), dudy = step(guy), dvdx = step(gvx), dvdy = step(gvy);
    o->dudx = dudx;
    o->dvdx = dvdx;
    uint32_t fold_u = (uint32_t)dudx * (uint32_t)xa + (uint32_t)k->u_origin;
    uint32_t fold_v = (uint32_t)dvdx * (uint32_t)xa + (uint32_t)k->v_origin;
    int32_t w = k->w;

    int n = 0;
    for (int half = 0; half < 2; half++) {
        int32_t from, end;
        Edge sh;
        if (half == 0) {
            if (mid == y_start) continue;
            from = y_start; end = mid;
            sh = edge(x0, y0, x1, y1, v1 - v0, y_start);
        } else {
            if (mid == y_end) break;
            from = mid; end = y_end;
            sh = edge(x1, y1, x2, y2, v2 - v1, mid);
        }
        uint32_t rows = (uint32_t)(from - y_start);
        int32_t lx = (int32_t)((uint32_t)lg.x + (uint32_t)lg.dx * rows);
        MagRows *m = &o->h[n++];
        if (long_left) {
            m->dxl = lg.dx; m->xl = lx; m->dxr = sh.dx; m->xr = sh.x;
        } else {
            m->dxl = sh.dx; m->xl = sh.x; m->dxr = lg.dx; m->xr = lx;
        }
        m->dudy = dudy;
        m->dvdy = dvdy;
        m->row_bytes = w * 2;
        m->row_end = k->base + end * w;
        m->w = w;
        m->ur = (int32_t)((uint32_t)u_row + (uint32_t)dudy * rows - fold_u);
        m->vr = (int32_t)((uint32_t)v_row + (uint32_t)dvdy * rows - fold_v);
        m->dudx = dudx;
        m->dvdx = dvdx;
        m->row = k->base + from * w;
    }
    o->status = n;
}
