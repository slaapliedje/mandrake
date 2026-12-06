use std::hint::black_box;
use std::io::Write;
fn dec(mut n: u32) -> Vec<u8> { let mut v = Vec::new(); loop { v.push(b'0' + (n % 10) as u8); n /= 10; if n == 0 { break; } } v.reverse(); v }
fn say(label: &str, n: u32) { let mut o = std::io::stdout(); o.write_all(label.as_bytes()).unwrap(); o.write_all(&dec(n)).unwrap(); o.write_all(b"\n").unwrap(); }
fn main() {
    let x = black_box(-42i32);
    say("manual unsigned_abs(-42) = ", x.unsigned_abs());
    say("manual 12345 runtime = ", black_box(12345u32));
    let mut s = String::new();
    use std::fmt::Write as _;
    write!(s, "{}", black_box(42u32)).unwrap();
    say("fmt 42 -> len ", s.len() as u32);
    for b in s.bytes() { say("  byte ", b as u32); }
    s.clear();
    write!(s, "{}", black_box(7u32)).unwrap();
    for b in s.bytes() { say("  7 byte ", b as u32); }
}
