use std::collections::HashMap;
use std::io::{Read, Write};

fn main() {
    println!("hello from Rust std on AmigaOS");
    let args: Vec<String> = std::env::args().collect();
    println!("args: {args:?}");

    let mut m: HashMap<String, u32> = HashMap::new();
    for w in "the quick brown fox jumps over the lazy dog the end".split(' ') {
        *m.entry(w.to_string()).or_default() += 1;
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort();
    println!("words: {v:?}");

    let path = std::env::args().nth(1).unwrap_or_else(|| "T:rusttest.txt".into());
    {
        let mut f = std::fs::File::create(&path).expect("create");
        f.write_all(b"line one\nline two\n").expect("write");
    }
    let mut s = String::new();
    std::fs::File::open(&path).expect("open").read_to_string(&mut s).expect("read");
    let md = std::fs::metadata(&path).expect("metadata");
    println!("read back {} bytes (metadata says {}): {:?}", s.len(), md.len(), s);
    std::fs::remove_file(&path).expect("remove");
    println!("exists after remove: {}", std::fs::exists(&path).unwrap_or(true));

    let t0 = std::time::Instant::now();
    let mut acc = 0u64;
    for i in 0..200_000u64 { acc = acc.wrapping_mul(6364136223846793005).wrapping_add(i); }
    println!("loop acc={acc:x} in {:?}", t0.elapsed());
    let x = 1.5f32 * acc as f32 / 1e18;
    println!("float formatting: {x:.3} {}", 2.0f64.sqrt());
    std::process::exit(3);
}
