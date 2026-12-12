//! Checks the model triangle set-up (68080 assembly on the 68k) against the Rust reference, and
//! draws a fixed set of triangles through the model path into the file given (raw RGB565,
//! big-endian), for comparing the drawing before and after a change.
fn main() {
    let (n, status, rows, worst) = m2soft::models::selftest_setup(20_000);
    println!(
        "{n} triangles: {status} statuses and {rows} row sets differ; largest differences: \
         edges {}/65536 px, texture {}/65536 texel, depth {}/65536",
        worst[0], worst[1], worst[2]
    );
    for behind in [true, false] {
        let (n, same, wc, ws, r0, r1) = m2soft::models::selftest_xform(20_000, behind);
        println!(
            "{n} transform triangles (corners behind: {behind}): facing and entries {}; largest \
             relative differences: clip {wc:e}, screen {ws:e}; rows {r0:?} {r1:?}",
            if same { "agree" } else { "DIFFER" }
        );
    }
    let (k, r) = m2soft::models::bench_xform(5000);
    println!("transform per triangle: kernel {k:.2} us, Rust {r:.2} us");
    let (k, r) = m2soft::models::bench_setup(5000);
    println!("set-up per triangle: kernel {k:.2} us, Rust {r:.2} us");
    if let Some(out) = std::env::args().nth(1) {
        let px = m2soft::models::draw_test_triangles(20_000, 0x1357_9bdf);
        let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_be_bytes()).collect();
        std::fs::write(&out, bytes).expect("write");
        println!("{out}: {} pixels", px.len());
    }
}
