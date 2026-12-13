//! Shell completion script generation and the hidden `__complete` helper.
use super::completion_scripts::{BASH_SCRIPT, FISH_SCRIPT, ZSH_SCRIPT};
use super::Ctx;
use anyhow::{bail, Result};
use clap::Args;

#[derive(Args, Debug)]
pub struct CompletionCmd {
    #[arg(value_name = "SHELL", help = "Shell name: bash, zsh, or fish.")]
    pub shell: String,
}

impl CompletionCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        match self.shell.as_str() {
            "bash" => write!(ctx.out, "{BASH_SCRIPT}")?,
            "zsh" => write!(ctx.out, "{ZSH_SCRIPT}")?,
            "fish" => write!(ctx.out, "{FISH_SCRIPT}")?,
            other => bail!("Unknown shell: {other}. Use bash, zsh, or fish."),
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct CompleteCmd {
    #[arg(
        value_name = "RESOURCE",
        help = "What to complete: commands, profiles, entries, attachments."
    )]
    pub resource: String,
    #[arg(
        value_name = "PROFILE",
        help = "Profile name for entry/attachment completion."
    )]
    pub profile: Option<String>,
    #[arg(value_name = "ENTRY", help = "Entry path for attachment completion.")]
    pub entry: Option<String>,
    #[arg(value_name = "CUR", help = "Current word (filter prefix).")]
    pub cur: Option<String>,
}

impl CompleteCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let cur = self.cur.clone().unwrap_or_default();
        match self.resource.as_str() {
            "commands" => {
                for name in ALL_COMMANDS {
                    if cur.is_empty() || name.starts_with(&cur) {
                        writeln!(ctx.out, "{name}")?;
                    }
                }
            }
            "profiles" => {
                for name in ctx.file_config.databases.keys() {
                    if cur.is_empty() || name.starts_with(&cur) {
                        writeln!(ctx.out, "{name}")?;
                    }
                }
            }
            "entries" => {
                if ctx.open_database().is_err() {
                    return Ok(());
                }
                for handle in ctx.db().sorted_entries() {
                    let path = handle.display_path();
                    if cur.is_empty() || path.starts_with(&cur) {
                        writeln!(ctx.out, "{path}")?;
                    }
                }
            }
            "tags" => {
                if ctx.open_database().is_err() {
                    return Ok(());
                }
                for tag in ctx.db().all_tags().keys() {
                    if cur.is_empty() || tag.to_lowercase().starts_with(&cur.to_lowercase()) {
                        writeln!(ctx.out, "{tag}")?;
                    }
                }
            }
            "attachments" => {
                let Some(entry_path) = &self.entry else {
                    return Ok(());
                };
                if ctx.open_database().is_err() {
                    return Ok(());
                }
                let Ok(entry) = ctx.db().resolve_entry(entry_path) else {
                    return Ok(());
                };
                for name in ctx.db().attachment_list(entry.id) {
                    if cur.is_empty() || name.starts_with(&cur) {
                        writeln!(ctx.out, "{name}")?;
                    }
                }
            }
            other => bail!("Unknown completion resource: {other}"),
        }
        Ok(())
    }
}

pub const ALL_COMMANDS: [&str; 27] = [
    "ls",
    "search",
    "get",
    "copy",
    "pick",
    "insert",
    "edit",
    "generate",
    "remove",
    "move",
    "duplicate",
    "mkdir",
    "merge",
    "audit",
    "stats",
    "open",
    "clean",
    "export",
    "import",
    "import-pass",
    "tags",
    "tag",
    "combine",
    "doctor",
    "db",
    "attach",
    "completion",
];
