use std::path::{Component, Path, PathBuf};

const UI_ZOOM_KEY: &str = "ui_zoom";
const UI_SCALE_KEY: &str = "ui_scale";
const NIGHT_BRIGHTNESS_KEY: &str = "night_brightness";
const TFL_SMOOTHING_KEY: &str = "smoothing";
const TFL_HOVER_FRAMES_KEY: &str = "hover_frames";
const TFL_SPRITE_INTERPOLATION_KEY: &str = "sprite_interpolation";
const TFL_SOUND_RULES_KEY: &str = "sound_rules";
const ALLOW_DOWNLOADS_KEY: &str = "allow_downloads";
const DOWNLOAD_CAP_KEY: &str = "plugin_download_max_mb";

const DISPLAY_TABLE: &str = "display";
const SOUND_TABLE: &str = "sound";
const SOUND_VOLUME_KEY: &str = "volume";
pub const SOUND_VOLUME_DEFAULT: f32 = 1.0;

pub fn user_settings_path() -> Option<PathBuf> {
    crate::conf::in_use()
}

pub const NET_PROFILE_NAME: &str = "net_profile.toml";
const NET_PROFILE_HEADER: &str =
    "# Multiplayer profile and metaserver credentials, shared across presets.\n";

pub fn net_profile_path_for_conf(conf: Option<&Path>) -> Option<PathBuf> {
    let dir = conf
        .and_then(mandrake_common::user_dirs::config_dir_from_conf_path)
        .or_else(crate::user_dirs::config_dir)?;
    Some(dir.join(NET_PROFILE_NAME))
}

pub fn user_net_profile_path() -> Option<PathBuf> {
    net_profile_path_for_conf(crate::conf::in_use().as_deref())
}

fn display_value<'a>(
    doc: &'a toml_edit::Document<String>,
    key: &str,
) -> Option<&'a toml_edit::Item> {
    doc.as_table().get(DISPLAY_TABLE)?.as_table_like()?.get(key)
}

fn display_tfl_value<'a>(
    doc: &'a toml_edit::Document<String>,
    key: &str,
) -> Option<&'a toml_edit::Item> {
    doc.as_table()
        .get(DISPLAY_TABLE)?
        .as_table_like()?
        .get("tfl")?
        .as_table_like()?
        .get(key)
}

fn parsed(text: &str) -> Result<toml_edit::Document<String>, String> {
    toml_edit::Document::parse(text.to_string()).map_err(|e| e.message().to_string())
}

pub fn parse_ui_zoom(text: &str) -> Result<Option<u16>, String> {
    let doc = parsed(text)?;
    let Some(item) = display_value(&doc, UI_ZOOM_KEY) else {
        return Ok(None);
    };
    match item.as_integer() {
        Some(v @ 100..=400) => Ok(Some(v as u16)),
        _ => Err(format!("{UI_ZOOM_KEY} must be a percent from 100 to 400")),
    }
}

fn with_ui_zoom(text: &str, percent: u16) -> Result<String, String> {
    let doc = parsed(text)?;
    let val = crate::conf::Value::from(i64::from(percent));
    if display_value(&doc, UI_SCALE_KEY).is_some_and(toml_edit::Item::is_value) {
        crate::conf::with_values(
            text,
            &[DISPLAY_TABLE],
            &[(UI_ZOOM_KEY, val.clone()), (UI_SCALE_KEY, val)],
        )
    } else {
        crate::conf::with_values(text, &[DISPLAY_TABLE], &[(UI_ZOOM_KEY, val)])
    }
}

fn load_with<T>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    match crate::config_store::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn parse_night_brightness(text: &str) -> Result<Option<i16>, String> {
    let doc = parsed(text)?;
    let Some(item) = display_value(&doc, NIGHT_BRIGHTNESS_KEY) else {
        return Ok(None);
    };
    mandrake_conf::parse_night_brightness_item(Some(item))
        .map(Some)
        .ok_or_else(|| {
            format!(
                "{NIGHT_BRIGHTNESS_KEY} must be an integer percent from {} to {}",
                mandrake_conf::NIGHT_BRIGHTNESS_MIN,
                mandrake_conf::NIGHT_BRIGHTNESS_MAX
            )
        })
}

pub fn load_night_brightness(path: &Path) -> Result<Option<i16>, String> {
    load_with(path, parse_night_brightness)
}

pub fn with_night_brightness(text: &str, pct: i16) -> Result<String, String> {
    let clamped = mandrake_conf::clamp_night_brightness(pct);
    crate::conf::with_values(
        text,
        &[DISPLAY_TABLE],
        &[(NIGHT_BRIGHTNESS_KEY, i64::from(clamped).into())],
    )
}

pub fn save_night_brightness(path: &Path, pct: i16) -> Result<(), String> {
    crate::conf::patch_file(path, |text| with_night_brightness(text, pct))
}

pub fn load_ui_zoom(path: &Path) -> Result<Option<u16>, String> {
    load_with(path, parse_ui_zoom)
}

fn parse_sound_volume(text: &str) -> Result<Option<f32>, String> {
    let doc = parsed(text)?;
    let Some(item) = doc
        .as_table()
        .get(SOUND_TABLE)
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(SOUND_VOLUME_KEY))
    else {
        return Ok(None);
    };
    item.as_float()
        .or_else(|| item.as_integer().map(|v| v as f64))
        .filter(|v| (0.0..=16.0).contains(v))
        .map(|v| Some(v as f32))
        .ok_or_else(|| format!("[{SOUND_TABLE}] {SOUND_VOLUME_KEY} must be a number from 0 to 16"))
}

pub fn sound_volume(flag: Option<f32>) -> f32 {
    if let Some(v) = flag {
        return v;
    }
    user_settings_path()
        .and_then(|path| {
            load_with(&path, parse_sound_volume).unwrap_or_else(|e| {
                tracing::warn!(
                    "settings: {}: {e}; volume {SOUND_VOLUME_DEFAULT}",
                    path.display()
                );
                None
            })
        })
        .unwrap_or(SOUND_VOLUME_DEFAULT)
}

fn parse_switch(text: &str, key: &str) -> Result<Option<bool>, String> {
    let doc = parsed(text)?;
    switch_of(display_value(&doc, key), key)
}

fn parse_tfl_switch(text: &str, key: &str) -> Result<Option<bool>, String> {
    let doc = parsed(text)?;
    switch_of(display_tfl_value(&doc, key), key)
}

fn parse_tfl_sound_rules(text: &str) -> Result<Option<crate::tfl_sound::TflSoundRules>, String> {
    let doc = parsed(text)?;
    let Some(item) = display_tfl_value(&doc, TFL_SOUND_RULES_KEY) else {
        return Ok(None);
    };
    item.as_str()
        .and_then(crate::tfl_sound::TflSoundRules::parse)
        .map(Some)
        .ok_or_else(|| format!("{TFL_SOUND_RULES_KEY} must be \"myth2\" or \"tfl\""))
}

pub(crate) fn load_tfl_sound_rules(
    path: &Path,
) -> Result<Option<crate::tfl_sound::TflSoundRules>, String> {
    load_with(path, parse_tfl_sound_rules)
}

fn switch_of(item: Option<&toml_edit::Item>, key: &str) -> Result<Option<bool>, String> {
    let Some(item) = item else {
        return Ok(None);
    };
    match (item.as_bool(), item.as_str()) {
        (Some(on), _) => Ok(Some(on)),
        (_, Some("on")) => Ok(Some(true)),
        (_, Some("off")) => Ok(Some(false)),
        _ => Err(format!("{key} must be true or false")),
    }
}

fn load_tfl_switch(path: &Path, key: &str) -> Result<Option<bool>, String> {
    load_with(path, |text| parse_tfl_switch(text, key))
}

#[cfg(test)]
fn parse_tfl_smoothing(text: &str) -> Result<Option<bool>, String> {
    parse_tfl_switch(text, TFL_SMOOTHING_KEY)
}

pub fn load_tfl_smoothing(path: &Path) -> Result<Option<bool>, String> {
    load_tfl_switch(path, TFL_SMOOTHING_KEY)
}

pub fn load_tfl_hover_frames(path: &Path) -> Result<Option<bool>, String> {
    load_tfl_switch(path, TFL_HOVER_FRAMES_KEY)
}

pub fn load_tfl_sprite_interpolation(path: &Path) -> Result<Option<bool>, String> {
    load_tfl_switch(path, TFL_SPRITE_INTERPOLATION_KEY)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub fn save_tfl_sprite_interpolation(path: &Path, enabled: bool) -> Result<(), String> {
    crate::conf::set_values(
        path,
        &[DISPLAY_TABLE, TFL_TABLE],
        &[(TFL_SPRITE_INTERPOLATION_KEY, enabled.into())],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadSettings {
    pub allow: bool,
    pub max_bytes: u64,
}

pub const DEFAULT_DOWNLOAD_CAP_MB: u64 = 512;

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            allow: true,
            max_bytes: DEFAULT_DOWNLOAD_CAP_MB << 20,
        }
    }
}

pub fn parse_download_settings(text: &str) -> Result<DownloadSettings, String> {
    let mut out = DownloadSettings::default();
    if let Some(allow) = parse_switch(text, ALLOW_DOWNLOADS_KEY)? {
        out.allow = allow;
    }
    let doc = parsed(text)?;
    if let Some(item) = display_value(&doc, DOWNLOAD_CAP_KEY) {
        out.max_bytes = match item.as_integer() {
            Some(mb @ 1..=0x10_0000) => (mb as u64) << 20,
            _ => return Err(format!("{DOWNLOAD_CAP_KEY} must be megabytes from 1")),
        };
    }
    Ok(out)
}

pub fn load_download_settings(path: &Path) -> Result<DownloadSettings, String> {
    load_with(path, |text| parse_download_settings(text).map(Some)).map(Option::unwrap_or_default)
}

pub fn download_settings() -> DownloadSettings {
    user_settings_path()
        .map(|path| {
            load_download_settings(&path).unwrap_or_else(|e| {
                tracing::warn!("settings: {}: {e}; downloads as by default", path.display());
                DownloadSettings::default()
            })
        })
        .unwrap_or_default()
}

pub fn downloads_dir() -> Option<PathBuf> {
    crate::user_dirs::config_file("downloads")
}

const WASM_M3_VFS_ROOT: &str = "/game";

fn mandrake_m3_dir_for_target(
    conf: Option<&Path>,
    wasm: bool,
    native_fallback: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if wasm {
        return Some(PathBuf::from(WASM_M3_VFS_ROOT));
    }
    if let Some(dir) = conf.and_then(mandrake_common::user_dirs::config_dir_from_conf_path) {
        return Some(dir);
    }
    native_fallback()
}

pub fn mandrake_m3_dir() -> Option<PathBuf> {
    mandrake_m3_dir_for_target(
        crate::conf::in_use().as_deref(),
        cfg!(target_arch = "wasm32"),
        || {
            #[cfg(not(target_arch = "wasm32"))]
            {
                mandrake_common::user_dirs::resolve_portable_or_os_config_dir(
                    crate::user_dirs::config_dir(),
                    !cfg!(test),
                )
            }
            #[cfg(target_arch = "wasm32")]
            {
                None
            }
        },
    )
}

pub fn mandrake_m3_dir_for_conf(conf: Option<&Path>) -> Option<PathBuf> {
    mandrake_m3_dir_for_target(conf, cfg!(target_arch = "wasm32"), mandrake_m3_dir)
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub fn m3_maps_dir() -> Option<PathBuf> {
    Some(mandrake_m3_dir()?.join(mandrake_m3_in_m2::M3_MAPS_SUBDIR))
}

pub fn save_ui_zoom(path: &Path, percent: u16) -> Result<(), String> {
    crate::conf::patch_file(path, |text| with_ui_zoom(text, percent))
}

const NET_TABLE: &str = "net";

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn from_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

pub fn parse_net_settings(
    text: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<mandrake_session::net::NetSettings, String> {
    let doc = parsed(text)?;
    let Some(table) = doc
        .as_table()
        .get(NET_TABLE)
        .and_then(|t| t.as_table_like())
    else {
        return Ok(base);
    };
    net_table_over(table, base)
}

pub fn parse_tfl_net_settings(
    text: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<mandrake_session::net::NetSettings, String> {
    parse_sub_net_settings(text, TFL_TABLE, base)
}

pub fn load_tfl_net_settings(path: &Path) -> Result<mandrake_session::net::NetSettings, String> {
    load_with(path, |text| {
        parse_tfl_net_settings(text, net_defaults()).map(Some)
    })
    .map(|net| net.unwrap_or_else(net_defaults))
}

pub fn save_tfl_net_settings(
    path: &Path,
    net: &mandrake_session::net::NetSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| {
            crate::conf::with_values(text, &[NET_TABLE, TFL_TABLE], &net_values(net))
        })
    } else {
        crate::conf::set_values(path, &[NET_TABLE, TFL_TABLE], &net_values(net))
    }
}

pub fn parse_m3_net_settings(
    text: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<mandrake_session::net::NetSettings, String> {
    parse_sub_net_settings(text, M3_TABLE, base)
}

pub fn load_m3_net_settings(path: &Path) -> Result<mandrake_session::net::NetSettings, String> {
    load_with(path, |text| {
        parse_m3_net_settings(text, net_defaults()).map(Some)
    })
    .map(|net| net.unwrap_or_else(net_defaults))
}

pub fn save_m3_net_settings(
    path: &Path,
    net: &mandrake_session::net::NetSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| {
            crate::conf::with_values(text, &[NET_TABLE, M3_TABLE], &net_values(net))
        })
    } else {
        crate::conf::set_values(path, &[NET_TABLE, M3_TABLE], &net_values(net))
    }
}

fn parse_sub_net_settings(
    text: &str,
    subtable: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<mandrake_session::net::NetSettings, String> {
    let base = parse_net_settings(text, base)?;
    let doc = parsed(text)?;
    let Some(table) = doc
        .as_table()
        .get(NET_TABLE)
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(subtable))
        .and_then(|t| t.as_table_like())
    else {
        return Ok(base);
    };
    net_table_over(table, base)
}

const TFL_TABLE: &str = "tfl";
const M3_TABLE: &str = "m3";

fn net_table_over(
    table: &dyn toml_edit::TableLike,
    mut base: mandrake_session::net::NetSettings,
) -> Result<mandrake_session::net::NetSettings, String> {
    if let Some(name) = table.get("name").and_then(|v| v.as_str()) {
        base.name = mandrake_session::Text(from_latin1(name));
    }
    if let Some(team) = table.get("team").and_then(|v| v.as_str()) {
        base.team = mandrake_session::Text(from_latin1(team));
    }
    if let Some(address) = table.get("address").and_then(|v| v.as_str()) {
        base.address = mandrake_session::Text(from_latin1(address));
    }
    if let Some(icon) = table.get("icon") {
        base.icon = icon
            .as_integer()
            .and_then(|i| u16::try_from(i).ok())
            .ok_or("net.icon must be a number from 0 to 65535")?;
    }
    if let Some(port) = table.get("port") {
        base.port = port
            .as_integer()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or("net.port must be a port number")?;
    }
    if let Some(colors) = table.get("colors") {
        let values: Option<Vec<u16>> = colors.as_array().map(|a| {
            a.iter()
                .filter_map(|v| v.as_integer().and_then(|n| u16::try_from(n).ok()))
                .collect()
        });
        base.colors = values
            .and_then(|v| <[u16; 8]>::try_from(v).ok())
            .ok_or("net.colors must be eight numbers from 0 to 65535")?;
    }
    Ok(base)
}

fn net_values(net: &mandrake_session::net::NetSettings) -> Vec<(&'static str, crate::conf::Value)> {
    let colors = net.colors.iter().map(|&c| i64::from(c)).collect();
    vec![
        ("name", latin1(&net.name.0).into()),
        ("team", latin1(&net.team.0).into()),
        ("icon", i64::from(net.icon).into()),
        ("colors", crate::conf::Value::Ints(colors)),
        ("port", i64::from(net.port).into()),
        ("address", latin1(&net.address.0).into()),
    ]
}

#[cfg(test)]
fn with_net_settings(
    text: &str,
    net: &mandrake_session::net::NetSettings,
) -> Result<String, String> {
    crate::conf::with_values(text, &[NET_TABLE], &net_values(net))
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn typed_net_name(name: &str) -> Vec<u8> {
    let kept: String = name.chars().filter(|c| matches!(c, ' '..='~')).collect();
    kept.trim().bytes().take(31).collect()
}

pub fn net_defaults() -> mandrake_session::net::NetSettings {
    mandrake_session::net::NetSettings {
        team: mandrake_session::Text(b"\xd5s Team".to_vec()),
        colors: [
            0x5998, 0x08f3, 0x2f4b, 0x0000, 0xc424, 0x8cb2, 0x1a27, 0x0000,
        ],
        ..mandrake_session::net::NetSettings::default()
    }
}

pub fn load_net_settings(path: &Path) -> Result<mandrake_session::net::NetSettings, String> {
    load_with(path, |text| {
        parse_net_settings(text, net_defaults()).map(Some)
    })
    .map(|net| net.unwrap_or_else(net_defaults))
}

pub fn save_net_settings(
    path: &Path,
    net: &mandrake_session::net::NetSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| {
            crate::conf::with_values(text, &[NET_TABLE], &net_values(net))
        })
    } else {
        crate::conf::set_values(path, &[NET_TABLE], &net_values(net))
    }
}

const METASERVER_TABLE: &str = "metaserver";

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(text: &str, prefix: &str) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(format!(
            "{prefix}.password must have an even number of hex digits"
        ));
    }
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for pair in pairs {
        let (Some(hi), Some(lo)) = (hex_val(pair[0]), hex_val(pair[1])) else {
            return Err(format!("{prefix}.password contains non-hex characters"));
        };
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn parse_metaserver_table(
    table: &dyn toml_edit::TableLike,
    prefix: &str,
) -> Result<mandrake_session::MetaserverSettings, String> {
    let mut out = mandrake_session::MetaserverSettings::default();
    if let Some(plugin) = table.get("plugin") {
        let s = plugin
            .as_str()
            .ok_or_else(|| format!("{prefix}.plugin must be a string"))?;
        out.plugin = s.to_owned();
    }
    if let Some(login) = table.get("login") {
        let s = login
            .as_str()
            .ok_or_else(|| format!("{prefix}.login must be a string"))?;
        out.login = mandrake_session::Text(from_latin1(s));
    }
    if let Some(save_password) = table.get("save_password") {
        out.save_password = save_password
            .as_bool()
            .ok_or_else(|| format!("{prefix}.save_password must be true or false"))?;
    }
    if let Some(password) = table.get("password") {
        let s = password
            .as_str()
            .ok_or_else(|| format!("{prefix}.password must be a hex string"))?;
        let trimmed = s.trim();
        if !trimmed.is_empty() && out.save_password {
            out.encoded_password = decode_hex(trimmed, prefix)?;
        }
    }
    if let Some(update_appearance) = table.get("update_appearance") {
        out.update_appearance = update_appearance
            .as_bool()
            .ok_or_else(|| format!("{prefix}.update_appearance must be true or false"))?;
    }
    if let Some(last_room) = table.get("last_room") {
        let room = last_room
            .as_integer()
            .and_then(|v| i16::try_from(v).ok())
            .ok_or_else(|| format!("{prefix}.last_room must be a 16-bit room id"))?;
        out.last_room = (room >= 0).then_some(room);
    }
    if let Some(host_override) = table.get("host_override") {
        let s = host_override
            .as_str()
            .ok_or_else(|| format!("{prefix}.host_override must be a string"))?;
        let trimmed = s.trim();
        out.host_override = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    Ok(out)
}

fn with_metaserver_settings_at(
    text: &str,
    table_path: &[&str],
    ms: &mandrake_session::MetaserverSettings,
) -> Result<String, String> {
    let password = if ms.save_password && !ms.encoded_password.is_empty() {
        encode_hex(&ms.encoded_password)
    } else {
        String::new()
    };
    let last_room = i64::from(ms.last_room.unwrap_or(-1));
    let host_override = ms
        .host_override
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let values: Vec<(&str, crate::conf::Value)> = vec![
        ("plugin", ms.plugin.clone().into()),
        ("login", latin1(&ms.login.0).into()),
        ("password", password.into()),
        ("save_password", ms.save_password.into()),
        ("update_appearance", ms.update_appearance.into()),
        ("last_room", last_room.into()),
        ("host_override", host_override.into()),
    ];
    crate::conf::with_values(text, table_path, &values)
}

pub fn parse_metaserver_settings(
    text: &str,
) -> Result<mandrake_session::MetaserverSettings, String> {
    let doc = parsed(text)?;
    let Some(table) = doc
        .as_table()
        .get(NET_TABLE)
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(METASERVER_TABLE))
        .and_then(|t| t.as_table_like())
    else {
        return Ok(mandrake_session::MetaserverSettings::default());
    };
    parse_metaserver_table(table, "net.metaserver")
}

pub fn with_metaserver_settings(
    text: &str,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<String, String> {
    with_metaserver_settings_at(text, &[NET_TABLE, METASERVER_TABLE], ms)
}

pub fn load_metaserver_settings(
    path: &Path,
) -> Result<mandrake_session::MetaserverSettings, String> {
    load_with(path, |text| parse_metaserver_settings(text).map(Some)).map(Option::unwrap_or_default)
}

pub fn save_metaserver_settings(
    path: &Path,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| with_metaserver_settings(text, ms))
    } else {
        crate::conf::patch_file(path, |text| with_metaserver_settings(text, ms))
    }
}

pub fn parse_tfl_metaserver_settings(
    text: &str,
) -> Result<mandrake_session::MetaserverSettings, String> {
    let doc = parsed(text)?;
    let Some(table) = doc
        .as_table()
        .get(NET_TABLE)
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(TFL_TABLE))
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(METASERVER_TABLE))
        .and_then(|t| t.as_table_like())
    else {
        return Ok(mandrake_session::MetaserverSettings::default());
    };
    parse_metaserver_table(table, "net.tfl.metaserver")
}

pub fn with_tfl_metaserver_settings(
    text: &str,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<String, String> {
    with_metaserver_settings_at(text, &[NET_TABLE, TFL_TABLE, METASERVER_TABLE], ms)
}

pub fn load_tfl_metaserver_settings(
    path: &Path,
) -> Result<mandrake_session::MetaserverSettings, String> {
    load_with(path, |text| parse_tfl_metaserver_settings(text).map(Some))
        .map(Option::unwrap_or_default)
}

pub fn save_tfl_metaserver_settings(
    path: &Path,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| with_tfl_metaserver_settings(text, ms))
    } else {
        crate::conf::patch_file(path, |text| with_tfl_metaserver_settings(text, ms))
    }
}

pub fn parse_m3_metaserver_settings(
    text: &str,
) -> Result<mandrake_session::MetaserverSettings, String> {
    let doc = parsed(text)?;
    let Some(table) = doc
        .as_table()
        .get(NET_TABLE)
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(M3_TABLE))
        .and_then(|t| t.as_table_like())
        .and_then(|t| t.get(METASERVER_TABLE))
        .and_then(|t| t.as_table_like())
    else {
        return Ok(mandrake_session::MetaserverSettings::default());
    };
    parse_metaserver_table(table, "net.m3.metaserver")
}

pub fn with_m3_metaserver_settings(
    text: &str,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<String, String> {
    with_metaserver_settings_at(text, &[NET_TABLE, M3_TABLE, METASERVER_TABLE], ms)
}

pub fn load_m3_metaserver_settings(
    path: &Path,
) -> Result<mandrake_session::MetaserverSettings, String> {
    load_with(path, |text| parse_m3_metaserver_settings(text).map(Some))
        .map(Option::unwrap_or_default)
}

pub fn save_m3_metaserver_settings(
    path: &Path,
    ms: &mandrake_session::MetaserverSettings,
) -> Result<(), String> {
    if is_net_profile_path(path) {
        patch_net_profile_file(path, None, |text| with_m3_metaserver_settings(text, ms))
    } else {
        crate::conf::patch_file(path, |text| with_m3_metaserver_settings(text, ms))
    }
}

pub(crate) fn is_net_profile_path(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()) == Some(NET_PROFILE_NAME)
}

fn ensure_not_in_game_dir(path: &Path, game_dir: Option<&Path>) -> Result<(), String> {
    if let Some(game_dir) = game_dir {
        let resolved_game_dir = resolved(game_dir);
        if !resolved_game_dir.as_os_str().is_empty()
            && resolved(path).starts_with(&resolved_game_dir)
        {
            return Err(format!(
                "won't write {} into the game directory",
                path.display()
            ));
        }
    }
    Ok(())
}

fn patch_net_profile_file(
    path: &Path,
    game_dir: Option<&Path>,
    edit: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    ensure_not_in_game_dir(path, game_dir)?;
    let (text, exists) = match crate::config_store::read_to_string(path) {
        Ok(text) => (text, true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            (NET_PROFILE_HEADER.to_owned(), false)
        }
        Err(e) => return Err(e.to_string()),
    };
    let new = edit(&text)?;
    if exists && new == text {
        crate::config_store::ensure_private_permissions(path).map_err(|e| e.to_string())?;
        return Ok(());
    }
    crate::config_store::write_replacing_private(path, "toml.new", &new).map_err(|e| e.to_string())
}

fn table_at<'a>(
    doc: &'a toml_edit::Document<String>,
    path: &[&str],
) -> Option<&'a dyn toml_edit::TableLike> {
    let mut table: &dyn toml_edit::TableLike = doc.as_table();
    for &part in path {
        table = table.get(part)?.as_table_like()?;
    }
    Some(table)
}

fn has_table_values(table: &dyn toml_edit::TableLike) -> bool {
    table.iter().any(|(_, item)| !item.is_table_like())
}

fn parse_present_net_settings(
    text: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<Option<mandrake_session::net::NetSettings>, String> {
    let doc = parsed(text)?;
    let Some(table) = table_at(&doc, &[NET_TABLE]).filter(|t| has_table_values(*t)) else {
        return Ok(None);
    };
    net_table_over(table, base).map(Some)
}

fn parse_present_sub_net_settings(
    text: &str,
    subtable: &str,
    base: mandrake_session::net::NetSettings,
) -> Result<Option<mandrake_session::net::NetSettings>, String> {
    let doc = parsed(text)?;
    let Some(sub) = table_at(&doc, &[NET_TABLE, subtable]).filter(|t| has_table_values(*t)) else {
        return Ok(None);
    };
    let base = match table_at(&doc, &[NET_TABLE]).filter(|t| has_table_values(*t)) {
        Some(parent) => net_table_over(parent, base)?,
        None => base,
    };
    net_table_over(sub, base).map(Some)
}

fn parse_present_metaserver_settings(
    text: &str,
    table_path: &[&str],
    prefix: &str,
) -> Result<Option<mandrake_session::MetaserverSettings>, String> {
    let doc = parsed(text)?;
    let Some(table) = table_at(&doc, table_path).filter(|t| has_table_values(*t)) else {
        return Ok(None);
    };
    parse_metaserver_table(table, prefix).map(Some)
}

const MAX_PREF_BYTES: usize = 64 * 1024;

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const LEGACY_NET_SUBTABLES: &[mandrake_conf::TablePath<'static>] = &[
    &[NET_TABLE],
    &[NET_TABLE, METASERVER_TABLE],
    &[NET_TABLE, TFL_TABLE],
    &[NET_TABLE, TFL_TABLE, METASERVER_TABLE],
    &[NET_TABLE, M3_TABLE],
    &[NET_TABLE, M3_TABLE, METASERVER_TABLE],
];

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn merge_legacy_net_profile(
    existing_profile: &str,
    legacy_conf: &str,
) -> Option<String> {
    mandrake_conf::merge_missing_tables(existing_profile, legacy_conf, LEGACY_NET_SUBTABLES)
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn migrate_legacy_net_profile_files(
    conf_path: &Path,
    profile_path: &Path,
) -> Result<(), String> {
    let Ok(old) = crate::config_store::read_to_string(conf_path) else {
        return Ok(());
    };
    let existing = match crate::config_store::read_to_string(profile_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(merged) = merge_legacy_net_profile(&existing, &old) {
        crate::config_store::write_replacing_private(profile_path, "toml.new", &merged)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn is_safe_pref_filename(filename: &str) -> bool {
    if filename.is_empty()
        || filename.contains(['/', '\\', '\0'])
        || filename == "."
        || filename == ".."
    {
        return false;
    }
    let mut comps = Path::new(filename).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn read_bounded_game_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    if !crate::game_files::is_file(path) {
        return None;
    }
    let file = crate::game_files::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn find_child_ci(dir: &Path, target: &str) -> Option<PathBuf> {
    if !is_safe_pref_filename(target) {
        return None;
    }
    let direct = dir.join(target);
    if crate::game_files::exists(&direct) {
        return Some(direct);
    }
    crate::game_files::list_dir(dir).into_iter().find(|entry| {
        entry
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(target))
    })
}

fn read_game_pref_file(game_dir: &Path, filename: &str) -> Option<Vec<u8>> {
    if !is_safe_pref_filename(filename) {
        return None;
    }
    let prefs_dir = find_child_ci(game_dir, "preferences")?;
    let path = find_child_ci(&prefs_dir, filename)?;
    read_bounded_game_file(&path, MAX_PREF_BYTES)
}

fn import_myth2_networking_prefs(game_dir: &Path) -> Option<mandrake_session::net::NetSettings> {
    let bytes = read_game_pref_file(game_dir, "networking")?;
    let prefs = mandrake_conf::parse_myth2_networking_prefs(&bytes).ok()?;
    Some(mandrake_session::net::NetSettings {
        name: mandrake_session::Text(prefs.name),
        team: mandrake_session::Text(prefs.team),
        icon: prefs.icon,
        colors: prefs.colors,
        port: prefs.port,
        address: mandrake_session::Text(prefs.address),
    })
}

fn import_myth2_metaserver_prefs(game_dir: &Path) -> Option<mandrake_session::MetaserverSettings> {
    let plugin = read_game_pref_file(game_dir, "metaserver plugin")
        .map(|bytes| mandrake_tag::tagset::metaserver_named(Some(&bytes)))
        .unwrap_or_else(|| mandrake_tag::tagset::chosen_metaserver(game_dir));
    let prefs = read_game_pref_file(game_dir, &plugin)
        .and_then(|bytes| mandrake_conf::parse_myth2_metaserver_prefs(&bytes).ok())
        .or_else(|| {
            if plugin.eq_ignore_ascii_case("metaserver") {
                return None;
            }
            read_game_pref_file(game_dir, "metaserver")
                .and_then(|bytes| mandrake_conf::parse_myth2_metaserver_prefs(&bytes).ok())
        })?;
    Some(mandrake_session::MetaserverSettings {
        plugin,
        login: mandrake_session::Text(prefs.login),
        encoded_password: if prefs.save_password {
            prefs.encoded_password
        } else {
            Vec::new()
        },
        save_password: prefs.save_password,
        update_appearance: prefs.update_appearance,
        last_room: prefs.last_room,
        ..mandrake_session::MetaserverSettings::default()
    })
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn load_net_settings_from_profile(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
    game_dir: Option<&Path>,
) -> Result<mandrake_session::net::NetSettings, String> {
    load_net_settings_from_profile_with_persist(profile_path, fallback_conf_path, game_dir, true)
}

pub(crate) fn load_net_settings_from_profile_with_persist(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
    game_dir: Option<&Path>,
    persist_import: bool,
) -> Result<mandrake_session::net::NetSettings, String> {
    if let Some(path) = profile_path
        && let Some(net) = load_with(path, |text| {
            parse_present_net_settings(text, net_defaults())
        })?
    {
        return Ok(net);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(net) = load_with(conf, |text| {
            parse_present_net_settings(text, net_defaults())
        })?
    {
        return Ok(net);
    }
    if let Some(game_dir) = game_dir
        && let Some(imported) = import_myth2_networking_prefs(game_dir)
    {
        if persist_import
            && let Some(path) = profile_path
            && let Err(e) = save_net_settings_to_profile(path, &imported, Some(game_dir))
        {
            tracing::warn!(
                "settings: {}: imported networking profile was not saved: {e}",
                path.display()
            );
        }
        return Ok(imported);
    }
    Ok(net_defaults())
}

pub(crate) fn save_net_settings_to_profile(
    profile_path: &Path,
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        crate::conf::with_values(text, &[NET_TABLE], &net_values(net))
    })
}

pub(crate) fn load_metaserver_settings_from_profile_with_persist(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
    game_dir: Option<&Path>,
    persist_import: bool,
) -> Result<mandrake_session::MetaserverSettings, String> {
    if let Some(path) = profile_path
        && let Some(ms) = load_with(path, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, METASERVER_TABLE],
                "net.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(ms) = load_with(conf, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, METASERVER_TABLE],
                "net.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    if let Some(game_dir) = game_dir
        && let Some(imported) = import_myth2_metaserver_prefs(game_dir)
    {
        if persist_import
            && let Some(path) = profile_path
            && let Err(e) = save_metaserver_settings_to_profile(path, &imported, Some(game_dir))
        {
            tracing::warn!(
                "settings: {}: imported metaserver profile was not saved: {e}",
                path.display()
            );
        }
        return Ok(imported);
    }
    Ok(mandrake_session::MetaserverSettings::default())
}

pub(crate) fn save_metaserver_settings_to_profile(
    profile_path: &Path,
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        with_metaserver_settings(text, ms)
    })
}

fn load_sub_net_settings_from_profile(
    subtable: &str,
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
) -> Result<mandrake_session::net::NetSettings, String> {
    if let Some(path) = profile_path
        && let Some(net) = load_with(path, |text| {
            parse_present_sub_net_settings(text, subtable, net_defaults())
        })?
    {
        return Ok(net);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(net) = load_with(conf, |text| {
            parse_present_sub_net_settings(text, subtable, net_defaults())
        })?
    {
        return Ok(net);
    }
    if let Some(path) = profile_path
        && let Some(net) = load_with(path, |text| {
            parse_present_net_settings(text, net_defaults())
        })?
    {
        return Ok(net);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(net) = load_with(conf, |text| {
            parse_present_net_settings(text, net_defaults())
        })?
    {
        return Ok(net);
    }
    Ok(net_defaults())
}

pub(crate) fn load_tfl_net_settings_from_profile(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
) -> Result<mandrake_session::net::NetSettings, String> {
    load_sub_net_settings_from_profile(TFL_TABLE, profile_path, fallback_conf_path)
}

pub(crate) fn save_tfl_net_settings_to_profile(
    profile_path: &Path,
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        crate::conf::with_values(text, &[NET_TABLE, TFL_TABLE], &net_values(net))
    })
}

fn load_tfl_metaserver_settings_from_profile(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
) -> Result<mandrake_session::MetaserverSettings, String> {
    if let Some(path) = profile_path
        && let Some(ms) = load_with(path, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, TFL_TABLE, METASERVER_TABLE],
                "net.tfl.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(ms) = load_with(conf, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, TFL_TABLE, METASERVER_TABLE],
                "net.tfl.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    Ok(mandrake_session::MetaserverSettings::default())
}

pub(crate) fn save_tfl_metaserver_settings_to_profile(
    profile_path: &Path,
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        with_tfl_metaserver_settings(text, ms)
    })
}

fn load_m3_net_settings_from_profile(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
) -> Result<mandrake_session::net::NetSettings, String> {
    load_sub_net_settings_from_profile(M3_TABLE, profile_path, fallback_conf_path)
}

pub(crate) fn save_m3_net_settings_to_profile(
    profile_path: &Path,
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        crate::conf::with_values(text, &[NET_TABLE, M3_TABLE], &net_values(net))
    })
}

fn load_m3_metaserver_settings_from_profile(
    profile_path: Option<&Path>,
    fallback_conf_path: Option<&Path>,
) -> Result<mandrake_session::MetaserverSettings, String> {
    if let Some(path) = profile_path
        && let Some(ms) = load_with(path, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, M3_TABLE, METASERVER_TABLE],
                "net.m3.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    if let Some(conf) = fallback_conf_path.filter(|c| Some(*c) != profile_path)
        && let Some(ms) = load_with(conf, |text| {
            parse_present_metaserver_settings(
                text,
                &[NET_TABLE, M3_TABLE, METASERVER_TABLE],
                "net.m3.metaserver",
            )
        })?
    {
        return Ok(ms);
    }
    Ok(mandrake_session::MetaserverSettings::default())
}

pub(crate) fn save_m3_metaserver_settings_to_profile(
    profile_path: &Path,
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    patch_net_profile_file(profile_path, game_dir, |text| {
        with_m3_metaserver_settings(text, ms)
    })
}

pub fn load_user_net_settings(
    game_dir: Option<&Path>,
) -> Result<mandrake_session::net::NetSettings, String> {
    load_user_net_settings_with_persist(game_dir, crate::conf::allows_profile_import_persistence())
}

pub fn load_user_net_settings_with_persist(
    game_dir: Option<&Path>,
    persist_import: bool,
) -> Result<mandrake_session::net::NetSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_net_settings_from_profile_with_persist(
        profile.as_deref(),
        conf.as_deref(),
        game_dir,
        persist_import,
    )
}

pub fn save_user_net_settings(
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_net_settings_to_profile(&path, net, game_dir)
}

pub fn load_user_metaserver_settings(
    game_dir: Option<&Path>,
) -> Result<mandrake_session::MetaserverSettings, String> {
    load_user_metaserver_settings_with_persist(
        game_dir,
        crate::conf::allows_profile_import_persistence(),
    )
}

pub fn load_user_metaserver_settings_with_persist(
    game_dir: Option<&Path>,
    persist_import: bool,
) -> Result<mandrake_session::MetaserverSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_metaserver_settings_from_profile_with_persist(
        profile.as_deref(),
        conf.as_deref(),
        game_dir,
        persist_import,
    )
}

pub fn save_user_metaserver_settings(
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_metaserver_settings_to_profile(&path, ms, game_dir)
}

pub fn load_user_tfl_net_settings() -> Result<mandrake_session::net::NetSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_tfl_net_settings_from_profile(profile.as_deref(), conf.as_deref())
}

pub fn save_user_tfl_net_settings(
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_tfl_net_settings_to_profile(&path, net, game_dir)
}

pub fn load_user_tfl_metaserver_settings() -> Result<mandrake_session::MetaserverSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_tfl_metaserver_settings_from_profile(profile.as_deref(), conf.as_deref())
}

pub fn save_user_tfl_metaserver_settings(
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_tfl_metaserver_settings_to_profile(&path, ms, game_dir)
}

pub fn load_user_m3_net_settings() -> Result<mandrake_session::net::NetSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_m3_net_settings_from_profile(profile.as_deref(), conf.as_deref())
}

pub fn save_user_m3_net_settings(
    net: &mandrake_session::net::NetSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_m3_net_settings_to_profile(&path, net, game_dir)
}

pub fn load_user_m3_metaserver_settings() -> Result<mandrake_session::MetaserverSettings, String> {
    let conf = crate::conf::in_use();
    let profile = net_profile_path_for_conf(conf.as_deref());
    load_m3_metaserver_settings_from_profile(profile.as_deref(), conf.as_deref())
}

pub fn save_user_m3_metaserver_settings(
    ms: &mandrake_session::MetaserverSettings,
    game_dir: Option<&Path>,
) -> Result<(), String> {
    let path = user_net_profile_path().ok_or_else(|| "no net profile path".to_owned())?;
    save_m3_metaserver_settings_to_profile(&path, ms, game_dir)
}

pub fn user_progress_path() -> Option<PathBuf> {
    crate::user_dirs::config_file("progress.txt")
}

#[derive(Debug, PartialEq, Eq)]
pub enum SavedProgress {
    Own(String),
    GamePreferences(Vec<u8>),
    None,
}

pub fn load_progress(path: &Path, game_dir: &Path) -> Result<SavedProgress, String> {
    match crate::config_store::read_to_string(path) {
        Ok(text) => return Ok(SavedProgress::Own(text)),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        Err(_) => {}
    }
    match crate::game_files::read(&game_dir.join("preferences").join("game 2")) {
        Ok(bytes) => Ok(SavedProgress::GamePreferences(bytes)),
        Err(_) => Ok(SavedProgress::None),
    }
}

fn resolved(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            other => plain.push(other),
        }
    }
    if plain.as_os_str().is_empty() {
        plain.push(".");
    }
    let mut missing = Vec::new();
    let mut existing = plain.as_path();
    loop {
        if let Ok(found) = std::fs::canonicalize(existing) {
            return missing
                .iter()
                .rev()
                .fold(found, |path, part| path.join(part));
        }
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
            return plain;
        };
        missing.push(name);
        existing = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
    }
}

pub fn save_progress(path: &Path, game_dir: &Path, text: &str) -> Result<(), String> {
    ensure_not_in_game_dir(path, Some(game_dir))?;
    crate::config_store::write_replacing(path, "txt.tmp", text).map_err(|e| e.to_string())
}

pub(crate) struct ProgressFile {
    path: PathBuf,
    game_dir: PathBuf,
    label: &'static str,
}

impl ProgressFile {
    pub(crate) fn new(path: PathBuf, game_dir: PathBuf, label: &'static str) -> Self {
        Self {
            path,
            game_dir,
            label,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn load(&self) -> Result<Option<mandrake_session::Progress>, String> {
        match load_progress(&self.path, &self.game_dir)? {
            SavedProgress::Own(text) => mandrake_session::Progress::from_text(&text).map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) fn save(&self, progress: &mandrake_session::Progress) {
        if let Err(e) = save_progress(&self.path, &self.game_dir, &progress.to_text()) {
            tracing::warn!(
                "{} progress: not saved to {}: {e}",
                self.label,
                self.path.display()
            );
        }
    }
}

pub fn plugin_registry_cache_path(conf: Option<&Path>, registry_url: &str) -> Option<PathBuf> {
    let dir = conf
        .and_then(mandrake_common::user_dirs::config_dir_from_conf_path)
        .or_else(crate::user_dirs::config_dir)?;
    let mut hasher = mandrake_common::report::Sha256::new();
    hasher.update(registry_url.trim().as_bytes());
    let key = mandrake_common::report::hex_encode(&hasher.finalize());
    Some(
        dir.join("cache")
            .join(format!("plugin_registry_{}.json", &key[..16])),
    )
}

pub fn plugin_registry_sidecar_path(conf: Option<&Path>) -> Option<PathBuf> {
    let dir = conf
        .and_then(mandrake_common::user_dirs::config_dir_from_conf_path)
        .or_else(crate::user_dirs::config_dir)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(mandrake_common::plugin_fetch_io::resolve_plugin_registry_sidecar(&dir))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(dir.join(mandrake_common::plugin_fetch_io::PLUGIN_REGISTRY_SIDECAR_NAMES[0]))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sound_volume_is_read() {
        assert_eq!(parse_sound_volume("[sound]\nvolume = 1.5\n"), Ok(Some(1.5)));
        assert_eq!(parse_sound_volume("[sound]\nvolume = 2\n"), Ok(Some(2.0)));
        assert_eq!(parse_sound_volume("[sound]\n"), Ok(None));
        assert_eq!(parse_sound_volume(""), Ok(None));
        assert!(parse_sound_volume("[sound]\nvolume = -1.0\n").is_err());
        assert!(parse_sound_volume("[sound]\nvolume = \"loud\"\n").is_err());
        let shipped = include_str!("../mandrake.default.toml");
        assert_eq!(parse_sound_volume(shipped), Ok(None));
        assert!(shipped.contains("# volume = 1.0"));
        assert_eq!(sound_volume(Some(0.25)), 0.25);
    }

    use super::*;

    #[test]
    fn a_typed_name_keeps_printable_ascii_up_to_31_bytes() {
        assert_eq!(typed_net_name("  Ranger "), b"Ranger");
        assert_eq!(typed_net_name("Ren\u{e9}e\u{1}\u{2019}s"), b"Renes");
        assert_eq!(typed_net_name(&"x".repeat(40)).len(), 31);
        assert_eq!(typed_net_name(""), b"");
    }

    #[test]
    fn the_net_table_keeps_the_player_and_the_rest_of_the_file() {
        let net = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"Tester".to_vec()),
            team: mandrake_session::Text(b"Blue\0am".to_vec()),
            icon: 3,
            colors: [0x5998, 0x08f3, 0x2f4b, 0, 0xc424, 0x8cb2, 0x1a27, 0],
            port: 3454,
            address: mandrake_session::Text(b"10.0.0.2:3453".to_vec()),
        };
        let mine =
            "[display]\nui_zoom = 150 # mine\n\n[net]\n# my name\nname = \"Old\"\nextra = 1\n";
        let text = with_net_settings(mine, &net).unwrap();
        assert_eq!(parse_ui_zoom(&text), Ok(Some(150)));
        assert!(text.contains("ui_zoom = 150 # mine\n"), "{text}");
        assert!(text.contains("# my name\nname = \"Tester\"\n"), "{text}");
        let back =
            parse_net_settings(&text, mandrake_session::net::NetSettings::default()).unwrap();
        assert_eq!(back, net);
        let fresh = with_net_settings("", &net).unwrap();
        assert_eq!(
            parse_net_settings(&fresh, mandrake_session::net::NetSettings::default()),
            Ok(net.clone())
        );
        assert!(parse_net_settings("[net]\ncolors = [1, 2]\n", back.clone()).is_err());
        assert_eq!(parse_net_settings("", back.clone()), Ok(back));
    }

    #[test]
    fn the_m3_net_table_falls_back_to_net_and_round_trips() {
        let dir =
            std::env::temp_dir().join(format!("mandrake-m3-net-settings-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("mandrake.toml");
        let _ = std::fs::remove_file(&path);

        let base = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"Myth2Player".to_vec()),
            team: mandrake_session::Text(b"BaseTeam".to_vec()),
            icon: 2,
            colors: [1, 2, 3, 0, 4, 5, 6, 0],
            port: 3453,
            address: mandrake_session::Text(b"127.0.0.1:3453".to_vec()),
        };
        save_net_settings(&path, &base).unwrap();
        assert_eq!(load_m3_net_settings(&path).unwrap(), base);

        let m3 = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"WolfPlayer".to_vec()),
            team: mandrake_session::Text(b"WolfTeam".to_vec()),
            icon: 5,
            colors: [10, 20, 30, 0, 40, 50, 60, 0],
            port: 3460,
            address: mandrake_session::Text(b"10.0.0.9:3460".to_vec()),
        };
        save_m3_net_settings(&path, &m3).unwrap();
        assert_eq!(load_m3_net_settings(&path).unwrap(), m3);
        assert_eq!(load_net_settings(&path).unwrap(), base);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_ui_zoom() {
        assert_eq!(parse_ui_zoom(""), Ok(None));
        assert_eq!(parse_ui_zoom("[display]\nother = 1\n"), Ok(None));
        assert_eq!(
            parse_ui_zoom("[display]\ndialog_scale = 75\nui_zoom = 150\n"),
            Ok(Some(150))
        );
        assert_eq!(parse_ui_zoom("[display]\nui_zoom = 150\n"), Ok(Some(150)));
        assert_eq!(parse_ui_zoom("[display]\nui_zoom = 130\n"), Ok(Some(130)));
        assert!(parse_ui_zoom("[display]\nui_zoom = 90\n").is_err());
        assert!(parse_ui_zoom("[display]\nui_zoom = 500\n").is_err());
        assert!(parse_ui_zoom("[display]\nui_zoom = \"big\"\n").is_err());
        assert!(parse_ui_zoom("[display]\nui_zoom = \n").is_err());
    }

    #[test]
    fn parses_tfl_smoothing() {
        assert_eq!(parse_tfl_smoothing(""), Ok(None));
        assert_eq!(parse_tfl_smoothing("[display]\nvsync = true\n"), Ok(None));
        assert_eq!(
            parse_tfl_smoothing("[display]\nsmoothing = false\n"),
            Ok(None)
        );
        assert_eq!(
            parse_tfl_smoothing("[display.tfl]\nsmoothing = false\n"),
            Ok(Some(false))
        );
        assert_eq!(
            parse_tfl_smoothing("[display]\nvsync = true\n[display.tfl]\nsmoothing = \"on\"\n"),
            Ok(Some(true))
        );
        assert!(parse_tfl_smoothing("[display.tfl]\nsmoothing = 30\n").is_err());
        let text = with_ui_zoom("[display.tfl]\nsmoothing = false\n", 150).unwrap();
        assert_eq!(parse_tfl_smoothing(&text), Ok(Some(false)));
        assert_eq!(parse_ui_zoom(&text), Ok(Some(150)));
    }

    #[test]
    fn parses_tfl_hover_frames() {
        assert_eq!(parse_tfl_switch("", TFL_HOVER_FRAMES_KEY), Ok(None));
        assert_eq!(
            parse_tfl_switch(
                "[display.tfl]\nhover_frames = false\n",
                TFL_HOVER_FRAMES_KEY
            ),
            Ok(Some(false))
        );
        assert!(
            parse_tfl_switch("[display.tfl]\nhover_frames = 1\n", TFL_HOVER_FRAMES_KEY).is_err()
        );
    }

    #[test]
    fn parses_tfl_sprite_interpolation() {
        let key = TFL_SPRITE_INTERPOLATION_KEY;
        assert_eq!(parse_tfl_switch("", key), Ok(None));
        assert_eq!(
            parse_tfl_switch("[display]\nsprite_interpolation = false\n", key),
            Ok(None)
        );
        assert_eq!(
            parse_tfl_switch("[display.tfl]\nsprite_interpolation = false\n", key),
            Ok(Some(false))
        );
        assert_eq!(
            parse_tfl_switch("[display.tfl]\nsprite_interpolation = \"on\"\n", key),
            Ok(Some(true))
        );
        assert!(parse_tfl_switch("[display.tfl]\nsprite_interpolation = 2\n", key).is_err());
    }

    #[test]
    fn saves_tfl_sprite_interpolation_preserving_existing_entries() {
        let dir = std::env::temp_dir().join(format!("m2-tfl-interp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("mandrake.toml");
        std::fs::create_dir_all(&dir).unwrap();
        let initial = "# user comment\n[display]\nui_zoom = 150\n\n[display.tfl]\nsmoothing = false\n\n[sound]\nvolume = 0.75\n";
        std::fs::write(&path, initial).unwrap();

        save_tfl_sprite_interpolation(&path, false).unwrap();
        assert_eq!(load_tfl_sprite_interpolation(&path), Ok(Some(false)));
        assert_eq!(load_ui_zoom(&path), Ok(Some(150)));
        assert_eq!(load_tfl_smoothing(&path), Ok(Some(false)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# user comment\n"), "{text}");
        assert!(text.contains("volume = 0.75\n"), "{text}");

        save_tfl_sprite_interpolation(&path, true).unwrap();
        assert_eq!(load_tfl_sprite_interpolation(&path), Ok(Some(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_tfl_sound_rules() {
        use crate::tfl_sound::TflSoundRules;
        assert_eq!(parse_tfl_sound_rules(""), Ok(None));
        assert_eq!(
            parse_tfl_sound_rules("[display]\nsound_rules = \"tfl\"\n"),
            Ok(None)
        );
        assert_eq!(
            parse_tfl_sound_rules("[display.tfl]\nsound_rules = \"tfl\"\n"),
            Ok(Some(TflSoundRules::Tfl))
        );
        assert_eq!(
            parse_tfl_sound_rules("[display.tfl]\nsound_rules = \"myth2\"\n"),
            Ok(Some(TflSoundRules::Myth2))
        );
        assert!(parse_tfl_sound_rules("[display.tfl]\nsound_rules = \"TFL\"\n").is_err());
        assert!(parse_tfl_sound_rules("[display.tfl]\nsound_rules = true\n").is_err());
        assert_eq!(TflSoundRules::default(), TflSoundRules::Myth2);
    }

    #[test]
    fn the_shipped_file_documents_sound_rules_and_sprite_interpolation() {
        use crate::tfl_sound::TflSoundRules;
        let shipped = crate::conf::DEFAULT_CONF_TOML.replace("\r\n", "\n");
        assert_eq!(parse_tfl_sound_rules(&shipped), Ok(None));
        assert_eq!(
            parse_tfl_switch(&shipped, TFL_SPRITE_INTERPOLATION_KEY),
            Ok(None)
        );
        let uncommented = |line: &str| {
            assert!(shipped.contains(&format!("\n# {line}\n")), "{line}");
            shipped.replace(&format!("\n# {line}\n"), &format!("\n{line}\n"))
        };
        assert_eq!(
            parse_tfl_sound_rules(&uncommented("sound_rules = \"myth2\"")),
            Ok(Some(TflSoundRules::Myth2))
        );
        assert_eq!(
            parse_tfl_switch(
                &uncommented("sprite_interpolation = true"),
                TFL_SPRITE_INTERPOLATION_KEY
            ),
            Ok(Some(true))
        );
    }

    #[test]
    fn writes_only_the_value() {
        let new = with_ui_zoom("", 200).unwrap();
        assert_eq!(parse_ui_zoom(&new), Ok(Some(200)));

        let edited =
            "# mine\n[display]\nui_zoom   = 150  # note\nother = \"x\"\n\n[table]\na = 1\n";
        assert_eq!(
            with_ui_zoom(edited, 300).unwrap(),
            "# mine\n[display]\nui_zoom   = 300  # note\nother = \"x\"\n\n[table]\na = 1\n"
        );

        let added = with_ui_zoom("[table]\na = 1\n", 125).unwrap();
        assert_eq!(parse_ui_zoom(&added), Ok(Some(125)));
        assert!(added.starts_with("[table]\na = 1\n"), "{added}");

        assert!(with_ui_zoom("not toml = = 1", 125).is_err());
        assert_eq!(parse_ui_zoom("ui_zoom = 150\n"), Ok(None));
    }

    #[test]
    fn saves_and_loads_a_file() {
        let dir = std::env::temp_dir().join(format!("m2-settings-test-{}", std::process::id()));
        let path = dir.join("sub").join("mandrake.toml");
        assert_eq!(load_ui_zoom(&path), Ok(None));
        save_ui_zoom(&path, 175).unwrap();
        assert_eq!(load_ui_zoom(&path), Ok(Some(175)));
        save_ui_zoom(&path, 400).unwrap();
        assert_eq!(load_ui_zoom(&path), Ok(Some(400)));
        std::fs::write(&path, "= broken").unwrap();
        assert!(save_ui_zoom(&path, 200).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "= broken");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn with_ui_zoom_syncs_existing_ui_scale_without_inserting_it() {
        let without_scale =
            "# header\n[display]\n# ui_scale = 200\nvsync = true\n\n[other]\nui_scale = 200\n";
        let updated = with_ui_zoom(without_scale, 150).unwrap();
        assert_eq!(parse_ui_zoom(&updated), Ok(Some(150)));
        let doc = parsed(&updated).unwrap();
        assert!(display_value(&doc, UI_SCALE_KEY).is_none());
        assert!(updated.contains("# ui_scale = 200\n"), "{updated}");
        assert!(updated.contains("[other]\nui_scale = 200\n"), "{updated}");

        for initial_scale in ["200", "\"native\"", "\"768p\""] {
            let with_scale = format!(
                "# header\n[display]\n# scale comment\nui_scale = {initial_scale} # keep\nvsync = true\n"
            );
            let patched = with_ui_zoom(&with_scale, 150).unwrap();
            assert_eq!(
                patched,
                "# header\n[display]\nui_zoom = 150\n# scale comment\nui_scale = 150 # keep\nvsync = true\n",
                "{initial_scale}"
            );
            let patched_again = with_ui_zoom(&patched, 125).unwrap();
            assert_eq!(
                patched_again,
                "# header\n[display]\nui_zoom = 125\n# scale comment\nui_scale = 125 # keep\nvsync = true\n",
                "{initial_scale}"
            );
        }
    }

    #[test]
    fn save_ui_zoom_only_updates_ui_scale_when_already_present() {
        let dir =
            std::env::temp_dir().join(format!("m2-settings-ui-scale-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let no_scale_path = dir.join("no_scale.toml");
        std::fs::write(&no_scale_path, "# keep\n[display]\nvsync = true\n").unwrap();
        save_ui_zoom(&no_scale_path, 150).unwrap();
        let no_scale_text = std::fs::read_to_string(&no_scale_path).unwrap();
        assert_eq!(load_ui_zoom(&no_scale_path), Ok(Some(150)));
        assert!(!no_scale_text.contains("ui_scale"), "{no_scale_text}");
        assert!(no_scale_text.contains("# keep\n"), "{no_scale_text}");

        let with_scale_path = dir.join("with_scale.toml");
        std::fs::write(
            &with_scale_path,
            "# keep\n[display]\nui_scale = 200 # preset\nvsync = true\n",
        )
        .unwrap();
        save_ui_zoom(&with_scale_path, 150).unwrap();
        let with_scale_text = std::fs::read_to_string(&with_scale_path).unwrap();
        assert_eq!(load_ui_zoom(&with_scale_path), Ok(Some(150)));
        assert!(
            with_scale_text.contains("ui_scale = 150 # preset\n"),
            "{with_scale_text}"
        );
        assert!(
            with_scale_text.contains("ui_zoom = 150\n"),
            "{with_scale_text}"
        );
        assert!(with_scale_text.contains("# keep\n"), "{with_scale_text}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloads_are_allowed_by_default_and_capped() {
        let d = parse_download_settings("").unwrap();
        assert_eq!(d, DownloadSettings::default());
        assert!(d.allow);
        assert_eq!(d.max_bytes, 512 << 20);
        let d = parse_download_settings(
            "[display]\nallow_downloads = false\nplugin_download_max_mb = 64\n",
        )
        .unwrap();
        assert!(!d.allow);
        assert_eq!(d.max_bytes, 64 << 20);
        assert!(parse_download_settings("[display]\nplugin_download_max_mb = 0\n").is_err());
        assert!(parse_download_settings("[display]\nallow_downloads = 3\n").is_err());
        if let (Some(dir), Some(downloads)) = (crate::user_dirs::config_dir(), downloads_dir()) {
            assert_eq!(Some(dir.as_path()), downloads.parent());
        }
    }

    #[test]
    fn progress_lives_in_the_config_folder() {
        if let (Some(dir), Some(progress)) = (crate::user_dirs::config_dir(), user_progress_path())
        {
            assert_eq!(Some(dir.as_path()), progress.parent());
            assert_eq!(progress.file_name().unwrap(), "progress.txt");
        }
    }

    #[test]
    fn no_game_preferences_is_a_fresh_player() {
        let dir = std::env::temp_dir().join(format!("m2-progress-fresh-{}", std::process::id()));
        assert_eq!(
            load_progress(&dir.join("progress.txt"), &dir.join("no game")),
            Ok(SavedProgress::None)
        );
    }

    #[test]
    fn night_brightness_reads_writes_and_preserves_comments() {
        let initial = "# Top note\n[display]\nui_zoom = 150 # zoom\nnight_brightness = 20 # boost\n\n[sound]\nvolume = 0.8\n";
        assert_eq!(parse_night_brightness(initial), Ok(Some(20)));
        assert_eq!(parse_night_brightness("[display]\n"), Ok(None));
        assert_eq!(
            parse_night_brightness("[display]\nnight_brightness = -50\n"),
            Ok(Some(-50))
        );
        assert!(parse_night_brightness("[display]\nnight_brightness = -60\n").is_err());
        assert!(parse_night_brightness("[display]\nnight_brightness = 110\n").is_err());
        assert!(parse_night_brightness("[display]\nnight_brightness = \"bright\"\n").is_err());

        let updated = with_night_brightness(initial, -30).unwrap();
        assert!(updated.contains("# Top note"));
        assert!(updated.contains("ui_zoom = 150 # zoom"));
        assert!(updated.contains("night_brightness = -30 # boost"));
        assert!(updated.contains("volume = 0.8"));
        assert_eq!(parse_night_brightness(&updated), Ok(Some(-30)));

        let dir = std::env::temp_dir().join(format!(
            "m2-settings-nb-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mandrake.toml");
        std::fs::write(&path, initial).unwrap();
        save_night_brightness(&path, 40).unwrap();
        assert_eq!(load_night_brightness(&path), Ok(Some(40)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("night_brightness = 40 # boost"));
        assert!(text.contains("# Top note"));

        let shipped = include_str!("../mandrake.default.toml");
        assert_eq!(parse_night_brightness(shipped), Ok(None));
        assert!(shipped.contains("# night_brightness = 0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mandrake_m3_dir_resolves_portable_conf_and_test_isolation() {
        let dir = mandrake_m3_dir().expect("mandrake_m3_dir in test");
        assert!(dir.starts_with(std::env::temp_dir()), "{}", dir.display());
        assert_eq!(
            m3_maps_dir(),
            Some(dir.join(mandrake_m3_in_m2::M3_MAPS_SUBDIR))
        );
        assert_eq!(
            mandrake_m3_dir_for_conf(Some(Path::new("/portable/mandrake.toml"))),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            mandrake_m3_dir_for_conf(Some(Path::new("/portable/mandrake.custom.toml"))),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            mandrake_m3_dir_for_conf(Some(Path::new(
                "/portable/shipped/mandrake.modernretro.toml"
            ))),
            Some(PathBuf::from("/portable"))
        );

        let root = std::env::temp_dir().join(format!(
            "mandrake-client-portable-m3-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let portable = root.join("portable");
        let os_dir = root.join("os_config").join("mandrake");
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::create_dir_all(&os_dir).unwrap();
        assert_eq!(
            mandrake_common::user_dirs::resolve_portable_or_os_config_dir_with(
                Some(portable.clone()),
                Some(os_dir),
                true,
            ),
            Some(portable)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    type ConfInUseGuard = crate::conf::TestInUseGuard;

    fn unique_test_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mandrake-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_myth2_pref_file(id: &[u8; 4], version: u16, payload_len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; 0x40 + payload_len];
        buf[0x24..0x28].copy_from_slice(b"pref");
        buf[0x28..0x2c].copy_from_slice(id);
        buf[0x2c..0x30].copy_from_slice(&0x40u32.to_be_bytes());
        buf[0x38..0x3a].copy_from_slice(&version.to_be_bytes());
        buf[0x3c..0x40].copy_from_slice(b"mth2");
        buf
    }

    fn sample_myth2_networking_pref() -> Vec<u8> {
        let mut buf = make_myth2_pref_file(b"netw", 3, 0x64c);
        let p = &mut buf[0x40..];
        p[0x2b4..0x2b6].copy_from_slice(&3459u16.to_be_bytes());
        p[0x2f0..0x2f2].copy_from_slice(&4u16.to_be_bytes());
        p[0x2f4..0x2fa].copy_from_slice(b"Alric\0");
        p[0x314..0x321].copy_from_slice(b"Alric\xd5s Team\0");
        let colors: [u16; 8] = [
            0x2800, 0x1e00, 0xe200, 0x0000, 0xd900, 0xd500, 0x1d00, 0x0000,
        ];
        for (i, &c) in colors.iter().enumerate() {
            p[0x334 + i * 2..0x336 + i * 2].copy_from_slice(&c.to_be_bytes());
        }
        p[0x54c..0x55d].copy_from_slice(b"10.20.30.40:3459\0");
        buf
    }

    fn sample_myth2_metaserver_pref(
        id: &[u8; 4],
        login: &[u8],
        plaintext_password: &[u8],
        save_password: bool,
        update_appearance: bool,
        last_room: i16,
    ) -> Vec<u8> {
        let mut buf = make_myth2_pref_file(id, 1, 0x1b4);
        let p = &mut buf[0x40..];
        p[0x100..0x100 + login.len()].copy_from_slice(login);
        let encoded = mandrake_net::metaserver::crypto::encode_saved_password(plaintext_password);
        p[0x120..0x120 + encoded.len()].copy_from_slice(&encoded);
        let mut flags = 0u16;
        if save_password {
            flags |= 0x0004;
        }
        if update_appearance {
            flags |= 0x0008;
        }
        p[0x140..0x142].copy_from_slice(&flags.to_be_bytes());
        p[0x142..0x144].copy_from_slice(&last_room.to_be_bytes());
        buf
    }

    #[test]
    fn net_profile_survives_shipped_preset_overwrite_and_is_shared_across_presets() {
        let cfg_dir = unique_test_dir("net-profile-shipped");
        let shipped_dir = cfg_dir.join("shipped");
        std::fs::create_dir_all(&shipped_dir).unwrap();

        let modernretro = shipped_dir.join("mandrake.modernretro.toml");
        let original = shipped_dir.join("mandrake.original.toml");
        let twiceborn = shipped_dir.join("mandrake.twicebornhd.toml");
        let custom = cfg_dir.join("mandrake.custom.toml");
        for preset in [&modernretro, &original, &twiceborn, &custom] {
            std::fs::write(preset, "[display]\nvsync = true\n").unwrap();
        }

        let _guard = ConfInUseGuard::set(Some(modernretro.clone()));
        let expected_profile = cfg_dir.join(NET_PROFILE_NAME);
        assert_eq!(user_net_profile_path(), Some(expected_profile.clone()));

        let net = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"Ranger".to_vec()),
            team: mandrake_session::Text(b"Rangers".to_vec()),
            icon: 9,
            colors: [1, 2, 3, 0, 4, 5, 6, 0],
            port: 3455,
            address: mandrake_session::Text(b"127.0.0.1:3455".to_vec()),
        };
        let mut ms = mandrake_session::MetaserverSettings {
            plugin: "bagrada metaserver".to_owned(),
            login: mandrake_session::Text(b"RangerLogin".to_vec()),
            save_password: true,
            update_appearance: true,
            last_room: Some(3),
            ..mandrake_session::MetaserverSettings::default()
        };
        ms.set_password_plaintext(b"secret42");

        save_user_net_settings(&net, None).unwrap();
        save_user_metaserver_settings(&ms, None).unwrap();
        assert!(expected_profile.is_file());
        assert_eq!(
            std::fs::read_to_string(&modernretro).unwrap(),
            "[display]\nvsync = true\n"
        );

        std::fs::write(&modernretro, "[display]\nvsync = false\n").unwrap();
        assert_eq!(load_user_net_settings(None).unwrap(), net);
        assert_eq!(load_user_metaserver_settings(None).unwrap(), ms);

        for other in [&original, &twiceborn, &custom] {
            crate::conf::set_in_use(Some(other.clone()));
            assert_eq!(user_net_profile_path(), Some(expected_profile.clone()));
            assert_eq!(load_user_net_settings(None).unwrap(), net);
            assert_eq!(load_user_metaserver_settings(None).unwrap(), ms);
        }

        let _ = std::fs::remove_dir_all(&cfg_dir);
    }

    #[cfg(unix)]
    #[test]
    fn net_profile_is_written_with_0600_permissions_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_test_dir("net-profile-perms");
        let profile = dir.join(NET_PROFILE_NAME);
        let net = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"PrivatePlayer".to_vec()),
            ..net_defaults()
        };
        save_net_settings_to_profile(&profile, &net, None).unwrap();
        let mode = std::fs::metadata(&profile).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600, got {mode:04o}");

        std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_net_settings_to_profile(&profile, &net, None).unwrap();
        let mode_after = std::fs::metadata(&profile).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after, 0o600, "expected 0600, got {mode_after:04o}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mandrake_m3_dir_falls_back_to_wasm_root_for_bare_preset_conf() {
        let bare = Path::new("mandrake.modernretro.toml");
        let web_conf = Path::new("/config/mandrake/mandrake.modernretro.toml");
        let native_fallback = || Some(PathBuf::from("/fallback"));
        assert_eq!(
            mandrake_m3_dir_for_target(Some(bare), true, native_fallback),
            Some(PathBuf::from("/game"))
        );
        assert_eq!(
            mandrake_m3_dir_for_target(Some(web_conf), true, native_fallback),
            Some(PathBuf::from("/game"))
        );
        assert_eq!(
            mandrake_m3_dir_for_target(None, true, native_fallback),
            Some(PathBuf::from("/game"))
        );
        assert_eq!(
            mandrake_m3_dir_for_target(
                Some(Path::new("/portable/mandrake.toml")),
                false,
                native_fallback,
            ),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            mandrake_m3_dir_for_target(Some(bare), false, native_fallback),
            Some(PathBuf::from("/fallback"))
        );
        assert_eq!(
            mandrake_m3_dir_for_target(None, false, native_fallback),
            Some(PathBuf::from("/fallback"))
        );
        assert_eq!(mandrake_m3_dir_for_conf(Some(bare)), mandrake_m3_dir());
    }

    #[test]
    fn read_game_pref_file_rejects_traversal_and_oversized_files() {
        let root = unique_test_dir("pref-traversal-and-cap");
        let game_dir = root.join("game");
        let prefs_dir = game_dir.join("preferences");
        std::fs::create_dir_all(&prefs_dir).unwrap();

        std::fs::write(game_dir.join("secret"), b"outside").unwrap();
        std::fs::write(prefs_dir.join("exact"), vec![b'A'; MAX_PREF_BYTES]).unwrap();
        std::fs::write(prefs_dir.join("oversized"), vec![b'B'; MAX_PREF_BYTES + 1]).unwrap();

        for bad in [
            "",
            ".",
            "..",
            "../secret",
            "..\\secret",
            "/etc/passwd",
            "sub/file",
            "bad\0name",
        ] {
            assert_eq!(
                read_game_pref_file(&game_dir, bad),
                None,
                "expected rejection for {bad:?}"
            );
        }

        assert_eq!(
            read_game_pref_file(&game_dir, "exact").map(|b| b.len()),
            Some(MAX_PREF_BYTES)
        );
        assert_eq!(read_game_pref_file(&game_dir, "oversized"), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolved_handles_two_component_relative_archive_and_tfl_m3_enforce_game_dir_guard() {
        let root = unique_test_dir("game-dir-guard");
        let cfg_dir = root.join("config");
        let profile = cfg_dir.join(NET_PROFILE_NAME);
        let tfl_dir = root.join("tfl_game");
        let m3_dir = root.join("m3_game");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&tfl_dir).unwrap();
        std::fs::create_dir_all(&m3_dir).unwrap();

        let relative_archive = Path::new("tags/international");
        let empty_game_dir = relative_archive.parent().and_then(Path::parent).unwrap();
        assert!(empty_game_dir.as_os_str().is_empty());
        assert_eq!(resolved(empty_game_dir), resolved(Path::new(".")));
        assert!(ensure_not_in_game_dir(&profile, Some(empty_game_dir)).is_ok());

        let net = net_defaults();
        let ms = mandrake_session::MetaserverSettings::default();
        assert!(
            save_tfl_net_settings_to_profile(&tfl_dir.join(NET_PROFILE_NAME), &net, Some(&tfl_dir))
                .unwrap_err()
                .contains("game directory")
        );
        assert!(
            save_tfl_metaserver_settings_to_profile(
                &tfl_dir.join(NET_PROFILE_NAME),
                &ms,
                Some(&tfl_dir)
            )
            .unwrap_err()
            .contains("game directory")
        );
        assert!(
            save_m3_net_settings_to_profile(&m3_dir.join(NET_PROFILE_NAME), &net, Some(&m3_dir))
                .unwrap_err()
                .contains("game directory")
        );
        assert!(
            save_m3_metaserver_settings_to_profile(
                &m3_dir.join(NET_PROFILE_NAME),
                &ms,
                Some(&m3_dir)
            )
            .unwrap_err()
            .contains("game directory")
        );
        assert!(save_tfl_net_settings_to_profile(&profile, &net, Some(&tfl_dir)).is_ok());
        assert!(save_tfl_metaserver_settings_to_profile(&profile, &ms, Some(&tfl_dir)).is_ok());
        assert!(save_m3_net_settings_to_profile(&profile, &net, Some(&m3_dir)).is_ok());
        assert!(save_m3_metaserver_settings_to_profile(&profile, &ms, Some(&m3_dir)).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn headless_without_conf_skips_persisting_first_run_imported_credentials() {
        let root = unique_test_dir("headless-no-persist");
        let profile = root.join("config").join(NET_PROFILE_NAME);
        let game_dir = root.join("game");
        let prefs_dir = game_dir.join("preferences");
        std::fs::create_dir_all(&prefs_dir).unwrap();

        std::fs::write(prefs_dir.join("networking"), sample_myth2_networking_pref()).unwrap();
        std::fs::write(
            prefs_dir.join("metaserver"),
            sample_myth2_metaserver_pref(b"metb", b"HeadlessUser", b"topsecret", true, false, 1),
        )
        .unwrap();

        assert!(!crate::conf::persist_imported_profile(None, true));
        assert!(crate::conf::persist_imported_profile(
            Some(Path::new("custom.toml")),
            true
        ));
        assert!(crate::conf::persist_imported_profile(None, false));

        let net = load_net_settings_from_profile_with_persist(
            Some(&profile),
            None,
            Some(&game_dir),
            false,
        )
        .unwrap();
        assert_eq!(net.name.0, b"Alric");
        assert!(!profile.exists());

        let ms = load_metaserver_settings_from_profile_with_persist(
            Some(&profile),
            None,
            Some(&game_dir),
            false,
        )
        .unwrap();
        assert_eq!(ms.login.0, b"HeadlessUser");
        assert_eq!(ms.password_plaintext(), b"topsecret");
        assert!(!profile.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3_metaserver_settings_round_trip_fallback_and_preserve_siblings() {
        let root = unique_test_dir("m3-metaserver-settings");
        let profile = root.join(NET_PROFILE_NAME);
        let legacy_conf = root.join("mandrake.toml");

        let legacy_text = "\
# keep comment
[net.m3]
name = \"Connacht\"
port = 3455

[net.m3.metaserver]
login = \"LegacyWolf\"
password = \"1122aaff\"
save_password = true
update_appearance = false
last_room = 2
host_override = \"legacy.m3.test:6321\"
";
        std::fs::write(&legacy_conf, legacy_text).unwrap();

        let from_fallback =
            load_m3_metaserver_settings_from_profile(Some(&profile), Some(&legacy_conf)).unwrap();
        assert_eq!(from_fallback.login.0, b"LegacyWolf");
        assert_eq!(from_fallback.encoded_password, vec![0x11, 0x22, 0xaa, 0xff]);
        assert!(from_fallback.save_password);
        assert!(!from_fallback.update_appearance);
        assert_eq!(from_fallback.last_room, Some(2));
        assert_eq!(
            from_fallback.host_override.as_deref(),
            Some("legacy.m3.test:6321")
        );

        let m3_net = mandrake_session::net::NetSettings {
            name: mandrake_session::Text(b"Damas".to_vec()),
            team: mandrake_session::Text(b"Wolfpack".to_vec()),
            port: 3477,
            ..net_defaults()
        };
        save_m3_net_settings_to_profile(&profile, &m3_net, None).unwrap();

        let mut updated = mandrake_session::MetaserverSettings {
            login: mandrake_session::Text(b"WolfHost".to_vec()),
            save_password: true,
            update_appearance: true,
            last_room: Some(4),
            host_override: Some("127.0.0.1:6399".to_owned()),
            ..mandrake_session::MetaserverSettings::default()
        };
        updated.set_password_plaintext(b"secret-wolf");
        let dbg = format!("{updated:?}");
        assert!(!dbg.contains("secret-wolf"), "Debug must redact password");

        save_m3_metaserver_settings_to_profile(&profile, &updated, None).unwrap();
        assert_eq!(load_m3_net_settings(&profile).unwrap(), m3_net);
        assert_eq!(
            load_m3_metaserver_settings_from_profile(Some(&profile), Some(&legacy_conf)).unwrap(),
            updated
        );
        assert_eq!(
            load_metaserver_settings(&profile).unwrap(),
            mandrake_session::MetaserverSettings::default()
        );
        assert_eq!(
            load_tfl_metaserver_settings(&profile).unwrap(),
            mandrake_session::MetaserverSettings::default()
        );

        let raw_profile = std::fs::read_to_string(&profile).unwrap();
        assert!(raw_profile.contains("[net.m3.metaserver]"), "{raw_profile}");
        assert!(!raw_profile.contains("secret-wolf"), "{raw_profile}");

        let cleared = mandrake_session::MetaserverSettings {
            save_password: false,
            ..updated.clone()
        };
        let cleared_text = with_m3_metaserver_settings(&raw_profile, &cleared).unwrap();
        let parsed_cleared = parse_m3_metaserver_settings(&cleared_text).unwrap();
        assert!(!parsed_cleared.save_password);
        assert!(parsed_cleared.encoded_password.is_empty());

        let merged = merge_legacy_net_profile("", legacy_text).unwrap();
        assert_eq!(
            parse_m3_metaserver_settings(&merged).unwrap(),
            from_fallback
        );

        let err = parse_m3_metaserver_settings(
            "[net.m3.metaserver]\nsave_password = true\npassword = \"xyz\"\n",
        )
        .unwrap_err();
        assert!(err.contains("net.m3.metaserver"), "{err}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
