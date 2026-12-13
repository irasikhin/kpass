//! Path helpers and terminal prompts shared by every command.
use std::io::{self, IsTerminal, Read, Write};

pub const DEFAULT_DB_PATH: &str = "~/.keepass/keepass.kdbx";
pub const DEFAULT_CONFIG_PATH: &str = "~/.config/kpass/config.toml";

pub fn normalize_path(s: &str) -> String {
    s.trim().trim_matches('/').to_string()
}

pub fn expand_path(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if s == "~" {
        return home_dir().unwrap_or_else(|| s.to_string());
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return format!("{}/{}", home.trim_end_matches('/'), rest);
        }
    }
    s.to_string()
}

fn home_dir() -> Option<String> {
    std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())
        .filter(|h| !h.is_empty())
}

pub fn config_file_path(explicit: &str) -> String {
    let mut path = explicit.to_string();
    if path.is_empty() {
        path = std::env::var("KPASS_CONFIG").unwrap_or_default();
    }
    if path.is_empty() {
        path = DEFAULT_CONFIG_PATH.to_string();
    }
    expand_path(&path)
}

pub fn split_path(value: &str) -> Vec<String> {
    normalize_path(value)
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn join_path(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("/")
}

/// Ask for a secret on the terminal without echoing it. `confirm` asks twice
/// and rejects mismatches.
pub fn prompt_secret(prompt: &str, confirm: bool) -> anyhow::Result<String> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        anyhow::bail!("stdin is not a terminal");
    }
    let first = read_password_prompt(prompt)?;
    if !confirm {
        return Ok(first);
    }
    let second = read_password_prompt(&format!("Repeat {prompt}"))?;
    if first != second {
        anyhow::bail!("values do not match");
    }
    Ok(first)
}

fn read_password_prompt(prompt: &str) -> anyhow::Result<String> {
    let mut err = io::stderr();
    let _ = write!(err, "{prompt}");
    let _ = err.flush();
    let value = rpassword::read_password()?;
    let _ = writeln!(err);
    Ok(value)
}

/// Read a secret piped on stdin, dropping a single trailing newline.
pub fn read_secret_from_stdin(input: &mut dyn Read) -> io::Result<String> {
    let mut buf = Vec::new();
    input.read_to_end(&mut buf)?;
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if s.ends_with('\n') {
        s.pop();
    }
    Ok(s)
}

pub fn last_segment(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_slashes_and_space() {
        assert_eq!(normalize_path("  /a/b/  "), "a/b");
        assert_eq!(normalize_path("///"), "");
    }

    #[test]
    fn splits_and_joins() {
        assert_eq!(split_path("/a//b/c/"), vec!["a", "b", "c"]);
        assert_eq!(join_path(&["a".into(), "".into(), "b".into()]), "a/b");
        assert_eq!(split_path(""), Vec::<String>::new());
    }

    #[test]
    fn expands_home() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand_path("~"), home);
        assert_eq!(expand_path("~/x"), format!("{home}/x"));
        assert_eq!(expand_path("/abs"), "/abs");
        assert_eq!(expand_path(""), "");
    }

    #[test]
    fn last_segment_works() {
        assert_eq!(last_segment("a/b/c"), "c");
        assert_eq!(last_segment("c"), "c");
    }

    #[test]
    fn reads_secret_strips_one_newline() {
        let mut input: &[u8] = b"secret\n";
        assert_eq!(read_secret_from_stdin(&mut input).unwrap(), "secret");
        let mut input: &[u8] = b"secret\n\n";
        assert_eq!(read_secret_from_stdin(&mut input).unwrap(), "secret\n");
    }
}
