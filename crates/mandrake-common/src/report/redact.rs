use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use super::ReportSubmission;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedactionContext {
    pub home_dirs: Vec<String>,
    pub app_data_dirs: Vec<String>,
    pub usernames: Vec<String>,
}

impl RedactionContext {
    pub fn from_env() -> Self {
        if cfg!(target_arch = "wasm32") {
            return Self::default();
        }
        let mut ctx = Self::default();
        for key in ["HOME", "USERPROFILE"] {
            if let Ok(val) = std::env::var(key) {
                ctx.add_home_dir(val);
            }
        }
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Ok(val) = std::env::var(key) {
                ctx.add_app_data_dir(val);
            }
        }
        for key in ["USERNAME", "USER"] {
            if let Ok(val) = std::env::var(key) {
                ctx.add_username(val);
            }
        }
        ctx
    }

    pub fn add_home_dir(&mut self, dir: impl Into<String>) {
        let trimmed = trim_trailing_seps(&dir.into());
        if trimmed.len() >= 2 && !self.home_dirs.iter().any(|d| d == &trimmed) {
            self.home_dirs.push(trimmed);
        }
    }

    pub fn add_app_data_dir(&mut self, dir: impl Into<String>) {
        let trimmed = trim_trailing_seps(&dir.into());
        if trimmed.len() >= 2 && !self.app_data_dirs.iter().any(|d| d == &trimmed) {
            self.app_data_dirs.push(trimmed);
        }
    }

    pub fn add_username(&mut self, user: impl Into<String>) {
        let user = user.into();
        if user.len() >= 3 && !self.usernames.iter().any(|u| u == &user) {
            self.usernames.push(user);
        }
    }

    pub fn with_home_dir(mut self, dir: impl Into<String>) -> Self {
        self.add_home_dir(dir);
        self
    }

    pub fn with_app_data_dir(mut self, dir: impl Into<String>) -> Self {
        self.add_app_data_dir(dir);
        self
    }

    pub fn with_username(mut self, user: impl Into<String>) -> Self {
        self.add_username(user);
        self
    }
}

fn trim_trailing_seps(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.ends_with(':') {
        path.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn redact(input: &str, ctx: &RedactionContext) -> String {
    redact_text(input, ctx)
}

pub fn redact_text(input: &str, ctx: &RedactionContext) -> String {
    let mut text = replace_explicit_dirs(input, ctx);
    text = replace_generic_home_paths(&text);
    text = replace_usernames_in_paths(&text, &ctx.usernames);
    text = redact_net_flags_in_text(&text);
    redact_ips(&text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NetFlagKind {
    HostOrIp,
    Password,
    PlayerName,
}

impl NetFlagKind {
    fn redact_value(self, raw: &str) -> Option<&'static str> {
        match self {
            Self::HostOrIp => (!is_preserved_host_or_endpoint(raw)).then_some("<IP>"),
            Self::Password => Some("<REDACTED>"),
            Self::PlayerName => Some("<PLAYER>"),
        }
    }
}

const NET_CLI_FLAGS: &[(&str, NetFlagKind)] = &[
    ("--net-join", NetFlagKind::HostOrIp),
    ("--net-host", NetFlagKind::HostOrIp),
    ("--metaserver-host", NetFlagKind::HostOrIp),
    ("--net-password", NetFlagKind::Password),
    ("--net-name", NetFlagKind::PlayerName),
];

pub fn redact_cli_args(args: &[String], ctx: &RedactionContext) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut pending_flag: Option<NetFlagKind> = None;

    for arg in args {
        if let Some(kind) = pending_flag.take() {
            match kind.redact_value(arg) {
                Some(placeholder) => out.push(placeholder.to_owned()),
                None => out.push(arg.clone()),
            }
            continue;
        }

        if let Some(&(_, kind)) = NET_CLI_FLAGS.iter().find(|&&(flag, _)| arg == flag) {
            pending_flag = Some(kind);
            out.push(arg.clone());
            continue;
        }

        let mut handled_eq = false;
        for &(flag, kind) in NET_CLI_FLAGS {
            if let Some(rest) = arg.strip_prefix(flag).and_then(|s| s.strip_prefix('=')) {
                match kind.redact_value(rest) {
                    Some(placeholder) => out.push(format!("{flag}={placeholder}")),
                    None => out.push(arg.clone()),
                }
                handled_eq = true;
                break;
            }
        }
        if handled_eq {
            continue;
        }

        out.push(redact_text(arg, ctx));
    }

    out
}

pub fn redact_config_toml(toml_text: &str, ctx: &RedactionContext) -> String {
    let mut current_section = String::new();
    let mut lines = Vec::new();

    for raw_line in toml_text.split('\n') {
        let (line, had_cr) = match raw_line.strip_suffix('\r') {
            Some(stripped) => (stripped, true),
            None => (raw_line, false),
        };
        let trimmed = line.trim();

        if trimmed.starts_with('[') {
            if let Some(inner) = trimmed
                .strip_prefix("[[")
                .and_then(|s| s.split("]]").next())
            {
                current_section = normalize_toml_key(inner);
            } else if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.split(']').next())
            {
                current_section = normalize_toml_key(inner);
            }
            lines.push(restore_cr(line, had_cr));
            continue;
        }

        if let Some(redacted) = redact_sensitive_toml_line(line, &current_section) {
            lines.push(restore_cr(&redacted, had_cr));
        } else {
            lines.push(restore_cr(line, had_cr));
        }
    }

    redact_text(&lines.join("\n"), ctx)
}

fn restore_cr(line: &str, had_cr: bool) -> String {
    if had_cr {
        format!("{line}\r")
    } else {
        line.to_owned()
    }
}

fn normalize_toml_key(raw: &str) -> String {
    raw.split('.')
        .map(|part| {
            part.trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_ascii_lowercase()
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

#[derive(Clone, Copy)]
enum TomlRedaction {
    Literal(&'static str),
    HostOrIp,
}

fn classify_toml_key(full_key: &str) -> Option<TomlRedaction> {
    let rest = full_key.strip_prefix("net.")?;
    let scoped = rest
        .strip_prefix("tfl.")
        .or_else(|| rest.strip_prefix("m3."))
        .unwrap_or(rest);
    if let Some(leaf) = scoped.strip_prefix("metaserver.") {
        return match leaf {
            "login" => Some(TomlRedaction::Literal("<LOGIN>")),
            "password" => Some(TomlRedaction::Literal("<REDACTED>")),
            "host_override" => Some(TomlRedaction::HostOrIp),
            _ => None,
        };
    }
    match scoped {
        "name" | "player_name" => Some(TomlRedaction::Literal("<PLAYER>")),
        "team" => Some(TomlRedaction::Literal("<TEAM>")),
        "address" => Some(TomlRedaction::HostOrIp),
        _ => None,
    }
}

fn extract_toml_string_value(value_without_comment: &str) -> Option<&str> {
    let trimmed = value_without_comment.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Some(inner);
    }
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        return Some(inner);
    }
    None
}

fn redact_sensitive_toml_line(line: &str, current_section: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return None;
    }
    let eq_idx = line.find('=')?;
    let key_part = &line[..eq_idx];
    let normalized_key = normalize_toml_key(key_part);
    if normalized_key.is_empty() {
        return None;
    }
    let full_key = if current_section.is_empty() {
        normalized_key
    } else {
        format!("{current_section}.{normalized_key}")
    };
    let kind = classify_toml_key(&full_key)?;

    let after_eq = &line[eq_idx + 1..];
    let comment = find_toml_comment(after_eq);
    let value_only = match comment {
        Some(c) => &after_eq[..after_eq.len() - c.len()],
        None => after_eq,
    };

    let placeholder = match kind {
        TomlRedaction::Literal(p) => p,
        TomlRedaction::HostOrIp => {
            if let Some(val) = extract_toml_string_value(value_only)
                && (val.trim().is_empty() || is_preserved_host_or_endpoint(val))
            {
                return None;
            }
            "<IP>"
        }
    };

    match comment {
        Some(c) => Some(format!("{key_part}= \"{placeholder}\" {c}")),
        None => Some(format!("{key_part}= \"{placeholder}\"")),
    }
}

fn find_toml_comment(value_part: &str) -> Option<&str> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in value_part.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return Some(&value_part[idx..]),
                _ => {}
            }
        }
    }
    None
}

pub fn redact_submission(sub: &mut ReportSubmission, ctx: &RedactionContext) {
    sub.session.cli_args = redact_cli_args(&sub.session.cli_args, ctx);
    if let Some(failure) = sub.failure.as_mut() {
        if let Some(msg) = failure.message.as_mut() {
            *msg = redact_text(msg, ctx);
        }
        if let Some(loc) = failure.location.as_mut() {
            *loc = redact_text(loc, ctx);
        }
        if let Some(bt) = failure.backtrace.as_mut() {
            *bt = redact_text(bt, ctx);
        }
    }
    if let Some(log_tail) = sub.log_tail.as_mut() {
        *log_tail = redact_text(log_tail, ctx);
    }
    if let Some(config_toml) = sub.config_toml.as_mut() {
        *config_toml = redact_config_toml(config_toml, ctx);
    }
}

fn replace_explicit_dirs(input: &str, ctx: &RedactionContext) -> String {
    let mut dirs: Vec<&str> = ctx
        .app_data_dirs
        .iter()
        .chain(ctx.home_dirs.iter())
        .map(String::as_str)
        .filter(|s| s.len() >= 2)
        .collect();
    dirs.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    dirs.dedup();

    let mut current = input.to_owned();
    for dir in dirs {
        let is_windows_style = dir.as_bytes().get(1) == Some(&b':') || dir.contains('\\');
        current = replace_path_prefix(&current, dir, "<HOME>", is_windows_style);
        if is_windows_style {
            let escaped = dir.replace('\\', "\\\\");
            if escaped != dir {
                current = replace_path_prefix(&current, &escaped, "<HOME>", true);
            }
            let flipped = dir.replace('\\', "/");
            if flipped != dir {
                current = replace_path_prefix(&current, &flipped, "<HOME>", true);
            }
            let back = dir.replace('/', "\\");
            if back != dir {
                current = replace_path_prefix(&current, &back, "<HOME>", true);
                let back_escaped = back.replace('\\', "\\\\");
                if back_escaped != back {
                    current = replace_path_prefix(&current, &back_escaped, "<HOME>", true);
                }
            }
        }
    }
    current
}

fn replace_path_prefix(
    text: &str,
    needle: &str,
    replacement: &str,
    case_insensitive: bool,
) -> String {
    if needle.is_empty() || text.len() < needle.len() {
        return text.to_owned();
    }
    let text_bytes = text.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < text_bytes.len() {
        if i + needle_bytes.len() <= text_bytes.len()
            && matches_slice(
                &text_bytes[i..i + needle_bytes.len()],
                needle_bytes,
                case_insensitive,
            )
            && is_path_prefix_boundary(text_bytes, i, i + needle_bytes.len())
        {
            out.push_str(replacement);
            i += needle_bytes.len();
        } else {
            let ch = text[i..].chars().next().expect("char");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn matches_slice(hay: &[u8], needle: &[u8], case_insensitive: bool) -> bool {
    if case_insensitive {
        hay.eq_ignore_ascii_case(needle)
    } else {
        hay == needle
    }
}

fn is_path_prefix_boundary(bytes: &[u8], start: usize, end: usize) -> bool {
    let ok_before = if start == 0 {
        true
    } else {
        let prev = bytes[start - 1];
        !(prev.is_ascii_alphanumeric() || prev == b'_')
    };
    let ok_after = if end == bytes.len() {
        true
    } else {
        let next = bytes[end];
        matches!(
            next,
            b'/' | b'\\'
                | b' '
                | b'\t'
                | b'\r'
                | b'\n'
                | b'"'
                | b'\''
                | b'`'
                | b':'
                | b';'
                | b','
                | b')'
                | b']'
                | b'}'
                | b'>'
        )
    };
    ok_before && ok_after
}

fn replace_generic_home_paths(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some((prefix_len, end)) = match_unix_home(bytes, i) {
            out.push_str(&input[i..i + prefix_len]);
            out.push_str("<USER>");
            i = end;
            continue;
        }
        if let Some((prefix_len, end)) = match_windows_home(bytes, i) {
            out.push_str(&input[i..i + prefix_len]);
            out.push_str("<USER>");
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_unix_home(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    let prefix_len = if bytes[i..].starts_with(b"/home/") {
        6
    } else if bytes[i..].starts_with(b"/Users/") {
        7
    } else {
        return None;
    };

    if i > 0 {
        let prev = bytes[i - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' || prev == b'.' {
            return None;
        }
        // Allow file:///home/user URIs, but skip nested segments like /var/home/user.
        if prev == b'/' && !(i >= 3 && &bytes[i - 3..i] == b"://") {
            return None;
        }
    }

    let user_start = i + prefix_len;
    if bytes[user_start..].starts_with(b"<USER>") {
        return Some((prefix_len, user_start + 6));
    }
    let user_end = scan_path_segment(bytes, user_start);
    if user_end == user_start {
        return None;
    }
    Some((prefix_len, user_end))
}

fn match_windows_home(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    if i + 9 >= bytes.len() {
        return None;
    }
    if !bytes[i].is_ascii_alphabetic() || bytes[i + 1] != b':' {
        return None;
    }
    if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        return None;
    }
    let sep1_len = match_win_sep(bytes, i + 2)?;
    let users_start = i + 2 + sep1_len;
    if users_start + 5 >= bytes.len()
        || !bytes[users_start..users_start + 5].eq_ignore_ascii_case(b"users")
    {
        return None;
    }
    let sep2_len = match_win_sep(bytes, users_start + 5)?;
    let prefix_len = 2 + sep1_len + 5 + sep2_len;
    let user_start = i + prefix_len;
    if user_start >= bytes.len() {
        return None;
    }
    if bytes[user_start..].starts_with(b"<USER>") {
        return Some((prefix_len, user_start + 6));
    }
    let user_end = scan_path_segment(bytes, user_start);
    if user_end == user_start {
        return None;
    }
    Some((prefix_len, user_end))
}

fn match_win_sep(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes.get(pos).copied()? {
        b'/' => Some(1),
        b'\\' => {
            if bytes.get(pos + 1) == Some(&b'\\') {
                Some(2)
            } else {
                Some(1)
            }
        }
        _ => None,
    }
}

fn scan_path_segment(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_whitespace()
            || matches!(
                b,
                b'/' | b'\\' | b'"' | b'\'' | b'`' | b':' | b';' | b',' | b')' | b']' | b'}' | b'>'
            )
        {
            break;
        }
        end += 1;
    }
    end
}

fn replace_usernames_in_paths(input: &str, usernames: &[String]) -> String {
    let mut names: Vec<&str> = usernames
        .iter()
        .map(String::as_str)
        .filter(|u| u.len() >= 3)
        .collect();
    if names.is_empty() {
        return input.to_owned();
    }
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    names.dedup();

    let mut current = input.to_owned();
    for name in names {
        current = replace_username_segment(&current, name);
    }
    current
}

fn replace_username_segment(text: &str, username: &str) -> String {
    let bytes = text.as_bytes();
    let ubytes = username.as_bytes();
    if bytes.len() < ubytes.len() + 1 {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < bytes.len() {
        if i > 0
            && (bytes[i - 1] == b'/' || bytes[i - 1] == b'\\')
            && i + ubytes.len() <= bytes.len()
        {
            let case_insensitive = bytes[i - 1] == b'\\';
            let matched = matches_slice(&bytes[i..i + ubytes.len()], ubytes, case_insensitive);
            let after = i + ubytes.len();
            let valid_end = after == bytes.len()
                || matches!(
                    bytes[after],
                    b'/' | b'\\'
                        | b' '
                        | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'"'
                        | b'\''
                        | b'`'
                        | b':'
                        | b';'
                        | b','
                        | b')'
                        | b']'
                        | b'}'
                        | b'>'
                );
            if matched && valid_end {
                out.push_str("<USER>");
                i = after;
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_net_flags_in_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let matched_flag = NET_CLI_FLAGS
            .iter()
            .find(|&&(flag, _)| bytes[i..].starts_with(flag.as_bytes()))
            .map(|&(flag, kind)| (flag.len(), kind));

        if let Some((flen, kind)) = matched_flag {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_flag = i + flen;
            if before_ok && after_flag < bytes.len() {
                let sep = bytes[after_flag];
                if sep == b'=' || sep == b' ' || sep == b'\t' {
                    out.push_str(&input[i..after_flag]);
                    let mut val_start = after_flag;
                    if sep == b'=' {
                        out.push('=');
                        val_start += 1;
                    } else {
                        while val_start < bytes.len()
                            && (bytes[val_start] == b' ' || bytes[val_start] == b'\t')
                        {
                            out.push(bytes[val_start] as char);
                            val_start += 1;
                        }
                    }

                    let quote = bytes
                        .get(val_start)
                        .copied()
                        .filter(|&b| b == b'"' || b == b'\'');
                    let inner_start = if let Some(q) = quote {
                        out.push(q as char);
                        val_start + 1
                    } else {
                        val_start
                    };

                    let mut inner_end = inner_start;
                    while inner_end < bytes.len() {
                        let b = bytes[inner_end];
                        if let Some(q) = quote {
                            if b == q {
                                break;
                            }
                        } else if b.is_ascii_whitespace()
                            || matches!(b, b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}')
                        {
                            break;
                        }
                        inner_end += 1;
                    }

                    let val = &input[inner_start..inner_end];
                    if val.is_empty() {
                        out.push_str(val);
                    } else if let Some(placeholder) = kind.redact_value(val) {
                        out.push_str(placeholder);
                    } else {
                        out.push_str(val);
                    }
                    i = inner_end;
                    if let Some(q) = quote
                        && i < bytes.len()
                        && bytes[i] == q
                    {
                        out.push(q as char);
                        i += 1;
                    }
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_preserved_host_or_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host = strip_scheme_and_port(trimmed);
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower == "myth.beaz.dev" {
        return true;
    }
    if let Ok(v4) = Ipv4Addr::from_str(&lower) {
        return v4.is_loopback();
    }
    if let Ok(v6) = Ipv6Addr::from_str(&lower) {
        return v6.is_loopback();
    }
    false
}

fn strip_scheme_and_port(raw: &str) -> &str {
    let without_scheme = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    if let Some(after_open) = authority.strip_prefix('[')
        && let Some(close) = after_open.find(']')
    {
        return &after_open[..close];
    }
    if authority.matches(':').count() == 1 {
        authority.split_once(':').map_or(authority, |(h, _)| h)
    } else {
        authority
    }
}

fn redact_ips(input: &str) -> String {
    let step1 = redact_ipv6_literals(input);
    redact_ipv4_literals(&step1)
}

fn redact_ipv4_literals(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.'))
            && let Some((end, addr)) = parse_ipv4_at(input, i)
        {
            if addr.is_loopback() {
                out.push_str(&input[i..end]);
            } else {
                out.push_str("<IP>");
            }
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_ipv4_at(input: &str, start: usize) -> Option<(usize, Ipv4Addr)> {
    let bytes = input.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
        end += 1;
    }
    if end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
        return None;
    }
    while end > start && bytes[end - 1] == b'.' {
        end -= 1;
    }
    let slice = &input[start..end];
    if slice.matches('.').count() != 3 {
        return None;
    }
    let addr = Ipv4Addr::from_str(slice).ok()?;
    Some((end, addr))
}

fn redact_ipv6_literals(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(rel_close) = input[i + 1..].find(']')
        {
            let inner = &input[i + 1..i + 1 + rel_close];
            let candidate = inner.split('%').next().unwrap_or(inner);
            if let Ok(addr) = Ipv6Addr::from_str(candidate) {
                if addr.is_loopback() {
                    out.push_str(&input[i..=i + 1 + rel_close]);
                } else {
                    out.push_str("[<IP>]");
                }
                i += rel_close + 2;
                continue;
            }
        }

        let is_start = (bytes[i].is_ascii_hexdigit() || bytes[i] == b':')
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b':'));
        if is_start && let Some((end, addr)) = parse_unbracketed_ipv6_at(input, i) {
            if addr.is_loopback() {
                out.push_str(&input[i..end]);
            } else {
                out.push_str("<IP>");
            }
            i = end;
            continue;
        }

        let ch = input[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_unbracketed_ipv6_at(input: &str, start: usize) -> Option<(usize, Ipv6Addr)> {
    let bytes = input.as_bytes();
    let mut end = start;
    while end < bytes.len()
        && (bytes[end].is_ascii_hexdigit() || bytes[end] == b':' || bytes[end] == b'.')
    {
        end += 1;
    }
    if end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        return None;
    }
    let mut candidate_end = end;
    loop {
        let slice = &input[start..candidate_end];
        let colon_count = slice.bytes().filter(|&b| b == b':').count();
        if colon_count < 2 {
            return None;
        }
        // Avoid mistaking Rust paths whose segments happen to be hex (e.g. `dead::beef`) for IPv6.
        let looks_like_rust_path = colon_count == 2
            && slice.contains("::")
            && !slice.starts_with("::")
            && !slice.ends_with("::")
            && !slice.bytes().any(|b| b.is_ascii_digit());
        if !looks_like_rust_path && let Ok(addr) = Ipv6Addr::from_str(slice) {
            return Some((candidate_end, addr));
        }
        if candidate_end > start
            && (bytes[candidate_end - 1] == b'.'
                || (bytes[candidate_end - 1] == b':' && !slice.ends_with("::")))
        {
            candidate_end -= 1;
        } else {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_config_toml_redacts_tfl_and_m3_metaserver_sections() {
        let ctx = RedactionContext::default();
        let cfg = "\
[net.metaserver]\n\
login = \"m2_acct\"\n\
password = \"m2_secret\"\n\
host_override = \"meta.example.invalid:6321\"\n\
\n\
[net.tfl.metaserver]\n\
login = \"tfl_acct\"\n\
password = \"tfl_secret\"\n\
host_override = \"198.51.100.42:6321\" # custom server\n\
port = 6321\n\
\n\
[net.m3.metaserver]\n\
login = \"m3_acct\"\n\
password = \"m3_secret\"\n\
host_override = \"private-m3.example.invalid:6321\"\n\
enabled = true\n";

        let redacted = redact_config_toml(cfg, &ctx);

        for secret in [
            "m2_acct",
            "m2_secret",
            "tfl_acct",
            "tfl_secret",
            "m3_acct",
            "m3_secret",
            "meta.example.invalid",
            "198.51.100.42",
            "private-m3.example.invalid",
        ] {
            assert!(
                !redacted.contains(secret),
                "leaked secret {secret:?} in:\n{redacted}"
            );
        }

        assert!(redacted.contains("[net.tfl.metaserver]\nlogin = \"<LOGIN>\"\npassword = \"<REDACTED>\"\nhost_override = \"<IP>\" # custom server\nport = 6321"));
        assert!(redacted.contains("[net.m3.metaserver]\nlogin = \"<LOGIN>\"\npassword = \"<REDACTED>\"\nhost_override = \"<IP>\"\nenabled = true"));
    }

    #[test]
    fn redact_config_toml_redacts_dotted_tfl_and_m3_metaserver_keys_and_preserves_safe_hosts() {
        let ctx = RedactionContext::default();
        let cfg = "\
net.tfl.metaserver.login = \"dotted_tfl_user\"\n\
net.tfl.metaserver.password = \"dotted_tfl_pass\"\n\
net.tfl.metaserver.host_override = \"myth.beaz.dev:6321\"\n\
net.m3.metaserver.login = \"dotted_m3_user\"\n\
net.m3.metaserver.password = \"dotted_m3_pass\"\n\
net.m3.metaserver.host_override = \"localhost:6321\"\n\
[net.tfl]\n\
metaserver.host_override = \"\"\n";

        let redacted = redact_config_toml(cfg, &ctx);

        assert!(redacted.contains("net.tfl.metaserver.login = \"<LOGIN>\""));
        assert!(redacted.contains("net.tfl.metaserver.password = \"<REDACTED>\""));
        assert!(redacted.contains("net.tfl.metaserver.host_override = \"myth.beaz.dev:6321\""));
        assert!(redacted.contains("net.m3.metaserver.login = \"<LOGIN>\""));
        assert!(redacted.contains("net.m3.metaserver.password = \"<REDACTED>\""));
        assert!(redacted.contains("net.m3.metaserver.host_override = \"localhost:6321\""));
        assert!(redacted.contains("metaserver.host_override = \"\""));
        assert!(!redacted.contains("dotted_tfl_user"));
        assert!(!redacted.contains("dotted_tfl_pass"));
        assert!(!redacted.contains("dotted_m3_user"));
        assert!(!redacted.contains("dotted_m3_pass"));
    }
}
