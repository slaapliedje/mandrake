use std::hint::black_box;
fn main() {
    let x = black_box(-42i32);
    println!("unsigned_abs(-42) = {}", x.unsigned_abs());
    println!("i32 display = {}", x);
    println!("u32 hex = {:x}", black_box(0xdeadbeefu32));
    println!("u8 as i8 = {}", black_box(200u8) as i8);
    println!("i16 -> i32 = {}", (black_box(-300i16)) as i32);
    println!("u64 = {}", black_box(1234567890123u64));
    println!("f32 = {}", black_box(1.5f32));
    println!("f64 = {:.3}", black_box(3.14159f64));
    println!("sqrt(2) = {}", black_box(2.0f64).sqrt());
    let v: Vec<String> = (0..300).map(|i| format!("item {i}")).collect();
    println!("vec: {} items, last {:?}", v.len(), v.last());
    let mut m = std::collections::HashMap::new();
    for i in 0..1000u32 { m.insert(i, i * 3); }
    println!("hashmap sum = {}", m.values().map(|&x| x as u64).sum::<u64>());
}
