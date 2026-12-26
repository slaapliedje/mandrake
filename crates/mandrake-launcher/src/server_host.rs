use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mandrake_common::desktop::{write_replacing, write_replacing_private};
use mandrake_tag::tfl::Game;

use crate::folders::{game_label, game_short_label};

pub fn server_game_kind(game: Game) -> &'static str {
    match game {
        Game::Myth2 => "myth2",
        Game::Tfl => "tfl",
        Game::Myth3 => "myth3",
    }
}

pub const SERVER_TOML_NAME: &str = "server.toml";
pub const DEFAULT_SERVER_PORT: u16 = 3453;
pub const DEFAULT_MYTH2_MAP: &str = "85gi";
pub const DEFAULT_TFL_MAP: &str = "58cm";
pub const DEFAULT_MYTH3_MAP: &str = "20ca";
pub const DEFAULT_MYTH2_NAME: &str = "Myth II Server";
pub const DEFAULT_TFL_NAME: &str = "Myth: TFL Server";
pub const DEFAULT_MYTH3_NAME: &str = "Myth III Server";
pub const DEFAULT_TIME_LIMIT_MINUTES: i32 = 10;
pub const DEFAULT_MAX_PLAYERS: i16 = 16;
pub const LOG_RING_CAPACITY: usize = 500;

pub const SERVER_GAME_TYPES: [(i16, &str); 7] = [
    (0, "Body Count"),
    (1, "Capture the Flag"),
    (2, "Last Man on the Hill"),
    (3, "Territories"),
    (4, "Steal the Bacon"),
    (8, "Hunting"),
    (9, "King of the Hill"),
];

pub fn game_type_label(id: i16) -> String {
    SERVER_GAME_TYPES
        .iter()
        .find(|&&(v, _)| v == id)
        .map(|&(_, name)| name.to_owned())
        .unwrap_or_else(|| format!("Custom ({id})"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetaserverHostForm {
    pub enabled: bool,
    pub host: String,
    pub login: String,
    pub password: String,
    pub room_id: i16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerHostConfig {
    pub game: Game,
    pub name: String,
    pub port: u16,
    pub map: String,
    pub game_type: i16,
    pub time_limit_minutes: i32,
    pub max_players: i16,
    pub cooperative: bool,
    pub password: String,
    pub films_dir: String,
    pub allow_downloads: bool,
    pub allow_peer_uploads: bool,
    pub metaserver: MetaserverHostForm,
    remembered_maps: [Option<String>; 3],
}

impl ServerHostConfig {
    fn game_index(game: Game) -> usize {
        match game {
            Game::Myth2 => 0,
            Game::Tfl => 1,
            Game::Myth3 => 2,
        }
    }

    pub fn default_name_for(game: Game) -> &'static str {
        match game {
            Game::Myth2 => DEFAULT_MYTH2_NAME,
            Game::Tfl => DEFAULT_TFL_NAME,
            Game::Myth3 => DEFAULT_MYTH3_NAME,
        }
    }

    pub fn default_map_for(game: Game) -> &'static str {
        match game {
            Game::Myth2 => DEFAULT_MYTH2_MAP,
            Game::Tfl => DEFAULT_TFL_MAP,
            Game::Myth3 => DEFAULT_MYTH3_MAP,
        }
    }

    pub fn default_films_dir(config_dir: &Path) -> PathBuf {
        config_dir.join("server-films")
    }

    pub fn server_toml_path(config_dir: &Path) -> PathBuf {
        config_dir.join(SERVER_TOML_NAME)
    }

    pub fn default_for(config_dir: &Path) -> Self {
        Self {
            game: Game::Myth2,
            name: DEFAULT_MYTH2_NAME.to_owned(),
            port: DEFAULT_SERVER_PORT,
            map: DEFAULT_MYTH2_MAP.to_owned(),
            game_type: 0,
            time_limit_minutes: DEFAULT_TIME_LIMIT_MINUTES,
            max_players: DEFAULT_MAX_PLAYERS,
            cooperative: false,
            password: String::new(),
            films_dir: Self::default_films_dir(config_dir)
                .to_string_lossy()
                .into_owned(),
            allow_downloads: false,
            allow_peer_uploads: false,
            metaserver: MetaserverHostForm::default(),
            remembered_maps: Default::default(),
        }
    }

    pub fn on_game_changed(&mut self, new_game: Game) {
        if self.game == new_game {
            return;
        }
        let trimmed_name = self.name.trim();
        if trimmed_name.is_empty()
            || matches!(
                trimmed_name,
                DEFAULT_MYTH2_NAME | DEFAULT_TFL_NAME | DEFAULT_MYTH3_NAME
            )
        {
            self.name = Self::default_name_for(new_game).to_owned();
        }
        let prev_idx = Self::game_index(self.game);
        if self.map.trim().is_empty() {
            self.remembered_maps[prev_idx] = None;
        } else {
            self.remembered_maps[prev_idx] = Some(self.map.clone());
        }
        let next_idx = Self::game_index(new_game);
        self.map = self.remembered_maps[next_idx]
            .clone()
            .unwrap_or_else(|| Self::default_map_for(new_game).to_owned());
        if new_game == Game::Tfl {
            self.metaserver.enabled = false;
        }
        self.game = new_game;
    }

    pub fn has_secret(&self) -> bool {
        !self.password.is_empty()
            || (self.metaserver.enabled && !self.metaserver.password.is_empty())
    }

    pub fn validate(&self, data_dir: Option<&Path>, folder_valid: bool) -> Result<PathBuf, String> {
        let Some(dir) = data_dir.filter(|_| folder_valid) else {
            return Err(format!(
                "Configure a valid {} data folder in Games & Folders first.",
                game_label(self.game)
            ));
        };
        if self.name.trim().is_empty() {
            return Err("Server name cannot be empty.".to_owned());
        }
        if self.port == 0 {
            return Err("TCP port must be between 1 and 65535.".to_owned());
        }
        let map_bytes = self.map.as_bytes();
        if map_bytes.len() != 4
            || !self.map.is_ascii()
            || map_bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        {
            return Err(
                "Initial map must be a 4-character ASCII mesh tag ID (e.g. 85gi).".to_owned(),
            );
        }
        if !(2..=16).contains(&self.max_players) {
            return Err("Max players must be between 2 and 16.".to_owned());
        }
        if !(0..=1440).contains(&self.time_limit_minutes) {
            return Err("Time limit must be between 0 and 1440 minutes.".to_owned());
        }
        if self.metaserver.enabled {
            if self.game == Game::Tfl {
                return Err(
                    "Metaserver registration is only supported for Myth II and Myth III."
                        .to_owned(),
                );
            }
            if self.metaserver.host.trim().is_empty() {
                return Err(
                    "Metaserver host cannot be empty when registration is enabled.".to_owned(),
                );
            }
        }
        Ok(dir.to_path_buf())
    }

    pub fn to_toml(&self, data_dir: &Path) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "game_kind = {}\n",
            toml_quote(server_game_kind(self.game))
        ));
        out.push_str(&format!(
            "data_dir = {}\n",
            toml_quote(&data_dir.to_string_lossy())
        ));
        out.push_str(&format!("port = {}\n", self.port));
        out.push_str(&format!("name = {}\n", toml_quote(self.name.trim())));
        let films = self.films_dir.trim();
        if !films.is_empty() {
            out.push_str(&format!("films_dir = {}\n", toml_quote(films)));
        }

        out.push_str("\n[game]\n");
        out.push_str(&format!("map = {}\n", toml_quote(&self.map)));
        out.push_str(&format!("game_type = {}\n", self.game_type));
        out.push_str(&format!(
            "time_limit_minutes = {}\n",
            self.time_limit_minutes
        ));
        out.push_str(&format!("max_players = {}\n", self.max_players));
        out.push_str(&format!("cooperative = {}\n", self.cooperative));
        out.push_str(&format!("password = {}\n", toml_quote(&self.password)));

        out.push_str("\n[plugins]\n");
        out.push_str(&format!("allow_downloads = {}\n", self.allow_downloads));
        out.push_str(&format!(
            "allow_peer_uploads = {}\n",
            self.allow_peer_uploads
        ));

        if self.metaserver.enabled && self.game != Game::Tfl {
            out.push_str("\n[metaserver]\n");
            out.push_str(&format!(
                "host = {}\n",
                toml_quote(self.metaserver.host.trim())
            ));
            out.push_str(&format!("login = {}\n", toml_quote(&self.metaserver.login)));
            out.push_str(&format!(
                "password = {}\n",
                toml_quote(&self.metaserver.password)
            ));
            out.push_str(&format!("room_id = {}\n", self.metaserver.room_id));
        }

        out
    }

    pub fn parse_toml(text: &str, config_dir: &Path) -> Result<Self, String> {
        let doc = toml_edit::Document::parse(text.to_owned())
            .map_err(|e| format!("Invalid {SERVER_TOML_NAME}: {e}"))?;
        let root = doc.as_table();
        let mut cfg = Self::default_for(config_dir);

        let game_kind_raw = root
            .get("game_kind")
            .and_then(toml_edit::Item::as_str)
            .or_else(|| root.get("game").and_then(toml_edit::Item::as_str));
        if let Some(raw) = game_kind_raw {
            cfg.game = match raw {
                "myth2" => Game::Myth2,
                "tfl" => Game::Tfl,
                "myth3" => Game::Myth3,
                other => {
                    return Err(format!("Unknown game_kind {other:?} in {SERVER_TOML_NAME}"));
                }
            };
            cfg.name = Self::default_name_for(cfg.game).to_owned();
            cfg.map = Self::default_map_for(cfg.game).to_owned();
        }

        if let Some(port) = root
            .get("port")
            .and_then(toml_edit::Item::as_integer)
            .and_then(|v| u16::try_from(v).ok())
            .filter(|&p| p > 0)
        {
            cfg.port = port;
        }
        if let Some(name) = root.get("name").and_then(toml_edit::Item::as_str)
            && !name.trim().is_empty()
        {
            cfg.name = name.to_owned();
        }
        if let Some(films) = root.get("films_dir").and_then(toml_edit::Item::as_str)
            && !films.trim().is_empty()
        {
            let p = Path::new(films);
            let resolved = if p.is_relative() {
                config_dir.join(p)
            } else {
                p.to_path_buf()
            };
            cfg.films_dir = resolved.to_string_lossy().into_owned();
        }

        if let Some(game_tbl) = root.get("game").and_then(toml_edit::Item::as_table_like) {
            if let Some(map) = game_tbl.get("map").and_then(toml_edit::Item::as_str) {
                cfg.map = map.to_owned();
            }
            if let Some(gt) = game_tbl
                .get("game_type")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|v| i16::try_from(v).ok())
            {
                cfg.game_type = gt;
            }
            if let Some(tl) = game_tbl
                .get("time_limit_minutes")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|v| i32::try_from(v).ok())
            {
                cfg.time_limit_minutes = tl.clamp(0, 1440);
            }
            if let Some(mp) = game_tbl
                .get("max_players")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|v| i16::try_from(v).ok())
            {
                cfg.max_players = mp.clamp(2, 16);
            }
            if let Some(coop) = game_tbl
                .get("cooperative")
                .and_then(toml_edit::Item::as_bool)
            {
                cfg.cooperative = coop;
            }
            if let Some(pw) = game_tbl.get("password").and_then(toml_edit::Item::as_str) {
                cfg.password = pw.to_owned();
            }
        }

        if let Some(plugins_tbl) = root.get("plugins").and_then(toml_edit::Item::as_table_like) {
            if let Some(v) = plugins_tbl
                .get("allow_downloads")
                .and_then(toml_edit::Item::as_bool)
            {
                cfg.allow_downloads = v;
            }
            if let Some(v) = plugins_tbl
                .get("allow_peer_uploads")
                .and_then(toml_edit::Item::as_bool)
            {
                cfg.allow_peer_uploads = v;
            }
        }

        if let Some(meta_tbl) = root
            .get("metaserver")
            .and_then(toml_edit::Item::as_table_like)
        {
            cfg.metaserver.enabled = cfg.game != Game::Tfl;
            if let Some(host) = meta_tbl.get("host").and_then(toml_edit::Item::as_str) {
                cfg.metaserver.host = host.to_owned();
            }
            if let Some(login) = meta_tbl.get("login").and_then(toml_edit::Item::as_str) {
                cfg.metaserver.login = login.to_owned();
            }
            if let Some(pw) = meta_tbl.get("password").and_then(toml_edit::Item::as_str) {
                cfg.metaserver.password = pw.to_owned();
            }
            if let Some(room) = meta_tbl
                .get("room_id")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|v| i16::try_from(v).ok())
            {
                cfg.metaserver.room_id = room;
            }
        }

        Ok(cfg)
    }

    pub fn load_from_config_dir(config_dir: &Path) -> (Self, Option<String>) {
        let path = Self::server_toml_path(config_dir);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (Self::default_for(config_dir), None);
        };
        match Self::parse_toml(&text, config_dir) {
            Ok(cfg) => (cfg, None),
            Err(err) => (Self::default_for(config_dir), Some(err)),
        }
    }

    pub fn save_to_config_dir(
        &self,
        config_dir: &Path,
        data_dir: &Path,
    ) -> Result<PathBuf, String> {
        let path = Self::server_toml_path(config_dir);
        let content = self.to_toml(data_dir);
        let res = if self.has_secret() {
            write_replacing_private(&path, content.as_bytes())
        } else {
            write_replacing(&path, content.as_bytes())
        };
        res.map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
        Ok(path)
    }
}

fn toml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerProcessState {
    Stopped,
    Running {
        pid: u32,
        game: Game,
        port: u16,
        password: String,
        started_at: Instant,
    },
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
        message: String,
    },
}

struct SharedLogBuffer {
    lines: Mutex<VecDeque<String>>,
    revision: AtomicU64,
}

impl SharedLogBuffer {
    fn new() -> Self {
        Self {
            lines: Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY)),
            revision: AtomicU64::new(0),
        }
    }

    fn push(&self, line: String) {
        if let Ok(mut guard) = self.lines.lock() {
            if guard.len() >= LOG_RING_CAPACITY {
                guard.pop_front();
            }
            guard.push_back(line);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.lines.lock() {
            guard.clear();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|guard| guard.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }
}

pub struct ManagedServerProcess {
    state: ServerProcessState,
    child: Option<Child>,
    logs: Arc<SharedLogBuffer>,
}

impl Default for ManagedServerProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl ManagedServerProcess {
    pub fn new() -> Self {
        Self {
            state: ServerProcessState::Stopped,
            child: None,
            logs: Arc::new(SharedLogBuffer::new()),
        }
    }

    pub fn state(&self) -> &ServerProcessState {
        &self.state
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, ServerProcessState::Running { .. })
    }

    pub fn running_info(&self) -> Option<(Game, u16, &str)> {
        match &self.state {
            ServerProcessState::Running {
                game,
                port,
                password,
                ..
            } => Some((*game, *port, password.as_str())),
            _ => None,
        }
    }

    pub fn log_rev(&self) -> u64 {
        self.logs.revision()
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.logs.snapshot()
    }

    pub fn clear_logs(&self) {
        self.logs.clear();
    }

    pub fn start(
        &mut self,
        server_bin: &Path,
        config_path: &Path,
        game: Game,
        port: u16,
        password: String,
        ctx: Option<&egui::Context>,
    ) -> Result<(), String> {
        self.stop_quiet();

        let mut command = Command::new(server_bin);
        command
            .arg(config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|e| format!("Failed to start {}: {e}", server_bin.display()))?;
        let pid = child.id();

        self.logs.push(format!(
            "[launcher] Started {} server (PID {pid}) on port {port} using {}",
            game_short_label(game),
            config_path.display()
        ));

        if let Some(stdout) = child.stdout.take() {
            let logs = Arc::clone(&self.logs);
            let repaint_ctx = ctx.cloned();
            let _ = std::thread::Builder::new()
                .name("mandrake-server-stdout".to_owned())
                .spawn(move || {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        logs.push(line);
                        if let Some(c) = &repaint_ctx {
                            c.request_repaint();
                        }
                    }
                });
        }

        if let Some(stderr) = child.stderr.take() {
            let logs = Arc::clone(&self.logs);
            let repaint_ctx = ctx.cloned();
            let _ = std::thread::Builder::new()
                .name("mandrake-server-stderr".to_owned())
                .spawn(move || {
                    let reader = BufReader::new(stderr);
                    for line in reader.lines().map_while(Result::ok) {
                        logs.push(line);
                        if let Some(c) = &repaint_ctx {
                            c.request_repaint();
                        }
                    }
                });
        }

        self.child = Some(child);
        self.state = ServerProcessState::Running {
            pid,
            game,
            port,
            password,
            started_at: Instant::now(),
        };
        Ok(())
    }

    pub fn poll(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                let code = status.code();
                #[cfg(unix)]
                let signal = {
                    use std::os::unix::process::ExitStatusExt;
                    status.signal()
                };
                #[cfg(not(unix))]
                let signal = None;
                let message = match (code, signal) {
                    (Some(0), _) => "exit code 0".to_owned(),
                    (Some(c), _) => format!("exit code {c}"),
                    (None, Some(sig)) => format!("signal {sig}"),
                    (None, None) => "terminated".to_owned(),
                };
                self.logs
                    .push(format!("[launcher] Server exited ({message})."));
                self.state = ServerProcessState::Exited {
                    code,
                    signal,
                    message,
                };
            }
            Ok(None) => {}
            Err(err) => {
                self.child = None;
                let message = format!("status error: {err}");
                self.logs
                    .push(format!("[launcher] Server process error: {err}"));
                self.state = ServerProcessState::Exited {
                    code: None,
                    signal: None,
                    message,
                };
            }
        }
    }

    pub fn stop(&mut self) {
        if self.stop_quiet() {
            self.logs.push("[launcher] Server stopped.".to_owned());
        }
        self.state = ServerProcessState::Stopped;
    }

    fn stop_quiet(&mut self) -> bool {
        let Some(mut child) = self.child.take() else {
            return false;
        };
        let _ = child.kill();
        let _ = child.wait();
        true
    }
}

impl Drop for ManagedServerProcess {
    fn drop(&mut self) {
        self.stop_quiet();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-server-host-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn server_host_config_round_trips_myth2_with_password_plugins_and_metaserver() {
        let dir = unique_temp_dir("roundtrip-m2");
        let data_dir = dir.join("Myth II");

        let cfg = ServerHostConfig {
            game: Game::Myth2,
            name: "Friday Bot Arena".to_owned(),
            port: 3499,
            map: "10ph".to_owned(),
            game_type: 9,
            time_limit_minutes: 15,
            max_players: 8,
            cooperative: true,
            password: "secret\"pw".to_owned(),
            films_dir: dir.join("custom-films").to_string_lossy().into_owned(),
            allow_downloads: true,
            allow_peer_uploads: true,
            metaserver: MetaserverHostForm {
                enabled: true,
                host: "meta.example.com:6321".to_owned(),
                login: "hostbot".to_owned(),
                password: "meta-password".to_owned(),
                room_id: 2,
            },
            remembered_maps: Default::default(),
        };

        let saved_path = cfg
            .save_to_config_dir(&dir, &data_dir)
            .expect("save server.toml");
        assert_eq!(saved_path, dir.join(SERVER_TOML_NAME));

        let raw = std::fs::read_to_string(&saved_path).expect("read server.toml");
        assert!(raw.contains("game_kind = \"myth2\""));
        assert!(raw.contains("[game]"));
        assert!(raw.contains("[plugins]"));
        assert!(raw.contains("[metaserver]"));

        let (loaded, err) = ServerHostConfig::load_from_config_dir(&dir);
        assert!(err.is_none(), "unexpected load error: {err:?}");
        assert_eq!(loaded, cfg);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_host_config_round_trips_tfl_and_myth3_and_omits_tfl_metaserver() {
        let dir = unique_temp_dir("roundtrip-tfl-m3");

        let tfl_cfg = ServerHostConfig {
            game: Game::Tfl,
            name: "TFL LAN".to_owned(),
            port: 3454,
            map: "58cm".to_owned(),
            game_type: 0,
            time_limit_minutes: 12,
            max_players: 10,
            cooperative: false,
            password: String::new(),
            films_dir: dir.join("tfl-films").to_string_lossy().into_owned(),
            allow_downloads: false,
            allow_peer_uploads: false,
            metaserver: MetaserverHostForm {
                enabled: true,
                host: "ignored.example.com:6321".to_owned(),
                ..Default::default()
            },
            remembered_maps: Default::default(),
        };
        let tfl_toml = tfl_cfg.to_toml(&dir.join("TFL"));
        assert!(tfl_toml.contains("game_kind = \"tfl\""));
        assert!(!tfl_toml.contains("[metaserver]"));
        let parsed_tfl = ServerHostConfig::parse_toml(&tfl_toml, &dir).expect("parse TFL toml");
        assert_eq!(parsed_tfl.game, Game::Tfl);
        assert_eq!(parsed_tfl.map, "58cm");
        assert!(!parsed_tfl.metaserver.enabled);

        let m3_cfg = ServerHostConfig {
            game: Game::Myth3,
            name: "Myth III Server".to_owned(),
            port: 3455,
            map: "20ca".to_owned(),
            game_type: 2,
            time_limit_minutes: 20,
            max_players: 12,
            cooperative: false,
            password: "wolf".to_owned(),
            films_dir: dir.join("m3-films").to_string_lossy().into_owned(),
            allow_downloads: true,
            allow_peer_uploads: false,
            metaserver: MetaserverHostForm {
                enabled: true,
                host: "meta.example.com:6321".to_owned(),
                login: "m3host".to_owned(),
                password: "pw".to_owned(),
                room_id: 1,
            },
            remembered_maps: Default::default(),
        };
        let m3_toml = m3_cfg.to_toml(&dir.join("Myth III"));
        assert!(m3_toml.contains("game_kind = \"myth3\""));
        assert!(m3_toml.contains("[metaserver]"));
        let parsed_m3 = ServerHostConfig::parse_toml(&m3_toml, &dir).expect("parse M3 toml");
        assert_eq!(parsed_m3, m3_cfg);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_host_config_validation_catches_invalid_fields() {
        let dir = Path::new("/tmp/mandrake-test-cfg");
        let data = Path::new("/tmp/myth2");
        let base = ServerHostConfig::default_for(dir);
        assert!(base.validate(Some(data), true).is_ok());
        assert!(base.validate(Some(data), false).is_err());
        assert!(base.validate(None, true).is_err());

        let mut bad = base.clone();
        bad.name = "   ".to_owned();
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.port = 0;
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.map = "85g".to_owned();
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.max_players = 1;
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.max_players = 17;
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.time_limit_minutes = -1;
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base.clone();
        bad.metaserver.enabled = true;
        bad.metaserver.host.clear();
        assert!(bad.validate(Some(data), true).is_err());

        let mut bad = base;
        bad.game = Game::Tfl;
        bad.metaserver.enabled = true;
        bad.metaserver.host = "meta.example.com:6321".to_owned();
        assert!(bad.validate(Some(data), true).is_err());
    }

    #[test]
    fn on_game_changed_updates_untouched_defaults_and_remembers_per_game_maps() {
        let dir = Path::new("/tmp/mandrake-test-cfg");
        let mut cfg = ServerHostConfig::default_for(dir);
        assert_eq!(cfg.name, DEFAULT_MYTH2_NAME);
        assert_eq!(cfg.map, DEFAULT_MYTH2_MAP);

        cfg.on_game_changed(Game::Tfl);
        assert_eq!(cfg.name, DEFAULT_TFL_NAME);
        assert_eq!(cfg.map, DEFAULT_TFL_MAP);

        cfg.on_game_changed(Game::Myth3);
        assert_eq!(cfg.name, DEFAULT_MYTH3_NAME);
        assert_eq!(cfg.map, DEFAULT_MYTH3_MAP);

        cfg.name = "My Custom Lobby".to_owned();
        cfg.map = "10ph".to_owned();
        cfg.on_game_changed(Game::Myth2);
        assert_eq!(cfg.name, "My Custom Lobby");
        assert_eq!(cfg.map, DEFAULT_MYTH2_MAP);

        cfg.on_game_changed(Game::Myth3);
        assert_eq!(cfg.name, "My Custom Lobby");
        assert_eq!(cfg.map, "10ph");
    }

    #[test]
    fn on_game_changed_does_not_carry_tfl_map_into_myth3_and_restores_on_return() {
        let dir = Path::new("/tmp/mandrake-test-cfg");
        let mut cfg = ServerHostConfig::default_for(dir);
        cfg.on_game_changed(Game::Tfl);
        cfg.map = "thhi".to_owned();

        cfg.on_game_changed(Game::Myth3);
        assert_eq!(cfg.map, DEFAULT_MYTH3_MAP);

        cfg.on_game_changed(Game::Tfl);
        assert_eq!(cfg.map, "thhi");

        cfg.map = "   ".to_owned();
        cfg.on_game_changed(Game::Myth3);
        assert_eq!(cfg.map, DEFAULT_MYTH3_MAP);

        cfg.on_game_changed(Game::Tfl);
        assert_eq!(cfg.map, DEFAULT_TFL_MAP);
    }

    #[cfg(unix)]
    #[test]
    fn managed_server_process_captures_output_and_stops_cleanly() {
        let dir = unique_temp_dir("managed-proc");
        let script = dir.join("fake-server.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"listening on 3453\"\necho \"warn line\" >&2\nsleep 30\n",
        )
        .expect("write fake server script");
        let config_path = dir.join("server.toml");
        std::fs::write(&config_path, "").expect("write dummy config");

        let mut proc = ManagedServerProcess::new();
        assert!(!proc.is_running());

        proc.start(
            Path::new("/bin/sh"),
            &script,
            Game::Myth2,
            3453,
            "pw".to_owned(),
            None,
        )
        .expect("start fake server");
        assert!(proc.is_running());
        assert_eq!(proc.running_info(), Some((Game::Myth2, 3453, "pw")));

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Instant::now() < deadline {
            let joined = proc.log_lines().join("\n");
            if joined.contains("listening on 3453") && joined.contains("warn line") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let logs = proc.log_lines().join("\n");
        assert!(logs.contains("listening on 3453"), "logs: {logs}");
        assert!(logs.contains("warn line"), "logs: {logs}");

        proc.stop();
        assert!(!proc.is_running());
        assert_eq!(proc.state(), &ServerProcessState::Stopped);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
