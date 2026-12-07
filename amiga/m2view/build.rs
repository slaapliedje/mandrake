//! Compiles the V4 display layer (`c/v4screen.c`) with the AmigaOS gcc16 for the m68k target and
//! links it into the binary. The object is named `.obj`, not `.o`: the linker wrapper converts
//! `.o` files from ELF, and hands anything else to gcc16's final link as it is.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=c/v4screen.c");
    println!("cargo:rerun-if-env-changed=AMIGA_GCC16");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("m68k") {
        return;
    }
    let gcc16 = std::env::var("AMIGA_GCC16").unwrap_or_else(|_| {
        format!(
            "{}/dev/toolchains/amigaos-gcc16",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let obj = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("v4screen.obj");
    let ok = Command::new(format!("{gcc16}/bin/m68k-amigaos-gcc"))
        .args([
            "-O2",
            "-m68060",
            "-mhard-float",
            "-Wall",
            "-Wextra",
            "-Werror",
        ])
        .args(["-x", "c", "-c", "c/v4screen.c", "-o"])
        .arg(&obj)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "m2view: compiling c/v4screen.c with gcc16 failed");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
