//! `kpass edit` tempfile format: serialize an entry, run $EDITOR, parse back.
use anyhow::{bail, Result};

pub const EDITABLE_FIELDS: [&str; 5] = ["title", "username", "password", "url", "otp"];

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Fields {
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: String,
    pub otp: String,
    pub notes: String,
}

pub fn serialize(
    display_path: &str,
    title: &str,
    username: &str,
    password: &str,
    url: &str,
    otp: &str,
    notes: &str,
) -> String {
    let mut out = String::new();
    out.push_str("# Edit the fields below. Use 'mv' to change the full path.\n");
    out.push_str(&format!("# Path: {display_path}\n"));
    out.push_str(&format!("title: {title}\n"));
    out.push_str(&format!("username: {username}\n"));
    out.push_str(&format!("password: {password}\n"));
    out.push_str(&format!("url: {url}\n"));
    out.push_str(&format!("otp: {otp}\n"));
    out.push_str("---\n");
    if !notes.is_empty() {
        out.push_str(notes);
        if !notes.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

pub fn parse(text: &str) -> Result<Fields> {
    let mut header_lines: Vec<&str> = Vec::new();
    let mut notes_lines: Vec<&str> = Vec::new();
    let mut in_notes = false;
    for line in text.split('\n') {
        if in_notes {
            notes_lines.push(line);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if line == "---" {
            in_notes = true;
            continue;
        }
        if !line.trim().is_empty() {
            header_lines.push(line);
        }
    }
    if notes_lines.last() == Some(&"") {
        notes_lines.pop();
    }
    if !in_notes {
        bail!("edited entry is missing the '---' notes separator");
    }

    let mut values: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in header_lines {
        let Some(i) = line.find(':') else {
            bail!("invalid edit line: {line}");
        };
        let key = line[..i].trim().to_lowercase();
        let value = line[i + 1..].trim_start_matches(' ').to_string();
        if !EDITABLE_FIELDS.contains(&key.as_str()) {
            bail!("unsupported edit field: {key}");
        }
        if values.contains_key(&key) {
            bail!("duplicate edit field: {key}");
        }
        values.insert(key, value);
    }
    let mut missing: Vec<&str> = EDITABLE_FIELDS
        .iter()
        .copied()
        .filter(|k| !values.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        missing.sort_unstable();
        bail!("edited entry is missing field(s): {}", missing.join(", "));
    }
    Ok(Fields {
        title: values.remove("title").unwrap_or_default(),
        username: values.remove("username").unwrap_or_default(),
        password: values.remove("password").unwrap_or_default(),
        url: values.remove("url").unwrap_or_default(),
        otp: values.remove("otp").unwrap_or_default(),
        notes: notes_lines.join("\n"),
    })
}

/// Resolve the editor command from `--editor`, $VISUAL, $EDITOR, or a known
/// fallback. Splits on whitespace like the Go implementation.
pub fn editor_argv(explicit: &str) -> Result<Vec<String>> {
    let mut editor = explicit.to_string();
    if editor.is_empty() {
        editor = std::env::var("VISUAL").unwrap_or_default();
    }
    if editor.is_empty() {
        editor = std::env::var("EDITOR").unwrap_or_default();
    }
    if editor.is_empty() {
        for candidate in ["vi", "nano"] {
            if which(candidate).is_some() {
                editor = candidate.to_string();
                break;
            }
        }
    }
    if editor.is_empty() {
        bail!("no editor found. Set $VISUAL or $EDITOR");
    }
    let argv: Vec<String> = editor.split_whitespace().map(str::to_string).collect();
    if argv.is_empty() {
        bail!("editor command cannot be empty");
    }
    Ok(argv)
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Write `initial` to a private tempfile, run the editor on it, and return
/// the edited contents.
pub fn edit(initial: &str, explicit_editor: &str) -> Result<String> {
    let argv = editor_argv(explicit_editor)?;
    let dir = tempfile::Builder::new()
        .prefix("kpass-edit-")
        .suffix(".txt")
        .tempdir()?;
    let path = dir.path().join("entry.txt");
    std::fs::write(&path, initial)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }

    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .arg(&path)
        .status()?;
    if !status.success() {
        bail!("editor exited with status {}", status.code().unwrap_or(-1));
    }
    Ok(std::fs::read_to_string(&path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let text = serialize(
            "work/gh",
            "gh",
            "alice",
            "pw",
            "https://x",
            "otpauth://t",
            "line1\nline2",
        );
        let f = parse(&text).unwrap();
        assert_eq!(f.title, "gh");
        assert_eq!(f.username, "alice");
        assert_eq!(f.password, "pw");
        assert_eq!(f.url, "https://x");
        assert_eq!(f.otp, "otpauth://t");
        assert_eq!(f.notes, "line1\nline2");
    }

    #[test]
    fn parse_errors() {
        assert!(parse("title: x\n").is_err());
        assert!(parse("---\n").is_err());
        assert!(
            parse("title: x\nusername: u\npassword: p\nurl: u\notp: o\nfoo: bar\n---\n").is_err()
        );
        assert!(
            parse("title: x\ntitle: y\nusername: u\npassword: p\nurl: u\notp: o\n---\n").is_err()
        );
    }

    #[test]
    fn editor_argv_uses_explicit() {
        assert_eq!(
            editor_argv("vim -u NONE").unwrap(),
            vec!["vim", "-u", "NONE"]
        );
    }

    #[test]
    fn edit_runs_command() {
        let out = edit("hello", "true").unwrap();
        assert_eq!(out, "hello");
        assert!(edit("hello", "false").is_err());
    }
}
