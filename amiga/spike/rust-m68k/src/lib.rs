#![no_std]
#[unsafe(no_mangle)]
pub extern "C" fn mul_fixed(a: i32, b: i32) -> i32 { ((a as i64 * b as i64) >> 16) as i32 }
#[unsafe(no_mangle)]
pub extern "C" fn fsum(p: *const f32, n: usize) -> f32 { let s = unsafe{core::slice::from_raw_parts(p,n)}; let mut t=0.0; for x in s {t+=*x;} t }
#[panic_handler] fn ph(_: &core::panic::PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)]
pub extern "C" fn dmul(a: f64, b: f64) -> f64 { a*b + 1.0 }
#[unsafe(no_mangle)]
pub extern "C" fn fdiv(a: f32, b: f32) -> f32 { a/b }
#[unsafe(no_mangle)]
pub extern "C" fn idiv(a: i32, b: i32) -> i32 { a/b }
#[unsafe(no_mangle)]
pub extern "C" fn floats_out(out: *mut i32) { let a=[1.5f32,2.25,3.0]; let s=fsum(a.as_ptr(),3); let d=dmul(6.0,7.0); unsafe{ *out=(s*100.0) as i32; *out.add(1)=d as i32; } }
