fn main() {
    let n = 20_000;
    let bad = m2soft::rain::selftest(n);
    println!("{n} rain runs: {bad} differ between the kernel and the Rust loop");
}
