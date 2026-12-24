//! The text of an internal copy's `.git/config`: `mirror::configure` writes every setting at once
//! instead of starting `git config` for each, and has git read the file back once. Nothing here
//! touches the disk or starts a program.

/// `value` in the form git reads back unchanged: always in quotes, so that spaces at its ends, `#`
/// and `;` belong to it, with the escapes git knows. A Windows path is full of backslashes.
fn quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `[core]` for `core.eol`, `[filter "lfs"]` for `filter.lfs.required`; and the name after it.
fn header(key: &str) -> (String, &str) {
    let (place, name) = key.rsplit_once('.').unwrap_or(("", key));
    match place.split_once('.') {
        Some((section, subsection)) => (format!("[{section} {}]", quoted(subsection)), name),
        None => (format!("[{place}]"), name),
    }
}

/// The file `git init` wrote, with `settings` (lower-case keys) added. A line of `git init` for one
/// of these keys goes (`core.filemode`; `core.precomposeunicode` on macOS), as `git config` would
/// replace it; the others stay as they are. A spelling this does not see through leaves the key
/// in the file twice, which `check` refuses.
pub fn with_settings(from_init: &str, settings: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut section = String::new();
    for line in from_init.lines() {
        let text = line.trim();
        if let Some(name) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            section = name.to_ascii_lowercase();
        } else if let Some((name, _)) = text.split_once('=') {
            let key = format!("{section}.{}", name.trim().to_ascii_lowercase());
            if settings.iter().any(|(ours, _)| *ours == key) {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    let mut last = String::new();
    for (key, value) in settings {
        let (header, name) = header(key);
        if header != last {
            out.push_str(&header);
            out.push('\n');
            last = header;
        }
        out.push_str(&format!("\t{name} = {}\n", quoted(value)));
    }
    out
}

/// `listed` is what `git config --local --list -z` read from the file: every setting is there once,
/// with its value. The error names the first that is not.
pub fn check(listed: &str, settings: &[(&str, &str)]) -> Result<(), String> {
    for (key, value) in settings {
        let mut found = listed.split('\0').filter_map(|entry| entry.split_once('\n')).filter(|(name, _)| name == key);
        if found.next().map(|(_, v)| v) != Some(*value) || found.next().is_some() {
            return Err(format!("config: {key} was not recorded as written"));
        }
    }
    Ok(())
}
