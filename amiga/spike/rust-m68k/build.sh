#!/bin/sh
# Rust (LLVM M68k) -> AmigaOS hunk executable. Run from this directory.
set -e
T=$HOME/dev/toolchains/rust-m68k; G=$HOME/dev/toolchains/amigaos-gcc16/bin
export RUSTUP_HOME=$T/rustup CARGO_HOME=$T/cargo PATH=$T/cargo/bin:$PATH
RUSTFLAGS="-C code-model=large" cargo build --release --target ./m68k-amiga.json -Zbuild-std=core -Zjson-target-spec
$G/m68k-amigaos-objcopy --prefix-symbols=_ target/m68k-amiga/release/libt.a libt_u.a   # Amiga C names carry a leading _
$G/m68k-amigaos-ld -m m68kelf -r -T merge.ld --gc-sections -u _mul_fixed -u _floats_out -o rust.o --whole-archive libt_u.a  # amiga BFD crashes on LLVM's per-function sections
$G/m68k-amigaos-gcc -O2 -m68060 -mhard-float -o rtest2 main2.c rust.o
$G/volamos --cpu 68040 --fpsp-emulate rtest2
