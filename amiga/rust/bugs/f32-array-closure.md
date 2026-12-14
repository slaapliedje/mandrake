# A closure over float arrays, returning `Option<[f32; 2]>`, came out wrong

Toolchain: rustc nightly with rustc_codegen_gcc, m68k-unknown-amigaos (this directory's target).

Found in `m2soft::glow::GlowMask::add` (2026-12-14). The flat glow's four screen corners were
made by a closure that captured the glow's middle point (`mid: [f32; 3]`) and returned the
projected corner:

```rust
let flat = |u: i32, v: i32| {
    let (du, dv) = ((u * 2 - w) as f32 * 0.5, (v * 2 - h) as f32 * 0.5);
    screen_point(vp, [mid[0] - du * cell, mid[1], mid[2] + dv * cell], size)
};
if let (Some(o), Some(pu), Some(pv), Some(pd)) =
    (flat(0, 0), flat(w, 0), flat(0, h), flat(w, h))
{ ... }
```

The 68k build drew wrong glows: `m2soft/src/bin/glowtest` (190 fixed glows, a checksum of the
result) gave 33621 mask pixels against the PC's 30526, the same on the V4 and in volamos
(`--cpu 68040 --fpsp-emulate`), so it is the compiler, not the 68080. Glows the PC clips away
were drawn large, and the others smaller. A `println!` or a store of the values to a static in the
function after it made the result right, and moved the fault around when removed.

Written as a loop into a local `[[f32; 2]; 4]` (`for (k, c) in corners.iter_mut()...`), the
68k result matches the PC bit for bit (same checksum, in volamos and on the V4).

Not reduced further. Until it is: in 68k code, avoid closures that capture or return small float
arrays in a tuple of calls; and check new float code with a checksum against the PC
(`glowtest` style) in volamos before trusting it on the V4.
