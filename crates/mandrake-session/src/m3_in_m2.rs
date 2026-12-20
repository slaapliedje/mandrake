use mandrake_m3_in_m2::{
    M3MapsetCatalog, M3MapsetEntry, VirtualPluginKind, is_m3_virtual_url, parse_m3_virtual_url,
};
use mandrake_net::game_description::Plugin;
use mandrake_net::player_data::until_nul;

use crate::films::FilmPlugin;
use crate::text::Text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M3VirtualRefusal {
    Disabled,
    BaseDataMissing,
    VersionOrChecksumMismatch { name: String },
    MissingPlugin { name: String },
}

impl M3VirtualRefusal {
    pub fn join_notice_str(&self) -> String {
        match self {
            Self::Disabled => {
                "This game uses a Myth III map. Enable 'Myth III maps in Myth II' in the Launcher or mandrake.toml (`[experimental] m3_maps_in_myth2 = true`) to join.".to_owned()
            }
            Self::BaseDataMissing => {
                "This game uses a Myth III map, but Myth III data was not found. Set your Myth III folder in the Launcher or mandrake.toml (`[game] myth3_data`).".to_owned()
            }
            Self::VersionOrChecksumMismatch { name } => {
                format!(
                    "Your Myth III data or Mandrake version does not match the host's Myth III mapset (`{name}`)."
                )
            }
            Self::MissingPlugin { name } => {
                format!("You do not have the required Myth III map plugin: `{name}`.")
            }
        }
    }

    pub fn film_notice_str(&self) -> String {
        match self {
            Self::Disabled => {
                "This film uses a Myth III map. Enable 'Myth III maps in Myth II' in the Launcher or mandrake.toml (`[experimental] m3_maps_in_myth2 = true`) to view.".to_owned()
            }
            Self::BaseDataMissing => {
                "This film uses a Myth III map, but Myth III data was not found. Set your Myth III folder in the Launcher or mandrake.toml (`[game] myth3_data`).".to_owned()
            }
            Self::VersionOrChecksumMismatch { name } => {
                format!(
                    "Your Myth III data or Mandrake version does not match the host's Myth III mapset (`{name}`)."
                )
            }
            Self::MissingPlugin { name } => {
                format!("You do not have the required Myth III map plugin: `{name}`.")
            }
        }
    }

    pub fn join_notice(&self) -> Text {
        let mut bytes = mandrake_rec::mac_roman::encode(&self.join_notice_str());
        bytes.push(b'\r');
        Text(bytes)
    }

    pub fn film_notice(&self) -> Text {
        Text(mandrake_rec::mac_roman::encode(&self.film_notice_str()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M3PluginMatch<'a> {
    NotM3,
    Matched(&'a M3MapsetEntry),
}

pub fn is_m3_virtual_net_plugin(plugin: &Plugin) -> bool {
    let url = mandrake_rec::mac_roman::decode(until_nul(&plugin.url));
    is_m3_virtual_url(&url)
}

pub fn virtual_plugin_for_mapset(mapset: &M3MapsetEntry) -> Plugin {
    Plugin {
        checksum: mapset.plugin.checksum,
        name: mandrake_rec::mac_roman::encode(&mapset.plugin.name),
        url: mandrake_rec::mac_roman::encode(&mapset.plugin.url),
    }
}

pub fn check_m3_virtual_plugins<'a, I>(
    plugins: I,
    enabled: bool,
    catalog: Option<&'a M3MapsetCatalog>,
) -> Result<M3PluginMatch<'a>, M3VirtualRefusal>
where
    I: IntoIterator<Item = (String, String, u32)>,
{
    let m3_entry = plugins
        .into_iter()
        .find(|(_, url, _)| is_m3_virtual_url(url));
    let Some((name, url, checksum)) = m3_entry else {
        return Ok(M3PluginMatch::NotM3);
    };

    if !enabled {
        return Err(M3VirtualRefusal::Disabled);
    }

    let Some(parsed) = parse_m3_virtual_url(&url) else {
        return Err(M3VirtualRefusal::VersionOrChecksumMismatch { name });
    };

    if let Some(cat) = catalog
        && let Some(mapset) = cat.find_by_virtual_plugin(&url, checksum)
    {
        return Ok(M3PluginMatch::Matched(mapset));
    }

    let has_base = catalog.is_some_and(|c| c.sources.base.is_some());
    let has_any_target = catalog.is_some_and(|c| c.sources.base.is_some() || !c.mapsets.is_empty());
    let missing_prereq = match parsed.kind {
        VirtualPluginKind::Base | VirtualPluginKind::Plugin => !has_base,
        VirtualPluginKind::Balance => !has_any_target,
        VirtualPluginKind::Pack => false,
    };
    if missing_prereq {
        return Err(M3VirtualRefusal::BaseDataMissing);
    }

    if parsed.kind == VirtualPluginKind::Base {
        return Err(M3VirtualRefusal::VersionOrChecksumMismatch { name });
    }

    let installed_same_name = catalog.is_some_and(|c| {
        c.mapsets
            .iter()
            .any(|m| m.plugin.kind == parsed.kind && m.plugin.name.eq_ignore_ascii_case(&name))
    });
    if installed_same_name {
        return Err(M3VirtualRefusal::VersionOrChecksumMismatch { name });
    }

    Err(M3VirtualRefusal::MissingPlugin { name })
}

pub fn check_m3_net_plugins<'a>(
    plugins: &[Plugin],
    enabled: bool,
    catalog: Option<&'a M3MapsetCatalog>,
) -> Result<M3PluginMatch<'a>, M3VirtualRefusal> {
    check_m3_virtual_plugins(
        plugins.iter().map(|p| {
            (
                mandrake_rec::mac_roman::decode(until_nul(&p.name)),
                mandrake_rec::mac_roman::decode(until_nul(&p.url)),
                p.checksum,
            )
        }),
        enabled,
        catalog,
    )
}

pub fn check_m3_film_plugins<'a>(
    plugins: &[FilmPlugin],
    enabled: bool,
    catalog: Option<&'a M3MapsetCatalog>,
) -> Result<M3PluginMatch<'a>, M3VirtualRefusal> {
    check_m3_virtual_plugins(
        plugins
            .iter()
            .map(|p| (p.name.clone(), p.url.clone(), p.checksum as u32)),
        enabled,
        catalog,
    )
}

pub fn check_m3_rec_plugins<'a>(
    plugins: &[mandrake_rec::header::PluginInfo],
    enabled: bool,
    catalog: Option<&'a M3MapsetCatalog>,
) -> Result<M3PluginMatch<'a>, M3VirtualRefusal> {
    check_m3_virtual_plugins(
        plugins
            .iter()
            .map(|p| (p.name.clone(), p.url.clone(), p.checksum)),
        enabled,
        catalog,
    )
}
