use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use mandrake_common::desktop::{
    ENV_LAUNCHED_BY_LAUNCHER, LaunchCommand, LaunchOutcome, quote_arg, resolve_ballistic_binary,
    resolve_ballistic_binary_from, resolve_mandrake_binary, resolve_mandrake_binary_from,
    resolve_server_binary, resolve_server_binary_from, run_mandrake_blocking,
    run_mandrake_blocking_with_env, spawn_detached_command, truncate_stderr_tail,
};
use mandrake_tag::tfl::Game;

use crate::folders::game_cli_name;
use crate::theme::LauncherTheme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec<'a> {
    pub binary: &'a Path,
    pub game: Game,
    pub game_dir: &'a Path,
    pub conf_path: &'a Path,
    pub plugin_args: &'a [String],
    pub extra_args: &'a str,
    pub session_args: &'a [OsString],
    pub experimental_m3_maps: bool,
    pub myth2_dir: Option<&'a Path>,
    pub myth3_dir: Option<&'a Path>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BallisticLaunchSpec<'a> {
    pub binary: &'a Path,
    pub game: Game,
    pub myth2_dir: Option<&'a Path>,
    pub myth3_dir: Option<&'a Path>,
    pub theme: LauncherTheme,
    pub plugin_path: Option<&'a Path>,
}

pub fn split_extra_args(raw: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some('"') => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    if let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        current.push(chars.next().unwrap_or(c));
                    } else {
                        current.push(c);
                    }
                } else {
                    current.push(c);
                }
            }
            Some(_) => {}
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                '\\' if !cfg!(windows) => {
                    in_token = true;
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    } else {
                        return Err("Trailing backslash in extra CLI arguments".to_owned());
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                other => {
                    in_token = true;
                    current.push(other);
                }
            },
        }
    }

    if let Some(q) = quote {
        return Err(format!("Unclosed {q} quote in extra CLI arguments"));
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

pub fn build_launch_command(spec: &LaunchSpec<'_>) -> Result<LaunchCommand, String> {
    let extra = split_extra_args(spec.extra_args)?;
    let mut args: Vec<OsString> =
        Vec::with_capacity(8 + spec.plugin_args.len() + extra.len() + spec.session_args.len());
    args.push(OsString::from("--game"));
    args.push(OsString::from(game_cli_name(spec.game)));
    match spec.game {
        Game::Myth2 => {
            args.push(OsString::from("--archive"));
            args.push(
                spec.game_dir
                    .join("tags")
                    .join("small install")
                    .into_os_string(),
            );
        }
        Game::Tfl => {
            args.push(OsString::from("--tfl-data"));
            args.push(spec.game_dir.as_os_str().to_owned());
            if let Some(m2_dir) = spec.myth2_dir {
                args.push(OsString::from("--archive"));
                args.push(m2_dir.join("tags").join("small install").into_os_string());
            }
        }
        Game::Myth3 => {
            args.push(OsString::from("--m3-data"));
            args.push(spec.game_dir.as_os_str().to_owned());
        }
    }
    args.push(OsString::from("--conf"));
    args.push(spec.conf_path.as_os_str().to_owned());
    if spec.game == Game::Myth2 && spec.experimental_m3_maps {
        args.push(OsString::from("--experimental-m3-maps"));
        if let Some(m3_dir) = spec.myth3_dir {
            args.push(OsString::from("--m3-data"));
            args.push(m3_dir.as_os_str().to_owned());
        }
    }
    for item in spec.plugin_args {
        args.push(OsString::from(item));
    }
    for item in extra {
        args.push(OsString::from(item));
    }
    for item in spec.session_args {
        args.push(item.clone());
    }
    Ok(LaunchCommand {
        program: spec.binary.to_path_buf(),
        args,
    })
}

pub fn build_ballistic_command(spec: &BallisticLaunchSpec<'_>) -> Result<LaunchCommand, String> {
    let game_arg = match spec.game {
        Game::Myth2 => "myth2",
        Game::Myth3 => "myth3",
        Game::Tfl => {
            return Err(
                "Mandrake Ballistic supports Myth II Studio and Myth III Editor".to_owned(),
            );
        }
    };
    let mut args = Vec::with_capacity(10);
    args.push(OsString::from("--game"));
    args.push(OsString::from(game_arg));
    if let Some(m2_dir) = spec.myth2_dir {
        args.push(OsString::from("--m2-data"));
        args.push(m2_dir.as_os_str().to_owned());
    }
    if let Some(m3_dir) = spec.myth3_dir {
        args.push(OsString::from("--m3-data"));
        args.push(m3_dir.as_os_str().to_owned());
    }
    args.push(OsString::from("--theme"));
    args.push(OsString::from(spec.theme.config_value()));
    if let Some(plugin) = spec.plugin_path {
        args.push(OsString::from("--plugin"));
        args.push(plugin.as_os_str().to_owned());
    }
    Ok(LaunchCommand {
        program: spec.binary.to_path_buf(),
        args,
    })
}

pub fn default_recordings_start_dir(game: Game, game_dir: &Path, config_dir: &Path) -> PathBuf {
    let candidates: Vec<PathBuf> = match game {
        Game::Myth2 => vec![game_dir.join("recordings")],
        Game::Tfl => vec![
            game_dir.join("tags").join("Local").join("RECO"),
            game_dir.join("tags").join("local").join("RECO"),
            config_dir.join("tfl").join("RECO"),
            game_dir.join("recordings"),
        ],
        Game::Myth3 => vec![
            game_dir.join("recordings"),
            config_dir.join("m3-recordings"),
        ],
    };
    for dir in candidates {
        if dir.is_dir() {
            return dir;
        }
    }
    game_dir.to_path_buf()
}

pub fn film_is_in_myth2_recordings(myth2_dir: &Path, film_path: &Path) -> bool {
    if film_path.file_name().is_none_or(|n| n.is_empty()) {
        return false;
    }
    let Some(parent) = film_path.parent() else {
        return false;
    };
    let expected = myth2_dir.join("recordings");
    if parent == expected {
        return true;
    }
    match (
        std::fs::canonicalize(parent),
        std::fs::canonicalize(&expected),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn build_replay_session_args(game: Game, game_dir: &Path, film_path: &Path) -> Vec<OsString> {
    let mut args = vec![OsString::from("--replay"), film_path.as_os_str().to_owned()];
    if game == Game::Myth2 && film_is_in_myth2_recordings(game_dir, film_path) {
        args.push(OsString::from("--session"));
    }
    args
}

pub fn build_join_server_session_args(port: u16, password: &str) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--join-lobby"),
        OsString::from(format!("127.0.0.1:{port}")),
    ];
    if !password.is_empty() {
        args.push(OsString::from("--net-password"));
        args.push(OsString::from(password));
    }
    args
}

pub fn run_mandrake_from_launcher(cmd: &LaunchCommand) -> LaunchOutcome {
    run_mandrake_blocking_with_env(cmd, &[(ENV_LAUNCHED_BY_LAUNCHER, "1")])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_ballistic_command_formats_m2_and_m3_and_rejects_tfl() {
        let m2_cmd = build_ballistic_command(&BallisticLaunchSpec {
            binary: Path::new("/opt/mandrake/mandrake-ballistic"),
            game: Game::Myth2,
            myth2_dir: Some(Path::new("/games/Myth II")),
            myth3_dir: Some(Path::new("/games/Myth III")),
            theme: LauncherTheme::Dark,
            plugin_path: Some(Path::new("/games/Myth II/plugins/Chimera")),
        })
        .expect("build m2 ballistic command");
        assert_eq!(
            m2_cmd.program,
            PathBuf::from("/opt/mandrake/mandrake-ballistic")
        );
        assert_eq!(
            m2_cmd.args,
            vec![
                OsString::from("--game"),
                OsString::from("myth2"),
                OsString::from("--m2-data"),
                OsString::from("/games/Myth II"),
                OsString::from("--m3-data"),
                OsString::from("/games/Myth III"),
                OsString::from("--theme"),
                OsString::from("dark"),
                OsString::from("--plugin"),
                OsString::from("/games/Myth II/plugins/Chimera"),
            ]
        );

        let m3_cmd = build_ballistic_command(&BallisticLaunchSpec {
            binary: Path::new("mandrake-ballistic"),
            game: Game::Myth3,
            myth2_dir: None,
            myth3_dir: Some(Path::new("/games/Myth3")),
            theme: LauncherTheme::Light,
            plugin_path: None,
        })
        .expect("build m3 ballistic command");
        assert_eq!(
            m3_cmd.args,
            vec![
                OsString::from("--game"),
                OsString::from("myth3"),
                OsString::from("--m3-data"),
                OsString::from("/games/Myth3"),
                OsString::from("--theme"),
                OsString::from("light"),
            ]
        );

        let err = build_ballistic_command(&BallisticLaunchSpec {
            binary: Path::new("mandrake-ballistic"),
            game: Game::Tfl,
            myth2_dir: None,
            myth3_dir: None,
            theme: LauncherTheme::System,
            plugin_path: None,
        })
        .expect_err("TFL rejected");
        assert!(err.contains("Myth II Studio"));
        assert!(err.contains("Myth III Editor"));
    }

    #[test]
    fn build_launch_command_appends_one_off_session_args_without_touching_extra_args() {
        let persistent_extra = "--vsync on";
        let plugin_args = vec!["--no-local".to_owned()];
        let join_session = vec![
            OsString::from("--net-join"),
            OsString::from("play.example.com:3456"),
        ];
        let cmd = build_launch_command(&LaunchSpec {
            binary: Path::new("/opt/mandrake/mandrake"),
            game: Game::Myth2,
            game_dir: Path::new("/games/myth2"),
            conf_path: Path::new("/cfg/mandrake.toml"),
            plugin_args: &plugin_args,
            extra_args: persistent_extra,
            session_args: &join_session,
            experimental_m3_maps: false,
            myth2_dir: None,
            myth3_dir: None,
        })
        .expect("build launch command");
        assert_eq!(persistent_extra, "--vsync on");
        let argv: Vec<String> = cmd
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &argv[argv.len() - 5..],
            &[
                "--no-local",
                "--vsync",
                "on",
                "--net-join",
                "play.example.com:3456"
            ]
        );
    }

    #[test]
    fn build_launch_command_passes_myth2_archive_for_tfl_when_myth2_dir_is_set() {
        let with_m2 = build_launch_command(&LaunchSpec {
            binary: Path::new("/opt/mandrake/mandrake"),
            game: Game::Tfl,
            game_dir: Path::new("/games/tfl"),
            conf_path: Path::new("/cfg/mandrake.custom.toml"),
            plugin_args: &[],
            extra_args: "",
            session_args: &[],
            experimental_m3_maps: false,
            myth2_dir: Some(Path::new("/games/myth2")),
            myth3_dir: None,
        })
        .expect("build tfl launch command with myth2_dir");
        assert_eq!(
            with_m2.args,
            vec![
                OsString::from("--game"),
                OsString::from("tfl"),
                OsString::from("--tfl-data"),
                OsString::from("/games/tfl"),
                OsString::from("--archive"),
                Path::new("/games/myth2")
                    .join("tags")
                    .join("small install")
                    .into_os_string(),
                OsString::from("--conf"),
                OsString::from("/cfg/mandrake.custom.toml"),
            ]
        );

        let without_m2 = build_launch_command(&LaunchSpec {
            binary: Path::new("/opt/mandrake/mandrake"),
            game: Game::Tfl,
            game_dir: Path::new("/games/tfl"),
            conf_path: Path::new("/cfg/mandrake.custom.toml"),
            plugin_args: &[],
            extra_args: "",
            session_args: &[],
            experimental_m3_maps: false,
            myth2_dir: None,
            myth3_dir: None,
        })
        .expect("build tfl launch command without myth2_dir");
        assert_eq!(
            without_m2.args,
            vec![
                OsString::from("--game"),
                OsString::from("tfl"),
                OsString::from("--tfl-data"),
                OsString::from("/games/tfl"),
                OsString::from("--conf"),
                OsString::from("/cfg/mandrake.custom.toml"),
            ]
        );
    }

    #[test]
    fn replay_helpers_pick_recordings_dirs_and_scope_session_flag_to_myth2_recordings() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-replay-helpers-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = dir.join("cfg");
        let m2 = dir.join("myth2");
        let tfl = dir.join("tfl");
        let m3 = dir.join("m3");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&m2).unwrap();
        std::fs::create_dir_all(&tfl).unwrap();
        std::fs::create_dir_all(&m3).unwrap();

        assert_eq!(default_recordings_start_dir(Game::Myth2, &m2, &cfg), m2);
        std::fs::create_dir_all(m2.join("recordings")).unwrap();
        assert_eq!(
            default_recordings_start_dir(Game::Myth2, &m2, &cfg),
            m2.join("recordings")
        );

        assert_eq!(default_recordings_start_dir(Game::Tfl, &tfl, &cfg), tfl);
        std::fs::create_dir_all(tfl.join("tags/Local/RECO")).unwrap();
        assert_eq!(
            default_recordings_start_dir(Game::Tfl, &tfl, &cfg),
            tfl.join("tags/Local/RECO")
        );

        assert_eq!(default_recordings_start_dir(Game::Myth3, &m3, &cfg), m3);
        std::fs::create_dir_all(cfg.join("m3-recordings")).unwrap();
        assert_eq!(
            default_recordings_start_dir(Game::Myth3, &m3, &cfg),
            cfg.join("m3-recordings")
        );

        let m2_in_folder = m2.join("recordings").join("Last Recording");
        assert_eq!(
            build_replay_session_args(Game::Myth2, &m2, &m2_in_folder),
            vec![
                OsString::from("--replay"),
                m2_in_folder.into_os_string(),
                OsString::from("--session"),
            ]
        );

        let m2_external = dir.join("Downloads").join("match.m2rec");
        assert_eq!(
            build_replay_session_args(Game::Myth2, &m2, &m2_external),
            vec![OsString::from("--replay"), m2_external.into_os_string(),]
        );

        let tfl_film = tfl.join("tags/Local/RECO/LAST RECORDING");
        assert_eq!(
            build_replay_session_args(Game::Tfl, &tfl, &tfl_film),
            vec![OsString::from("--replay"), tfl_film.into_os_string()]
        );

        let m3_film = cfg.join("m3-recordings").join("wolf.rec");
        assert_eq!(
            build_replay_session_args(Game::Myth3, &m3, &m3_film),
            vec![OsString::from("--replay"), m3_film.into_os_string()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_join_server_session_args_formats_loopback_and_optional_password() {
        let open = build_join_server_session_args(3453, "");
        assert_eq!(
            open,
            vec![
                OsString::from("--join-lobby"),
                OsString::from("127.0.0.1:3453"),
            ]
        );

        let locked = build_join_server_session_args(4000, "secret pw");
        assert_eq!(
            locked,
            vec![
                OsString::from("--join-lobby"),
                OsString::from("127.0.0.1:4000"),
                OsString::from("--net-password"),
                OsString::from("secret pw"),
            ]
        );

        let persistent_extra = "--vsync on";
        let cmd = build_launch_command(&LaunchSpec {
            binary: Path::new("/opt/mandrake/mandrake"),
            game: Game::Myth2,
            game_dir: Path::new("/games/myth2"),
            conf_path: Path::new("/cfg/mandrake.toml"),
            plugin_args: &[],
            extra_args: persistent_extra,
            session_args: &locked,
            experimental_m3_maps: false,
            myth2_dir: None,
            myth3_dir: None,
        })
        .expect("build join server command");
        assert_eq!(persistent_extra, "--vsync on");
        let argv: Vec<String> = cmd
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &argv[argv.len() - 6..],
            &[
                "--vsync",
                "on",
                "--join-lobby",
                "127.0.0.1:4000",
                "--net-password",
                "secret pw",
            ]
        );
    }
}
