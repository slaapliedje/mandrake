#![feature(f16)]
use std::hint::black_box;
#[inline(never)]
fn narrow(v: u64) -> u32 { (v & 0xFFFF_FFFF) as u32 }
#[inline(never)]
fn narrow_f(v: u64) -> f32 { f32::from_bits((v & 0xFFFF_FFFF) as u32) }
#[inline(never)]
fn generic_bits<T: Copy>(v: T) -> T { v }
fn main() {
    let v = black_box(0x400c_cccdu64);
    println!("narrow {:#x}", narrow(v));
    println!("narrow_f {:#x}", narrow_f(v).to_bits());
    println!("f32::from_bits {:#x}", f32::from_bits(black_box(0x400c_cccdu32)).to_bits());
    println!("generic f32 {}", generic_bits(black_box(2.2f32)));
    println!("2.2 parse f32 {:#x}", black_box("2.2").parse::<f32>().unwrap().to_bits());
    println!("f16 2.2 bits {:#x}", black_box("2.2").parse::<f16>().map(|x| x.to_bits()).unwrap_or(0));
}
