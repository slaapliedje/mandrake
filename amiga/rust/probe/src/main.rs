use std::hint::black_box;
fn main() {
    let cases: [(i64, i64); 6] = [(3, 4), (-7, 9), (0x1234_5678_9abc, 0x10_0001), (-0x7fff_ffff, 0x7fff_ffff), (i64::MAX, 3), (-1, -1)];
    let mut ok = true;
    for (a, b) in cases {
        let r = black_box(a).wrapping_mul(black_box(b));
        let e = ((a as i128 * b as i128) as i64) as i64;
        ok &= r == e;
        println!("{a} * {b} = {r} {}", if r == e { "ok" } else { "WRONG" });
    }
    let x = black_box(0x0001_8000i32); let y = black_box(-0x0002_4000i32);
    println!("fixed {} (expect {})", ((x as i64 * y as i64) >> 16) as i32, -0x0003_6000);
    println!("{}", if ok { "ALL OK" } else { "FAIL" });
}
