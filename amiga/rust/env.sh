# Source this to build Rust for m68k-unknown-amigaos:  . amiga/rust/env.sh
AMIGA_RUST_DIR=$(cd "$(dirname "${BASH_SOURCE:-${(%):-%x}}")" && pwd)
T=$HOME/dev/toolchains/rust-m68k
export RUSTUP_HOME=$T/rustup CARGO_HOME=$T/cargo
export PATH=$AMIGA_RUST_DIR:$T/cargo/bin:$PATH
# Our rustc: nightly 522d96a57 rebuilt with the LLVM M68k fix for llvm-project #152816 (stock
# nightly rustc miscompiles 68k code, see ../PLAN.md). cargo comes from the rustup nightly.
export RUSTC=$T/rustc-m68k/bin/rustc
# build-std reads std's sources from here: our patched copy (see std-patch/).
export __CARGO_TESTS_ONLY_SRC_ROOT=$T/src-amiga/library
export AMIGA_TARGET=$AMIGA_RUST_DIR/m68k-unknown-amigaos.json
amiga_cargo() { cargo "$@" --target "$AMIGA_TARGET" -Zbuild-std=std,panic_abort -Zjson-target-spec; }
