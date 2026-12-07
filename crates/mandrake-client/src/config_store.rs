use std::io;
use std::path::{Path, PathBuf};

pub fn read_to_string(path: &Path) -> io::Result<String> {
    imp::read_to_string(path)
}

pub fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    imp::read_bytes(path)
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    imp::remove_file(path)
}

pub fn list_dir(dir: &Path) -> io::Result<Vec<PathBuf>> {
    imp::list_dir(dir)
}

pub fn modified_secs(path: &Path) -> Option<i64> {
    imp::modified_secs(path)
}

pub fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        imp::create_dir_all(dir)?;
    }
    imp::write(path, text)
}

pub fn write_replacing(path: &Path, temp: &str, text: &str) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = temp;
        write(path, text)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let temp = path.with_extension(temp);
        write(&temp, text)?;
        imp::rename(&temp, path)
    }
}

pub fn write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        imp::create_dir_all(dir)?;
    }
    imp::write_bytes(path, data)
}

pub fn write_bytes_replacing(path: &Path, temp: &str, data: &[u8]) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = temp;
        write_bytes(path, data)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut name = path.as_os_str().to_owned();
        name.push(temp);
        let temp = std::path::PathBuf::from(name);
        write_bytes(&temp, data)?;
        imp::rename(&temp, path)
    }
}

pub fn is_file(path: &Path) -> bool {
    imp::is_file(path)
}

#[cfg(target_arch = "wasm32")]
pub type GameFilesSink = fn(&str, Option<Vec<u8>>);

#[cfg(target_arch = "wasm32")]
pub fn mirror_into_game_files(dir: &Path, sink: GameFilesSink) {
    imp::mirror_into_game_files(dir, sink);
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn read_to_string(path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    pub fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub fn create_dir_all(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)
    }

    pub fn write(path: &Path, text: &str) -> io::Result<()> {
        std::fs::write(path, text)
    }

    pub fn write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
        std::fs::write(path, data)
    }

    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    pub fn list_dir(dir: &Path) -> io::Result<Vec<PathBuf>> {
        Ok(std::fs::read_dir(dir)?
            .flatten()
            .map(|entry| entry.path())
            .collect())
    }

    pub fn modified_secs(path: &Path) -> Option<i64> {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
    }

    pub fn is_file(path: &Path) -> bool {
        path.is_file()
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    const MTIME_PREFIX: &str = "__mtime__:";

    fn storage() -> io::Result<web_sys::Storage> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no localStorage"))
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn mtime_key(k: &str) -> String {
        format!("{MTIME_PREFIX}{k}")
    }

    fn js_error(e: web_sys::wasm_bindgen::JsValue) -> io::Error {
        io::Error::other(format!("localStorage: {e:?}"))
    }

    pub fn read_to_string(path: &Path) -> io::Result<String> {
        storage()?
            .get_item(&key(path))
            .map_err(js_error)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, key(path)))
    }

    pub fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
        read_to_string(path).map(|text| bytes_of(&text))
    }

    pub fn create_dir_all(_dir: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn write(path: &Path, text: &str) -> io::Result<()> {
        storage()?.set_item(&key(path), text).map_err(js_error)
    }

    pub fn write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
        let k = key(path);
        let text: String = data.iter().map(|&b| char::from(b)).collect();
        let store = storage()?;
        store.set_item(&k, &text).map_err(js_error)?;
        let now_secs = (js_sys::Date::now() / 1000.0) as i64;
        let _ = store.set_item(&mtime_key(&k), &now_secs.to_string());
        mirror(&k, Some(data.to_vec()));
        Ok(())
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        let k = key(path);
        let store = storage()?;
        if store.get_item(&k).map_err(js_error)?.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, k));
        }
        store.remove_item(&k).map_err(js_error)?;
        let _ = store.remove_item(&mtime_key(&k));
        mirror(&k, None);
        Ok(())
    }

    pub fn list_dir(dir: &Path) -> io::Result<Vec<PathBuf>> {
        let store = storage()?;
        let prefix = format!("{}/", key(dir).trim_end_matches('/'));
        let len = store.length().unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..len {
            if let Ok(Some(k)) = store.key(i)
                && k.strip_prefix(prefix.as_str())
                    .is_some_and(|name| !name.is_empty() && !name.contains('/'))
            {
                out.push(PathBuf::from(k));
            }
        }
        Ok(out)
    }

    pub fn modified_secs(path: &Path) -> Option<i64> {
        let k = key(path);
        storage()
            .ok()?
            .get_item(&mtime_key(&k))
            .ok()??
            .parse::<i64>()
            .ok()
    }

    fn bytes_of(text: &str) -> Vec<u8> {
        text.chars().map(|c| c as u32 as u8).collect()
    }

    static MIRROR: std::sync::OnceLock<(String, super::GameFilesSink)> = std::sync::OnceLock::new();

    fn mirror(key: &str, data: Option<Vec<u8>>) {
        if let Some((dir, sink)) = MIRROR.get()
            && key
                .strip_prefix(dir.as_str())
                .is_some_and(|name| !name.is_empty() && !name.contains('/'))
        {
            sink(key, data);
        }
    }

    pub fn mirror_into_game_files(dir: &Path, sink: super::GameFilesSink) {
        let dir = format!("{}/", key(dir).trim_end_matches('/'));
        if MIRROR.set((dir, sink)).is_err() {
            return;
        }
        let Ok(storage) = storage() else {
            return;
        };
        let keys: Vec<String> = (0..storage.length().unwrap_or(0))
            .filter_map(|i| storage.key(i).ok().flatten())
            .collect();
        for k in keys {
            if let Ok(Some(text)) = storage.get_item(&k) {
                mirror(&k, Some(bytes_of(&text)));
            }
        }
    }

    pub fn is_file(path: &Path) -> bool {
        storage()
            .ok()
            .and_then(|s| s.get_item(&key(path)).ok().flatten())
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_of_bytes_is_written_whole_and_read_back() {
        let dir = std::env::temp_dir().join(format!("m2-config-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let reco = dir.join("tfl").join("RECO");
        let path = reco.join("LAST RECORDING");
        let data: Vec<u8> = (0..=255u8).chain([0, 0xff, 0x80]).collect();
        super::write_bytes_replacing(&path, ".tmp", &data).unwrap();
        assert_eq!(super::read_bytes(&path).unwrap(), data);
        assert!(super::modified_secs(&path).is_some());
        assert_eq!(super::list_dir(&reco).unwrap(), vec![path.clone()]);
        assert!(!dir.join("tfl/RECO/LAST RECORDING.tmp").exists());
        super::remove_file(&path).unwrap();
        assert!(!super::is_file(&path));
        assert!(super::list_dir(&reco).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
