//! ANSI styling that turns itself off when stdout is not a terminal, when
//! NO_COLOR is set, or when `--no-color` is passed.
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn init() {
    if std::env::var_os("NO_COLOR").is_some() {
        ENABLED.store(false, Ordering::Relaxed);
        return;
    }
    ENABLED.store(std::io::stdout().is_terminal(), Ordering::Relaxed);
}

pub fn disable() {
    ENABLED.store(false, Ordering::Relaxed);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn wrap(code: &str, s: &str) -> String {
    if !enabled() {
        return s.to_string();
    }
    format!("\x1b[{code}m{s}\x1b[0m")
}

pub fn bold(s: &str) -> String {
    wrap("1", s)
}
pub fn faint(s: &str) -> String {
    wrap("2", s)
}
pub fn red(s: &str) -> String {
    wrap("31", s)
}
pub fn green(s: &str) -> String {
    wrap("32", s)
}
pub fn yellow(s: &str) -> String {
    wrap("33", s)
}
pub fn blue(s: &str) -> String {
    wrap("34", s)
}
pub fn magenta(s: &str) -> String {
    wrap("35", s)
}
pub fn cyan(s: &str) -> String {
    wrap("36", s)
}
pub fn white(s: &str) -> String {
    wrap("37", s)
}
