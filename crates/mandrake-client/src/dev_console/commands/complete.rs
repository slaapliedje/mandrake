use super::exec::BUILTIN_COMMANDS;
use crate::dev_console::{ConsoleSeverity, DevConsole};

fn cvar_completion_choices(console: &DevConsole, name: &str) -> Option<&'static [&'static str]> {
    let entry = console.registry.get(name)?;
    entry
        .value
        .choices()
        .or_else(|| entry.meta.bounds.completion_choices())
}

pub fn complete_input(console: &mut DevConsole) {
    let cursor = console.cursor.min(console.input.len());
    let before = &console.input[..cursor];
    let after = &console.input[cursor..];

    let trailing_space = before.ends_with(char::is_whitespace);
    let parts: Vec<&str> = before.split_whitespace().collect();

    let (token_start, candidates): (usize, Vec<String>) = if parts.is_empty() {
        let mut all: Vec<String> = BUILTIN_COMMANDS
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect();
        all.extend(console.registry.names().map(str::to_owned));
        all.sort();
        (cursor, all)
    } else if parts.len() == 1 && !trailing_space {
        let prefix = parts[0].to_ascii_lowercase();
        let start = before.len() - parts[0].len();
        let mut matches: Vec<String> = BUILTIN_COMMANDS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| name.starts_with(&prefix))
            .map(str::to_owned)
            .collect();
        matches.extend(
            console
                .registry
                .names()
                .filter(|name| name.to_ascii_lowercase().starts_with(&prefix))
                .map(str::to_owned),
        );
        matches.sort();
        matches.dedup();
        (start, matches)
    } else {
        let first = parts[0].to_ascii_lowercase();
        let (arg_index, current_word, word_start) = if trailing_space {
            (parts.len(), "", cursor)
        } else {
            let w = *parts.last().unwrap_or(&"");
            (parts.len() - 1, w, before.len() - w.len())
        };
        let lower_word = current_word.to_ascii_lowercase();

        let matches: Vec<String> = match (first.as_str(), arg_index) {
            ("help", 1) => {
                let mut m: Vec<String> = BUILTIN_COMMANDS
                    .iter()
                    .map(|(n, _)| *n)
                    .filter(|n| n.starts_with(&lower_word))
                    .map(str::to_owned)
                    .collect();
                m.extend(
                    console
                        .registry
                        .names()
                        .filter(|n| n.to_ascii_lowercase().starts_with(&lower_word))
                        .map(str::to_owned),
                );
                m.sort();
                m.dedup();
                m
            }
            ("get" | "set" | "toggle" | "list", 1) => console
                .registry
                .names()
                .filter(|n| n.to_ascii_lowercase().starts_with(&lower_word))
                .map(str::to_owned)
                .collect(),
            ("reset", 1) => {
                let mut m: Vec<String> = console
                    .registry
                    .names()
                    .filter(|n| n.to_ascii_lowercase().starts_with(&lower_word))
                    .map(str::to_owned)
                    .collect();
                if "all".starts_with(&lower_word) {
                    m.push("all".to_owned());
                    m.sort();
                }
                m
            }
            ("plugins.registry", 1) => ["auto", "refresh", "status", "url"]
                .into_iter()
                .filter(|sub| sub.starts_with(&lower_word))
                .map(str::to_owned)
                .collect(),
            ("plugins.peer_uploads", 1) => ["off", "on", "status"]
                .into_iter()
                .filter(|sub| sub.starts_with(&lower_word))
                .map(str::to_owned)
                .collect(),
            ("plugins.registry", 2)
                if parts.get(1).is_some_and(|p| p.eq_ignore_ascii_case("auto")) =>
            {
                ["off", "on"]
                    .into_iter()
                    .filter(|v| v.starts_with(&lower_word))
                    .map(str::to_owned)
                    .collect()
            }
            ("set", 2) => {
                let cvar_name = parts.get(1).map(|s| s.to_ascii_lowercase());
                cvar_name
                    .and_then(|n| cvar_completion_choices(console, &n))
                    .map(|choices| {
                        choices
                            .iter()
                            .filter(|c| c.to_ascii_lowercase().starts_with(&lower_word))
                            .map(|c| (*c).to_owned())
                            .collect()
                    })
                    .unwrap_or_default()
            }
            (cvar_name, 1) => cvar_completion_choices(console, cvar_name)
                .map(|choices| {
                    choices
                        .iter()
                        .filter(|c| c.to_ascii_lowercase().starts_with(&lower_word))
                        .map(|c| (*c).to_owned())
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        (word_start, matches)
    };

    if candidates.is_empty() {
        return;
    }

    if candidates.len() == 1 {
        let mut replacement = candidates[0].clone();
        if after.is_empty() || !after.starts_with(char::is_whitespace) {
            replacement.push(' ');
        }
        let new_input = format!("{}{}{}", &console.input[..token_start], replacement, after);
        console.cursor = token_start + replacement.len();
        console.input = new_input;
        console.bump_revision();
        return;
    }

    let prefix = longest_common_prefix(&candidates);
    let current_slice = &console.input[token_start..cursor];
    if prefix.len() > current_slice.len() {
        let new_input = format!("{}{}{}", &console.input[..token_start], prefix, after);
        console.cursor = token_start + prefix.len();
        console.input = new_input;
        console.bump_revision();
    }

    console.log(ConsoleSeverity::Info, candidates.join("  "));
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix = first.as_str();
    for item in &items[1..] {
        let common = prefix
            .char_indices()
            .zip(item.chars())
            .take_while(|((_, a), b)| a.eq_ignore_ascii_case(b))
            .last()
            .map_or(0, |((idx, ch), _)| idx + ch.len_utf8());
        prefix = &prefix[..common];
        if prefix.is_empty() {
            break;
        }
    }
    prefix.to_owned()
}
