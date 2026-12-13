//! Interactive entry picker built on fzf.
use anyhow::{bail, Result};
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Debug, Default, Clone)]
pub struct PickOpts {
    pub preview: String,
    pub delimiter: String,
    pub with_nth: String,
}

pub fn pick(lines: &[String], query: &str, opts: &PickOpts) -> Result<String> {
    if lines.is_empty() {
        bail!("no entries found");
    }
    if which("fzf").is_none() {
        bail!("fzf not found. Install: https://github.com/junegunn/fzf");
    }

    let mut cmd = Command::new("fzf");
    cmd.args(["--select-1", "--exit-0"]);
    if !query.is_empty() {
        cmd.args(["-q", query]);
    }
    if !opts.preview.is_empty() {
        cmd.args(["--preview", &opts.preview]);
    }
    if !opts.delimiter.is_empty() {
        cmd.args(["--delimiter", &opts.delimiter]);
    }
    if !opts.with_nth.is_empty() {
        cmd.args(["--with-nth", &opts.with_nth]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut payload = lines.join("\n");
        payload.push('\n');
        stdin.write_all(payload.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    match output.status.code() {
        Some(0) | Some(1) => {}
        Some(code) => bail!(
            "fzf exited with status {code}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        None => bail!("fzf terminated abnormally"),
    }
    let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if selected.is_empty() {
        bail!("no entry selected");
    }
    Ok(selected)
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}
