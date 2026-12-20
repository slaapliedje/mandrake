use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_common::game_options::HOST_OBSERVER;
use mandrake_m3_in_m2::M3MapsetCatalog;
use mandrake_net::endpoint::Host;
use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::ChatTo;
use mandrake_net::ours::Ours;
use mandrake_tag::{TagArchive, engine_tag_files};
use tracing::{info, warn};

pub const SERVER_NAME: &[u8] = b"Server";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PolicyKind {
    #[default]
    Myth2,
    Tfl(mandrake_net::tfl::DataChecksums),
    Myth3(u32),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub password: Vec<u8>,
    pub max_players: i16,
    pub kind: PolicyKind,
    pub m3_in_m2_catalog: Option<Arc<M3MapsetCatalog>>,
}

#[derive(Debug, Clone, Default)]
pub struct Owner {
    games: BTreeMap<u8, GameKind>,
    owner: Option<u8>,
    password: Option<Vec<u8>>,
}

impl Owner {
    pub fn id(&self) -> Option<u8> {
        self.owner
    }

    pub fn is(&self, id: u8) -> bool {
        self.owner == Some(id)
    }

    pub fn game(&mut self, from: u8, kind: GameKind) {
        info!("lobby: player {from} plays {}", kind.name());
        self.games.insert(from, kind);
    }

    pub fn hello(
        &mut self,
        host: &mut Host,
        from: u8,
        version: u16,
        in_lobby: bool,
        ours: GameKind,
    ) {
        info!("lobby: player {from} is our client (extension version {version})");
        let theirs = self.games.get(&from).copied();
        if let Some(theirs) = theirs.filter(|&k| k != ours) {
            info!(
                "lobby: player {from} plays {}, not this server's {}: it owns nothing",
                theirs.name(),
                ours.name()
            );
            return;
        }
        if self.owner.is_none() && in_lobby {
            self.owner = Some(from);
            host.send_ours(
                from,
                Ours::Owner {
                    id: u16::from(from),
                },
            );
            info!("lobby: player {from} owns the game");
        }
    }

    pub fn left(&mut self, id: u8) -> bool {
        self.games.remove(&id);
        self.owner == Some(id)
    }

    pub fn request(
        &mut self,
        host: &mut Host,
        game_dir: &Path,
        policy: &Policy,
        from: u8,
        ours: Ours,
    ) -> bool {
        if !self.is(from) {
            warn!("lobby: player {from} isn't the owner: {ours:?} ignored");
            return false;
        }
        match ours {
            Ours::Description(raw) => match GameDescription::read(&raw)
                .map_err(|e| e.to_string())
                .and_then(|mut d| match policy.kind {
                    PolicyKind::Tfl(words) => {
                        let name =
                            crate::tfl_game::check_description_with_name(game_dir, words, &d)?;
                        d.map_name = name;
                        Ok(d)
                    }
                    PolicyKind::Myth3(checksum) => {
                        let name =
                            crate::m3_game::check_description_with_name(game_dir, checksum, &d)?;
                        d.map_name = name;
                        d.parameters.options |= mandrake_net::m3::M3_HOST_OBSERVER;
                        Ok(d)
                    }
                    PolicyKind::Myth2 => {
                        let name = check_description_with_name_and_m3(
                            game_dir,
                            &d,
                            policy.m3_in_m2_catalog.as_deref(),
                        )?;
                        if !name.is_empty() {
                            d.map_name = name;
                        }
                        if d.foundation_checksum == 0 {
                            d.foundation_checksum = host.lobby().description().foundation_checksum;
                        }
                        d.parameters.options |= HOST_OBSERVER;
                        Ok(d)
                    }
                }) {
                Ok(mut d) => {
                    if policy.max_players > 0 && d.parameters.max_players > policy.max_players {
                        warn!(
                            "lobby: the owner's {} players held to the server's {}",
                            d.parameters.max_players, policy.max_players
                        );
                        d.parameters.max_players = policy.max_players;
                        let line =
                            format!("This server takes at most {} players.", policy.max_players);
                        host.chat_as_to(
                            SERVER_NAME,
                            ChatTo::Player(u16::from(from)),
                            line.as_bytes(),
                        );
                    }
                    if self.password(policy).is_empty() {
                        d.flags &= !FLAG_PASSWORD;
                    } else {
                        d.flags |= FLAG_PASSWORD;
                    }
                    info!(
                        "lobby: the owner's description: \"{}\", map {:?}, type {}, time limit {}, \
                         at most {} players",
                        mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(
                            &d.game_name
                        )),
                        String::from_utf8_lossy(&d.parameters.mesh),
                        d.parameters.game_type,
                        d.parameters.time_limit,
                        d.parameters.max_players
                    );
                    host.set_options(d);
                    true
                }
                Err(e) => {
                    warn!("lobby: the owner's description refused: {e}");
                    host.send_description_to(from);
                    false
                }
            },
            Ours::Boot { id } => {
                match u8::try_from(id) {
                    Ok(id) if id != 0 && id != from && host.topology().player(id).is_some() => {
                        info!("lobby: the owner boots player {id}");
                        host.boot(id);
                    }
                    _ => warn!("lobby: the owner can't boot player {id}"),
                }
                false
            }
            Ours::Lock { locked } => {
                info!(
                    "lobby: the owner {} the game",
                    if locked { "closes" } else { "opens" }
                );
                host.set_accepting(!locked);
                true
            }
            Ours::Password(p) => {
                let p = if p.is_empty() {
                    policy.password.clone()
                } else {
                    p
                };
                info!(
                    "lobby: the owner sets {}",
                    match (p.is_empty(), p == policy.password) {
                        (true, _) => "no password",
                        (false, true) => "the server's password",
                        (false, false) => "a password",
                    }
                );
                self.password = Some(p.clone());
                host.set_password(p);
                true
            }
            other => {
                warn!("lobby: the owner's {other:?} ignored");
                false
            }
        }
    }

    pub(crate) fn has_password(&self, policy: &Policy) -> bool {
        !self.password(policy).is_empty()
    }

    fn password<'a>(&'a self, policy: &'a Policy) -> &'a [u8] {
        self.password.as_deref().unwrap_or(&policy.password)
    }
}

pub(crate) fn check_description_with_name(
    game_dir: &Path,
    d: &GameDescription,
) -> Result<Vec<u8>, String> {
    check_description_with_name_and_m3(game_dir, d, None)
}

pub(crate) fn check_description_with_name_and_m3(
    game_dir: &Path,
    d: &GameDescription,
    m3_catalog: Option<&M3MapsetCatalog>,
) -> Result<Vec<u8>, String> {
    mandrake_net::lobby::check(d).map_err(|e| format!("{e:?}"))?;
    let m3_match = mandrake_session::m3_in_m2::check_m3_net_plugins(
        &d.plugins.0,
        m3_catalog.is_some(),
        m3_catalog,
    )
    .map_err(|refusal| refusal.join_notice_str())?;
    let mut plugins = d.plugins.clone();
    plugins.remove_gameplay_versions();
    plugins
        .0
        .retain(|p| !mandrake_session::m3_in_m2::is_m3_virtual_net_plugin(p));
    let names: Vec<String> = plugins
        .0
        .iter()
        .map(|p| mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&p.name)))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let files = engine_tag_files(game_dir, &refs);
    if !files.missing_plugins.is_empty() {
        return Err(format!(
            "the plugins {:?} aren't on the server",
            files.missing_plugins
        ));
    }
    let archives: Vec<Option<TagArchive>> = files
        .paths
        .iter()
        .map(|p| {
            std::fs::File::open(p)
                .ok()
                .and_then(|f| TagArchive::from_reader(Box::new(f)).ok())
        })
        .collect();
    let plugin_archives = &archives[archives.len() - plugins.0.len()..];
    let other: Vec<String> = plugins
        .0
        .iter()
        .zip(&names)
        .zip(plugin_archives)
        .filter(|((p, _), arch)| {
            arch.as_ref()
                .map(|a| u32::from_be_bytes(a.header().checksum))
                != Some(p.checksum)
        })
        .map(|((p, name), _)| format!("{name} ({:#010x})", p.checksum))
        .collect();
    if !other.is_empty() {
        return Err(format!(
            "the server's plugins {other:?} have other checksums"
        ));
    }
    let mesh = FourCC::new(d.parameters.mesh);
    if let mandrake_session::m3_in_m2::M3PluginMatch::Matched(mapset) = m3_match {
        let map_entry =
            mapset.maps.iter().find(|m| m.id == mesh).ok_or_else(|| {
                format!("the Myth III map {mesh} isn't in {}", mapset.display_name)
            })?;
        let encoded = mandrake_rec::mac_roman::encode(&map_entry.name);
        return Ok(until_nul_capped(&encoded, 63));
    }
    let mut found_entry_name: Option<Vec<u8>> = None;
    let mut found_tag_name: Option<Vec<u8>> = None;
    for archive in archives.iter().rev().flatten() {
        if found_entry_name.is_none()
            && let Some(entry) = archive.entry_tags().iter().find(|e| e.tag_id == mesh)
        {
            let name = entry_display_name(entry);
            if !name.is_empty() {
                found_entry_name = Some(name);
            }
        }
        if found_tag_name.is_none()
            && let Some(tag) = archive.find_tag_by_id(FourCC::new(*b"mesh"), mesh)
        {
            found_tag_name = Some(until_nul_capped(tag.name.as_bytes(), 63));
        }
    }
    if found_tag_name.is_some() {
        Ok(found_entry_name.or(found_tag_name).unwrap_or_default())
    } else {
        Err(format!("the map {mesh} isn't on the server"))
    }
}

pub fn check_description(game_dir: &Path, d: &GameDescription) -> Result<(), String> {
    check_description_with_name(game_dir, d).map(|_| ())
}

pub fn check_description_with_m3(
    game_dir: &Path,
    d: &GameDescription,
    m3_catalog: Option<&M3MapsetCatalog>,
) -> Result<(), String> {
    check_description_with_name_and_m3(game_dir, d, m3_catalog).map(|_| ())
}

fn entry_display_name(entry: &mandrake_tag::SBEntryTag) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&entry.display_name);
    buf.extend_from_slice(&entry.description);
    until_nul_capped(&buf, 63)
}

fn until_nul_capped(bytes: &[u8], max_len: usize) -> Vec<u8> {
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(bytes.len())
        .min(max_len);
    bytes[..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_net::endpoint::HostOptions;
    use mandrake_net::player_data::{JoinRequest, PlayerData};

    fn host() -> Host {
        let description = mandrake_session::net::host_description(
            &mandrake_session::Text(b"Dedicated".to_vec()),
            &mandrake_session::Text::default(),
            0,
        );
        Host::new(
            HostOptions {
                player: JoinRequest {
                    name: b"Dedicated".to_vec(),
                    password: Vec::new(),
                    player: PlayerData::new(b"Dedicated", b"Dedicated", [0; 8]),
                },
                password: Vec::new(),
                description,
            },
            1,
            0,
        )
    }

    #[test]
    fn the_first_of_ours_owns_the_game_and_its_leaving_ends_it() {
        let mut h = host();
        let mut o = Owner::default();
        o.hello(&mut h, 2, 1, true, GameKind::Myth2);
        o.hello(&mut h, 3, 1, true, GameKind::Myth2);
        assert_eq!(o.id(), Some(2));
        assert!(!o.left(3), "another of ours leaves: the game goes on");
        assert_eq!(o.id(), Some(2));
        assert!(o.left(2));
    }

    #[test]
    fn a_client_of_the_other_game_owns_no_lobby() {
        let mut h = host();
        let mut o = Owner::default();
        o.game(1, GameKind::Myth2);
        o.hello(&mut h, 1, 1, true, GameKind::Tfl);
        assert_eq!(o.id(), None, "a Myth II client in a TFL lobby");
        assert!(!o.left(1));
        o.game(2, GameKind::Tfl);
        o.hello(&mut h, 2, 1, true, GameKind::Tfl);
        assert_eq!(o.id(), Some(2));

        let mut o = Owner::default();
        o.game(1, GameKind::Tfl);
        o.hello(&mut h, 1, 1, true, GameKind::Myth2);
        assert_eq!(o.id(), None, "a TFL client in a Myth II lobby");
        o.hello(&mut h, 2, 1, true, GameKind::Myth2);
        assert_eq!(o.id(), Some(2), "no game named: believed");
    }

    #[test]
    fn no_one_takes_a_started_game() {
        let mut h = host();
        h.start(1);
        let mut o = Owner::default();
        o.hello(&mut h, 1, 1, false, GameKind::Myth2);
        assert_eq!(o.id(), None);
        o.hello(&mut h, 2, 1, true, GameKind::Myth2);
        assert_eq!(o.id(), Some(2));
    }

    fn policy() -> Policy {
        Policy {
            password: b"config".to_vec(),
            max_players: 4,
            kind: PolicyKind::Myth2,
            m3_in_m2_catalog: None,
        }
    }

    #[test]
    fn an_owners_empty_password_keeps_the_configs() {
        let mut h = host();
        let mut o = Owner::default();
        o.hello(&mut h, 1, 1, true, GameKind::Myth2);
        let dir = Path::new("/nonexistent");
        assert_eq!(o.password(&policy()), b"config", "none set: the config's");
        o.request(&mut h, dir, &policy(), 1, Ours::Password(Vec::new()));
        assert_eq!(o.password(&policy()), b"config");
        o.request(&mut h, dir, &policy(), 1, Ours::Password(b"mine".to_vec()));
        assert_eq!(o.password(&policy()), b"mine");
        o.request(
            &mut h,
            dir,
            &policy(),
            2,
            Ours::Password(b"theirs".to_vec()),
        );
        assert_eq!(o.password(&policy()), b"mine");
        let open = Policy {
            password: Vec::new(),
            ..policy()
        };
        let mut o = Owner::default();
        o.hello(&mut h, 1, 1, true, GameKind::Myth2);
        o.request(&mut h, dir, &open, 1, Ours::Password(Vec::new()));
        assert_eq!(o.password(&open), b"");
    }

    #[test]
    fn the_owners_boot_lowers_the_teammates_ready() {
        use mandrake_common::game_options::TEAMS;
        use mandrake_net::endpoint::Joiner;
        let mut h = host();
        let mut d = h.lobby().description().clone();
        d.parameters.options |= TEAMS;
        d.parameters.max_players = 8;
        h.set_description(d);
        let mut joiners: Vec<(u8, Joiner)> = Vec::new();
        let pump = |h: &mut Host, joiners: &mut Vec<(u8, Joiner)>, now: u64| {
            for (id, j) in joiners.iter_mut() {
                h.receive(*id, &j.take_outgoing());
            }
            h.poll(now);
            for (id, j) in joiners.iter_mut() {
                j.receive(&h.take_outgoing(*id));
                j.poll(now);
            }
        };
        pump(&mut h, &mut joiners, 0);
        for (n, name) in [b"Owner", b"Alpha", b"Gamma"].iter().enumerate() {
            let id = h.accept().unwrap();
            let request = JoinRequest {
                name: name.to_vec(),
                password: Vec::new(),
                player: PlayerData::new(*name, b"Team", [0; 8]),
            };
            joiners.push((id, Joiner::new(request, 0x1000 + u16::from(id), n as u64)));
            pump(&mut h, &mut joiners, 10 * n as u64 + 5);
        }
        let ids: Vec<u8> = joiners.iter().map(|(id, _)| *id).collect();
        let (owner, alpha, gamma) = (ids[0], ids[1], ids[2]);
        let mut o = Owner::default();
        o.hello(&mut h, owner, 1, true, GameKind::Myth2);
        assert!(joiners[2].1.team_button(Some(i32::from(alpha))));
        pump(&mut h, &mut joiners, 40);
        pump(&mut h, &mut joiners, 50);
        for j in joiners.iter_mut() {
            assert!(j.1.set_ready(true));
        }
        pump(&mut h, &mut joiners, 60);
        pump(&mut h, &mut joiners, 70);
        let ready = |h: &Host, id: u8| {
            h.local()
                .players()
                .iter()
                .find(|p| p.id == u16::from(id))
                .map(|p| p.data.ready)
        };
        assert_eq!(
            h.topology().player(gamma).unwrap().data.team,
            i32::from(alpha)
        );
        assert_eq!((ready(&h, owner), ready(&h, alpha)), (Some(1), Some(1)));
        o.request(
            &mut h,
            Path::new("/nonexistent"),
            &policy(),
            owner,
            Ours::Boot {
                id: u16::from(gamma),
            },
        );
        pump(&mut h, &mut joiners, 80);
        assert_eq!(ready(&h, gamma), None, "booted");
        assert_eq!(ready(&h, alpha), Some(0), "the booted player's teammate");
        assert_eq!(ready(&h, owner), Some(1), "in no team");
        assert_eq!(
            joiners[1]
                .1
                .players()
                .iter()
                .find(|p| p.id == u16::from(alpha))
                .unwrap()
                .data
                .ready,
            1,
            "nothing sent: Alpha keeps its own"
        );
    }

    #[test]
    fn check_description_decodes_mac_roman_plugin_names() {
        use mandrake_net::game_description::{GameParameters, PARAMETERS_SIZE, Plugin, PluginList};
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "mandrake-owner-macroman-{}-{stamp}",
            std::process::id()
        ));
        let downloads = base.join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();

        struct DownloadsReset(Option<std::path::PathBuf>);
        impl Drop for DownloadsReset {
            fn drop(&mut self) {
                mandrake_tag::tag_files::set_downloads_dir(self.0.take());
            }
        }
        let _reset = DownloadsReset(mandrake_tag::tag_files::downloads_dir());
        mandrake_tag::tag_files::set_downloads_dir(Some(downloads.clone()));

        let plugin_name = "Café Arena";
        let mac_roman_name = mandrake_rec::mac_roman::encode(plugin_name);
        assert_ne!(
            mac_roman_name.as_slice(),
            plugin_name.as_bytes(),
            "test fixture must exercise non-ASCII MacRoman bytes"
        );
        let checksum: u32 = 0x55aa_1234;
        let mut archive = vec![0u8; 128 + 64];
        archive[0x00..0x02].copy_from_slice(&1i16.to_be_bytes());
        archive[0x66..0x68].copy_from_slice(&1u16.to_be_bytes());
        archive[0x68..0x6c].copy_from_slice(&checksum.to_be_bytes());
        archive[0x70..0x74].copy_from_slice(&192u32.to_be_bytes());
        archive[0x7c..0x80].copy_from_slice(b"mth2");
        let entry = &mut archive[128..192];
        entry[0x04..0x0e].copy_from_slice(b"Cafe Mesh\0");
        entry[0x24..0x28].copy_from_slice(b"mesh");
        entry[0x28..0x2c].copy_from_slice(b"cafe");
        entry[0x2c..0x30].copy_from_slice(&192i32.to_be_bytes());
        entry[0x3c..0x40].copy_from_slice(b"mth2");
        let utf8_path = downloads.join(plugin_name);
        std::fs::write(&utf8_path, &archive).unwrap();

        let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
        params.mesh = *b"cafe";
        params.max_players = 4;
        params.version = u32::from(mandrake_net::player_data::GAMEPLAY_VERSION);
        params.plugin_count = 1;
        let desc = GameDescription {
            parameters: params,
            plugins: PluginList(vec![Plugin {
                checksum,
                name: mac_roman_name,
                url: Vec::new(),
            }]),
            foundation_checksum: 0,
            field_230: 0,
            flags: 0,
            player_count: 1,
            game_name: b"Match".to_vec(),
            map_name: b"Cafe Mesh".to_vec(),
        };

        let map_name = check_description_with_name(&base, &desc).unwrap();
        assert_eq!(map_name, b"Cafe Mesh");

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;

            std::fs::remove_file(&utf8_path).unwrap();
            let raw_path = downloads.join(OsString::from_vec(desc.plugins.0[0].name.clone()));
            match std::fs::write(&raw_path, &archive) {
                Ok(()) => {
                    let raw_map_name = check_description_with_name(&base, &desc).unwrap();
                    assert_eq!(raw_map_name, b"Cafe Mesh");
                }
                Err(err)
                    if err.kind() == std::io::ErrorKind::InvalidInput
                        || matches!(err.raw_os_error(), Some(22 | 84 | 92)) => {}
                Err(err) => panic!("failed writing raw MacRoman plugin filename: {err}"),
            }
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
