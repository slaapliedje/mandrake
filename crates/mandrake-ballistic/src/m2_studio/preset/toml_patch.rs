use std::ops::Range;

use super::key_repr;

struct Header {
    start: usize,
    end: usize,
    path: Vec<String>,
    array: bool,
}

fn header_line(path: &[String], array: bool) -> String {
    let keys: Vec<String> = path.iter().map(|k| key_repr(k)).collect();
    if array {
        format!("[[{}]]", keys.join("."))
    } else {
        format!("[{}]", keys.join("."))
    }
}

fn collect_headers(table: &toml_edit::Table, path: &mut Vec<String>, out: &mut Vec<Header>) {
    for (key, item) in table.iter() {
        path.push(key.to_owned());
        match item {
            toml_edit::Item::Table(t) => {
                if let Some(span) = t.span().filter(|_| !t.is_implicit() && !t.is_dotted()) {
                    out.push(Header {
                        start: span.start,
                        end: span.end,
                        path: path.clone(),
                        array: false,
                    });
                }
                collect_headers(t, path, out);
            }
            toml_edit::Item::ArrayOfTables(a) => {
                for t in a.iter() {
                    if let Some(span) = t.span() {
                        out.push(Header {
                            start: span.start,
                            end: span.end,
                            path: path.clone(),
                            array: true,
                        });
                    }
                    collect_headers(t, path, out);
                }
            }
            _ => {}
        }
        path.pop();
    }
}

fn sorted_headers(doc: &toml_edit::Table) -> Vec<Header> {
    let mut found = Vec::new();
    collect_headers(doc, &mut Vec::new(), &mut found);
    found.sort_by_key(|h| h.start);
    found
}

fn lines_by_header<'t, 'h>(
    text: &'t str,
    found: &'h [Header],
) -> impl Iterator<Item = (&'t str, Option<&'h Header>, bool)> {
    let mut next = 0;
    let mut offset = 0;
    let mut current: Option<&Header> = None;
    text.split_inclusive('\n').map(move |line| {
        let end = offset + line.len();
        let mut own = false;
        while next < found.len() && found[next].start < end {
            current = Some(&found[next]);
            own = true;
            next += 1;
        }
        offset = end;
        (line, current, own)
    })
}

fn written_inline(doc: &toml_edit::Table, table: &[&str]) -> bool {
    let mut at = doc;
    for key in table {
        match at.get(key) {
            Some(toml_edit::Item::Table(t)) => {
                if t.is_dotted() {
                    return true;
                }
                at = t;
            }
            Some(toml_edit::Item::Value(_)) => return true,
            _ => return false,
        }
    }
    false
}

fn path_matches_prefix(header_path: &[String], target: &[&str], ci_leaf: bool) -> bool {
    if header_path.len() < target.len() || target.is_empty() {
        return false;
    }
    for (i, &seg) in target.iter().enumerate() {
        let is_leaf = i + 1 == target.len();
        let ok = if is_leaf && ci_leaf {
            header_path[i].eq_ignore_ascii_case(seg)
        } else {
            header_path[i] == seg
        };
        if !ok {
            return false;
        }
    }
    true
}

fn has_matching_table(doc: &toml_edit::Table, target: &[&str], ci_leaf: bool) -> (bool, bool) {
    if target.is_empty() {
        return (false, false);
    }
    let mut at = doc;
    for &seg in &target[..target.len() - 1] {
        match at.get(seg) {
            Some(toml_edit::Item::Table(t)) => {
                if t.is_dotted() {
                    return (true, true);
                }
                at = t;
            }
            Some(toml_edit::Item::Value(v)) if v.is_inline_table() => return (true, true),
            _ => return (false, false),
        }
    }
    let leaf = target[target.len() - 1];
    let mut found = false;
    for (k, item) in at.iter() {
        let matches = if ci_leaf {
            k.eq_ignore_ascii_case(leaf)
        } else {
            k == leaf
        };
        if matches {
            found = true;
            match item {
                toml_edit::Item::Table(t) if t.is_dotted() => return (true, true),
                toml_edit::Item::Table(_) => {}
                _ => return (true, true),
            }
        }
    }
    (found, false)
}

pub(super) fn parse_doc(text: &str) -> Option<toml_edit::Document<String>> {
    toml_edit::Document::parse(text.to_owned()).ok()
}

pub(super) fn table_keys(doc: &toml_edit::Document<String>, path: &[&str]) -> Option<Vec<String>> {
    let mut at: &dyn toml_edit::TableLike = doc.as_table();
    for &seg in path {
        at = at.get(seg)?.as_table_like()?;
    }
    Some(at.iter().map(|(k, _)| k.to_owned()).collect())
}

pub(super) fn rename_header_ci(
    text: &str,
    prefix: &[&str],
    normalized_leaf: &str,
) -> Option<String> {
    let doc = parse_doc(text)?;
    let mut full_target: Vec<&str> = prefix.to_vec();
    full_target.push(normalized_leaf);
    if table_keys(&doc, &full_target).is_some() {
        let mut cleaned = text.to_owned();
        for h in sorted_headers(doc.as_table()) {
            if !h.array
                && h.path.len() == prefix.len() + 1
                && h.path[..prefix.len()]
                    .iter()
                    .zip(prefix)
                    .all(|(a, b)| a == b)
                && h.path[prefix.len()] != normalized_leaf
                && h.path[prefix.len()].eq_ignore_ascii_case(normalized_leaf)
            {
                let wrong_leaf = h.path[prefix.len()].clone();
                let mut wrong_path: Vec<&str> = prefix.to_vec();
                wrong_path.push(&wrong_leaf);
                cleaned = remove_table(&cleaned, &wrong_path, false)?;
            }
        }
        return Some(cleaned);
    }

    let headers = sorted_headers(doc.as_table());
    let mut first_span: Option<Range<usize>> = None;
    let mut extra_wrong_leaves: Vec<String> = Vec::new();
    for h in headers {
        if !h.array
            && h.path.len() == prefix.len() + 1
            && h.path[..prefix.len()]
                .iter()
                .zip(prefix)
                .all(|(a, b)| a == b)
            && h.path[prefix.len()] != normalized_leaf
            && h.path[prefix.len()].eq_ignore_ascii_case(normalized_leaf)
        {
            if first_span.is_none() {
                first_span = Some(h.start..h.end);
            } else {
                extra_wrong_leaves.push(h.path[prefix.len()].clone());
            }
        }
    }

    let mut out = text.to_owned();
    if let Some(span) = first_span {
        let new_path: Vec<String> = full_target.iter().map(|s| (*s).to_owned()).collect();
        out.replace_range(span, &header_line(&new_path, false));
        parse_doc(&out)?;
    }
    for extra in extra_wrong_leaves {
        let mut wrong_path: Vec<&str> = prefix.to_vec();
        wrong_path.push(&extra);
        out = remove_table(&out, &wrong_path, false)?;
    }
    Some(out)
}

pub(super) fn remove_table(text: &str, target: &[&str], ci_leaf: bool) -> Option<String> {
    let doc = parse_doc(text)?;
    let (exists, is_inline) = has_matching_table(doc.as_table(), target, ci_leaf);
    if !exists {
        return Some(text.to_owned());
    }
    if is_inline {
        return None;
    }
    let headers = sorted_headers(doc.as_table());
    let mut out = String::with_capacity(text.len());
    for (line, header, _) in lines_by_header(text, &headers) {
        let drop_line = header.is_some_and(|h| path_matches_prefix(&h.path, target, ci_leaf));
        if !drop_line {
            out.push_str(line);
        }
    }
    parse_doc(&out)?;
    Some(out)
}

pub(super) fn patch_table(
    text: &str,
    table: &[&str],
    set_entries: &[(&str, String)],
    remove_keys: &[&str],
) -> Option<String> {
    let doc = parse_doc(text)?;
    if !table.is_empty() && written_inline(doc.as_table(), table) {
        return None;
    }

    let mut at = Some(doc.as_table());
    for &seg in table {
        at = at.and_then(|t| t.get(seg)).and_then(|i| i.as_table());
    }
    let header_span = if table.is_empty() {
        None
    } else {
        at.filter(|t| !t.is_implicit()).and_then(|t| t.span())
    };
    let in_place_table = table.is_empty() || header_span.is_some();

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();

    if in_place_table && let Some(tbl) = at {
        for &rm_key in remove_keys {
            if set_entries.iter().any(|(k, _)| *k == rm_key) {
                continue;
            }
            match tbl.get(rm_key) {
                Some(toml_edit::Item::Value(val)) => {
                    let span = val.span()?;
                    let line_start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
                    let line_end = text[span.end..]
                        .find('\n')
                        .map_or(text.len(), |i| span.end + i + 1);
                    edits.push((line_start..line_end, String::new()));
                }
                None => {}
                Some(_) => return None,
            }
        }
    }

    let mut added = String::new();
    for (key, raw_val) in set_entries {
        match at.and_then(|t| t.get(key)) {
            Some(toml_edit::Item::Value(old)) if in_place_table => {
                let span = old.span()?;
                edits.push((span, raw_val.clone()));
            }
            Some(toml_edit::Item::Value(_)) | None => {
                added.push_str(&format!("{} = {}\n", key_repr(key), raw_val));
            }
            Some(_) => return None,
        }
    }

    if !added.is_empty() {
        if table.is_empty() {
            let max_root_val_end = doc
                .as_table()
                .iter()
                .filter_map(|(_, item)| item.as_value().and_then(|v| v.span()).map(|s| s.end))
                .max();
            if let Some(anchor_end) = max_root_val_end {
                let line_end = text[anchor_end..]
                    .find('\n')
                    .map_or(text.len(), |i| anchor_end + i + 1);
                let lead = if line_end == text.len() && !text.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                edits.push((line_end..line_end, format!("{lead}{added}")));
            } else {
                let headers = sorted_headers(doc.as_table());
                if let Some(first_h) = headers.first() {
                    let h_line_start = text[..first_h.start].rfind('\n').map_or(0, |i| i + 1);
                    edits.push((h_line_start..h_line_start, format!("{added}\n")));
                } else {
                    let lead = if !text.is_empty() && !text.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    let end = text.len();
                    edits.push((end..end, format!("{lead}{added}")));
                }
            }
        } else if let Some(hspan) = header_span {
            let max_val_end = at
                .into_iter()
                .flat_map(|t| t.iter())
                .filter_map(|(_, item)| item.as_value().and_then(|v| v.span()).map(|s| s.end))
                .max()
                .unwrap_or(hspan.end);
            let line_end = text[max_val_end..]
                .find('\n')
                .map_or(text.len(), |i| max_val_end + i + 1);
            let lead = if line_end == text.len() && !text.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            edits.push((line_end..line_end, format!("{lead}{added}")));
        } else {
            let gap = if text.is_empty() || text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            let path: Vec<String> = table.iter().map(|s| (*s).to_owned()).collect();
            let end = text.len();
            edits.push((
                end..end,
                format!("{gap}{}\n{added}", header_line(&path, false)),
            ));
        }
    }

    edits.sort_by_key(|(r, _)| std::cmp::Reverse((r.start, r.end)));
    let mut out = text.to_owned();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }
    parse_doc(&out)?;
    Some(out)
}
