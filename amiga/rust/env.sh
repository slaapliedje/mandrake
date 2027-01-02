# Source this to build Rust for m68k-unknown-amigaos:  . amiga/rust/env.sh
AMIGA_RUST_DIR=$(cd "$(dirname "${BASH_SOURCE:-${(%):-%x}}")" && pwd)
T=$HOME/dev/toolchains/rust-m68k
export RUSTUP_HOME=$T/rustup CARGO_HOME=$T/cargo
export PATH=$AMIGA_RUST_DIR:$T/cargo/bin:$PATH
# Our rustc: nightly 522d96a57 with the GCC codegen backend. 68k code goes through GCC
# (libgccjit from the rust-lang/gcc fork, built as a cross compiler for m68k-linux-gnu); LLVM's
# M68k backend miscompiles (see ../PLAN.md). cargo comes from the rustup nightly.
export RUSTC=$T/rustc-m68k-gcc/bin/rustc
export CG_GCCJIT_LIBRARY_PATH=$T/gccjit/install/lib/libgccjit.so
export LD_LIBRARY_PATH=$T/gccjit/install/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export PATH=$T/gccjit/install/bin:$PATH
# A copy of the GCC backend with our float-cast patch, if it has been built (cg-gcc/README.md): 3-4%
# more frames a second. It goes with the rustup nightly's rustc, the same commit as ours.
# AMIGA_STOCK_BACKEND=1 uses the unpatched one.
AMIGA_BACKEND=gcc
if [ -z "${AMIGA_STOCK_BACKEND:-}" ] && [ -e "$T/cg-gcc-fast/target/release/librustc_codegen_gcc.so" ]; then
    AMIGA_BACKEND=$T/cg-gcc-fast/target/release/librustc_codegen_gcc.so
    export RUSTC=$RUSTUP_HOME/toolchains/nightly-x86_64-unknown-linux-gnu/bin/rustc
fi
# GCC's assembly goes through this filter (cg-gcc/as-wrapper, installed over the assembler). Cargo
# does not see a change to it: move target/m68k-unknown-amigaos away to rebuild with another one.
export AMIGA_AS_FILTER=${AMIGA_AS_FILTER:-$AMIGA_RUST_DIR/../tools/asfilter.py}
# RUSTFLAGS reach only target crates when --target is given (build scripts stay on LLVM/x86).
# AMIGA_FRAME_POINTER=1 adds -fno-omit-frame-pointer (to GCC through -Cllvm-args; cg_gcc ignores
# -Cforce-frame-pointers), which amiga/tools/probes/pcstack needs to walk the call stack. It is
# off by default: that build miscompiles the units' sprites away on the V4 (bugs/frame-pointer.md).
export RUSTFLAGS="-Zcodegen-backend=$AMIGA_BACKEND ${AMIGA_FRAME_POINTER:+-Cllvm-args=-fno-omit-frame-pointer }${AMIGA_RUSTFLAGS:-}"
# build-std reads std's sources from here: our patched copy (see std-patch/).
export __CARGO_TESTS_ONLY_SRC_ROOT=$T/src-amiga/library
export AMIGA_TARGET=$AMIGA_RUST_DIR/m68k-unknown-amigaos.json
# GCC 17 (rust-lang fork) emits an invalid `sub.l mem,mem` in proc_macro at -O2. proc_macro is
# never linked into a 68k program, so build-std builds it unoptimized.
# The C runtime is compiled when the wrapper links, which cargo does not track: after changing
# rt/amiga_rt.c, touch the program's main.rs (or cargo clean) so it relinks.
# The sim's crates are built as one code-generation unit each (more inlining): the game step is
# ~11% faster on the V4, with the same draws on the test film. Not for every crate: one unit for
# all of them crashed m2view, and for mandrake-sprites/-view it misplaced scenery sprites (see
# bugs/codegen-units-1.md).
AMIGA_ONE_UNIT=(mandrake-sim mandrake-math mandrake-tag mandrake-rec)
amiga_cargo() { local c=(); for k in "${AMIGA_ONE_UNIT[@]}"; do c+=(--config "profile.release.package.$k.codegen-units=1"); done; cargo "$@" "${c[@]}" --config 'profile.release.package.proc_macro.opt-level=0' --config 'profile.dev.package.proc_macro.opt-level=0' --target "$AMIGA_TARGET" -Zbuild-std=std,panic_abort -Zjson-target-spec; }
