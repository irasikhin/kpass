//! Clipboard integration via the usual command-line tools.
use anyhow::{bail, Result};
use std::io::Write;
use std::process::{Command, Stdio};

pub fn backend() -> Result<&'static str> {
    if std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        if which("wl-copy").is_some() && which("wl-paste").is_some() {
            return Ok("wl");
        }
        bail!("wayland detected; install wl-clipboard: https://github.com/bugaevc/wl-clipboard");
    }
    if which("xclip").is_some() {
        return Ok("xclip");
    }
    if which("xsel").is_some() {
        return Ok("xsel");
    }
    if which("pbcopy").is_some() && which("pbpaste").is_some() {
        return Ok("mac");
    }
    bail!("no clipboard tool found. Install xclip, xsel, or wl-clipboard")
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn run_with_stdin(cmd: &mut Command, value: &str) -> Result<()> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(value.as_bytes())?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!(
            "clipboard command failed with status {}",
            status.code().unwrap_or(-1)
        );
    }
    Ok(())
}

pub fn write(value: &str) -> Result<()> {
    match backend()? {
        "xclip" => run_with_stdin(
            Command::new("xclip").args(["-selection", "clipboard"]),
            value,
        ),
        "xsel" => run_with_stdin(Command::new("xsel").args(["--clipboard", "--input"]), value),
        "wl" => run_with_stdin(Command::new("wl-copy").args(["--sensitive"]), value),
        "mac" => run_with_stdin(&mut Command::new("pbcopy"), value),
        other => bail!("unsupported backend: {other}"),
    }
}

pub fn read() -> Result<String> {
    let output = match backend()? {
        "xclip" => Command::new("xclip")
            .args(["-o", "-selection", "clipboard"])
            .output()?,
        "xsel" => Command::new("xsel")
            .args(["--clipboard", "--output"])
            .output()?,
        "wl" => Command::new("wl-paste").arg("--no-newline").output()?,
        "mac" => Command::new("pbpaste").output()?,
        other => bail!("unsupported backend: {other}"),
    };
    if !output.status.success() {
        bail!(
            "clipboard read failed with status {}",
            output.status.code().unwrap_or(-1)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn clear() -> Result<()> {
    match backend()? {
        "xclip" => run_with_stdin(Command::new("xclip").args(["-selection", "clipboard"]), ""),
        "xsel" => {
            let status = Command::new("xsel")
                .args(["--clipboard", "--clear"])
                .status()?;
            if !status.success() {
                bail!("xsel clear failed");
            }
            Ok(())
        }
        "wl" => {
            let status = Command::new("wl-copy").arg("--clear").status()?;
            if !status.success() {
                bail!("wl-copy clear failed");
            }
            Ok(())
        }
        "mac" => run_with_stdin(&mut Command::new("pbcopy"), ""),
        other => bail!("unsupported backend: {other}"),
    }
}

/// Copy `value`, then spawn a detached `kpass __clear-clipboard <timeout>`
/// child that wipes the clipboard if it still holds `value`.
pub fn write_with_auto_clear(value: &str, timeout: i64) -> Result<()> {
    write(value)?;
    if timeout <= 0 {
        return Ok(());
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => return Ok(()),
    };
    let mut child = match Command::new(exe)
        .arg("__clear-clipboard")
        .arg(timeout.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Ok(()),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(value.as_bytes());
    }
    Ok(())
}
