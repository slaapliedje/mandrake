use std::path::{Path, PathBuf};

pub fn pick_folder(prompt: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    mandrake_common::desktop::pick_folder(prompt, start_dir)
}

pub fn open_in_os(path: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    mandrake_common::desktop::open_in_os(path)
}

pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(format!("Refusing to open non-HTTP URL: {url}"));
    }
    open_in_os(Path::new(url))
}

pub fn pick_open_image_file(prompt: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    mandrake_common::desktop::pick_open_image_file(prompt, start_dir)
}

pub fn pick_open_files(
    prompt: &str,
    start_dir: Option<&Path>,
    filter_name: &str,
    exts: &[&str],
) -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    mandrake_common::desktop::pick_open_files(prompt, start_dir, filter_name, exts)
}

pub fn pick_save_file(
    prompt: &str,
    start_dir: Option<&Path>,
    default_name: &str,
    filter_name: &str,
    ext: &str,
) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    mandrake_common::desktop::pick_save_file(prompt, start_dir, default_name, filter_name, ext)
}
