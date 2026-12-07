//! Compiles the C kernels in `c/`: with the m68k GCC of the Rust toolchain (ELF, no leading
//! underscore, the same ABI as the Rust objects) for the AmigaOS target, with the host `cc`
//! elsewhere (for the comparison tests). Skipped for wasm32; `m2soft_c` says they are there.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(m2soft_c)");
    println!("cargo:rerun-if-changed=c/tri_setup.c");
    println!("cargo:rerun-if-env-changed=M2SOFT_M68K_CC");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if arch == "wasm32" {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let (cc, ar, flags): (String, String, &[&str]) = if arch == "m68k" {
        let cc = std::env::var("M2SOFT_M68K_CC").unwrap_or_else(|_| {
            format!(
                "{}/dev/toolchains/rust-m68k/gccjit/install/bin/m68k-linux-gnu-gcc",
                std::env::var("HOME").unwrap_or_default()
            )
        });
        let ar = cc
            .strip_suffix("gcc")
            .map_or("ar".into(), |p| format!("{p}ar"));
        (
            cc,
            ar,
            &["-O2", "-m68060", "-ffreestanding", "-fno-pic", "-Wall"],
        )
    } else {
        ("cc".into(), "ar".into(), &["-O2", "-fPIC", "-Wall"])
    };
    let obj = out.join("tri_setup.o");
    let ok = Command::new(&cc)
        .args(flags)
        .args(["-c", "c/tri_setup.c", "-o"])
        .arg(&obj)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        panic!("m2soft: compiling c/tri_setup.c with {cc} failed");
    }
    let lib = out.join("libm2soft_c.a");
    let _ = std::fs::remove_file(&lib);
    let ok = Command::new(&ar)
        .arg("rcs")
        .arg(&lib)
        .arg(&obj)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        panic!("m2soft: {ar} failed");
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=m2soft_c");
    println!("cargo:rustc-cfg=m2soft_c");
}
