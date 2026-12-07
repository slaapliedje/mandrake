//! Times the landscape span loop alone (see `m2soft::fast::bench_span`), on a 1280x1792 texture:
//! standing still (always in the cache), then stepping along u, along v, and diagonally.

fn main() {
    let (w, h, pairs, rounds) = (1280, 1792, 300, 20_000);
    for (name, du, dv) in [
        ("still", 0, 0),
        ("u +1/4 texel", 1 << 14, 0),
        ("u +2 texels", 2 << 16, 0),
        ("v +1/4 texel", 0, 1 << 14),
        ("v +2 texels", 0, 2 << 16),
        ("diagonal +3", 3 << 16, 3 << 16),
    ] {
        let ns = m2soft::fast::bench_span(w, h, du, dv, pairs, rounds);
        println!("{name:14} {ns:7.1} ns a pair");
    }
}
