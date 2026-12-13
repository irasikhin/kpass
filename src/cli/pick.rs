//! Interactive `pick` command built on fzf.
use super::{clipboard_write, tag_matches, Ctx, PasswordFlags};
use crate::color;
use crate::config;
use crate::db;
use crate::otp;
use crate::picker;
use anyhow::{bail, Result};
use clap::Args;

#[derive(Args, Debug)]
pub struct PickCmd {
    #[arg(value_name = "QUERY", help = "Initial query for the picker.")]
    pub query: Option<String>,
    #[arg(long, default_value = "copy", value_parser = ["get", "copy", "edit", "open", "show", "delete", "otp"], help = "What to do with the selected entry.")]
    pub action: String,
    #[arg(
        long,
        short = 'F',
        help = "Field to pass to the action (default password for copy)."
    )]
    pub field: Option<String>,
    #[arg(long, default_value_t = -1, help = "Clipboard timeout when action=copy (seconds).")]
    pub timeout: i64,
    #[arg(long, help = "Show a preview window in fzf with entry details.")]
    pub preview: bool,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(long = "tag-any", help = "Filter by tag (OR). Repeatable.")]
    pub tag_any: Vec<String>,
}

impl PickCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let (entry, selected) = self.pick_entry(ctx)?;
        match self.action.as_str() {
            "get" => self.action_get(ctx, &entry),
            "copy" => self.action_copy(ctx, &entry, &selected),
            "edit" => {
                let edit = super::entries::EditCmd {
                    entry: selected,
                    editor: None,
                    rename: None,
                    username: None,
                    url: None,
                    notes: None,
                    otp: None,
                    tags: Vec::new(),
                    field: Vec::new(),
                    clear: Vec::new(),
                    json: false,
                    password: PasswordFlags::default(),
                };
                edit.run(ctx)
            }
            "show" => {
                writeln!(
                    ctx.out,
                    "{}",
                    ctx.db().format_full_with_password(&entry, false)
                )?;
                Ok(())
            }
            "open" => self.action_open(ctx, &entry, &selected),
            "delete" => self.action_delete(ctx, &entry),
            "otp" => self.action_otp(ctx, &entry, &selected),
            other => bail!("unknown action: {other}"),
        }
    }

    fn pick_entry(&self, ctx: &mut Ctx) -> Result<(db::EntryHandle, String)> {
        let mut lines: Vec<String> = Vec::new();
        for handle in ctx.db().sorted_entries() {
            if !tag_matches(ctx.db(), &handle, &self.tag, &self.tag_any) {
                continue;
            }
            let path = handle.display_path();
            if self.preview {
                let username = ctx.db().entry_username(handle.id);
                let url = ctx.db().entry_url(handle.id);
                lines.push(format!("{path}\t{username}\t{url}"));
            } else {
                lines.push(path);
            }
        }
        if lines.is_empty() {
            bail!("No entries match the tag filter.");
        }
        let opts = if self.preview {
            picker::PickOpts {
                preview: "printf 'Path:     {1}\\nUsername:  {2}\\nURL:       {3}'".to_string(),
                delimiter: "\t".to_string(),
                with_nth: "1".to_string(),
            }
        } else {
            picker::PickOpts::default()
        };
        let query = self.query.clone().unwrap_or_default();
        let mut selected = picker::pick(&lines, &query, &opts)?;
        if let Some(index) = selected.find('\t') {
            selected.truncate(index);
        }
        let entry = ctx.db().resolve_entry(&selected)?;
        Ok((entry, selected))
    }

    fn action_get(&self, ctx: &mut Ctx, entry: &db::EntryHandle) -> Result<()> {
        let Some(field) = &self.field else {
            writeln!(ctx.out, "{}", ctx.db().format_full(entry))?;
            return Ok(());
        };
        let value = ctx.db().get_attribute(entry, field)?;
        let value = super::resolve_field_value(field, &value)?;
        writeln!(ctx.out, "{value}")?;
        Ok(())
    }

    fn action_copy(&self, ctx: &mut Ctx, entry: &db::EntryHandle, selected: &str) -> Result<()> {
        let field = self.field.clone().unwrap_or_else(|| "password".to_string());
        let value = ctx.db().get_attribute(entry, &field)?;
        let value = super::resolve_field_value(&field, &value)?;
        clipboard_write(&value, self.copy_timeout())?;
        writeln!(
            ctx.out,
            "{} {} {} {} {}",
            color::green("Copied"),
            color::bold(&field),
            color::faint("for"),
            color::bold(selected),
            color::faint("to clipboard")
        )?;
        Ok(())
    }

    fn action_open(&self, ctx: &mut Ctx, entry: &db::EntryHandle, selected: &str) -> Result<()> {
        let url = ctx.db().entry_url(entry.id);
        if url.is_empty() {
            bail!("Entry '{selected}' has no URL.");
        }
        let argv = open_command();
        writeln!(ctx.out, "{} {}", color::faint("Opening"), color::bold(&url))?;
        if let Err(err) = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .arg(&url)
            .spawn()
        {
            bail!("Failed to open URL: {err}");
        }
        Ok(())
    }

    fn action_delete(&self, ctx: &mut Ctx, entry: &db::EntryHandle) -> Result<()> {
        let path = entry.display_path();
        let mut details = vec![path.clone()];
        let username = ctx.db().entry_username(entry.id);
        if !username.is_empty() {
            details.push(color::faint(&format!("Username: {username}")));
        }
        let url = ctx.db().entry_url(entry.id);
        if !url.is_empty() {
            details.push(color::faint(&format!("URL: {url}")));
        }
        let ok = ctx.confirm("Delete", &details)?;
        if !ok {
            bail!("Aborted.");
        }
        ctx.db_mut().delete_entry(entry.id)?;
        ctx.db_mut().save()?;
        writeln!(ctx.out, "{}", color::green("Deleted."))?;
        Ok(())
    }

    fn action_otp(&self, ctx: &mut Ctx, entry: &db::EntryHandle, selected: &str) -> Result<()> {
        let uri = ctx.db().otp_uri(entry.id);
        if uri.is_empty() {
            bail!("Entry '{selected}' has no TOTP.");
        }
        let code = otp::generate(&uri, None)?;
        clipboard_write(&code, self.copy_timeout())?;
        writeln!(
            ctx.out,
            "{} {} {} {}",
            color::green("Copied TOTP"),
            color::faint("for"),
            color::bold(selected),
            color::faint("to clipboard")
        )?;
        Ok(())
    }

    fn copy_timeout(&self) -> i64 {
        if self.timeout < 0 {
            config::DEFAULT_CLIPBOARD_TIMEOUT
        } else {
            self.timeout
        }
    }
}

pub fn open_command() -> Vec<String> {
    match std::env::consts::OS {
        "macos" => vec!["open".to_string()],
        "windows" => vec![
            "cmd".to_string(),
            "/c".to_string(),
            "start".to_string(),
            String::new(),
        ],
        _ => {
            let path = std::env::var_os("PATH")
                .and_then(|paths| {
                    std::env::split_paths(&paths)
                        .map(|dir| dir.join("xdg-open"))
                        .find(|candidate| candidate.is_file())
                })
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "xdg-open".to_string());
            vec![path]
        }
    }
}
