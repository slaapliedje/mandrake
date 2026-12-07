//! Checks the vertex kernel (the 68080 assembly on the 68k) against the Rust reference.
fn main() {
    let (n, codes, keys, clip, screen) = m2soft::fast::selftest_vertices(20_000);
    println!(
        "{n} vertices: {codes} codes and {keys} keys differ; clip error vs f64: Rust {clip}, kernel {screen} (millionths of the largest term)"
    );
}
