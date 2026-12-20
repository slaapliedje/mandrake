#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Myth II 3D Client, the native binary: the logger and the command line, then [`mandrake_client::run`].

fn main() -> anyhow::Result<()> {
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(code) = mandrake_client::try_run_check_preset(&raw_args) {
        std::process::exit(code);
    }
    if let Some(conf_path) = mandrake_client::user_dirs::extract_conf_arg(&raw_args) {
        mandrake_client::user_dirs::init_from_conf(&conf_path);
    }
    raise_nofile_limit();
    // SAFETY: called at process startup before any worker threads are spawned.
    unsafe { mandrake_client::init_audio_env() };
    // Stderr: a map's end prints the carnage report on stdout, which holds nothing else.
    let log_writer = mandrake_client::crash_report::init_tee_log_writer();
    tracing_subscriber::fmt()
        .with_env_filter(mandrake_client::log_filter())
        .with_writer(log_writer)
        .init();
    mandrake_client::crash_report::install_panic_hook();
    let raw_cli: Vec<String> = raw_args
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    mandrake_client::crash_report::record_raw_cli_args(&raw_cli);
    // `--help` and a bad command line exit here, as clap's `parse` does.
    let args = mandrake_client::parse_command_line(raw_args).unwrap_or_else(|e| e.exit());
    if let Err(err) = mandrake_client::run(args) {
        mandrake_client::crash_report::record_fatal_error(&err);
        return Err(err);
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn raise_nofile_limit() {
    #[cfg(target_os = "macos")]
    type Rlim = u64;
    #[cfg(target_os = "linux")]
    type Rlim = std::ffi::c_ulong;

    #[cfg(target_os = "macos")]
    const RLIMIT_NOFILE: std::ffi::c_int = 8;
    #[cfg(target_os = "linux")]
    const RLIMIT_NOFILE: std::ffi::c_int = 7;

    // macOS Finder-launched apps start with a soft limit of 256; 10240 (OPEN_MAX) is the highest
    // soft limit accepted by setrlimit on older macOS releases.
    const TARGET_NOFILE: Rlim = 10_240;

    #[repr(C)]
    struct Rlimit {
        rlim_cur: Rlim,
        rlim_max: Rlim,
    }

    unsafe extern "C" {
        fn getrlimit(resource: std::ffi::c_int, rlp: *mut Rlimit) -> std::ffi::c_int;
        fn setrlimit(resource: std::ffi::c_int, rlp: *const Rlimit) -> std::ffi::c_int;
    }

    let mut lim = Rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `lim` is a valid out-pointer matching the platform's `struct rlimit` layout.
    if unsafe { getrlimit(RLIMIT_NOFILE, &mut lim) } != 0 {
        return;
    }
    let target = lim.rlim_max.min(TARGET_NOFILE);
    if lim.rlim_cur < target {
        lim.rlim_cur = target;
        // SAFETY: `lim` points to a valid `struct rlimit` with `rlim_cur <= rlim_max`.
        unsafe {
            setrlimit(RLIMIT_NOFILE, &lim);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn raise_nofile_limit() {}
