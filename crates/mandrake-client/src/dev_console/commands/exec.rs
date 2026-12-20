use super::preset_dump::cmd_preset_dump;
use super::{DevConsoleHost, SyncHealth};
use crate::dev_console::cvar::CvarValue;
use crate::dev_console::{ConsoleSeverity, DevConsole};

pub const BUILTIN_COMMANDS: &[(&str, &str)] = &[
    (
        "help",
        "help [cmd_or_cvar] — list commands or describe a command/cvar",
    ),
    ("list", "list [prefix] — list cvars and current values"),
    (
        "find",
        "find <substring> — search cvars by name or description",
    ),
    ("get", "get <cvar> — print cvar value, default, and bounds"),
    (
        "set",
        "set <cvar> <value> — set a cvar (or just '<cvar> <value>')",
    ),
    (
        "toggle",
        "toggle <cvar> — flip a bool or cycle an enum cvar",
    ),
    ("reset", "reset <cvar|all> — restore startup/default value"),
    ("save", "save — persist modified settings to mandrake.toml"),
    (
        "preset.dump",
        "preset.dump — print a *.preset.toml snippet for current map overrides",
    ),
    (
        "stats",
        "stats — print active game, map, tick, speed, FPS, and resolution",
    ),
    (
        "stream.stats",
        "stream.stats — print async asset streaming queue and GPU upload telemetry",
    ),
    (
        "plugins",
        "plugins — list active loaded plugins and checksums",
    ),
    (
        "plugins.reload",
        "plugins.reload — rescan plugins/ and remount plugin catalog in menus",
    ),
    (
        "plugins.registry",
        "plugins.registry [status|url <URL>|auto on|off|refresh] — view or update plugin auto-fetch settings",
    ),
    (
        "plugins.peer_uploads",
        "plugins.peer_uploads [status|on|off] — view or toggle sharing active lobby plugins with peers",
    ),
    (
        "invite.link",
        "invite.link <host[:port]> <room> — print shareable HTTPS and mandrake:// invite links",
    ),
    (
        "invite.join",
        "invite.join <mandrake://...> — validate an invite URL and join in menus (or show join target)",
    ),
    (
        "sync_status",
        "sync_status — print deterministic sync health",
    ),
    ("clear", "clear — clear console output log"),
];

pub fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\' && q == '"' {
                    match chars.next() {
                        Some('n') => current.push('\n'),
                        Some('t') => current.push('\t'),
                        Some(escaped) => current.push(escaped),
                        None => return Err("unterminated escape sequence".to_owned()),
                    }
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '\\' => {
                    in_token = true;
                    match chars.next() {
                        Some(escaped) => current.push(escaped),
                        None => current.push('\\'),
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
        return Err(format!("unterminated quote ({q})"));
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

pub fn execute_line(console: &mut DevConsole, line: &str, host: &mut dyn DevConsoleHost) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }

    let tokens = match tokenize(trimmed) {
        Ok(t) => t,
        Err(e) => {
            console.log(ConsoleSeverity::Error, format!("parse error: {e}"));
            return;
        }
    };
    if tokens.is_empty() {
        return;
    }

    let cmd = tokens[0].to_ascii_lowercase();
    let args = &tokens[1..];

    match cmd.as_str() {
        "help" => cmd_help(console, args),
        "list" => cmd_list(console, args),
        "find" => cmd_find(console, args),
        "get" => cmd_get(console, args),
        "set" => cmd_set(console, args, host),
        "toggle" => cmd_toggle(console, args, host),
        "reset" => cmd_reset(console, args, host),
        "save" => cmd_save(console, host),
        "preset.dump" => cmd_preset_dump(console, host),
        "stats" => cmd_stats(console, host),
        "stream.stats" => cmd_stream_stats(console, host),
        "plugins" => cmd_plugins(console, host),
        "plugins.reload" => cmd_plugins_reload(console, host),
        "plugins.registry" => cmd_plugins_registry(console, args, host),
        "plugins.peer_uploads" => cmd_plugins_peer_uploads(console, args, host),
        "invite.link" => cmd_invite_link(console, args),
        "invite.join" => cmd_invite_join(console, args, host),
        "sync_status" => cmd_sync_status(console, host),
        "clear" => console.clear_output(),
        other => {
            if console.registry.get(other).is_some() {
                if args.is_empty() {
                    print_cvar_detail(console, other);
                } else {
                    let joined = args.join(" ");
                    apply_cvar_str(console, other, &joined, host);
                }
            } else {
                console.log(
                    ConsoleSeverity::Error,
                    format!("unknown command or cvar '{other}'. Type 'help' or 'list'."),
                );
            }
        }
    }
}

fn cmd_help(console: &mut DevConsole, args: &[String]) {
    if let Some(target) = args.first() {
        let lower = target.to_ascii_lowercase();
        if let Some((_, desc)) = BUILTIN_COMMANDS.iter().find(|(name, _)| *name == lower) {
            console.log(ConsoleSeverity::Info, (*desc).to_owned());
            return;
        }
        if console.registry.get(&lower).is_some() {
            print_cvar_detail(console, &lower);
            return;
        }
        console.log(
            ConsoleSeverity::Warn,
            format!("no command or cvar named '{target}'"),
        );
        return;
    }

    console.log(ConsoleSeverity::Success, "Commands:".to_owned());
    for (_, desc) in BUILTIN_COMMANDS {
        console.log(ConsoleSeverity::Info, format!("  {desc}"));
    }
    console.log(
        ConsoleSeverity::Info,
        "Tip: '<cvar>' prints its value, '<cvar> <val>' sets it, Tab autocompletes.".to_owned(),
    );
}

fn cmd_list(console: &mut DevConsole, args: &[String]) {
    let prefix = args.first().map_or("", String::as_str);
    let lines: Vec<String> = console
        .registry
        .matching_prefix(prefix)
        .into_iter()
        .map(|entry| {
            let mark = if entry.modified { "*" } else { " " };
            format!("{mark} {:<28} = {}", entry.meta.name, entry.value)
        })
        .collect();
    if lines.is_empty() {
        console.log(
            ConsoleSeverity::Warn,
            format!("no cvars matching prefix '{prefix}'"),
        );
        return;
    }
    for line in lines {
        console.log(ConsoleSeverity::Info, line);
    }
}

fn cmd_find(console: &mut DevConsole, args: &[String]) {
    let Some(needle) = args.first() else {
        console.log(ConsoleSeverity::Warn, "usage: find <substring>".to_owned());
        return;
    };
    let lines: Vec<String> = console
        .registry
        .find(needle)
        .into_iter()
        .map(|entry| {
            format!(
                "  {:<28} = {:<10}  {}",
                entry.meta.name, entry.value, entry.meta.description
            )
        })
        .collect();
    if lines.is_empty() {
        console.log(
            ConsoleSeverity::Warn,
            format!("no cvars matching '{needle}'"),
        );
        return;
    }
    for line in lines {
        console.log(ConsoleSeverity::Info, line);
    }
}

fn cmd_get(console: &mut DevConsole, args: &[String]) {
    let Some(name) = args.first() else {
        console.log(ConsoleSeverity::Warn, "usage: get <cvar>".to_owned());
        return;
    };
    let lower = name.to_ascii_lowercase();
    print_cvar_detail(console, &lower);
}

fn print_cvar_detail(console: &mut DevConsole, name: &str) {
    let Some(entry) = console.registry.get(name) else {
        console.log(ConsoleSeverity::Error, format!("unknown cvar '{name}'"));
        return;
    };
    let bounds = entry.meta.bounds.describe();
    let bounds_part = if bounds.is_empty() {
        String::new()
    } else {
        format!(", range: {bounds}")
    };
    let line = format!(
        "{} = {} (default: {}{bounds_part})",
        entry.meta.name, entry.value, entry.meta.default
    );
    let desc = format!("  {}", entry.meta.description);
    console.log(ConsoleSeverity::Info, line);
    console.log(ConsoleSeverity::Info, desc);
}

fn cmd_set(console: &mut DevConsole, args: &[String], host: &mut dyn DevConsoleHost) {
    if args.len() < 2 {
        console.log(
            ConsoleSeverity::Warn,
            "usage: set <cvar> <value>".to_owned(),
        );
        return;
    }
    let name = args[0].to_ascii_lowercase();
    let raw = args[1..].join(" ");
    apply_cvar_str(console, &name, &raw, host);
}

fn apply_cvar_str(console: &mut DevConsole, name: &str, raw: &str, host: &mut dyn DevConsoleHost) {
    let prev = console
        .registry
        .get(name)
        .map(|e| (e.value.clone(), e.modified));
    let parsed = match console.registry.set_from_str(name, raw) {
        Ok(v) => v,
        Err(e) => {
            console.log(ConsoleSeverity::Error, e);
            return;
        }
    };
    match host.apply_cvar(name, &parsed) {
        Ok(note) => {
            let final_val = console
                .registry
                .value(name)
                .cloned()
                .unwrap_or_else(|| parsed.clone());
            let suffix = match note {
                Some(n) if !n.is_empty() => format!(" [{n}]"),
                _ => String::new(),
            };
            console.log(
                ConsoleSeverity::Success,
                format!("{name} = {final_val}{suffix}"),
            );
        }
        Err(e) => {
            if let Some((old_val, old_mod)) = prev {
                let _ = console.registry.set_value(name, old_val);
                if !old_mod {
                    let _ = console.registry.reset(name);
                }
            }
            console.log(ConsoleSeverity::Error, format!("{name}: {e}"));
        }
    }
}

fn cmd_toggle(console: &mut DevConsole, args: &[String], host: &mut dyn DevConsoleHost) {
    let Some(name) = args.first() else {
        console.log(ConsoleSeverity::Warn, "usage: toggle <cvar>".to_owned());
        return;
    };
    let lower = name.to_ascii_lowercase();
    let prev = console
        .registry
        .get(&lower)
        .map(|e| (e.value.clone(), e.modified));
    let next = match console.registry.toggle(&lower) {
        Ok(v) => v,
        Err(e) => {
            console.log(ConsoleSeverity::Error, e);
            return;
        }
    };
    match host.apply_cvar(&lower, &next) {
        Ok(note) => {
            let final_val = console
                .registry
                .value(&lower)
                .cloned()
                .unwrap_or_else(|| next.clone());
            let suffix = match note {
                Some(n) if !n.is_empty() => format!(" [{n}]"),
                _ => String::new(),
            };
            console.log(
                ConsoleSeverity::Success,
                format!("{lower} = {final_val}{suffix}"),
            );
        }
        Err(e) => {
            if let Some((old_val, old_mod)) = prev {
                let _ = console.registry.set_value(&lower, old_val);
                if !old_mod {
                    let _ = console.registry.reset(&lower);
                }
            }
            console.log(ConsoleSeverity::Error, format!("{lower}: {e}"));
        }
    }
}

fn cmd_reset(console: &mut DevConsole, args: &[String], host: &mut dyn DevConsoleHost) {
    let Some(target) = args.first() else {
        console.log(ConsoleSeverity::Warn, "usage: reset <cvar|all>".to_owned());
        return;
    };
    let lower = target.to_ascii_lowercase();
    if lower == "all" {
        let changed = console.registry.reset_all();
        if changed.is_empty() {
            console.log(
                ConsoleSeverity::Info,
                "all cvars are already at their defaults".to_owned(),
            );
            return;
        }
        for (name, val) in changed {
            match host.apply_cvar(name, &val) {
                Ok(note) => {
                    let suffix = match note {
                        Some(n) if !n.is_empty() => format!(" [{n}]"),
                        _ => String::new(),
                    };
                    console.log(ConsoleSeverity::Success, format!("{name} = {val}{suffix}"));
                }
                Err(e) => {
                    console.log(ConsoleSeverity::Error, format!("{name}: {e}"));
                }
            }
        }
        return;
    }
    match console.registry.reset(&lower) {
        Ok(val) => match host.apply_cvar(&lower, &val) {
            Ok(note) => {
                let suffix = match note {
                    Some(n) if !n.is_empty() => format!(" [{n}]"),
                    _ => String::new(),
                };
                console.log(
                    ConsoleSeverity::Success,
                    format!("{lower} = {val} (reset){suffix}"),
                );
            }
            Err(e) => console.log(ConsoleSeverity::Error, format!("{lower}: {e}")),
        },
        Err(e) => console.log(ConsoleSeverity::Error, e),
    }
}

fn cmd_save(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = host;
        console.log(
            ConsoleSeverity::Warn,
            "save is unavailable in the browser build (no local config file)".to_owned(),
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = host.save_path() else {
            console.log(
                ConsoleSeverity::Warn,
                "no active settings file path to save to".to_owned(),
            );
            return;
        };
        if let Some(shipped) = mandrake_conf::shipped_preset_for_path(&path) {
            console.log(
                ConsoleSeverity::Error,
                format!(
                    "cannot save to read-only shipped preset `{}` ({}); clone a custom preset in Mandrake Launcher or launch without --conf to save to mandrake.toml",
                    shipped.label(),
                    path.display()
                ),
            );
            return;
        }
        let mut saved_keys = Vec::new();
        let res = crate::conf::patch_file(&path, |text| {
            let (patched, keys) = console.registry.patch_toml_text(text)?;
            saved_keys = keys;
            Ok(patched)
        });
        match res {
            Ok(()) => {
                if saved_keys.is_empty() {
                    console.log(
                        ConsoleSeverity::Info,
                        "no modified config-backed cvars to save".to_owned(),
                    );
                } else {
                    console.registry.clear_modified_saved();
                    console.log(
                        ConsoleSeverity::Success,
                        format!(
                            "saved {} setting(s) to {}:",
                            saved_keys.len(),
                            path.display()
                        ),
                    );
                    for key in saved_keys {
                        console.log(ConsoleSeverity::Info, format!("  {key}"));
                    }
                }
            }
            Err(e) => {
                console.log(
                    ConsoleSeverity::Error,
                    format!("failed to save {}: {e}", path.display()),
                );
            }
        }
    }
}

fn cmd_stats(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    let s = host.stats();
    console.log(
        ConsoleSeverity::Success,
        format!(
            "{} | map: {} ({}) | tick: {} | speed: {}",
            s.game, s.map_id, s.map_name, s.tick, s.game_speed
        ),
    );
    let fps_str = if s.fps > 0.0 {
        format!("{:.1} fps ({:.2} ms)", s.fps, s.frame_ms)
    } else if s.frame_ms > 0.0 {
        format!("{:.2} ms", s.frame_ms)
    } else {
        "-- fps".to_owned()
    };
    console.log(
        ConsoleSeverity::Info,
        format!(
            "  render: {}x{} (scene {}x{}) | {fps_str}",
            s.resolution.0, s.resolution.1, s.scene_resolution.0, s.scene_resolution.1
        ),
    );
    let frame_budget_enabled = s.frame_budget_enabled
        || console
            .registry
            .value("display.frame_budget")
            .and_then(CvarValue::as_bool)
            .unwrap_or(false);
    if let Some(detail) = s.frame_budget_detail {
        console.log(ConsoleSeverity::Info, format!("  frame budget: {detail}"));
    } else if frame_budget_enabled {
        console.log(
            ConsoleSeverity::Info,
            format!(
                "  frame budget: active (target 4.00 ms / 240 fps; current {:.2} ms)",
                s.frame_ms
            ),
        );
    }
    let st = host.stream_stats();
    console.log(
        ConsoleSeverity::Info,
        format!(
            "  {}",
            crate::asset_stream::AssetStreamer::format_stats_line(
                &st.stats,
                st.enabled,
                st.budget_mb,
            )
        ),
    );
}

fn cmd_stream_stats(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    let st = host.stream_stats();
    console.log(
        ConsoleSeverity::Success,
        crate::asset_stream::AssetStreamer::format_stats_line(&st.stats, st.enabled, st.budget_mb),
    );
}

fn cmd_plugins(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    let plugins = host.plugins();
    if plugins.is_empty() {
        console.log(ConsoleSeverity::Info, "no active plugins loaded".to_owned());
        return;
    }
    console.log(
        ConsoleSeverity::Success,
        format!("active plugins ({}):", plugins.len()),
    );
    for p in plugins {
        console.log(
            ConsoleSeverity::Info,
            format!("  {}  (checksum: 0x{:08x})", p.name, p.checksum),
        );
    }
}

fn cmd_plugins_reload(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    match host.reload_plugins() {
        Ok(msg) => console.log(ConsoleSeverity::Success, msg),
        Err(err) => console.log(ConsoleSeverity::Error, err),
    }
}

fn cmd_plugins_registry(console: &mut DevConsole, args: &[String], host: &mut dyn DevConsoleHost) {
    match host.plugin_registry_command(args) {
        Ok(msg) => console.log(ConsoleSeverity::Info, msg),
        Err(err) => console.log(ConsoleSeverity::Error, err),
    }
}

fn cmd_plugins_peer_uploads(
    console: &mut DevConsole,
    args: &[String],
    host: &mut dyn DevConsoleHost,
) {
    match host.plugin_peer_uploads_command(args) {
        Ok(msg) => console.log(ConsoleSeverity::Info, msg),
        Err(err) => console.log(ConsoleSeverity::Error, err),
    }
}

fn cmd_invite_link(console: &mut DevConsole, args: &[String]) {
    if args.len() != 2 {
        console.log(
            ConsoleSeverity::Warn,
            "usage: invite.link <host[:port]> <room>".to_owned(),
        );
        return;
    }
    match crate::invite::format_console_invite_links(&args[0], &args[1]) {
        Ok(msg) => {
            for line in msg.lines() {
                console.log(ConsoleSeverity::Success, line.to_owned());
            }
        }
        Err(err) => console.log(ConsoleSeverity::Error, err),
    }
}

fn cmd_invite_join(console: &mut DevConsole, args: &[String], host: &mut dyn DevConsoleHost) {
    let Some(raw) = args.first().filter(|_| args.len() == 1) else {
        console.log(
            ConsoleSeverity::Warn,
            "usage: invite.join <mandrake://...>".to_owned(),
        );
        return;
    };
    let target = match mandrake_conf::InviteTarget::parse(raw.trim()) {
        Ok(t) => t,
        Err(err) => {
            console.log(ConsoleSeverity::Error, format!("invalid invite URL: {err}"));
            return;
        }
    };
    match host.invite_join(&target) {
        Ok(msg) => console.log(ConsoleSeverity::Success, msg),
        Err(err) => console.log(ConsoleSeverity::Error, err),
    }
}

fn cmd_sync_status(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    match host.sync_status() {
        SyncHealth::Ok { tick } => {
            console.log(
                ConsoleSeverity::Success,
                format!("sync_status: OK (tick {tick})"),
            );
        }
        SyncHealth::OutOfSync { tick } => {
            console.log(
                ConsoleSeverity::Error,
                format!("sync_status: OUT OF SYNC at tick {tick}"),
            );
        }
        SyncHealth::NotApplicable => {
            console.log(
                ConsoleSeverity::Info,
                "sync_status: OK (no active sync check)".to_owned(),
            );
        }
    }
}
