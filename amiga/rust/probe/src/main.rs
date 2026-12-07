use std::time::Instant;
fn main() {
    let t0 = Instant::now();
    let mut prev = t0;
    let mut steps = Vec::new();
    while steps.len() < 5 {
        let t = Instant::now();
        if t != prev { steps.push(t - prev); prev = t; }
    }
    println!("smallest clock steps: {steps:?}");
    let a = Instant::now();
    let mut x = 1u32;
    for i in 0..1_000_000u32 { x = x.wrapping_mul(1664525).wrapping_add(i); }
    println!("1M LCG steps in {:?} (x={x})", a.elapsed());
}
