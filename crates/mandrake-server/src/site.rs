use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PLUGIN_MISS_RESCAN: Duration = Duration::from_secs(2);
const MAX_M3_BALANCE_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteConfig {
    pub web_root: Option<PathBuf>,
    pub game_dir: Option<PathBuf>,
    pub plugins_dir: Option<PathBuf>,
    pub downloads_dir: Option<PathBuf>,
    pub offered_plugins: Option<Vec<String>>,
    pub allow_downloads: Option<bool>,
    pub max_download_bytes: Option<u64>,
    pub tfl_dir: Option<PathBuf>,
    pub experimental_m3_maps: bool,
    pub serve_m3_maps: bool,
    pub m3_maps_dir: Option<PathBuf>,
    pub m3_assets_dir: Option<PathBuf>,
    pub myth3_data: Option<PathBuf>,
}

impl SiteConfig {
    pub fn allows_plugin_downloads(&self) -> bool {
        self.allow_downloads == Some(true)
            && (self.downloads_dir.is_some()
                || (self.experimental_m3_maps && self.m3_maps_dir.is_some()))
    }

    pub fn effective_max_download_bytes(&self) -> u64 {
        self.max_download_bytes
            .unwrap_or(mandrake_common::plugin_registry::DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES)
    }
}

const TFL_PRIVATE_GROUPS: [&str; 1] = ["RECO"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    File {
        head: Vec<u8>,
        path: PathBuf,
    },
    Bytes {
        head: Vec<u8>,
        body: Vec<u8>,
    },
    Part {
        head: Vec<u8>,
        path: PathBuf,
        start: u64,
        len: u64,
    },
}

impl Reply {
    pub fn status(&self) -> &str {
        let head = match self {
            Reply::File { head, .. } | Reply::Bytes { head, .. } | Reply::Part { head, .. } => head,
        };
        std::str::from_utf8(&head[9..12.min(head.len())]).unwrap_or("?")
    }
}

pub fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        Some("css") => "text/css; charset=utf-8",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("txt" | "md" | "toml") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

use crate::http::percent_decode;

fn segment(s: &str) -> Option<String> {
    let s = percent_decode(s)?;
    let ok = !s.is_empty()
        && !s.starts_with('.')
        && !s.contains(['/', '\\', '\0'])
        && !s.chars().any(char::is_control);
    ok.then_some(s)
}

fn version(meta: &fs::Metadata) -> String {
    let t = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("{t}-{}", meta.len())
}

fn head(status: &str, kind: &str, len: u64, cache: &str, etag: Option<&str>) -> Vec<u8> {
    head_with(status, kind, len, cache, etag, "")
}

fn head_with(
    status: &str,
    kind: &str,
    len: u64,
    cache: &str,
    etag: Option<&str>,
    extra: &str,
) -> Vec<u8> {
    let etag = etag
        .map(|e| format!("ETag: \"{e}\"\r\n"))
        .unwrap_or_default();
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\nCache-Control: {cache}\r\n{etag}{extra}X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

const CODINGS: [(&str, &str); 2] = [("br", "br"), ("gz", "gzip")];

fn accepts(accept_encoding: &str, coding: &str) -> bool {
    let mut named = None;
    let mut star = None;
    for item in accept_encoding.split(',') {
        let mut params = item.split(';');
        let name = params.next().unwrap_or("").trim();
        let q = params
            .filter_map(|p| p.trim().strip_prefix("q=").or(p.trim().strip_prefix("Q=")))
            .find_map(|q| q.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        if name.eq_ignore_ascii_case(coding) {
            named = Some(q > 0.0);
        } else if name == "*" {
            star = Some(q > 0.0);
        }
    }
    named.or(star).unwrap_or(false)
}

fn compressed(
    path: &Path,
    meta: &fs::Metadata,
    accept_encoding: Option<&str>,
) -> (Option<(PathBuf, &'static str, fs::Metadata)>, bool) {
    let mut any = false;
    for (suffix, coding) in CODINGS {
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(suffix);
        let copy = PathBuf::from(name);
        let Ok(m) = fs::metadata(&copy) else {
            continue;
        };
        if !m.is_file() || m.modified().ok() < meta.modified().ok() {
            continue;
        }
        any = true;
        if accept_encoding.is_some_and(|a| accepts(a, coding)) {
            return (Some((copy, coding, m)), true);
        }
    }
    (None, any)
}

fn not_found() -> Reply {
    Reply::Bytes {
        head: head("404 Not Found", "text/plain", 10, "no-store", None),
        body: b"not found\n".to_vec(),
    }
}

fn file(
    dir: &Path,
    name: &str,
    cache: &str,
    if_none_match: Option<&str>,
    accept_encoding: Option<&str>,
    allow_compressed: bool,
) -> Reply {
    let path = dir.join(name);
    let Ok(meta) = fs::metadata(&path) else {
        return not_found();
    };
    if !meta.is_file() {
        return not_found();
    }
    let kind = content_type(&path);
    let (copy, varies) = if allow_compressed {
        compressed(&path, &meta, accept_encoding)
    } else {
        (None, false)
    };
    let vary = if varies {
        "Vary: Accept-Encoding\r\n"
    } else {
        ""
    };
    let (send, v, extra) = match copy {
        Some((copy, coding, m)) => (
            copy,
            format!("{}-{coding}", version(&m)),
            format!("Content-Encoding: {coding}\r\n{vary}"),
        ),
        None => (path, version(&meta), vary.to_string()),
    };
    if if_none_match.is_some_and(|m| m.split(',').any(|t| t.trim().trim_matches('"') == v)) {
        return Reply::Bytes {
            head: format!(
                "HTTP/1.1 304 Not Modified\r\nCache-Control: {cache}\r\nETag: \"{v}\"\r\n{vary}Connection: close\r\n\r\n"
            )
            .into_bytes(),
            body: Vec::new(),
        };
    }
    let len = fs::metadata(&send).map_or(0, |m| m.len());
    Reply::File {
        head: head_with("200 OK", kind, len, cache, Some(&v), &extra),
        path: send,
    }
}

fn files_of(dir: &Path) -> io::Result<Vec<(String, fs::Metadata)>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let Ok(e) = e else {
            continue;
        };
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::metadata(e.path()) else {
            continue;
        };
        if meta.is_file() {
            out.push((name, meta));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub(crate) fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn push_list_rows(rows: &mut Vec<String>, prefix: &str, dir: &Path) {
    for (name, meta) in files_of(dir).unwrap_or_default() {
        rows.push(format!(
            "{{\"path\":{},\"size\":{},\"version\":{}}}",
            json_string(&format!("{prefix}/{name}")),
            meta.len(),
            json_string(&version(&meta))
        ));
    }
}

fn is_served_m3_map_file(name: &str) -> bool {
    mandrake_m3_in_m2::is_balance_overlay_filename(name)
        || Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
}

pub fn game_list(config: &SiteConfig) -> String {
    let mut rows = Vec::new();
    if let Some(g) = &config.game_dir {
        push_list_rows(&mut rows, "tags", &g.join("tags"));
    }
    if let Some(p) = &config.plugins_dir {
        push_list_rows(&mut rows, "plugins", p);
    }
    if config.experimental_m3_maps
        && config.serve_m3_maps
        && let Some(dir) = &config.m3_maps_dir
    {
        for (name, meta) in files_of(dir).unwrap_or_default() {
            if is_served_m3_map_file(&name) {
                rows.push(format!(
                    "{{\"path\":{},\"size\":{},\"version\":{}}}",
                    json_string(&format!("m3_maps/{name}")),
                    meta.len(),
                    json_string(&version(&meta))
                ));
            }
        }
    }
    format!("[{}]\n", rows.join(","))
}

fn is_valid_tfl_plugin(path: &Path) -> bool {
    let has_gor_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gor"));
    if !has_gor_ext {
        return false;
    }
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let Ok(Some((header, file_len))) = mandrake_tag::tfl::gor::read_gor_header(&mut f) else {
        return false;
    };
    if !header.is_valid_external_plugin(file_len) {
        return false;
    }
    let Ok(Some((header, tags))) = mandrake_tag::tfl::gor::read_gor_directory(&mut f) else {
        return false;
    };
    header.holds_its_data(&tags)
}

pub fn tfl_list(config: &SiteConfig) -> String {
    let mut rows = Vec::new();
    if let Some(t) = &config.tfl_dir {
        let tags = t.join("tags");
        push_list_rows(&mut rows, "tags", &tags);
        let plugins_dir = tags.join("plugins");
        for (name, meta) in files_of(&plugins_dir).unwrap_or_default() {
            if is_valid_tfl_plugin(&plugins_dir.join(&name)) {
                rows.push(format!(
                    "{{\"path\":{},\"size\":{},\"version\":{}}}",
                    json_string(&format!("tags/plugins/{name}")),
                    meta.len(),
                    json_string(&version(&meta))
                ));
            }
        }
        let mut groups: Vec<String> = fs::read_dir(tags.join("Local"))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|g| !g.starts_with('.') && !TFL_PRIVATE_GROUPS.contains(&g.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        groups.sort();
        for g in groups {
            push_list_rows(
                &mut rows,
                &format!("tags/Local/{g}"),
                &tags.join("Local").join(&g),
            );
        }
    }
    format!("[{}]\n", rows.join(","))
}

pub fn plugin_checksum(path: &Path) -> Option<u32> {
    use mandrake_common::plugin_registry::{
        is_protected_stock_archive_name, is_safe_plugin_filename,
    };
    use std::io::Read;
    if mandrake_m3_in_m2::is_non_redistributable_m3_archive(path) {
        return None;
    }
    let file_name = path.file_name().and_then(|s| s.to_str())?;
    if !is_safe_plugin_filename(file_name) || is_protected_stock_archive_name(file_name) {
        return None;
    }
    let mut b = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
    fs::File::open(path).ok()?.read_exact(&mut b).ok()?;
    let h = mandrake_tag::header::SBMonoHeader::read(&mut &b[..]).ok()?;
    if is_protected_stock_archive_name(&h.name_as_str()) {
        return None;
    }
    let signed = h.signature == mandrake_tag::header::SBMonoHeader::SIG_DNG2
        || h.signature == mandrake_tag::header::SBMonoHeader::SIG_MTH2;
    let checksum = u32::from_be_bytes(h.checksum);
    (signed
        && h.r#type == mandrake_tag::tag_files::TYPE_PLUGIN
        && checksum != 0
        && checksum != u32::MAX)
        .then_some(checksum)
}

#[derive(Clone)]
struct CachedFile {
    modified: Option<SystemTime>,
    size: u64,
    checksum: Option<u32>,
}

struct DirCache {
    dir_modified: Option<SystemTime>,
    last_scan: Instant,
    files: BTreeMap<String, CachedFile>,
    by_checksum: HashMap<u32, Vec<String>>,
}

impl DirCache {
    fn find(&self, offered: Option<&[String]>, checksum: u32) -> Option<(&str, &CachedFile)> {
        let names = self.by_checksum.get(&checksum)?;
        let name = names
            .iter()
            .find(|n| offered.is_none_or(|o| o.iter().any(|x| x == *n)))?;
        self.files.get(name).map(|f| (name.as_str(), f))
    }

    fn scan(dir: &Path, prev: Option<&DirCache>) -> Option<DirCache> {
        let dir_modified = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
        let listed = files_of(dir).ok()?;
        let mut files = BTreeMap::new();
        let mut by_checksum: HashMap<u32, Vec<String>> = HashMap::new();
        for (name, meta) in listed {
            let modified = meta.modified().ok();
            let size = meta.len();
            let checksum = prev
                .and_then(|p| p.files.get(&name))
                .filter(|c| c.modified == modified && c.size == size)
                .map_or_else(|| plugin_checksum(&dir.join(&name)), |c| c.checksum);
            if let Some(c) = checksum {
                by_checksum.entry(c).or_default().push(name.clone());
            }
            files.insert(
                name,
                CachedFile {
                    modified,
                    size,
                    checksum,
                },
            );
        }
        Some(DirCache {
            dir_modified,
            last_scan: Instant::now(),
            files,
            by_checksum,
        })
    }
}

fn plugin_cache() -> &'static Mutex<HashMap<PathBuf, DirCache>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, DirCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn offered_plugin(config: &SiteConfig, checksum: u32) -> Option<PathBuf> {
    if !config.allows_plugin_downloads() || checksum == 0 || checksum == u32::MAX {
        return None;
    }
    let max_bytes = config.effective_max_download_bytes();
    if let Some(path) = offered_standard_plugin(config, checksum)
        && fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= max_bytes)
    {
        return Some(path);
    }
    if config.experimental_m3_maps
        && let Some(path) = offered_m3_plugin(config, checksum)
        && fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= max_bytes)
    {
        return Some(path);
    }
    None
}

fn offered_standard_plugin(config: &SiteConfig, checksum: u32) -> Option<PathBuf> {
    let dir = config.downloads_dir.as_ref()?;
    let offered = config.offered_plugins.as_deref();
    let hit = {
        let cache = plugin_cache().lock().unwrap();
        cache.get(dir).map(|entry| {
            let found = entry
                .find(offered, checksum)
                .map(|(name, file)| (dir.join(name), file.modified, file.size));
            (found, entry.dir_modified, entry.last_scan)
        })
    };
    if let Some((Some((path, modified, size)), _, _)) = &hit
        && let Ok(meta) = fs::metadata(path)
        && meta.is_file()
        && meta.modified().ok() == *modified
        && meta.len() == *size
    {
        return Some(path.clone());
    }
    if let Some((None, cached_mtime, last_scan)) = hit {
        let now_mtime = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
        if now_mtime == cached_mtime && last_scan.elapsed() < PLUGIN_MISS_RESCAN {
            return None;
        }
    }
    let mut cache = plugin_cache().lock().unwrap();
    let scanned = DirCache::scan(dir, cache.get(dir));
    match scanned {
        Some(entry) => {
            let found = entry
                .find(offered, checksum)
                .map(|(name, _)| dir.join(name));
            cache.insert(dir.clone(), entry);
            found
        }
        None => {
            cache.remove(dir);
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct M3CacheKey {
    m3_assets_dir: Option<PathBuf>,
    m3_maps_dir: Option<PathBuf>,
    myth3_data: Option<PathBuf>,
    downloads_dir: Option<PathBuf>,
}

impl M3CacheKey {
    fn from_config(config: &SiteConfig) -> Self {
        Self {
            m3_assets_dir: config.m3_assets_dir.clone(),
            m3_maps_dir: config.m3_maps_dir.clone(),
            myth3_data: config.myth3_data.clone(),
            downloads_dir: config.downloads_dir.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        self.m3_assets_dir.is_none()
            && self.m3_maps_dir.is_none()
            && self.myth3_data.is_none()
            && self.downloads_dir.is_none()
    }
}

#[derive(Clone)]
struct CachedM3Plugin {
    path: PathBuf,
    file_name: String,
    modified: Option<SystemTime>,
    size: u64,
}

struct M3DirCache {
    dir_mtimes: Vec<Option<SystemTime>>,
    last_scan: Instant,
    scan_gen: u64,
    by_checksum: HashMap<u32, Vec<CachedM3Plugin>>,
}

fn dir_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

fn same_dir(a: Option<&Path>, b: &Path) -> bool {
    let Some(a) = a else {
        return false;
    };
    if a == b {
        return true;
    }
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(ca), Ok(cb)) if ca == cb)
}

fn m3_dir_mtimes(key: &M3CacheKey) -> Vec<Option<SystemTime>> {
    let mut out = Vec::new();
    if let Some(dir) = &key.m3_maps_dir {
        out.push(dir_mtime(dir));
    }
    if let Some(dir) = &key.downloads_dir
        && !same_dir(key.m3_maps_dir.as_deref(), dir)
    {
        out.push(dir_mtime(dir));
    }
    if let Some(dir) = &key.m3_assets_dir {
        out.push(dir_mtime(dir));
        out.push(dir_mtime(&dir.join("tags")));
        out.push(dir_mtime(&dir.join("plugins")));
    }
    if let Some(dir) = &key.myth3_data {
        out.push(dir_mtime(dir));
        out.push(dir_mtime(&dir.join("tags")));
        out.push(dir_mtime(&dir.join("plugins")));
    }
    out
}

fn is_excluded_m3_plugin_filename(name: &str) -> bool {
    name.eq_ignore_ascii_case(mandrake_tag::m3::M3_PATCH_ARCHIVE)
        || name.eq_ignore_ascii_case(mandrake_tag::m3::M3_BALLISTIC_PLUGIN)
        || name.eq_ignore_ascii_case(mandrake_m3_in_m2::COMPACT_BASE_ARCHIVE_NAME)
}

fn read_m3_monolith_header(path: &Path) -> Option<mandrake_tag::SBMonoHeader> {
    let mut file = fs::File::open(path).ok()?;
    let header = mandrake_tag::SBMonoHeader::read(&mut file).ok()?;
    (header.signature == mandrake_tag::SBMonoHeader::SIG_DNG2
        || header.signature == mandrake_tag::SBMonoHeader::SIG_MTH2)
        .then_some(header)
}

fn read_bounded_balance_overlay(path: &Path) -> Option<mandrake_m3_in_m2::M3BalanceOverlay> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_M3_BALANCE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_M3_BALANCE_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_M3_BALANCE_BYTES {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    mandrake_m3_in_m2::M3BalanceOverlay::from_toml(&text).ok()
}

fn scan_m3_plugin_file(
    path: &Path,
    file_name: &str,
    expected_len: Option<u64>,
) -> Option<mandrake_m3_in_m2::M3PluginFile> {
    if is_excluded_m3_plugin_filename(file_name) {
        return None;
    }
    let header = read_m3_monolith_header(path)?;
    if header.r#type != mandrake_tag::tag_files::TYPE_PLUGIN {
        return None;
    }
    if let Some(len) = expected_len
        && u64::from(header.size) != len
    {
        return None;
    }
    let vfs = mandrake_common::game_vfs();
    let archive = mandrake_tag::TagArchive::open_lazy(vfs, &path.to_string_lossy()).ok()?;
    let (manifest, manifest_valid) = match mandrake_m3_in_m2::M3M2Manifest::from_archive(&archive) {
        Ok(m) => (m, true),
        Err(_) => (None, false),
    };
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name)
        .to_owned();
    let display_name = manifest
        .as_ref()
        .and_then(|m| m.name.clone())
        .unwrap_or_else(|| {
            let hdr_name = header.name_as_str();
            if hdr_name.trim().is_empty() {
                stem.clone()
            } else {
                hdr_name.trim().to_owned()
            }
        });
    let requires_m3_base = manifest.as_ref().is_none_or(|m| m.requires_m3_base);
    let redistributable = manifest_valid && manifest.as_ref().is_none_or(|m| m.redistributable);
    Some(mandrake_m3_in_m2::M3PluginFile {
        path: path.to_path_buf(),
        file_name: file_name.to_owned(),
        stem,
        display_name,
        header_checksum: u32::from_be_bytes(header.checksum),
        manifest,
        requires_m3_base,
        redistributable,
    })
}

fn record_cached_m3_entry(
    by_checksum: &mut HashMap<u32, Vec<CachedM3Plugin>>,
    checksum: u32,
    path: &Path,
) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    record_cached_m3_entry_with_meta(
        by_checksum,
        checksum,
        path.to_path_buf(),
        file_name.to_owned(),
        &meta,
    );
}

fn record_cached_m3_entry_with_meta(
    by_checksum: &mut HashMap<u32, Vec<CachedM3Plugin>>,
    checksum: u32,
    path: PathBuf,
    file_name: String,
    meta: &fs::Metadata,
) {
    let entries = by_checksum.entry(checksum).or_default();
    if entries.iter().any(|e| e.path == path) {
        return;
    }
    entries.push(CachedM3Plugin {
        path,
        file_name,
        modified: meta.modified().ok(),
        size: meta.len(),
    });
}

fn is_valid_cached_m3_hit(cached: &CachedM3Plugin) -> bool {
    let Ok(meta) = fs::metadata(&cached.path) else {
        return false;
    };
    meta.is_file()
        && meta.modified().ok() == cached.modified
        && meta.len() == cached.size
        && (!mandrake_m3_in_m2::is_balance_overlay_filename(&cached.file_name)
            || meta.len() <= MAX_M3_BALANCE_BYTES)
}

impl M3DirCache {
    fn find(&self, offered: Option<&[String]>, checksum: u32) -> Option<&CachedM3Plugin> {
        let entries = self.by_checksum.get(&checksum)?;
        entries
            .iter()
            .find(|entry| offered.is_none_or(|list| list.iter().any(|x| x == &entry.file_name)))
    }

    fn scan(key: &M3CacheKey, scan_gen: u64) -> Self {
        let dir_mtimes = m3_dir_mtimes(key);
        let mut sources = mandrake_m3_in_m2::discover_m3_assets_with_dirs(
            key.m3_assets_dir.as_deref(),
            None,
            key.myth3_data.as_deref(),
        );

        if let Some(maps_dir) = &key.m3_maps_dir {
            if sources.base.is_none() {
                let compact = maps_dir.join(mandrake_m3_in_m2::COMPACT_BASE_ARCHIVE_NAME);
                if read_m3_monolith_header(&compact).is_some() {
                    sources.base =
                        Some(mandrake_m3_in_m2::M3BaseSource::CompactImport { path: compact });
                }
            }
            let mut maps_plugins = Vec::new();
            let mut seen_names = HashSet::new();
            for (name, _) in files_of(maps_dir).unwrap_or_default() {
                let path = maps_dir.join(&name);
                if mandrake_m3_in_m2::is_balance_overlay_filename(&name) {
                    if let Some(overlay) = read_bounded_balance_overlay(&path) {
                        let stem_len = name
                            .len()
                            .saturating_sub(mandrake_m3_in_m2::M3_BALANCE_EXT.len());
                        let stem = name[..stem_len].to_owned();
                        sources.balances.push(mandrake_m3_in_m2::M3BalanceFile {
                            path,
                            file_name: name,
                            stem,
                            overlay,
                        });
                    }
                    continue;
                }
                if !Path::new(&name)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
                {
                    continue;
                }
                if let Some(plugin) = scan_m3_plugin_file(&path, &name, None)
                    && seen_names.insert(plugin.file_name.to_ascii_lowercase())
                {
                    maps_plugins.push(plugin);
                }
            }
            for plugin in sources.plugins.drain(..) {
                if seen_names.insert(plugin.file_name.to_ascii_lowercase()) {
                    maps_plugins.push(plugin);
                }
            }
            maps_plugins.sort_by(|a, b| {
                a.file_name
                    .to_ascii_lowercase()
                    .cmp(&b.file_name.to_ascii_lowercase())
                    .then_with(|| a.file_name.cmp(&b.file_name))
                    .then_with(|| a.path.cmp(&b.path))
            });
            sources.plugins = maps_plugins;
            sources.balances.sort_by(|a, b| {
                a.file_name
                    .to_ascii_lowercase()
                    .cmp(&b.file_name.to_ascii_lowercase())
                    .then_with(|| a.file_name.cmp(&b.file_name))
                    .then_with(|| a.path.cmp(&b.path))
            });
        }

        let catalog = mandrake_m3_in_m2::M3MapsetCatalog::build(sources).ok();
        let mut by_checksum: HashMap<u32, Vec<CachedM3Plugin>> = HashMap::new();

        if let Some(cat) = &catalog {
            let non_redist_paths: HashSet<&Path> = cat
                .sources
                .plugins
                .iter()
                .filter(|p| !p.redistributable)
                .map(|p| p.path.as_path())
                .collect();
            for entry in &cat.mapsets {
                let path = match entry.plugin.kind {
                    mandrake_m3_in_m2::VirtualPluginKind::Balance => entry.balance_path.as_deref(),
                    mandrake_m3_in_m2::VirtualPluginKind::Plugin
                    | mandrake_m3_in_m2::VirtualPluginKind::Pack => {
                        if entry.manifest.as_ref().is_some_and(|m| !m.redistributable) {
                            None
                        } else {
                            entry
                                .plugin_path
                                .as_deref()
                                .filter(|p| !non_redist_paths.contains(*p))
                                .filter(|p| {
                                    !mandrake_m3_in_m2::is_non_redistributable_m3_archive(p)
                                })
                        }
                    }
                    mandrake_m3_in_m2::VirtualPluginKind::Base => None,
                };
                if let Some(path) = path {
                    record_cached_m3_entry(&mut by_checksum, entry.plugin.checksum, path);
                }
            }
        }

        if let Some(dl_dir) = &key.downloads_dir
            && !same_dir(key.m3_maps_dir.as_deref(), dl_dir)
            && let Ok(listed) = files_of(dl_dir)
        {
            let base_source = catalog.as_ref().and_then(|c| c.sources.base.as_ref());
            let stock_crc = catalog.as_ref().and_then(|c| c.stock_mp_content_crc);
            for (name, meta) in listed {
                let path = dl_dir.join(&name);
                if mandrake_m3_in_m2::is_balance_overlay_filename(&name) {
                    let Some(overlay) = read_bounded_balance_overlay(&path) else {
                        continue;
                    };
                    let target_crc = if let Some(cat) = &catalog {
                        cat.resolve_balance_target(&overlay.target)
                            .map(|m| m.plugin.content_crc)
                    } else if overlay.targets_base() {
                        stock_crc
                    } else {
                        None
                    };
                    if let Some(target_crc) = target_crc {
                        let checksum = mandrake_m3_in_m2::derive_virtual_checksum(
                            mandrake_m3_in_m2::PATCH_SCHEMA_V,
                            target_crc ^ overlay.canonical_crc32(),
                        );
                        record_cached_m3_entry_with_meta(
                            &mut by_checksum,
                            checksum,
                            path,
                            name,
                            &meta,
                        );
                    }
                    continue;
                }
                if !Path::new(&name)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
                {
                    continue;
                }
                if mandrake_m3_in_m2::is_non_redistributable_m3_archive(&path) {
                    continue;
                }
                let Some(plugin_file) = scan_m3_plugin_file(&path, &name, Some(meta.len())) else {
                    continue;
                };
                if !plugin_file.redistributable {
                    continue;
                }
                let Ok(standalone) = plugin_file.open_standalone() else {
                    continue;
                };
                let own_maps = mandrake_m3_in_m2::enumerate_mp_maps(&standalone);
                if own_maps.is_empty() {
                    continue;
                }
                let mesh_ids: Vec<_> = own_maps.iter().map(|m| m.id).collect();
                let content_crc = if !plugin_file.requires_m3_base {
                    Some(mandrake_m3_in_m2::compute_mp_content_crc(
                        &standalone,
                        &mesh_ids,
                    ))
                } else if let (Some(base), Some(stock_crc)) = (base_source, stock_crc) {
                    plugin_file.open_with_base(Some(base)).ok().map(|merged| {
                        mandrake_m3_in_m2::compute_mp_content_crc(&merged, &mesh_ids) ^ stock_crc
                    })
                } else {
                    None
                };
                if let Some(content_crc) = content_crc {
                    let checksum = mandrake_m3_in_m2::derive_virtual_checksum(
                        mandrake_m3_in_m2::PATCH_SCHEMA_V,
                        content_crc,
                    );
                    record_cached_m3_entry_with_meta(&mut by_checksum, checksum, path, name, &meta);
                }
            }
        }

        Self {
            dir_mtimes,
            last_scan: Instant::now(),
            scan_gen,
            by_checksum,
        }
    }
}

fn m3_plugin_cache() -> &'static Mutex<HashMap<M3CacheKey, M3DirCache>> {
    static CACHE: OnceLock<Mutex<HashMap<M3CacheKey, M3DirCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn offered_m3_plugin(config: &SiteConfig, checksum: u32) -> Option<PathBuf> {
    let key = M3CacheKey::from_config(config);
    if key.is_empty() {
        return None;
    }
    let offered = config.offered_plugins.as_deref();
    let snapshot = {
        let cache = m3_plugin_cache().lock().unwrap();
        cache.get(&key).map(|entry| {
            let found = entry.find(offered, checksum).cloned();
            (
                found,
                entry.dir_mtimes.clone(),
                entry.last_scan,
                entry.scan_gen,
            )
        })
    };
    if let Some((Some(cached), _, _, _)) = &snapshot
        && is_valid_cached_m3_hit(cached)
    {
        return Some(cached.path.clone());
    }
    if let Some((None, cached_mtimes, last_scan, _)) = &snapshot
        && m3_dir_mtimes(&key) == *cached_mtimes
        && last_scan.elapsed() < PLUGIN_MISS_RESCAN
    {
        return None;
    }
    let prev_scan_gen = snapshot.as_ref().map(|(_, _, _, scan_gen)| *scan_gen);
    let mut cache = m3_plugin_cache().lock().unwrap();
    if let Some(entry) = cache.get(&key)
        && Some(entry.scan_gen) != prev_scan_gen
    {
        if let Some(found) = entry.find(offered, checksum)
            && is_valid_cached_m3_hit(found)
        {
            return Some(found.path.clone());
        }
        if m3_dir_mtimes(&key) == entry.dir_mtimes && entry.last_scan.elapsed() < PLUGIN_MISS_RESCAN
        {
            return None;
        }
    }
    let next_gen = cache.get(&key).map_or(1, |e| e.scan_gen + 1);
    let entry = M3DirCache::scan(&key, next_gen);
    let found = entry.find(offered, checksum).map(|c| c.path.clone());
    cache.insert(key, entry);
    found
}

fn byte_range(range: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = range.and_then(|r| r.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    let Some((from, to)) = spec.split_once('-') else {
        return Ok(None);
    };
    if spec.contains(',') || from.trim().is_empty() {
        return Ok(None);
    }
    let Ok(start) = from.trim().parse::<u64>() else {
        return Ok(None);
    };
    let end = match to.trim() {
        "" => size,
        t => match t.parse::<u64>() {
            Ok(e) => e.saturating_add(1).min(size),
            Err(_) => return Ok(None),
        },
    };
    if start >= size || end <= start {
        return Err(());
    }
    Ok(Some((start, end - start)))
}

type Sha256CacheEntry = (Option<SystemTime>, String);
type Sha256CacheMap = HashMap<(PathBuf, u64), Sha256CacheEntry>;

fn sha256_cache() -> &'static Mutex<Sha256CacheMap> {
    static CACHE: OnceLock<Mutex<Sha256CacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_plugin_sha256(path: &Path, modified: Option<SystemTime>, size: u64) -> Option<String> {
    let key = (path.to_path_buf(), size);
    if let Some((cached_mod, digest)) = sha256_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        && cached_mod == modified
    {
        return Some(digest);
    }
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut hasher = mandrake_common::report::Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    let mut read_total = 0u64;
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        read_total = read_total.saturating_add(n as u64);
        if read_total > size {
            return None;
        }
        hasher.update(&buf[..n]);
    }
    if read_total != size {
        return None;
    }
    let hex = mandrake_common::report::hex_encode(&hasher.finalize());
    let mut guard = sha256_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() > 512 {
        guard.clear();
    }
    guard.insert(key, (modified, hex.clone()));
    Some(hex)
}

pub fn plugin_download_reply(path: PathBuf, range: Option<&str>, max_bytes: u64) -> Reply {
    let Ok(meta) = fs::metadata(&path) else {
        return not_found();
    };
    if !meta.is_file() {
        return not_found();
    }
    let size = meta.len();
    if size == 0 || size > max_bytes {
        return not_found();
    }
    let kind = "application/octet-stream";
    let modified = meta.modified().ok();
    let v = version(&meta);
    let sha_header = cached_plugin_sha256(&path, modified, size)
        .map(|sha| format!("X-Plugin-Sha256: {sha}\r\n"))
        .unwrap_or_default();
    let name_header = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|raw| !raw.bytes().any(|b| b < 0x20 || b == 0x7f))
        .and_then(|s| mandrake_common::plugin_registry::sanitize_peer_plugin_filename(s).ok())
        .filter(|clean| clean.is_ascii() && !clean.bytes().any(|b| b < 0x20 || b == 0x7f))
        .map(|clean| format!("X-Plugin-Name: {clean}\r\n"))
        .unwrap_or_default();
    match byte_range(range, size) {
        Ok(None) => Reply::Part {
            head: head_with(
                "200 OK",
                kind,
                size,
                "no-store",
                Some(&v),
                &format!("Accept-Ranges: bytes\r\n{sha_header}{name_header}"),
            ),
            path,
            start: 0,
            len: size,
        },
        Ok(Some((start, len))) => Reply::Part {
            head: head_with(
                "206 Partial Content",
                kind,
                len,
                "no-store",
                Some(&v),
                &format!(
                    "Accept-Ranges: bytes\r\n{sha_header}{name_header}Content-Range: bytes {start}-{}/{size}\r\n",
                    start + len - 1
                ),
            ),
            path,
            start,
            len,
        },
        Err(()) => Reply::Bytes {
            head: head_with(
                "416 Range Not Satisfiable",
                "text/plain",
                0,
                "no-store",
                None,
                &format!("Content-Range: bytes */{size}\r\n"),
            ),
            body: Vec::new(),
        },
    }
}

pub fn parse_plugin_route(path: &str) -> Option<&str> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let rest = path.strip_prefix('/')?;
    if let Some(slug) = rest.strip_prefix("plugins/") {
        return (!slug.is_empty() && !slug.contains('/')).then_some(slug);
    }
    if let Some(slug) = rest.strip_prefix("api/plugins/") {
        return (!slug.is_empty() && !slug.contains('/')).then_some(slug);
    }
    None
}

fn plugin_download(config: &SiteConfig, name: &str, range: Option<&str>) -> Reply {
    let Some(checksum) = mandrake_common::plugin_registry::parse_plugin_checksum_slug(name) else {
        return not_found();
    };
    let Some(path) = offered_plugin(config, checksum) else {
        return not_found();
    };
    plugin_download_reply(path, range, config.effective_max_download_bytes())
}

pub fn answer_range(
    config: &SiteConfig,
    path: &str,
    if_none_match: Option<&str>,
    accept_encoding: Option<&str>,
    range: Option<&str>,
) -> Option<Reply> {
    let page_file =
        |dir: &Path, name: &str| file(dir, name, "no-cache", if_none_match, accept_encoding, true);
    let game_file =
        |dir: &Path, name: &str| file(dir, name, "no-store", if_none_match, accept_encoding, false);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    const GAME: &str = "no-store";
    match parts.as_slice() {
        ["plugins", name] | ["api", "plugins", name] if config.allows_plugin_downloads() => {
            Some(plugin_download(config, name, range))
        }
        ["game", "list"]
            if config.game_dir.is_some()
                || config.plugins_dir.is_some()
                || (config.experimental_m3_maps
                    && config.serve_m3_maps
                    && config.m3_maps_dir.is_some()) =>
        {
            let body = game_list(config).into_bytes();
            Some(Reply::Bytes {
                head: head("200 OK", "application/json", body.len() as u64, GAME, None),
                body,
            })
        }
        ["game", "tfl", "list"] if config.tfl_dir.is_some() => {
            let body = tfl_list(config).into_bytes();
            Some(Reply::Bytes {
                head: head("200 OK", "application/json", body.len() as u64, GAME, None),
                body,
            })
        }
        ["game", "tfl", "tags", name] if config.tfl_dir.is_some() => {
            let dir = config.tfl_dir.as_ref()?.join("tags");
            Some(segment(name).map_or_else(not_found, |n| game_file(&dir, &n)))
        }
        ["game", "tfl", "tags", "plugins", name] if config.tfl_dir.is_some() => {
            let dir = config.tfl_dir.as_ref()?.join("tags").join("plugins");
            Some(segment(name).map_or_else(not_found, |n| {
                if is_valid_tfl_plugin(&dir.join(&n)) {
                    game_file(&dir, &n)
                } else {
                    not_found()
                }
            }))
        }
        ["game", "tfl", "tags", "Local", group, name] if config.tfl_dir.is_some() => {
            let dir = config.tfl_dir.as_ref()?.join("tags").join("Local");
            let file_of = |g: String, n: String| {
                if TFL_PRIVATE_GROUPS.contains(&g.as_str()) {
                    not_found()
                } else {
                    game_file(&dir.join(g), &n)
                }
            };
            Some(match (segment(group), segment(name)) {
                (Some(g), Some(n)) => file_of(g, n),
                _ => not_found(),
            })
        }
        ["game", "tfl", ..] if config.tfl_dir.is_some() => Some(not_found()),
        ["game", "tags", name] => {
            let dir = config.game_dir.as_ref()?.join("tags");
            Some(segment(name).map_or_else(not_found, |n| game_file(&dir, &n)))
        }
        ["game", "plugins", name] => {
            let dir = config.plugins_dir.as_ref()?;
            Some(segment(name).map_or_else(not_found, |n| game_file(dir, &n)))
        }
        ["game", "m3_maps", name]
            if config.experimental_m3_maps
                && config.serve_m3_maps
                && config.m3_maps_dir.is_some() =>
        {
            let dir = config.m3_maps_dir.as_ref()?;
            Some(segment(name).map_or_else(not_found, |n| {
                if is_served_m3_map_file(&n) {
                    game_file(dir, &n)
                } else {
                    not_found()
                }
            }))
        }
        ["game", ..] if config.game_dir.is_some() || config.plugins_dir.is_some() => {
            Some(not_found())
        }
        [""] | ["index.html"] => Some(page_file(config.web_root.as_ref()?, "index.html")),
        [sub @ ("pkg" | "js"), name] => {
            let dir = config.web_root.as_ref()?.join(sub);
            Some(segment(name).map_or_else(not_found, |n| page_file(&dir, &n)))
        }
        [name] => {
            let root = config.web_root.as_ref()?;
            let n = segment(name)?;
            if root.join(&n).is_file() {
                Some(page_file(root, &n))
            } else if !n.contains('.') && root.join(format!("{n}.html")).is_file() {
                Some(page_file(root, &format!("{n}.html")))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn render_join_page(
    room: &str,
    created: bool,
    players: usize,
    max_players: u16,
    invite_url: &str,
    deep_link: &str,
    tcp_address: &str,
) -> String {
    let room_esc = escape_html(room);
    let invite_esc = escape_html(invite_url);
    let deep_esc = escape_html(deep_link);
    let tcp_esc = escape_html(tcp_address);
    let browser_href = format!("/?room={room_esc}");
    let status_note = if created {
        "Fresh lobby created and ready for players."
    } else {
        "Lobby is active and accepting players."
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex, nofollow">
<title>Myth II — Room {room_esc}</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #07080a;
    --panel: rgba(16, 15, 13, 0.96);
    --line: #6b5531;
    --line-soft: #3a3226;
    --accent: #c9a25a;
    --accent-hi: #e8c47c;
    --text: #e6dfd2;
    --muted: #a39a8a;
    --field: #0d0c0b;
  }}
  * {{ box-sizing: border-box; }}
  html, body {{ margin: 0; min-height: 100%; }}
  body {{
    background: radial-gradient(ellipse at 50% 30%, #1a1712 0%, var(--bg) 70%);
    color: var(--text);
    font: 15px/1.5 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px 16px;
  }}
  .panel {{
    width: 100%;
    max-width: 520px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 6px;
    padding: 28px 28px 24px;
    box-shadow: 0 0 40px rgba(201, 162, 90, 0.18), inset 0 0 0 1px rgba(0, 0, 0, 0.6);
  }}
  h1 {{
    margin: 0;
    font: 600 28px/1.15 Georgia, "Times New Roman", serif;
    letter-spacing: 0.04em;
    color: var(--accent-hi);
    text-align: center;
  }}
  .sub {{
    margin: 6px 0 20px;
    text-align: center;
    color: var(--muted);
    font-size: 13px;
    letter-spacing: 0.12em;
    text-transform: uppercase;
  }}
  .meta {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 12px;
    margin: 0 0 18px;
    padding: 12px 14px;
    background: rgba(201, 162, 90, 0.08);
    border: 1px solid var(--line);
    border-radius: 4px;
    font-size: 13.5px;
  }}
  .meta b {{ color: var(--accent-hi); }}
  .note {{ color: var(--muted); font-size: 13px; margin: 0 0 18px; text-align: center; }}
  .btn {{
    display: block;
    width: 100%;
    text-align: center;
    text-decoration: none;
    padding: 13px 16px;
    border-radius: 4px;
    font-weight: 600;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    margin-bottom: 10px;
  }}
  .btn-primary {{
    background: #8a6a32;
    color: #fff8ea;
    border: 1px solid var(--accent);
  }}
  .btn-primary:hover {{ background: #a07c3c; }}
  .btn-secondary {{
    background: var(--field);
    color: var(--accent-hi);
    border: 1px solid var(--line);
  }}
  .btn-secondary:hover {{ border-color: var(--accent-hi); }}
  .box {{
    margin-top: 14px;
    padding: 12px 14px;
    background: var(--field);
    border: 1px solid var(--line-soft);
    border-radius: 4px;
    font-size: 13px;
  }}
  .box-label {{
    color: var(--muted);
    font-size: 11.5px;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    margin-bottom: 4px;
  }}
  code {{
    display: block;
    font: 13px ui-monospace, monospace;
    color: var(--accent-hi);
    user-select: all;
    overflow-wrap: anywhere;
  }}
  code.inline {{
    display: inline;
    user-select: text;
  }}
</style>
</head>
<body>
<main class="panel">
  <h1>Room {room_esc}</h1>
  <div class="sub">Myth II Multiplayer Invite</div>
  <div class="meta">
    <span>Room: <b>{room_esc}</b></span>
    <span>Players: <b>{players} / {max_players}</b></span>
  </div>
  <p class="note">{status_note}</p>
  <a class="btn btn-primary" href="{browser_href}">Play in Browser (WebGPU)</a>
  <a class="btn btn-secondary" href="{deep_esc}">Open in Mandrake Desktop</a>
  <div class="box">
    <div class="box-label">Multiplayer AI Bots</div>
    Tip: type <code class="inline">.bot &lt;num&gt; (easy/normal/hard)</code> in lobby chat to add AI bots (<code class="inline">.bot 0</code> to clear).
  </div>
  <div class="box">
    <div class="box-label">Direct TCP/IP (Desktop or Original 1.8.5)</div>
    <code>{tcp_esc}</code>
  </div>
  <div class="box">
    <div class="box-label">Share Invite Link</div>
    <code>{invite_esc}</code>
  </div>
</main>
</body>
</html>
"#
    )
}

pub fn render_join_error_page(title: &str, message: &str) -> String {
    let title_esc = escape_html(title);
    let msg_esc = escape_html(message);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex, nofollow">
<title>{title_esc}</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #07080a;
    --panel: rgba(16, 15, 13, 0.96);
    --line: #6b5531;
    --accent: #c9a25a;
    --accent-hi: #e8c47c;
    --text: #e6dfd2;
    --muted: #a39a8a;
    --error: #e06a5a;
  }}
  * {{ box-sizing: border-box; }}
  html, body {{ margin: 0; min-height: 100%; }}
  body {{
    background: radial-gradient(ellipse at 50% 30%, #1a1712 0%, var(--bg) 70%);
    color: var(--text);
    font: 15px/1.5 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px 16px;
  }}
  .panel {{
    width: 100%;
    max-width: 480px;
    background: var(--panel);
    border: 1px solid var(--error);
    border-radius: 6px;
    padding: 28px;
    text-align: center;
  }}
  h1 {{ margin: 0 0 10px; font: 600 24px/1.2 Georgia, serif; color: var(--error); }}
  p {{ margin: 0 0 20px; color: var(--muted); }}
  a {{
    display: inline-block;
    padding: 10px 18px;
    border-radius: 4px;
    border: 1px solid var(--accent);
    color: var(--accent-hi);
    text-decoration: none;
    font-weight: 600;
  }}
</style>
</head>
<body>
<main class="panel">
  <h1>{title_esc}</h1>
  <p>{msg_esc}</p>
  <a href="/">Back to Home</a>
</main>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(
        config: &SiteConfig,
        path: &str,
        if_none_match: Option<&str>,
        accept_encoding: Option<&str>,
    ) -> Option<Reply> {
        answer_range(config, path, if_none_match, accept_encoding, None)
    }

    fn site(tag: &str) -> (SiteConfig, PathBuf) {
        let base = std::env::temp_dir().join(format!("m2-site-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for d in ["web/pkg", "web/js", "game/tags", "plugins"] {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        fs::write(base.join("web/index.html"), "<!doctype html>").unwrap();
        fs::write(base.join("web/client.js"), "1").unwrap();
        fs::write(base.join("web/pkg/mandrake_web_bg.wasm"), "\0asm").unwrap();
        fs::write(base.join("game/tags/small install"), "tags").unwrap();
        fs::write(base.join("game/secret.txt"), "no").unwrap();
        fs::write(base.join("plugins/Patch 1.2"), "p").unwrap();
        fs::write(base.join("plugins/.hidden"), "h").unwrap();
        fs::create_dir_all(base.join("plugins/folder")).unwrap();
        (
            SiteConfig {
                web_root: Some(base.join("web")),
                game_dir: Some(base.join("game")),
                plugins_dir: Some(base.join("plugins")),
                ..SiteConfig::default()
            },
            base,
        )
    }

    fn text(r: &Reply) -> String {
        match r {
            Reply::File { head, .. } | Reply::Bytes { head, .. } | Reply::Part { head, .. } => {
                String::from_utf8_lossy(head).into_owned()
            }
        }
    }

    #[test]
    fn the_site_serves_the_client_and_the_mounted_game_only() {
        let (c, base) = site("plain");
        let page = answer(&c, "/", None, None).unwrap();
        assert_eq!(page.status(), "200");
        assert!(text(&page).contains("Content-Type: text/html"));
        assert!(text(&page).contains("Cache-Control: no-cache"));
        let wasm = answer(&c, "/pkg/mandrake_web_bg.wasm", None, None).unwrap();
        assert!(text(&wasm).contains("Content-Type: application/wasm"));
        let js = answer(&c, "/client.js?x=1", None, None).unwrap();
        assert!(text(&js).contains("text/javascript"));
        let tags = answer(&c, "/game/tags/small%20install", None, None).unwrap();
        assert_eq!(tags.status(), "200");
        assert!(text(&tags).contains("Cache-Control: no-store"));
        assert!(matches!(&tags, Reply::File { path, .. } if path.ends_with("tags/small install")));
        let etag = text(&tags)
            .lines()
            .find_map(|l| l.strip_prefix("ETag: ").map(str::to_string))
            .unwrap();
        let again = answer(&c, "/game/tags/small%20install", Some(&etag), None).unwrap();
        assert_eq!(again.status(), "304");
        for bad in [
            "/game/tags/..%2Fsecret.txt",
            "/game/tags/../secret.txt",
            "/game/secret.txt",
            "/game/plugins/.hidden",
            "/game/plugins/folder",
            "/game/plugins/%2e%2e",
            "/game/tags/%zz",
            "/pkg/..",
        ] {
            assert_eq!(
                answer(&c, bad, None, None)
                    .map(|r| r.status().to_string())
                    .as_deref(),
                Some("404"),
                "{bad}"
            );
        }
        assert_eq!(answer(&c, "/myth2-ws", None, None), None);
        assert_eq!(answer(&c, "/healthz", None, None), None);
        assert_eq!(answer(&c, "/a/b/c", None, None), None);
        let list = game_list(&c);
        assert!(
            list.starts_with("[{\"path\":\"tags/small install\",\"size\":4,\"version\":\""),
            "{list}"
        );
        assert!(
            list.contains("{\"path\":\"plugins/Patch 1.2\",\"size\":1,"),
            "{list}"
        );
        assert!(!list.contains("hidden") && !list.contains("folder") && !list.contains("secret"));
        assert_eq!(answer(&SiteConfig::default(), "/", None, None), None);
        assert_eq!(
            answer(&SiteConfig::default(), "/game/list", None, None),
            None
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_site_serves_tfl_tags_and_local_groups_but_not_its_films() {
        let (mut c, base) = site("tfl");
        for no in ["/game/tfl/list", "/game/tfl/tags/TAGS.GOR"] {
            assert_eq!(answer(&c, no, None, None).unwrap().status(), "404", "{no}");
        }
        let tfl = base.join("tfl");
        for d in ["tags/Local/stli", "tags/Local/RECO"] {
            fs::create_dir_all(tfl.join(d)).unwrap();
        }
        fs::write(tfl.join("tags/TAGS.GOR"), "gor").unwrap();
        fs::write(tfl.join("tags/Local/stli/inns"), "stli").unwrap();
        fs::write(tfl.join("tags/Local/RECO/LAST RECORDING"), "film").unwrap();
        fs::write(tfl.join("secret.txt"), "no").unwrap();
        c.tfl_dir = Some(tfl);
        let list = answer(&c, "/game/tfl/list", None, None).unwrap();
        let Reply::Bytes { body, .. } = &list else {
            panic!("{list:?}")
        };
        let body = String::from_utf8_lossy(body);
        assert!(body.contains("\"tags/TAGS.GOR\""), "{body}");
        assert!(body.contains("\"tags/Local/stli/inns\""), "{body}");
        assert!(!body.contains("RECO"), "{body}");
        for ok in ["/game/tfl/tags/TAGS.GOR", "/game/tfl/tags/Local/stli/inns"] {
            assert_eq!(answer(&c, ok, None, None).unwrap().status(), "200", "{ok}");
        }
        for no in [
            "/game/tfl/tags/Local/RECO/LAST%20RECORDING",
            "/game/tfl/tags/..%2Fsecret.txt",
            "/game/tfl/tags/Local/..%2F..%2F/secret.txt",
            "/game/tfl/secret.txt",
            "/game/tfl/tags/Local",
        ] {
            assert_eq!(answer(&c, no, None, None).unwrap().status(), "404", "{no}");
        }
        let Reply::Bytes { body, .. } = answer(&c, "/game/list", None, None).unwrap() else {
            panic!()
        };
        assert!(!String::from_utf8_lossy(&body).contains("GOR"));
        let _ = fs::remove_dir_all(&base);
    }

    fn header(r: &Reply, name: &str) -> Option<String> {
        text(r)
            .lines()
            .find_map(|l| l.strip_prefix(name).map(str::to_string))
    }

    #[test]
    fn a_pre_compressed_copy_goes_to_a_client_that_accepts_it_and_the_plain_file_otherwise() {
        let (c, base) = site("coded");
        let pkg = base.join("web/pkg");
        fs::write(pkg.join("mandrake_web_bg.wasm.gz"), "gz").unwrap();
        fs::write(pkg.join("mandrake_web_bg.wasm.br"), "b").unwrap();
        let wasm = "/pkg/mandrake_web_bg.wasm";
        let sent = |r: &Reply| match r {
            Reply::File { path, .. } => path.file_name().unwrap().to_string_lossy().into_owned(),
            _ => panic!("not a file"),
        };
        let br = answer(&c, wasm, None, Some("gzip, deflate, br, zstd")).unwrap();
        assert_eq!(sent(&br), "mandrake_web_bg.wasm.br");
        assert_eq!(header(&br, "Content-Encoding: ").as_deref(), Some("br"));
        assert_eq!(
            header(&br, "Content-Type: ").as_deref(),
            Some("application/wasm")
        );
        assert_eq!(header(&br, "Content-Length: ").as_deref(), Some("1"));
        assert_eq!(header(&br, "Vary: ").as_deref(), Some("Accept-Encoding"));
        let gz = answer(&c, wasm, None, Some("gzip;q=1.0, br;q=0")).unwrap();
        assert_eq!(sent(&gz), "mandrake_web_bg.wasm.gz");
        assert_eq!(header(&gz, "Content-Encoding: ").as_deref(), Some("gzip"));
        assert_eq!(header(&gz, "Content-Length: ").as_deref(), Some("2"));
        assert_eq!(
            sent(&answer(&c, wasm, None, Some("*")).unwrap()),
            "mandrake_web_bg.wasm.br"
        );
        for ae in [
            None,
            Some("identity"),
            Some("deflate"),
            Some("br;q=0, gzip;q=0"),
        ] {
            let plain = answer(&c, wasm, None, ae).unwrap();
            assert_eq!(sent(&plain), "mandrake_web_bg.wasm", "{ae:?}");
            assert_eq!(header(&plain, "Content-Encoding: "), None);
            assert_eq!(header(&plain, "Content-Length: ").as_deref(), Some("4"));
            assert_eq!(header(&plain, "Vary: ").as_deref(), Some("Accept-Encoding"));
        }
        let etag = header(&br, "ETag: ").unwrap();
        assert!(etag.ends_with("-br\""), "{etag}");
        assert_eq!(
            answer(&c, wasm, Some(&etag), Some("br")).unwrap().status(),
            "304"
        );
        assert_eq!(
            answer(&c, wasm, Some(&etag), Some("gzip"))
                .unwrap()
                .status(),
            "200"
        );
        assert_eq!(answer(&c, wasm, Some(&etag), None).unwrap().status(), "200");
        let js = answer(&c, "/client.js", None, Some("br, gzip")).unwrap();
        assert_eq!(header(&js, "Content-Encoding: "), None);
        assert_eq!(header(&js, "Vary: "), None);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for copy in ["mandrake_web_bg.wasm.br", "mandrake_web_bg.wasm.gz"] {
            fs::File::options()
                .write(true)
                .open(pkg.join(copy))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let stale = answer(&c, wasm, None, Some("br, gzip")).unwrap();
        assert_eq!(sent(&stale), "mandrake_web_bg.wasm");
        assert_eq!(header(&stale, "Vary: "), None);
        fs::remove_dir_all(base).unwrap();
    }

    fn plugin(path: &Path, checksum: u32, body: &[u8]) {
        let mut b = vec![0u8; 128];
        b[0..2].copy_from_slice(&1i16.to_be_bytes());
        b[0x68..0x6c].copy_from_slice(&checksum.to_be_bytes());
        b[124..128].copy_from_slice(b"mth2");
        b.extend_from_slice(body);
        fs::write(path, b).unwrap();
    }

    #[test]
    fn plugins_download_by_checksum_with_ranges() {
        let (mut c, base) = site("downloads");
        let dir = base.join("plugins");
        plugin(&dir.join("Wanted"), 0x1234_abcd, b"0123456789");
        plugin(&dir.join("Other"), 0x0bad_f00d, b"x");
        c.downloads_dir = Some(dir.clone());
        assert_eq!(answer(&c, "/plugins/1234abcd", None, None), None);
        c.allow_downloads = Some(true);
        let whole = answer(&c, "/plugins/1234abcd", None, None).unwrap();
        assert_eq!(whole.status(), "200");
        assert!(
            matches!(&whole, Reply::Part { path, start: 0, len: 138, .. } if path.ends_with("Wanted"))
        );
        assert_eq!(header(&whole, "Accept-Ranges: ").as_deref(), Some("bytes"));
        assert_eq!(header(&whole, "Content-Length: ").as_deref(), Some("138"));
        let r =
            |range: &str| answer_range(&c, "/plugins/1234ABCD", None, None, Some(range)).unwrap();
        let part = r("bytes=100-");
        assert_eq!(part.status(), "206");
        assert!(matches!(
            part,
            Reply::Part {
                start: 100,
                len: 38,
                ..
            }
        ));
        assert_eq!(
            header(&part, "Content-Range: ").as_deref(),
            Some("bytes 100-137/138")
        );
        assert!(matches!(
            r("bytes=0-9"),
            Reply::Part {
                start: 0,
                len: 10,
                ..
            }
        ));
        assert_eq!(r("bytes=138-").status(), "416");
        assert_eq!(
            header(&r("bytes=500-"), "Content-Range: ").as_deref(),
            Some("bytes */138")
        );
        assert_eq!(r("bytes=-5").status(), "200");
        for bad in [
            "/plugins/00000000",
            "/plugins/1234abc",
            "/plugins/zzzzzzzz",
            "/plugins/..",
            "/plugins/a/b",
        ] {
            assert_ne!(
                answer(&c, bad, None, None)
                    .map(|r| r.status().to_string())
                    .as_deref(),
                Some("200"),
                "{bad}"
            );
        }
        assert_eq!(
            answer(&c, "/plugins/00000000", None, None)
                .unwrap()
                .status(),
            "404"
        );
        c.offered_plugins = Some(vec!["Other".into()]);
        assert_eq!(
            answer(&c, "/plugins/1234abcd", None, None)
                .unwrap()
                .status(),
            "404"
        );
        assert_eq!(
            answer(&c, "/plugins/0badf00d", None, None)
                .unwrap()
                .status(),
            "200"
        );
        c.downloads_dir = None;
        assert_eq!(answer(&c, "/plugins/0badf00d", None, None), None);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn api_plugins_alias_serves_custom_and_excludes_stock_or_patch_archives() {
        let (mut c, base) = site("api-plugins");
        let dir = base.join("plugins");
        plugin(&dir.join("Custom Map"), 0x1234_abcd, b"payload-data");
        plugin(&dir.join("Patch 1.5"), 0xa45c_5dba, b"patch");
        plugin(&dir.join("small install"), 0x2222_3333, b"foundation");
        plugin(&dir.join("Patch 1.8.5 Unity"), 0x4444_5555, b"unity");

        let mut disguised_hdr = vec![0u8; 138];
        disguised_hdr[0..2].copy_from_slice(&1i16.to_be_bytes());
        disguised_hdr[0x04..0x0d].copy_from_slice(b"Patch 1.4");
        disguised_hdr[0x68..0x6c].copy_from_slice(&0x7777_8888u32.to_be_bytes());
        disguised_hdr[124..128].copy_from_slice(b"mth2");
        fs::write(dir.join("Renamed Patch"), disguised_hdr).unwrap();

        c.downloads_dir = Some(dir);
        assert_eq!(answer(&c, "/api/plugins/1234abcd", None, None), None);
        c.allow_downloads = Some(true);
        let api_ok = answer(&c, "/api/plugins/1234abcd", None, None).unwrap();
        assert_eq!(api_ok.status(), "200");
        assert!(header(&api_ok, "X-Plugin-Sha256: ").is_some());
        assert_eq!(
            header(&api_ok, "X-Plugin-Name: ").as_deref(),
            Some("Custom Map")
        );

        let api_part =
            answer_range(&c, "/api/plugins/1234abcd", None, None, Some("bytes=0-3")).unwrap();
        assert_eq!(api_part.status(), "206");

        for blocked in [
            "a45c5dba", "22223333", "44445555", "77778888", "ffffffff", "00000000",
        ] {
            assert_eq!(
                answer(&c, &format!("/plugins/{blocked}"), None, None)
                    .unwrap()
                    .status(),
                "404",
                "stock/patch checksum {blocked} must be refused on /plugins/"
            );
            assert_eq!(
                answer(&c, &format!("/api/plugins/{blocked}"), None, None)
                    .unwrap()
                    .status(),
                "404",
                "stock/patch checksum {blocked} must be refused on /api/plugins/"
            );
        }

        c.allow_downloads = Some(false);
        assert_eq!(answer(&c, "/api/plugins/1234abcd", None, None), None);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_does_not_empty_lists_or_break_plugins() {
        let (mut c, base) = site("dangling");
        std::os::unix::fs::symlink(base.join("missing"), base.join("game/tags/broken")).unwrap();
        std::os::unix::fs::symlink(base.join("missing"), base.join("plugins/broken")).unwrap();
        plugin(&base.join("plugins/Good"), 0xfeed_beef, b"ok");
        c.downloads_dir = Some(base.join("plugins"));
        c.allow_downloads = Some(true);
        let list = game_list(&c);
        assert!(list.contains("\"tags/small install\""), "{list}");
        assert!(list.contains("\"plugins/Patch 1.2\""), "{list}");
        assert!(!list.contains("broken"), "{list}");
        let dl = answer(&c, "/plugins/feedbeef", None, None).unwrap();
        assert_eq!(dl.status(), "200");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn game_and_plugin_files_never_use_precompressed_siblings() {
        let (mut c, base) = site("no-game-gz");
        let tfl = base.join("tfl");
        fs::create_dir_all(tfl.join("tags")).unwrap();
        fs::write(tfl.join("tags/TAGS.GOR"), "plain").unwrap();
        fs::write(tfl.join("tags/TAGS.GOR.gz"), "gz").unwrap();
        fs::write(base.join("game/tags/small install.br"), "br").unwrap();
        fs::write(base.join("plugins/Patch 1.2.gz"), "gz").unwrap();
        c.tfl_dir = Some(tfl);
        for (url, expected_name) in [
            ("/game/tags/small%20install", "small install"),
            ("/game/plugins/Patch%201.2", "Patch 1.2"),
            ("/game/tfl/tags/TAGS.GOR", "TAGS.GOR"),
        ] {
            let reply = answer(&c, url, None, Some("br, gzip")).unwrap();
            assert_eq!(reply.status(), "200", "{url}");
            assert_eq!(header(&reply, "Content-Encoding: "), None, "{url}");
            assert_eq!(header(&reply, "Vary: "), None, "{url}");
            assert!(
                matches!(&reply, Reply::File { path, .. } if path.file_name().and_then(|n| n.to_str()) == Some(expected_name)),
                "{url}: {reply:?}"
            );
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn percent_decode_rejects_signed_hex() {
        assert_eq!(percent_decode("%20").as_deref(), Some(" "));
        assert_eq!(percent_decode("%+1"), None);
        assert_eq!(percent_decode("%-1"), None);
        let (c, base) = site("signed-pct");
        assert_eq!(
            answer(&c, "/game/tags/%+1", None, None).unwrap().status(),
            "404"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn plugin_cache_invalidates_on_replace_and_removal() {
        let (mut c, base) = site("plugin-cache");
        let dir = base.join("plugins");
        let p = dir.join("Pack");
        plugin(&p, 0x1122_3344, b"first");
        c.downloads_dir = Some(dir.clone());
        assert_eq!(offered_plugin(&c, 0x1122_3344), None);
        c.allow_downloads = Some(true);
        assert_eq!(offered_plugin(&c, 0x1122_3344), Some(p.clone()));
        assert_eq!(offered_plugin(&c, 0x1122_3344), Some(p.clone()));
        plugin(&p, 0x5566_7788, b"second-longer");
        assert_eq!(offered_plugin(&c, 0x1122_3344), None);
        assert_eq!(offered_plugin(&c, 0x5566_7788), Some(p.clone()));
        fs::remove_file(&p).unwrap();
        assert_eq!(offered_plugin(&c, 0x5566_7788), None);
        fs::remove_dir_all(base).unwrap();
    }

    fn synthetic_tfl_gor(name: &str, tags: &[(&[u8; 4], &[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = vec![0u8; mandrake_tag::tfl::gor::GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for (group, id, data) in tags {
            let mut e = [0u8; mandrake_tag::tfl::gor::GorTagHeader::SIZE];
            e[..4].copy_from_slice(&id[..]);
            e[0x20..0x24].copy_from_slice(&group[..]);
            e[0x24..0x28].copy_from_slice(&id[..]);
            e[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
            e[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            e[0x34..0x38].copy_from_slice(&(data.len() as u32).to_be_bytes());
            e[0x3c..0x40].copy_from_slice(b"myth");
            out.extend_from_slice(data);
            dir.extend_from_slice(&e);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&1u16.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let nb = name.as_bytes();
        let n = nb.len().min(31);
        out[4..4 + n].copy_from_slice(&nb[..n]);
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    #[test]
    fn the_site_lists_and_serves_valid_tfl_plugins_safely() {
        let (mut c, base) = site("tfl-plugins");
        let tfl = base.join("tfl");
        let plugins_dir = tfl.join("tags/plugins");
        fs::create_dir_all(plugins_dir.join("nested")).unwrap();
        let valid = synthetic_tfl_gor("Custom Pack", &[(b"mesh", b"cust", b"payload")]);
        fs::write(plugins_dir.join("Custom Pack.gor"), &valid).unwrap();
        fs::write(plugins_dir.join("UPPER.GOR"), &valid).unwrap();
        fs::write(plugins_dir.join(".hidden.gor"), &valid).unwrap();
        fs::write(plugins_dir.join("not_a_gor.gor"), b"garbage").unwrap();
        fs::write(plugins_dir.join("no_ext"), &valid).unwrap();
        fs::write(plugins_dir.join("partial.gor.part"), &valid).unwrap();
        fs::write(tfl.join("tags/secret.gor"), &valid).unwrap();
        c.tfl_dir = Some(tfl);

        let Reply::Bytes { body, .. } = answer(&c, "/game/tfl/list", None, None).unwrap() else {
            panic!("expected list bytes");
        };
        let list = String::from_utf8_lossy(&body);
        assert!(list.contains("\"tags/plugins/Custom Pack.gor\""), "{list}");
        assert!(list.contains("\"tags/plugins/UPPER.GOR\""), "{list}");
        assert!(!list.contains(".hidden.gor"), "{list}");
        assert!(!list.contains("not_a_gor.gor"), "{list}");
        assert!(!list.contains("no_ext"), "{list}");
        assert!(!list.contains("partial.gor.part"), "{list}");

        let ok = answer(&c, "/game/tfl/tags/plugins/Custom%20Pack.gor", None, None).unwrap();
        assert_eq!(ok.status(), "200");
        assert!(text(&ok).contains("Cache-Control: no-store"));
        assert!(
            matches!(&ok, Reply::File { path, .. } if path.ends_with("tags/plugins/Custom Pack.gor"))
        );

        let upper = answer(&c, "/game/tfl/tags/plugins/UPPER.GOR", None, None).unwrap();
        assert_eq!(upper.status(), "200");

        for bad in [
            "/game/tfl/tags/plugins/..%2Fsecret.gor",
            "/game/tfl/tags/plugins/../secret.gor",
            "/game/tfl/tags/plugins/%2e%2e",
            "/game/tfl/tags/plugins/.hidden.gor",
            "/game/tfl/tags/plugins/not_a_gor.gor",
            "/game/tfl/tags/plugins/no_ext",
            "/game/tfl/tags/plugins/partial.gor.part",
            "/game/tfl/tags/plugins/nested",
        ] {
            assert_eq!(
                answer(&c, bad, None, None).unwrap().status(),
                "404",
                "{bad}"
            );
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn site_serves_m3_maps_only_when_opted_in_and_keeps_plugins_endpoint_blocked() {
        use mandrake_common::FourCC;
        use mandrake_m3_in_m2::{
            COMPACT_BASE_ARCHIVE_NAME, M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID, M3M2Manifest,
            M3MapsetCatalog, discover_m3_assets_strict,
        };
        use mandrake_tag::m3::M3TextTag;
        use mandrake_tag::{
            MonolithTag, SBMonoHeader, SBTagHeader, encode_c_string, write_monolith,
        };

        let (mut c, base) = site("m3-maps-opt-in");
        let m3_maps = base.join("m3_maps");
        fs::create_dir_all(&m3_maps).unwrap();

        let mut mesh = vec![0u8; 0x400];
        mesh[0x4c..0x50].copy_from_slice(&0x0010_0001u32.to_be_bytes());
        let manifest = M3M2Manifest {
            native_m2_units: false,
            requires_m3_base: false,
            redistributable: false,
            name: Some("Myth III Stock".to_owned()),
            ..M3M2Manifest::default()
        };
        let mut text_bytes = M3TextTag {
            text: manifest.to_toml(),
        }
        .to_bytes();
        if text_bytes.is_empty() {
            text_bytes.push(0);
        }
        let header = SBMonoHeader {
            r#type: 0,
            version: 1,
            name: encode_c_string("Myth III Stock"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0x11, 0x22, 0x33, 0x44],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tags = [
            MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string("10 Pepper Heights"),
                    tag_type: FourCC(*b"mesh"),
                    tag_id: FourCC(*b"10ph"),
                    tag_data_offset: 0,
                    tag_data_size: mesh.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: mesh,
            },
            MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string("m3m2"),
                    tag_type: M3M2_MANIFEST_TAG_GROUP,
                    tag_id: M3M2_MANIFEST_TAG_ID,
                    tag_data_offset: 0,
                    tag_data_size: text_bytes.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: text_bytes,
            },
        ];
        let base_bytes = write_monolith(&header, &[], &tags).unwrap();
        let base_tag_path = m3_maps.join(COMPACT_BASE_ARCHIVE_NAME);
        fs::write(&base_tag_path, &base_bytes).unwrap();
        fs::write(
            m3_maps.join("league.m3m2.toml"),
            "schema = 1\nname = \"L\"\ntarget = \"base\"\n",
        )
        .unwrap();
        fs::write(m3_maps.join("notes.txt"), "not served").unwrap();
        fs::write(m3_maps.join(".hidden.tag"), "not served").unwrap();

        let catalog =
            M3MapsetCatalog::build(discover_m3_assets_strict(&base, None)).expect("build catalog");
        let virtual_checksum = catalog
            .stock_mapset()
            .expect("stock mapset")
            .plugin
            .checksum;

        c.experimental_m3_maps = true;
        c.m3_maps_dir = Some(m3_maps.clone());
        c.serve_m3_maps = false;
        let list_off = game_list(&c);
        assert!(!list_off.contains("m3_maps/"), "{list_off}");
        assert_eq!(
            answer(&c, "/game/m3_maps/myth3_mp_base.tag", None, None)
                .unwrap()
                .status(),
            "404"
        );

        c.serve_m3_maps = true;
        let list_on = game_list(&c);
        assert!(
            list_on.contains("\"m3_maps/myth3_mp_base.tag\""),
            "{list_on}"
        );
        assert!(
            list_on.contains("\"m3_maps/league.m3m2.toml\""),
            "{list_on}"
        );
        assert!(!list_on.contains("notes.txt"), "{list_on}");
        assert!(!list_on.contains(".hidden.tag"), "{list_on}");

        let served = answer(&c, "/game/m3_maps/myth3_mp_base.tag", None, None).unwrap();
        assert_eq!(served.status(), "200");
        assert!(text(&served).contains("Cache-Control: no-store"));
        let Reply::File { path, .. } = served else {
            panic!("expected Reply::File");
        };
        assert_eq!(fs::read(path).unwrap(), base_bytes);

        let bal = answer(&c, "/game/m3_maps/league.m3m2.toml", None, None).unwrap();
        assert_eq!(bal.status(), "200");

        for bad in [
            "/game/m3_maps/..%2Fgame%2Fsecret.txt",
            "/game/m3_maps/../secret.txt",
            "/game/m3_maps/notes.txt",
            "/game/m3_maps/.hidden.tag",
            "/game/m3_maps/%2e%2e",
        ] {
            assert_eq!(
                answer(&c, bad, None, None).unwrap().status(),
                "404",
                "{bad}"
            );
        }

        let plugin_url = format!("/plugins/{virtual_checksum:08x}");
        c.allow_downloads = Some(true);
        assert_eq!(
            answer(&c, &plugin_url, None, None).unwrap().status(),
            "404",
            "/plugins/<checksum> must stay 404 for non-redistributable myth3_mp_base.tag"
        );
        assert_eq!(offered_plugin(&c, virtual_checksum), None);

        fs::remove_dir_all(base).unwrap();
    }

    fn write_m3_test_archive(
        path: &Path,
        archive_type: i16,
        name: &str,
        mesh_id: [u8; 4],
        manifest: &mandrake_m3_in_m2::M3M2Manifest,
    ) {
        use mandrake_common::FourCC;
        use mandrake_m3_in_m2::{M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID};
        use mandrake_tag::m3::M3TextTag;
        use mandrake_tag::{
            MonolithTag, SBMonoHeader, SBTagHeader, encode_c_string, write_monolith,
        };

        let mut mesh = vec![0u8; 0x400];
        mesh[0x4c..0x50].copy_from_slice(&0x0010_0001u32.to_be_bytes());
        let mut text_bytes = M3TextTag {
            text: manifest.to_toml(),
        }
        .to_bytes();
        if text_bytes.is_empty() {
            text_bytes.push(0);
        }
        let header = SBMonoHeader {
            r#type: archive_type,
            version: 1,
            name: encode_c_string(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0xaa, 0xbb, 0xcc, 0xdd],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tags = [
            MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string(name),
                    tag_type: FourCC(*b"mesh"),
                    tag_id: FourCC(mesh_id),
                    tag_data_offset: 0,
                    tag_data_size: mesh.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: mesh,
            },
            MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string("m3m2"),
                    tag_type: M3M2_MANIFEST_TAG_GROUP,
                    tag_id: M3M2_MANIFEST_TAG_ID,
                    tag_data_offset: 0,
                    tag_data_size: text_bytes.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: text_bytes,
            },
        ];
        fs::write(path, write_monolith(&header, &[], &tags).unwrap()).unwrap();
    }

    fn m3_cache_scan_count(config: &SiteConfig) -> u64 {
        let key = M3CacheKey::from_config(config);
        m3_plugin_cache()
            .lock()
            .unwrap()
            .get(&key)
            .map_or(0, |entry| entry.scan_gen)
    }

    fn expire_m3_cache(config: &SiteConfig) {
        let key = M3CacheKey::from_config(config);
        if let Some(entry) = m3_plugin_cache().lock().unwrap().get_mut(&key) {
            entry.last_scan = Instant::now() - PLUGIN_MISS_RESCAN - Duration::from_secs(1);
        }
    }

    #[test]
    fn m3_plugin_cache_throttles_misses_and_deduplicates_concurrent_scans() {
        use mandrake_m3_in_m2::{M3M2Manifest, M3MapsetCatalog, discover_m3_assets_with_dirs};
        use std::sync::{Arc, Barrier};

        let (mut c, base) = site("m3-cache-throttle");
        let m3_maps = base.join("m3_maps");
        let downloads = base.join("downloads");
        fs::create_dir_all(&m3_maps).unwrap();
        fs::create_dir_all(&downloads).unwrap();

        let pack_a = m3_maps.join("arena_a.tag");
        write_m3_test_archive(
            &pack_a,
            1,
            "Arena A",
            *b"99aa",
            &M3M2Manifest {
                native_m2_units: true,
                requires_m3_base: false,
                redistributable: true,
                name: Some("Arena A".to_owned()),
                ..M3M2Manifest::default()
            },
        );
        let pack_b = downloads.join("arena_b.tag");
        write_m3_test_archive(
            &pack_b,
            1,
            "Arena B",
            *b"99bb",
            &M3M2Manifest {
                native_m2_units: true,
                requires_m3_base: false,
                redistributable: true,
                name: Some("Arena B".to_owned()),
                ..M3M2Manifest::default()
            },
        );

        let cat_a =
            M3MapsetCatalog::build(discover_m3_assets_with_dirs(None, Some(&m3_maps), None))
                .unwrap();
        let checksum_a = cat_a
            .mapsets
            .iter()
            .find(|m| m.plugin.name.contains("Arena A"))
            .unwrap()
            .plugin
            .checksum;
        let cat_b =
            M3MapsetCatalog::build(discover_m3_assets_with_dirs(None, Some(&downloads), None))
                .unwrap();
        let checksum_b = cat_b
            .mapsets
            .iter()
            .find(|m| m.plugin.name.contains("Arena B"))
            .unwrap()
            .plugin
            .checksum;

        c.experimental_m3_maps = true;
        c.m3_maps_dir = Some(m3_maps.clone());
        c.downloads_dir = Some(downloads.clone());
        c.allow_downloads = Some(true);

        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for i in 0..threads {
            let cfg = c.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                offered_plugin(&cfg, 0xdead_0000 + i as u32)
            }));
        }
        for h in handles {
            assert_eq!(h.join().unwrap(), None);
        }
        assert_eq!(m3_cache_scan_count(&c), 1);

        for miss in [0x1111_1111, 0x2222_2222, 0x3333_3333] {
            assert_eq!(offered_plugin(&c, miss), None);
        }
        assert_eq!(m3_cache_scan_count(&c), 1);

        assert_eq!(offered_plugin(&c, checksum_a), Some(pack_a.clone()));
        assert_eq!(offered_plugin(&c, checksum_b), Some(pack_b.clone()));
        assert_eq!(m3_cache_scan_count(&c), 1);

        c.offered_plugins = Some(vec!["arena_b.tag".to_owned()]);
        assert_eq!(offered_plugin(&c, checksum_a), None);
        assert_eq!(offered_plugin(&c, checksum_b), Some(pack_b.clone()));
        assert_eq!(m3_cache_scan_count(&c), 1);
        c.offered_plugins = None;

        fs::remove_file(&pack_a).unwrap();
        assert_eq!(offered_plugin(&c, checksum_a), None);
        assert_eq!(m3_cache_scan_count(&c), 2);

        expire_m3_cache(&c);
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for i in 0..threads {
            let cfg = c.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                offered_plugin(&cfg, 0xbeef_0000 + i as u32)
            }));
        }
        for h in handles {
            assert_eq!(h.join().unwrap(), None);
        }
        assert_eq!(m3_cache_scan_count(&c), 3);

        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn m3_balance_overlay_oversized_toml_is_rejected() {
        use mandrake_m3_in_m2::{
            COMPACT_BASE_ARCHIVE_NAME, M3BalanceOverlay, M3M2Manifest, M3MapsetCatalog,
            PATCH_SCHEMA_V, derive_virtual_checksum, discover_m3_assets_with_dirs,
        };

        let (mut c, base) = site("m3-oversized-balance");
        let m3_maps = base.join("m3_maps");
        let downloads = base.join("downloads");
        fs::create_dir_all(&m3_maps).unwrap();
        fs::create_dir_all(&downloads).unwrap();

        let base_tag = m3_maps.join(COMPACT_BASE_ARCHIVE_NAME);
        write_m3_test_archive(
            &base_tag,
            0,
            "Myth III Stock",
            *b"10ph",
            &M3M2Manifest {
                native_m2_units: false,
                requires_m3_base: false,
                redistributable: false,
                name: Some("Myth III Stock".to_owned()),
                ..M3M2Manifest::default()
            },
        );

        let base_cat =
            M3MapsetCatalog::build(discover_m3_assets_with_dirs(None, Some(&m3_maps), None))
                .unwrap();
        let stock_crc = base_cat.stock_mp_content_crc.expect("stock crc");

        let ok_maps_toml = "schema = 1\nname = \"Maps Ok\"\ntarget = \"base\"\n";
        let ok_maps_path = m3_maps.join("ok_maps.m3m2.toml");
        fs::write(&ok_maps_path, ok_maps_toml).unwrap();
        let ok_maps_cksum = derive_virtual_checksum(
            PATCH_SCHEMA_V,
            stock_crc
                ^ M3BalanceOverlay::from_toml(ok_maps_toml)
                    .unwrap()
                    .canonical_crc32(),
        );

        let ok_dl_toml = "schema = 1\nname = \"Downloads Ok\"\ntarget = \"base\"\n";
        let ok_dl_path = downloads.join("ok_dl.m3m2.toml");
        fs::write(&ok_dl_path, ok_dl_toml).unwrap();
        let ok_dl_cksum = derive_virtual_checksum(
            PATCH_SCHEMA_V,
            stock_crc
                ^ M3BalanceOverlay::from_toml(ok_dl_toml)
                    .unwrap()
                    .canonical_crc32(),
        );

        let make_padded = |name: &str, total_len: usize| -> String {
            let mut s = format!("schema = 1\nname = \"{name}\"\ntarget = \"base\"\n# ");
            assert!(total_len > s.len());
            s.extend(std::iter::repeat_n('x', total_len - s.len()));
            assert_eq!(s.len(), total_len);
            s
        };

        let exact_cap_path = m3_maps.join("exact_cap.m3m2.toml");
        let exact_cap_toml = make_padded("Exact Cap", MAX_M3_BALANCE_BYTES as usize);
        fs::write(&exact_cap_path, &exact_cap_toml).unwrap();
        assert!(read_bounded_balance_overlay(&exact_cap_path).is_some());

        let big_maps_toml = make_padded("Big Maps", MAX_M3_BALANCE_BYTES as usize + 1);
        let big_maps_path = m3_maps.join("big_maps.m3m2.toml");
        fs::write(&big_maps_path, &big_maps_toml).unwrap();
        let big_maps_cksum = derive_virtual_checksum(
            PATCH_SCHEMA_V,
            stock_crc
                ^ M3BalanceOverlay::from_toml(&big_maps_toml)
                    .unwrap()
                    .canonical_crc32(),
        );

        let big_dl_toml = make_padded("Big Downloads", MAX_M3_BALANCE_BYTES as usize + 1);
        let big_dl_path = downloads.join("big_dl.m3m2.toml");
        fs::write(&big_dl_path, &big_dl_toml).unwrap();
        let big_dl_cksum = derive_virtual_checksum(
            PATCH_SCHEMA_V,
            stock_crc
                ^ M3BalanceOverlay::from_toml(&big_dl_toml)
                    .unwrap()
                    .canonical_crc32(),
        );

        assert!(read_bounded_balance_overlay(&big_maps_path).is_none());
        assert!(read_bounded_balance_overlay(&big_dl_path).is_none());

        c.experimental_m3_maps = true;
        c.m3_maps_dir = Some(m3_maps);
        c.downloads_dir = Some(downloads);
        c.allow_downloads = Some(true);

        assert_eq!(offered_plugin(&c, ok_maps_cksum), Some(ok_maps_path));
        assert_eq!(offered_plugin(&c, ok_dl_cksum), Some(ok_dl_path));
        assert_eq!(offered_plugin(&c, big_maps_cksum), None);
        assert_eq!(offered_plugin(&c, big_dl_cksum), None);
        assert_eq!(
            answer(&c, &format!("/plugins/{big_maps_cksum:08x}"), None, None)
                .unwrap()
                .status(),
            "404"
        );
        assert_eq!(
            answer(&c, &format!("/plugins/{big_dl_cksum:08x}"), None, None)
                .unwrap()
                .status(),
            "404"
        );

        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn join_page_html_escapes_untrusted_values() {
        let html = render_join_page(
            "dwarves42",
            true,
            2,
            16,
            "https://example.com/join/dwarves42?x=<tag>",
            "mandrake://join/example.com/dwarves42",
            "example.com:3453",
        );
        assert!(html.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"));
        assert!(html.contains("Room dwarves42"));
        assert!(html.contains("Play in Browser (WebGPU)"));
        assert!(html.contains("href=\"/?room=dwarves42\""));
        assert!(html.contains("href=\"mandrake://join/example.com/dwarves42\""));
        assert!(html.contains("example.com:3453"));
        assert!(html.contains(".bot &lt;num&gt; (easy/normal/hard)"));
        assert!(html.contains("add AI bots"));
        assert!(!html.contains("<tag>"));
        assert!(html.contains("&lt;tag&gt;"));

        let err = render_join_error_page("Server Full", "All <rooms> busy");
        assert!(err.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"));
        assert!(err.contains("Server Full"));
        assert!(err.contains("All &lt;rooms&gt; busy"));
    }

    #[test]
    fn plugin_download_reply_rejects_crlf_and_non_ascii_plugin_name_headers() {
        let (_, base) = site("plugin-name-header");
        let dir = base.join("plugins");
        fs::create_dir_all(&dir).unwrap();

        let ascii_file = dir.join("  Clean Map  ");
        plugin(&ascii_file, 0x1111_2222, b"ok");
        let rep = plugin_download_reply(ascii_file, None, 1024 * 1024);
        assert_eq!(
            header(&rep, "X-Plugin-Name: ").as_deref(),
            Some("Clean Map")
        );

        let unicode_file = dir.join("Café Arena");
        plugin(&unicode_file, 0x3333_4444, b"ok");
        let rep_unicode = plugin_download_reply(unicode_file, None, 1024 * 1024);
        assert_eq!(rep_unicode.status(), "200");
        assert_eq!(header(&rep_unicode, "X-Plugin-Name: "), None);

        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let crlf_name = OsString::from_vec(b"Evil\r\nX-Injected: pwned".to_vec());
            let crlf_file = dir.join(crlf_name);
            if fs::write(&crlf_file, b"payload").is_ok() {
                let rep_crlf = plugin_download_reply(crlf_file, None, 1024 * 1024);
                assert_eq!(header(&rep_crlf, "X-Plugin-Name: "), None);
                assert_eq!(header(&rep_crlf, "X-Injected: "), None);
            }
        }

        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn extensionless_html_fallback_serves_html_and_respects_exact_files() {
        let (c, base) = site("extless-html");
        let web = base.join("web");
        fs::write(
            web.join("bot-stats.html"),
            "<!doctype html><title>Stats</title>",
        )
        .unwrap();
        fs::write(web.join("bot-stats.json"), r#"{"ok":true}"#).unwrap();
        fs::write(web.join("plain"), "raw-bytes").unwrap();
        fs::write(web.join("plain.html"), "<!doctype html>").unwrap();

        let page = answer(&c, "/bot-stats", None, None).unwrap();
        assert_eq!(page.status(), "200");
        assert_eq!(
            header(&page, "Content-Type: ").as_deref(),
            Some("text/html; charset=utf-8")
        );
        assert!(matches!(&page, Reply::File { path, .. } if path.ends_with("bot-stats.html")));

        let json = answer(&c, "/bot-stats.json", None, None).unwrap();
        assert_eq!(json.status(), "200");
        assert_eq!(
            header(&json, "Content-Type: ").as_deref(),
            Some("application/json")
        );
        assert!(matches!(&json, Reply::File { path, .. } if path.ends_with("bot-stats.json")));

        let exact = answer(&c, "/plain", None, None).unwrap();
        assert_eq!(exact.status(), "200");
        assert_eq!(
            header(&exact, "Content-Type: ").as_deref(),
            Some("application/octet-stream")
        );
        assert!(matches!(&exact, Reply::File { path, .. } if path.ends_with("plain")));

        assert!(answer(&c, "/missing-page", None, None).is_none());
        assert!(answer(&c, "/missing.json", None, None).is_none());

        fs::remove_dir_all(base).unwrap();
    }
}
