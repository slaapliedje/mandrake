//! Checks the triangle set-up kernel (68080 assembly on the 68k) against the Rust reference.
fn main() {
    let (n, status, edges, er, ek) = m2soft::fast::selftest_tri(20_000);
    println!(
        "{n} triangles: {status} statuses and {edges} edges differ; texture error at the centre at most: reference {er}/1000 texel, kernel {ek}/1000"
    );
    let (c, r) = m2soft::fast::bench_tri(5000, 5);
    println!("set-up per triangle: kernel {c:.2} us, Rust {r:.2} us");
}
