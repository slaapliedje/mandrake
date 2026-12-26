use crate::args::Args;
use mandrake_common::desktop::{DialogKind, pick_folder, show_message_dialog};
use mandrake_tag::tfl::Game;
use std::path::Path;

pub(crate) fn allows_native_dialogs(args: &Args) -> bool {
    !cfg!(test) && allows_native_dialogs_for_args(args)
}

fn allows_native_dialogs_for_args(args: &Args) -> bool {
    !args.is_headless() && args.session_script.is_empty() && args.rebuild_first.is_empty()
}

pub(crate) fn ensure_game_data(args: &mut Args) -> anyhow::Result<bool> {
    if !allows_native_dialogs(args) {
        return Ok(true);
    }

    let (game, tfl_dir) = crate::tfl_game::chosen_game(args);
    match game {
        Game::Myth2 => {
            if args.archive.is_file() {
                return Ok(true);
            }
            let prompt = "Myth II game data not found. Select your Myth II folder (the folder containing tags/):";
            loop {
                let Some(picked) = pick_folder(prompt, None) else {
                    return Ok(false);
                };
                let dir = Game::Myth2.normalize_game_dir(&picked);
                match Game::Myth2.validate_game_dir(Some(&dir)) {
                    mandrake_tag::tfl::game::FolderValidation::Valid { .. } => {
                        let archive = dir.join("tags").join("small install");
                        save_game_dir("myth2_data", &dir);
                        mandrake_common::data_dirs::set_from_settings(Some(dir), None);
                        args.archive = archive;
                        return Ok(true);
                    }
                    mandrake_tag::tfl::game::FolderValidation::Invalid { hint } => {
                        show_notice(
                            "Mandrake — Game Data Not Found",
                            &format!(
                                "{hint}.\nPlease select your Myth II: Soulblighter 1.8.5 folder."
                            ),
                        );
                    }
                    mandrake_tag::tfl::game::FolderValidation::Unconfigured => {
                        show_notice(
                            "Mandrake — Game Data Not Found",
                            "That folder does not contain tags/small install.\nPlease select your Myth II: Soulblighter folder.",
                        );
                    }
                }
            }
        }
        Game::Tfl => {
            let dir = tfl_dir.unwrap_or_else(mandrake_common::data_dirs::tfl_dir);
            if Game::detect(&dir) == Some(Game::Tfl) {
                return Ok(true);
            }
            let prompt = "Myth: The Fallen Lords game data not found. Select your Myth_TFL folder (containing tags/):";
            loop {
                let Some(picked) = pick_folder(prompt, None) else {
                    return Ok(false);
                };
                let dir = Game::Tfl.normalize_game_dir(&picked);
                if Game::Tfl.validate_game_dir(Some(&dir)).is_valid() {
                    save_game_dir("tfl_data", &dir);
                    mandrake_common::data_dirs::set_from_settings(None, Some(dir.clone()));
                    args.tfl_data = Some(dir);
                    return Ok(true);
                }
                show_notice(
                    "Mandrake — TFL Data Not Found",
                    "That folder does not contain Myth: The Fallen Lords tag archives (tags/*.gor).\nPlease select your Myth_TFL folder.",
                );
            }
        }
        Game::Myth3 => {
            let dir = tfl_dir.unwrap_or_else(mandrake_common::data_dirs::myth3_dir);
            if Game::detect(&dir) == Some(Game::Myth3) {
                return Ok(true);
            }
            let prompt = "Myth III game data not found. Select your Myth III folder (containing tags/small.tag):";
            loop {
                let Some(picked) = pick_folder(prompt, None) else {
                    return Ok(false);
                };
                let dir = Game::Myth3.normalize_game_dir(&picked);
                if Game::Myth3.validate_game_dir(Some(&dir)).is_valid() {
                    save_game_dir("myth3_data", &dir);
                    mandrake_common::data_dirs::set_myth3_from_settings(Some(dir.clone()));
                    args.m3_data = Some(dir);
                    return Ok(true);
                }
                show_notice(
                    "Mandrake — Myth III Data Not Found",
                    "That folder does not contain Myth III tag archives (tags/small.tag).\nPlease select your Myth III - The Wolf Age folder.",
                );
            }
        }
    }
}

fn save_game_dir(key: &str, dir: &Path) {
    let Some(conf_path) = crate::conf::in_use() else {
        return;
    };
    let value = crate::conf::Value::Str(dir.to_string_lossy().into_owned());
    if let Err(e) = crate::conf::set_values(&conf_path, &["game"], &[(key, value)]) {
        eprintln!(
            "settings: cannot save [game] {key} to {}: {e}",
            conf_path.display()
        );
    }
}

pub(crate) fn show_error_dialog(title: &str, message: &str) {
    if cfg!(test) {
        return;
    }
    show_message_dialog(title, message, DialogKind::Error);
}

fn show_notice(title: &str, message: &str) {
    if !cfg!(test) {
        show_message_dialog(title, message, DialogKind::Warning);
    }
    eprintln!("{title}: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::ScriptStep;
    use clap::Parser;
    use std::path::PathBuf;

    #[test]
    fn native_dialogs_suppressed_in_tests_and_non_interactive_modes() {
        let interactive = Args::parse_from(["mandrake"]);
        assert!(!allows_native_dialogs(&interactive));
        assert!(allows_native_dialogs_for_args(&interactive));

        let mut headless = interactive.clone();
        headless.headless = true;
        assert!(!allows_native_dialogs_for_args(&headless));

        let mut screenshot = interactive.clone();
        screenshot.screenshot = Some(PathBuf::from("out.png"));
        assert!(!allows_native_dialogs_for_args(&screenshot));

        let mut scripted = interactive.clone();
        scripted.session_script = vec![ScriptStep::FailNextLoad];
        assert!(!allows_native_dialogs_for_args(&scripted));

        let mut rebuild = interactive;
        rebuild.rebuild_first = vec!["01 willow creek".to_owned()];
        assert!(!allows_native_dialogs_for_args(&rebuild));

        show_error_dialog("Failed to load level", "test error");
    }
}
