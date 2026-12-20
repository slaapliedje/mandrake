# Rust std for AmigaOS (target_os = "amigaos")

`0001-std-amigaos.patch` applies to the `library/` tree of rust-src from nightly 2026-12-05
(522d96a57). It adds an AmigaOS platform layer modelled on the vexos one: allocator, stdio, fs,
time, args, env, random, exit, single-threaded TLS and sync, and std::net (TCP and UDP over IPv4
through bsdsocket.library, `../rt/amiga_net.c`). The OS calls go through
`../rt/amiga_rt.c`, which the target's linker (`../m68k-amigaos-link`) builds and links in.

Apply to a fresh copy:

    T=~/dev/toolchains/rust-m68k
    cp -a $T/rustup/toolchains/<nightly>/lib/rustlib/src/rust/. $T/src-amiga/
    cd $T/src-amiga && git init -q && git add -A && git commit -qm base && git apply <this dir>/0001-std-amigaos.patch

`env.sh` points cargo's build-std at that copy (`__CARGO_TESTS_ONLY_SRC_ROOT`).
