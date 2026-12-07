//! Checks the C triangle set-up (`c/tri_setup.c`) against the Rust reference.
fn main() {
    let (n, status, edges, uv) = m2soft::fast::selftest_tri(20_000);
    println!(
        "{n} triangles: {status} statuses and {edges} edges differ; texture difference at most {uv}/1000 texel (landscape-like ones, anywhere in the triangle)"
    );
    let (c, r) = m2soft::fast::bench_tri(5000, 5);
    println!("set-up per triangle: C {c:.2} us, Rust {r:.2} us");
}
