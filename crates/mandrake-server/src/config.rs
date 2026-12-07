use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail, ensure};
use mandrake_common::game_options::{COOPERATIVE, HOST_OBSERVER};
use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription, PluginList};
use mandrake_net::game_kind::GameKind;
use mandrake_net::m3::M3_HOST_OBSERVER;
use mandrake_net::tfl::{DataChecksums, TflWireMode};

pub const DEFAULT_PORT: u16 = 3453;
const TICKS_A_MINUTE: i32 = 1800;
pub const DEFAULT_TFL_DATA_WORDS: DataChecksums = [0x1841_8fcf, 0x22cb_50e1];

pub(crate) struct TableKeys<'a> {
    table: &'a dyn toml_edit::TableLike,
    seen: BTreeSet<&'static str>,
}

impl<'a> TableKeys<'a> {
    pub(crate) fn new(table: &'a dyn toml_edit::TableLike) -> Self {
        Self {
            table,
            seen: BTreeSet::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &'static str) -> Option<&'a toml_edit::Item> {
        self.seen.insert(key);
        self.table.get(key)
    }

    pub(crate) fn finish(self, prefix: &str) -> anyhow::Result<()> {
        for (key, _) in self.table.iter() {
            ensure!(
                self.seen.contains(key),
                if prefix.is_empty() {
                    format!("unknown key {key:?}")
                } else {
                    format!("unknown key {prefix} {key:?}")
                }
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub kind: GameKind,
    pub tfl_wire: TflWireMode,
    pub tfl_plugin: Option<String>,
    pub tfl_data_words: DataChecksums,
    tfl_data_words_explicit: bool,
    pub data_dir: PathBuf,
    pub plugins_dir: Option<PathBuf>,
    pub port: u16,
    pub name: String,
    pub films_dir: PathBuf,
    pub work_dir: PathBuf,
    pub download_url: Option<String>,
    pub game: GameConfig,
}

pub const DEFAULT_DOWNLOAD_URL: &str = "http://{host}:8080/plugins/";

#[derive(Debug, Clone, Default)]
pub struct GameConfig {
    pub description_file: Option<PathBuf>,
    pub map: Option<[u8; 4]>,
    pub game_type: Option<i16>,
    pub time_limit_minutes: Option<i32>,
    pub difficulty: Option<i16>,
    pub max_players: Option<i16>,
    pub cooperative: Option<bool>,
    pub password: String,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("config {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        Config::parse(&text, base).with_context(|| format!("config {}", path.display()))
    }

    pub fn parse(text: &str, base: &Path) -> anyhow::Result<Config> {
        let doc = toml_edit::Document::parse(text.to_string()).map_err(|e| anyhow!("{e}"))?;
        let mut root = TableKeys::new(doc.as_table());
        let data_dir = string(root.get("data_dir"), "data_dir")?
            .map(|s| base.join(s))
            .ok_or_else(|| anyhow!("no data_dir"))?;
        let game_kind_raw = string(root.get("game_kind"), "game_kind")?;
        let game_item = root.get("game");
        let (kind, game) = match (game_kind_raw.as_deref(), game_item) {
            (Some(_), Some(item)) if item.is_str() => {
                bail!("game and game_kind cannot both be set as strings")
            }
            (None, Some(item)) if item.is_str() => {
                let raw = item.as_str().expect("checked is_str");
                (parse_game_kind(raw)?, GameConfig::default())
            }
            (raw, item) => {
                let kind = match raw {
                    None => GameKind::Myth2,
                    Some(s) => parse_game_kind(s)?,
                };
                let game = match item {
                    None => GameConfig::default(),
                    Some(item) => {
                        let t = item
                            .as_table_like()
                            .ok_or_else(|| anyhow!("[game] is not a table"))?;
                        GameConfig::parse(t, base)?
                    }
                };
                (kind, game)
            }
        };
        let tfl_wire_raw = string(root.get("tfl_wire"), "tfl_wire")?;
        let has_tfl_wire = tfl_wire_raw.is_some();
        let tfl_wire = match tfl_wire_raw.as_deref() {
            None | Some("mandrake") => TflWireMode::Mandrake,
            Some("1.5") => TflWireMode::Stock15,
            Some(other) => bail!("tfl_wire {other:?}: \"mandrake\" or \"1.5\""),
        };
        ensure!(
            kind == GameKind::Tfl || !has_tfl_wire,
            "tfl_wire is a TFL instance's (game_kind = \"tfl\")"
        );
        let tfl_plugin = string(root.get("tfl_plugin"), "tfl_plugin")?;
        ensure!(
            kind == GameKind::Tfl || tfl_plugin.is_none(),
            "tfl_plugin is a TFL instance's (game_kind = \"tfl\")"
        );
        let tfl_words_item = root.get("tfl_data_words");
        let has_tfl_words = tfl_words_item.is_some();
        let tfl_data_words = match tfl_words_item {
            None if kind == GameKind::Tfl => {
                let active_plugin_checksum = tfl_plugin
                    .as_deref()
                    .and_then(|spec| find_tfl_plugin(&data_dir, spec))
                    .map(|p| p.checksum);
                mandrake_tag::tag_files::tfl_data_checksums(&data_dir, active_plugin_checksum)
                    .unwrap_or(DEFAULT_TFL_DATA_WORDS)
            }
            None => DEFAULT_TFL_DATA_WORDS,
            Some(item) => {
                let words: Vec<u32> = item
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_integer().and_then(|v| u32::try_from(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                ensure!(
                    words.len() == 2,
                    "tfl_data_words: two 32-bit words, the install's first and second data checksums"
                );
                [words[0], words[1]]
            }
        };
        ensure!(
            kind == GameKind::Tfl || !has_tfl_words,
            "tfl_data_words is a TFL instance's (game_kind = \"tfl\")"
        );
        let port = match integer(root.get("port"), "port")? {
            None => DEFAULT_PORT,
            Some(p) => u16::try_from(p).map_err(|_| anyhow!("port {p}"))?,
        };
        let download_url = match string(root.get("download_url"), "download_url")? {
            None => Some(DEFAULT_DOWNLOAD_URL.to_string()),
            Some(u) if u.is_empty() => None,
            Some(u) => {
                ensure!(
                    (u.starts_with("http://") || u.starts_with("https://"))
                        && u.ends_with('/')
                        && u.len() <= mandrake_net::ours::DOWNLOADS_URL_MAX
                        && !u.contains(char::is_control),
                    "download_url {u:?}: an http:// or https:// URL ending in /"
                );
                Some(u)
            }
        };
        let download_url =
            download_url.filter(|_| matches!(kind, GameKind::Myth2 | GameKind::Myth3));
        let plugins_dir = string(root.get("plugins_dir"), "plugins_dir")?.map(|s| base.join(s));
        let name = string(root.get("name"), "name")?.unwrap_or_else(|| match kind {
            GameKind::Myth3 => "Myth III Server".into(),
            GameKind::Myth2 | GameKind::Tfl => "Myth II Server".into(),
        });
        let films_dir = string(root.get("films_dir"), "films_dir")?
            .map(|s| base.join(s))
            .unwrap_or_else(|| base.join("films"));
        let work_dir = string(root.get("work_dir"), "work_dir")?
            .map(|s| base.join(s))
            .unwrap_or_else(|| base.join("work"));
        root.finish("")?;
        Ok(Config {
            kind,
            tfl_wire,
            tfl_plugin,
            tfl_data_words,
            tfl_data_words_explicit: has_tfl_words,
            data_dir,
            download_url,
            plugins_dir,
            port,
            name,
            films_dir,
            work_dir,
            game,
        })
    }

    pub fn resolve_tfl_plugin(
        &self,
    ) -> anyhow::Result<Option<mandrake_tag::tag_files::TflExternalPlugin>> {
        let Some(spec) = self.tfl_plugin.as_deref() else {
            return Ok(None);
        };
        let plugin = find_tfl_plugin(&self.data_dir, spec).ok_or_else(|| {
            anyhow!(
                "tfl_plugin {spec:?}: not found in {}/tags/plugins",
                self.data_dir.display()
            )
        })?;
        Ok(Some(plugin))
    }

    pub fn game_dir(&self) -> anyhow::Result<PathBuf> {
        let Some(plugins) = self
            .plugins_dir
            .as_ref()
            .filter(|_| matches!(self.kind, GameKind::Myth2 | GameKind::Myth3))
        else {
            return Ok(self.data_dir.clone());
        };
        if same(plugins, &self.data_dir.join("plugins")) {
            return Ok(self.data_dir.clone());
        }
        let dir = self.work_dir.join("game");
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        }
        std::fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        let abs = |p: &Path| std::fs::canonicalize(p).with_context(|| format!("{}", p.display()));
        for e in std::fs::read_dir(&self.data_dir)
            .with_context(|| format!("data_dir {}", self.data_dir.display()))?
        {
            let e = e?;
            if e.file_name() != "plugins" {
                link(&abs(&e.path())?, &dir.join(e.file_name()))?;
            }
        }
        link(&abs(plugins)?, &dir.join("plugins"))?;
        Ok(dir)
    }

    pub fn description(&self) -> anyhow::Result<GameDescription> {
        let g = &self.game;
        let mut d = match &g.description_file {
            Some(path) => {
                let bytes = std::fs::read(path)
                    .with_context(|| format!("description_file {}", path.display()))?;
                let m = mandrake_net::wire::Message::decode(&bytes)
                    .map_err(|e| anyhow!("description_file {}: {e}", path.display()))?;
                GameDescription::from_body(&m.body)
                    .map_err(|e| anyhow!("description_file {}: {e}", path.display()))?
            }
            None if self.kind == GameKind::Tfl => {
                let plugin = self.resolve_tfl_plugin()?;
                let words = if self.tfl_data_words_explicit {
                    self.tfl_data_words
                } else {
                    mandrake_tag::tag_files::tfl_data_checksums(
                        &self.data_dir,
                        plugin.as_ref().map(|p| p.checksum),
                    )
                    .unwrap_or(self.tfl_data_words)
                };
                mandrake_session::net::tfl_host_description(
                    &mandrake_session::Text(self.name.as_bytes().to_vec()),
                    &mandrake_session::Text(g.password.as_bytes().to_vec()),
                    words,
                )
            }
            None if self.kind == GameKind::Myth3 => mandrake_session::net::m3_host_description(
                &mandrake_session::Text(self.name.as_bytes().to_vec()),
                &mandrake_session::Text(g.password.as_bytes().to_vec()),
                mandrake_session::m3::m3_dir_foundation_checksum(&self.data_dir),
                None,
                PluginList::default(),
            ),
            None => mandrake_session::net::host_description(
                &mandrake_session::Text(self.name.as_bytes().to_vec()),
                &mandrake_session::Text(g.password.as_bytes().to_vec()),
                0,
            ),
        };
        let kind_ok = if self.kind == GameKind::Tfl && d.parameters.version == 0 {
            true
        } else {
            GameKind::of(&d) == self.kind
        };
        ensure!(
            kind_ok,
            "description_file: a {:?} game on a {:?} server",
            GameKind::of(&d),
            self.kind
        );
        d.game_name = self.name.as_bytes().to_vec();
        if let Some(mesh) = g.map {
            d.parameters.mesh = mesh;
        }
        if let Some(t) = g.game_type {
            d.parameters.game_type = t;
        }
        if let Some(m) = g.time_limit_minutes {
            d.parameters.time_limit = m
                .checked_mul(TICKS_A_MINUTE)
                .ok_or_else(|| anyhow!("[game] time_limit_minutes {m} overflows ticks"))?;
        }
        if let Some(v) = g.difficulty {
            d.parameters.difficulty = v;
        }
        if let Some(v) = g.max_players {
            d.parameters.max_players = v;
        }
        match g.cooperative {
            Some(true) => d.parameters.options |= COOPERATIVE,
            Some(false) => d.parameters.options &= !COOPERATIVE,
            None => {}
        }
        match self.kind {
            GameKind::Myth2 => d.parameters.options |= HOST_OBSERVER,
            GameKind::Myth3 => d.parameters.options |= M3_HOST_OBSERVER,
            GameKind::Tfl => {}
        }
        if g.password.is_empty() {
            d.flags &= !FLAG_PASSWORD;
        } else {
            d.flags |= FLAG_PASSWORD;
        }
        ensure!(d.parameters.mesh != [0; 4], "[game]: no map");
        Ok(d)
    }
}

impl GameConfig {
    fn parse(t: &dyn toml_edit::TableLike, base: &Path) -> anyhow::Result<GameConfig> {
        let mut keys = TableKeys::new(t);
        let map = match string(keys.get("map"), "map")? {
            None => None,
            Some(m) => {
                let b = m.as_bytes();
                ensure!(
                    b.len() == 4,
                    "[game] map {m:?}: a mesh tag is four characters"
                );
                Some([b[0], b[1], b[2], b[3]])
            }
        };
        let cooperative = match keys.get("cooperative") {
            None => None,
            Some(i) => Some(
                i.as_bool()
                    .ok_or_else(|| anyhow!("[game] cooperative: not true or false"))?,
            ),
        };
        let description_file =
            string(keys.get("description_file"), "description_file")?.map(|s| base.join(s));
        let game_type = short(&mut keys, "game_type")?;
        let time_limit_minutes = integer(keys.get("time_limit_minutes"), "time_limit_minutes")?
            .map(|v| i32::try_from(v).map_err(|_| anyhow!("time_limit_minutes {v}")))
            .transpose()?;
        let difficulty = short(&mut keys, "difficulty")?;
        let max_players = short(&mut keys, "max_players")?;
        let password = string(keys.get("password"), "password")?.unwrap_or_default();
        keys.finish("[game]")?;
        Ok(GameConfig {
            description_file,
            map,
            game_type,
            time_limit_minutes,
            difficulty,
            max_players,
            cooperative,
            password,
        })
    }
}

fn find_tfl_plugin(
    data_dir: &Path,
    spec: &str,
) -> Option<mandrake_tag::tag_files::TflExternalPlugin> {
    let plugins = mandrake_tag::tag_files::tfl_external_plugins(data_dir);
    if let Some(found) = plugins.iter().find(|p| p.name.eq_ignore_ascii_case(spec)) {
        return Some(found.clone());
    }
    if let Some(found) = plugins.iter().find(|p| {
        p.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(spec))
            || p.path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(spec))
    }) {
        return Some(found.clone());
    }
    let hex = spec
        .strip_prefix("0x")
        .or_else(|| spec.strip_prefix("0X"))
        .unwrap_or(spec);
    if let Ok(checksum) = u32::from_str_radix(hex, 16) {
        return plugins.into_iter().find(|p| p.checksum == checksum);
    }
    None
}

fn parse_game_kind(raw: &str) -> anyhow::Result<GameKind> {
    match raw {
        "myth2" => Ok(GameKind::Myth2),
        "tfl" => Ok(GameKind::Tfl),
        "myth3" => Ok(GameKind::Myth3),
        other => bail!("game_kind {other:?}: \"myth2\", \"tfl\", or \"myth3\""),
    }
}

fn short(keys: &mut TableKeys<'_>, key: &'static str) -> anyhow::Result<Option<i16>> {
    integer(keys.get(key), key)?
        .map(|v| i16::try_from(v).map_err(|_| anyhow!("[game] {key} {v}")))
        .transpose()
}

fn string(item: Option<&toml_edit::Item>, key: &str) -> anyhow::Result<Option<String>> {
    match item {
        None => Ok(None),
        Some(i) => match i.as_str() {
            Some(s) => Ok(Some(s.to_string())),
            None => bail!("{key}: not a string"),
        },
    }
}

fn integer(item: Option<&toml_edit::Item>, key: &str) -> anyhow::Result<Option<i64>> {
    match item {
        None => Ok(None),
        Some(i) => match i.as_integer() {
            Some(v) => Ok(Some(v)),
            None => bail!("{key}: not an integer"),
        },
    }
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(from, to)
        .with_context(|| format!("link {} -> {}", to.display(), from.display()))
}

#[cfg(not(unix))]
fn link(_from: &Path, _to: &Path) -> anyhow::Result<()> {
    bail!("plugins_dir apart from data_dir needs symbolic links (Unix)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_reads_with_its_defaults_and_paths() {
        let c = Config::parse(
            "data_dir = \"/data/myth2\"\nname = \"Ours\"\n[game]\nmap = \"wabe\"\n\
             time_limit_minutes = 1\ngame_type = 4\n",
            Path::new("/etc/m2"),
        )
        .unwrap();
        assert_eq!(c.data_dir, PathBuf::from("/data/myth2"));
        assert_eq!(c.port, DEFAULT_PORT);
        assert_eq!(c.films_dir, PathBuf::from("/etc/m2/films"));
        assert_eq!(c.download_url.as_deref(), Some(DEFAULT_DOWNLOAD_URL));
        let d = c.description().unwrap();
        assert_eq!(&d.parameters.mesh, b"wabe");
        assert_eq!(d.parameters.time_limit, 1800);
        assert_eq!(d.parameters.game_type, 4);
        assert_eq!(d.game_name, b"Ours");
        assert_ne!(
            d.parameters.options & HOST_OBSERVER,
            0,
            "Server is Observer"
        );
        assert_eq!(d.flags & FLAG_PASSWORD, 0);
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let base = Path::new(".");
        assert!(Config::parse("port = 1\n", base).is_err(), "no data_dir");
        assert!(Config::parse("data_dir = \"d\"\nprot = 1\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\nport = 70000\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\n[game]\nmap = \"long\"\nx = 1\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\n[game]\nmap = \"abc\"\n", base).is_err());
        let url =
            |u: &str| Config::parse(&format!("data_dir = \"d\"\ndownload_url = \"{u}\"\n"), base);
        assert_eq!(url("").unwrap().download_url, None);
        assert_eq!(
            url("https://myth.example/plugins/")
                .unwrap()
                .download_url
                .as_deref(),
            Some("https://myth.example/plugins/")
        );
        assert!(url("ftp://x/").is_err());
        assert!(url("http://x/plugins").is_err());
        assert!(Config::parse("data_dir = \"d\"\ngame_kind = \"tfl2\"\n", base).is_err());
        assert!(
            Config::parse("data_dir = \"d\"\ntfl_data_words = [1, 2]\n", base).is_err(),
            "a Myth II instance's"
        );
        assert!(
            Config::parse(
                "data_dir = \"d\"\ngame_kind = \"tfl\"\ntfl_data_words = [1]\n",
                base
            )
            .is_err()
        );
        let overflow = Config::parse(
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\ntime_limit_minutes = 2000000\n",
            base,
        )
        .unwrap();
        assert!(overflow.description().is_err());
    }

    #[test]
    fn a_tfl_instance_offers_tfls_game_with_no_observer() {
        let c = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"/data/tfl\"\nplugins_dir = \"/data/plugins\"\n\
             name = \"TFL\"\n[game]\ntime_limit_minutes = 2\n",
            Path::new("/etc/m2"),
        )
        .unwrap();
        assert_eq!(c.kind, GameKind::Tfl);
        assert_eq!(c.tfl_data_words, DEFAULT_TFL_DATA_WORDS);
        assert_eq!(c.download_url, None, "no plugins");
        assert_eq!(c.game_dir().unwrap(), PathBuf::from("/data/tfl"));
        let d = c.description().unwrap();
        assert_eq!(GameKind::of(&d), GameKind::Tfl);
        assert_eq!(&d.parameters.mesh, b"58cm");
        assert_eq!(d.parameters.time_limit, 3600);
        assert_eq!(
            d.parameters.options & HOST_OBSERVER,
            0,
            "TFL has no observer"
        );
        assert_eq!(
            mandrake_net::tfl::check_data(&d, DEFAULT_TFL_DATA_WORDS),
            Ok(()),
            "our TFL clients' data words"
        );
        let words = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_data_words = [0x11, 0xffffffff]\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(words.tfl_data_words, [0x11, u32::MAX]);
        let d = words.description().unwrap();
        assert_eq!(mandrake_net::tfl::plugin_checksum(&d), None);

        assert_eq!(c.tfl_wire, TflWireMode::Mandrake);
        let wire15 = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_wire = \"1.5\"\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(wire15.tfl_wire, TflWireMode::Stock15);
        assert!(
            Config::parse(
                "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_wire = \"unknown\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth2\"\ndata_dir = \"d\"\ntfl_wire = \"1.5\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth2\"\ndata_dir = \"d\"\ntfl_plugin = \"ModA\"\n",
                Path::new("."),
            )
            .is_err()
        );
    }

    #[test]
    fn tfl_config_computes_real_checksums_and_resolves_external_plugin() {
        type SyntheticTag<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

        fn build_gor(
            name: &str,
            checksum: u32,
            gor_type: i16,
            tags: &[SyntheticTag<'_>],
        ) -> Vec<u8> {
            use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};
            let mut out = vec![0u8; GorHeader::DATA_START as usize];
            let mut dir = Vec::new();
            for &(group, id, tag_name, payload) in tags {
                let mut entry = [0u8; GorTagHeader::SIZE];
                let nb = tag_name.as_bytes();
                let nlen = nb.len().min(31);
                entry[..nlen].copy_from_slice(&nb[..nlen]);
                entry[0x20..0x24].copy_from_slice(&group);
                entry[0x24..0x28].copy_from_slice(&id);
                entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
                entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
                entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
                entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
                out.extend_from_slice(payload);
                dir.extend_from_slice(&entry);
            }
            let dir_off = out.len() as u32;
            out[0..2].copy_from_slice(&gor_type.to_be_bytes());
            out[2..4].copy_from_slice(&1u16.to_be_bytes());
            let nb = name.as_bytes();
            let nlen = nb.len().min(31);
            out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
            out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
            out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
            out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
            out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
            out.extend_from_slice(&dir);
            out
        }

        let tmp = std::env::temp_dir().join(format!(
            "mandrake_server_tfl_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let tags_dir = tmp.join("tags");
        let plugins_dir = tags_dir.join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let mut mesh_bytes = vec![0u8; 0x110];
        mesh_bytes[0x4c..0x50].copy_from_slice(&1u32.to_be_bytes());
        std::fs::write(
            tags_dir.join("ARTSOUND.GOR"),
            build_gor(
                "ARTSOUND",
                0x1010_0000,
                0,
                &[(*b"soun", *b"s001", "s", &[1])],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("TAGS.GOR"),
            build_gor(
                "TAGS",
                0x0000_2020,
                0,
                &[(*b"mesh", *b"58cm", "base", &mesh_bytes)],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("PRIVATE.GOR"),
            build_gor(
                "PRIVATE",
                0x3333_4444,
                0,
                &[(*b"text", *b"t001", "p", b"ok")],
            ),
        )
        .unwrap();
        std::fs::write(
            plugins_dir.join("extra_pack.gor"),
            build_gor(
                "Extra Pack",
                0x5555_6666,
                1,
                &[(*b"mesh", *b"m001", "mod map", &mesh_bytes)],
            ),
        )
        .unwrap();

        let base_cfg = Config::parse(
            &format!(
                "game_kind = \"tfl\"\ndata_dir = {:?}\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(base_cfg.tfl_data_words, [0x1010_2020, 0x3333_4444]);
        let base_desc = base_cfg.description().unwrap();
        assert_eq!(
            mandrake_net::tfl::film_checksums(&base_desc),
            [0x1010_2020, 0x3333_4444]
        );

        let mod_cfg = Config::parse(
            &format!(
                "game_kind = \"tfl\"\ndata_dir = {:?}\ntfl_plugin = \"Extra Pack\"\n\
                 [game]\nmap = \"m001\"\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(mod_cfg.tfl_data_words, [0x1010_2020, 0x5555_6666]);
        let mod_desc = mod_cfg.description().unwrap();
        assert_eq!(
            mandrake_net::tfl::film_checksums(&mod_desc),
            [0x1010_2020, 0x5555_6666]
        );
        let name =
            crate::tfl_game::check_description_with_name(&tmp, base_cfg.tfl_data_words, &mod_desc)
                .unwrap();
        assert_eq!(name, b"mod map");
        let mut stock_desc = mod_desc.clone();
        stock_desc.parameters.version = 0;
        assert!(
            crate::tfl_game::check_description_with_name(
                &tmp,
                base_cfg.tfl_data_words,
                &stock_desc
            )
            .is_ok()
        );
        let mut unknown = mod_desc.clone();
        unknown.field_230 = 0x9999_8888;
        assert!(
            crate::tfl_game::check_description_with_name(&tmp, base_cfg.tfl_data_words, &unknown)
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_myth3_instance_offers_myth3_game_with_host_observer() {
        let c = Config::parse(
            "game_kind = \"myth3\"\ndata_dir = \"/data/myth3\"\nname = \"M3\"\n\
             [game]\ntime_limit_minutes = 2\n",
            Path::new("/etc/m3"),
        )
        .unwrap();
        assert_eq!(c.kind, GameKind::Myth3);
        let d = c.description().unwrap();
        assert_eq!(GameKind::of(&d), GameKind::Myth3);
        assert_eq!(&d.parameters.mesh, b"20ca");
        assert_eq!(d.parameters.time_limit, 3600);
        assert_ne!(
            d.parameters.options & M3_HOST_OBSERVER,
            0,
            "Myth III dedicated server must act as observer"
        );
        let alias = Config::parse(
            "game = \"myth3\"\ndata_dir = \"/data/myth3\"\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(alias.kind, GameKind::Myth3);
        assert_eq!(alias.name, "Myth III Server");
        assert!(
            Config::parse(
                "game_kind = \"myth3\"\ntfl_data_words = [1, 2]\ndata_dir = \"d\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth3\"\ngame = \"myth3\"\ndata_dir = \"d\"\n",
                Path::new("."),
            )
            .is_err()
        );
    }
}
