use std::ffi::OsString;
use std::path::Path;

pub use mandrake_common::desktop::{
    ENV_LAUNCHED_BY_LAUNCHER, LaunchCommand, LaunchOutcome, quote_arg, resolve_mandrake_binary,
    resolve_mandrake_binary_from, run_mandrake_blocking, run_mandrake_blocking_with_env,
    truncate_stderr_tail,
};
use mandrake_tag::tfl::Game;

use crate::folders::game_cli_name;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec<'a> {
    pub binary: &'a Path,
    pub game: Game,
    pub game_dir: &'a Path,
    pub conf_path: &'a Path,
    pub plugin_args: &'a [String],
    pub extra_args: &'a str,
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
    let mut args: Vec<OsString> = Vec::with_capacity(6 + spec.plugin_args.len() + extra.len());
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
        }
        Game::Myth3 => {
            args.push(OsString::from("--m3-data"));
            args.push(spec.game_dir.as_os_str().to_owned());
        }
    }
    args.push(OsString::from("--conf"));
    args.push(spec.conf_path.as_os_str().to_owned());
    for item in spec.plugin_args {
        args.push(OsString::from(item));
    }
    for item in extra {
        args.push(OsString::from(item));
    }
    Ok(LaunchCommand {
        program: spec.binary.to_path_buf(),
        args,
    })
}

pub fn run_mandrake_from_launcher(cmd: &LaunchCommand) -> LaunchOutcome {
    run_mandrake_blocking_with_env(cmd, &[(ENV_LAUNCHED_BY_LAUNCHER, "1")])
}
