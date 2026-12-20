use std::path::PathBuf;
use std::process::ExitCode;

use mandrake_m3_in_m2::build_m3_web_demo_data;

fn usage() {
    eprintln!(
        "Usage: build_m3_demo_data --demo <MYTH2_DEMO_DIR> --full <FULL_MYTH2_DIR> --m3 <MYTH3_DIR_OR_TAG> --out <OUT_DIR>"
    );
}

fn parse_args() -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), String> {
    let mut demo = None;
    let mut full = None;
    let mut m3 = None;
    let mut out = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = args.next().map(PathBuf::from),
            "--full" => full = args.next().map(PathBuf::from),
            "--m3" => m3 = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let demo = demo.ok_or_else(|| "missing --demo".to_owned())?;
    let full = full.ok_or_else(|| "missing --full".to_owned())?;
    let m3 = m3.ok_or_else(|| "missing --m3".to_owned())?;
    let out = out.ok_or_else(|| "missing --out".to_owned())?;
    Ok((demo, full, m3, out))
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn main() -> ExitCode {
    let (demo, full, m3, out) = match parse_args() {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            usage();
            return ExitCode::from(2);
        }
    };

    match build_m3_web_demo_data(&demo, &full, &m3, &out) {
        Ok(report) => {
            println!(
                "Packaged M3-in-M2 web demo data -> {}",
                report.out_dir.display()
            );
            println!(
                "  M3 MP maps: {} (root M2 tags: {}, transitive: {}, supplemented: {})",
                report.mesh_count,
                report.root_tags_collected,
                report.transitive_tags_collected,
                report.added_tags_total
            );
            for arch in &report.archives {
                println!(
                    "  tags/{:<27} {:>4} demo + {:>4} added = {:>6.2} MiB (checksum {:08x})",
                    arch.name,
                    arch.demo_tags,
                    arch.added_tags,
                    mib(arch.output_bytes),
                    u32::from_be_bytes(arch.checksum)
                );
            }
            println!(
                "  plugins/ ({} files): {:.2} MiB ({})",
                report.copied_plugins.len(),
                mib(report.total_plugins_bytes),
                report.copied_plugins.join(", ")
            );
            println!(
                "  m3_maps/myth3_mp_base.tag: {:.2} MiB",
                mib(report.m3_base_bytes)
            );
            println!(
                "  TOTAL: {:.2} MiB ({} bytes)",
                mib(report.total_bytes),
                report.total_bytes
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
