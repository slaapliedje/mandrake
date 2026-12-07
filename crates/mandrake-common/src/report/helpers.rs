use std::path::{Path, PathBuf};

use super::{MAX_CLI_ARG_BYTES, MAX_LIST_ENTRIES, RedactionContext, redact_cli_args};

#[derive(Clone, Debug)]
pub struct BoundedTailBuffer {
    buf: Vec<u8>,
    cap: usize,
    head: usize,
    filled: bool,
}

impl BoundedTailBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: Vec::new(),
            cap,
            head: 0,
            filled: false,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    pub fn max_len(&self) -> usize {
        self.cap
    }

    pub fn push_slice(&mut self, data: &[u8]) {
        if self.cap == 0 || data.is_empty() {
            return;
        }
        if self.buf.capacity() < self.cap {
            self.buf.reserve_exact(self.cap - self.buf.len());
        }
        if data.len() >= self.cap {
            let tail = &data[data.len() - self.cap..];
            self.buf.clear();
            self.buf.extend_from_slice(tail);
            self.head = 0;
            self.filled = true;
            return;
        }
        if !self.filled {
            let avail = self.cap - self.buf.len();
            if data.len() <= avail {
                self.buf.extend_from_slice(data);
                if self.buf.len() == self.cap {
                    self.filled = true;
                    self.head = 0;
                }
            } else {
                self.buf.extend_from_slice(&data[..avail]);
                self.filled = true;
                let rem = &data[avail..];
                self.buf[..rem.len()].copy_from_slice(rem);
                self.head = rem.len();
            }
            return;
        }
        let first = (self.cap - self.head).min(data.len());
        self.buf[self.head..self.head + first].copy_from_slice(&data[..first]);
        let rest = data.len() - first;
        if rest > 0 {
            self.buf[..rest].copy_from_slice(&data[first..]);
            self.head = rest;
        } else {
            self.head = (self.head + first) % self.cap;
        }
    }

    pub fn snapshot_bytes(&self) -> Vec<u8> {
        if !self.filled || self.head == 0 {
            return self.buf.clone();
        }
        let mut out = Vec::with_capacity(self.buf.len());
        out.extend_from_slice(&self.buf[self.head..]);
        out.extend_from_slice(&self.buf[..self.head]);
        out
    }

    pub fn snapshot_utf8(&self) -> String {
        let bytes = self.snapshot_bytes();
        let text = String::from_utf8_lossy(&bytes);
        if self.filled
            && let Some(pos) = text.find('\n')
            && pos < 512
            && pos + 1 < text.len()
        {
            return text[pos + 1..].to_owned();
        }
        text.into_owned()
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        if self.filled && self.head != 0 {
            self.buf.rotate_left(self.head);
        }
        self.buf
    }
}

pub fn logs_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("logs")
}

pub fn crash_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("crash")
}

pub fn last_session_path(config_dir: &Path) -> PathBuf {
    crash_dir(config_dir).join("last-session.json")
}

pub fn running_lock_path(config_dir: &Path) -> PathBuf {
    crash_dir(config_dir).join("running.lock")
}

pub fn truncate_utf8_head(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub fn truncate_utf8_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

pub fn sanitize_cli_args(args: &[String], ctx: &RedactionContext) -> Vec<String> {
    redact_cli_args(args, ctx)
        .into_iter()
        .take(MAX_LIST_ENTRIES)
        .map(|arg| truncate_utf8_head(&arg, MAX_CLI_ARG_BYTES))
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn unix_timestamp_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn parse_macos_product_version(plist: &str) -> Option<String> {
    let key = "<key>ProductVersion</key>";
    let after = plist.split_once(key)?.1;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    let ver = after[start..start + end].trim();
    (!ver.is_empty())
        .then(|| truncate_utf8_head(&format!("macOS {ver}"), super::MAX_SHORT_FIELD_BYTES))
}

pub fn detect_os_version() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/os-release") {
            for line in text.lines() {
                if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                    let clean = val.trim().trim_matches('"').trim();
                    if !clean.is_empty() {
                        return Some(truncate_utf8_head(clean, super::MAX_SHORT_FIELD_BYTES));
                    }
                }
            }
        }
        if let Ok(rel) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
            let trimmed = rel.trim();
            if !trimmed.is_empty() {
                return Some(truncate_utf8_head(
                    &format!("Linux {trimmed}"),
                    super::MAX_SHORT_FIELD_BYTES,
                ));
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let text =
            std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
        parse_macos_product_version(&text)
    }
    #[cfg(target_os = "windows")]
    {
        Some("Windows".to_owned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}
