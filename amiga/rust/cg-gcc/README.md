# The GCC backend with cheap float casts

`0001-m68k-float-casts.patch` changes how rustc_codegen_gcc compiles `x as i32` (and the other
integers up to 32 bits) from `f32` and `f64` for the 68k.

Rust's casts saturate and give 0 for NaN. The stock backend gets that from three float compares
around the conversion: 52 cycles on the 68080, against 8 for the conversion alone
(`../../tools/probes/fpsat.c`). The 68k's `fmove.l` from an FPU register already saturates; only
NaN comes out wrong, as the largest or smallest long. So the patch converts first and tests the
integer. Only those two values go on to the float tests.

m2view went from 2,305 float compares to 995. V4, two pairs each: The Wall 11.9 to 12.4 fps, 23b1
24.2 to 25.1, cr01 21.8 to 22.35.

`../casttest` checks 401,344 casts against integer arithmetic on the floats' bits: none wrong on
the V4 (core 12900) with the patch. The stock backend gets the infinities wrong there, as 0:

- **The 68080's `fcmp` of two equal infinities says "unordered"** (a 68881 says equal), so `x == x`
  is false for an infinity, and that is also how Rust's `is_nan` tests. Compare with 0 instead.
- GCC takes a float that has been converted to an integer for a number, and removes a later NaN
  test. The patch hides the integer behind an empty asm.

## Building it

The rustup nightly in `~/dev/toolchains/rust-m68k` is the commit our own rustc was built from
(522d96a57), so its `rustc-dev` files fit and no compiler build is needed:

    cd ~/dev/toolchains/rust-m68k
    export RUSTUP_HOME=$PWD/rustup CARGO_HOME=$PWD/cargo PATH=$PWD/cargo/bin:$PATH
    rustup component add rustc-dev llvm-tools
    cp -r rust-build/rust/compiler/rustc_codegen_gcc cg-gcc-fast && cd cg-gcc-fast
    rm rust-toolchain.toml
    patch -p1 < .../amiga/rust/cg-gcc/0001-m68k-float-casts.patch
    cargo build --release

`env.sh` uses it when it is there; `AMIGA_STOCK_BACKEND=1` goes back to the stock one.

## The assembly filter

`../../tools/asfilter.py` removes address steps that undo each other from GCC's assembly. libgccjit
calls the assembler by its full path, so install the wrapper there once:

    cd ~/dev/toolchains/rust-m68k/gccjit/install/bin
    mv m68k-linux-gnu-as m68k-linux-gnu-as.real
    cp .../amiga/rust/cg-gcc/as-wrapper m68k-linux-gnu-as && chmod +x m68k-linux-gnu-as

It does nothing unless `AMIGA_AS_FILTER` names a filter, as `env.sh` does.
