//! Entry creation and editing: insert, edit, generate.
use super::{help_requested, match_glob, tag_matches, Ctx, PasswordFlags};
use crate::color;
use crate::config;
use crate::db;
use crate::editor;
use crate::pwgen;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::Args;

fn apply_custom_fields(database: &mut db::DB, entry: db::EntryId, fields: &[String]) -> Result<()> {
    for field in fields {
        let Some((key, value)) = field.split_once('=') else {
            bail!("Invalid custom field format: {field:?} (use key=value)");
        };
        if key.is_empty() {
            bail!("Invalid custom field format: {field:?} (use key=value)");
        }
        database.set_field(entry, key.trim(), value.trim());
    }
    Ok(())
}

fn password_strength_line(password: &str) -> String {
    let strength = pwgen::assess(password);
    let label = if strength.bits < 28.0 {
        color::red(strength.label)
    } else if strength.bits < 60.0 {
        color::yellow(strength.label)
    } else {
        color::green(strength.label)
    };
    format!(
        "Strength: {} {} ({:.0} bits)",
        strength.bar, label, strength.bits
    )
}

#[derive(Args, Debug)]
pub struct InsertCmd {
    #[arg(value_name = "ENTRY", help = "New entry path.")]
    pub entry: String,
    #[arg(long, short = 'u', help = "Set username on the new entry.")]
    pub username: Option<String>,
    #[arg(long, help = "Set URL on the new entry.")]
    pub url: Option<String>,
    #[arg(long, help = "Set notes on the new entry.")]
    pub notes: Option<String>,
    #[arg(long, help = "Set OTP/TOTP URI on the new entry.")]
    pub otp: Option<String>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Set tags (comma or semicolon separated). Repeatable."
    )]
    pub tags: Vec<String>,
    #[arg(
        long,
        short = 'F',
        value_delimiter = ',',
        help = "Set a custom field (key=value). Repeatable."
    )]
    pub field: Vec<String>,
    #[arg(long, short = 'f', help = "Replace an existing entry at that path.")]
    pub force: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[command(flatten)]
    pub password: PasswordFlags,
}

impl InsertCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let target = runtimex::normalize_path(&self.entry);
        if target.is_empty() {
            bail!("Entry path cannot be empty.");
        }
        ctx.open_database()?;
        let existing = ctx.db().find_entry_by_exact_path(&target);
        if existing.is_some() && !self.force {
            bail!("Entry already exists: {target}");
        }
        let password = self.password.select(ctx, "Entry password: ", true)?;

        let tags = split_tags(&self.tags);
        if let Some(existing) = existing {
            let id = existing.id;
            ctx.db_mut().set_field(id, "password", &password);
            apply_fields_from_flags(
                ctx.db_mut(),
                id,
                self.username.as_deref(),
                self.url.as_deref(),
                self.notes.as_deref(),
                self.otp.as_deref(),
                true,
            );
            if !tags.is_empty() {
                ctx.db_mut().set_tags(id, &tags);
            }
            apply_custom_fields(ctx.db_mut(), id, &self.field)?;
        } else {
            let parts = runtimex::split_path(&target);
            let title = parts[parts.len() - 1].clone();
            let parent = ctx
                .db_mut()
                .ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
            let id = ctx.db_mut().create_entry(
                parent.id,
                &title,
                self.username.as_deref().unwrap_or(""),
                &password,
                self.url.as_deref().unwrap_or(""),
                self.notes.as_deref().unwrap_or(""),
                self.otp.as_deref().unwrap_or(""),
            );
            apply_fields_from_flags(
                ctx.db_mut(),
                id,
                self.username.as_deref(),
                self.url.as_deref(),
                self.notes.as_deref(),
                self.otp.as_deref(),
                true,
            );
            if !tags.is_empty() {
                ctx.db_mut().set_tags(id, &tags);
            }
            apply_custom_fields(ctx.db_mut(), id, &self.field)?;
        }
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "path": target, "action": "inserted"})
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{target}")?;
        Ok(())
    }
}

pub fn split_tags(raw: &[String]) -> Vec<String> {
    raw.iter()
        .flat_map(|chunk| chunk.split([';', ',']))
        .map(|tag| tag.trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn apply_fields_from_flags(
    database: &mut db::DB,
    id: db::EntryId,
    username: Option<&str>,
    url: Option<&str>,
    notes: Option<&str>,
    otp: Option<&str>,
    replace_missing: bool,
) {
    database.apply_fields(id, username, url, notes, otp, replace_missing);
}

#[derive(Args, Debug)]
pub struct EditCmd {
    #[arg(value_name = "ENTRY", help = "Entry path or partial path.")]
    pub entry: String,
    #[arg(
        long,
        value_name = "CMD",
        help = "Editor command to use instead of $EDITOR."
    )]
    pub editor: Option<String>,
    #[arg(long, help = "Rename the entry (new title).")]
    pub rename: Option<String>,
    #[arg(long, short = 'u', help = "Set username.")]
    pub username: Option<String>,
    #[arg(long, help = "Set URL.")]
    pub url: Option<String>,
    #[arg(long, help = "Set notes.")]
    pub notes: Option<String>,
    #[arg(long, help = "Set OTP/TOTP URI.")]
    pub otp: Option<String>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Set tags (comma or semicolon separated). Repeatable."
    )]
    pub tags: Vec<String>,
    #[arg(
        long,
        short = 'F',
        value_delimiter = ',',
        help = "Set a custom field (key=value). Repeatable."
    )]
    pub field: Vec<String>,
    #[arg(long, value_delimiter = ',', value_parser = ["username", "password", "url", "notes", "otp"], help = "Clear a field. Repeatable.")]
    pub clear: Vec<String>,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[command(flatten)]
    pub password: PasswordFlags,
}

impl EditCmd {
    fn has_direct_changes(&self) -> bool {
        self.rename.is_some()
            || self.username.is_some()
            || self.url.is_some()
            || self.notes.is_some()
            || self.otp.is_some()
            || !self.tags.is_empty()
            || !self.clear.is_empty()
            || !self.field.is_empty()
            || self.password.touched()
    }

    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let direct = self.has_direct_changes();
        if self.editor.is_some() && direct {
            bail!("--editor cannot be combined with direct field updates.");
        }
        ctx.open_database()?;
        let handle = ctx.db().resolve_entry(&self.entry)?;
        let id = handle.id;
        let mut report_path = handle.display_path();

        let changed = if direct {
            let mut changed = false;
            if let Some(rename) = &self.rename {
                ctx.db_mut().set_title(id, rename);
                report_path = with_title(&report_path, rename);
                changed = true;
            }
            for (name, value) in [
                ("username", &self.username),
                ("url", &self.url),
                ("notes", &self.notes),
                ("otp", &self.otp),
            ] {
                if let Some(value) = value {
                    ctx.db_mut().set_field(id, name, value);
                    changed = true;
                }
            }
            for field in &self.clear {
                ctx.db_mut().set_field(id, field, "");
                changed = true;
            }
            if !self.field.is_empty() {
                apply_custom_fields(ctx.db_mut(), id, &self.field)?;
                changed = true;
            }
            let tags = split_tags(&self.tags);
            if !tags.is_empty() {
                ctx.db_mut().set_tags(id, &tags);
                changed = true;
            }
            if self.password.touched() {
                let password = self.password.select(ctx, "New password: ", true)?;
                ctx.db_mut().set_field(id, "password", &password);
                changed = true;
            }
            changed
        } else {
            self.edit_via_editor(ctx, &handle, &mut report_path)?
        };

        if !changed {
            bail!("No changes requested.");
        }
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "path": report_path, "action": "edited"})
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{report_path}")?;
        Ok(())
    }

    fn edit_via_editor(
        &self,
        ctx: &mut Ctx,
        handle: &db::EntryHandle,
        report_path: &mut String,
    ) -> Result<bool> {
        let initial = editor::serialize(
            &handle.display_path(),
            &ctx.db().entry_title(handle.id),
            &ctx.db().entry_username(handle.id),
            &ctx.db().entry_password(handle.id),
            &ctx.db().entry_url(handle.id),
            &ctx.db().otp_uri(handle.id),
            &ctx.db().entry_notes(handle.id),
        );
        let body = editor::edit(&initial, self.editor.as_deref().unwrap_or(""))?;
        let fields = editor::parse(&body)?;
        let original = [
            ("title", ctx.db().entry_title(handle.id)),
            ("username", ctx.db().entry_username(handle.id)),
            ("password", ctx.db().entry_password(handle.id)),
            ("url", ctx.db().entry_url(handle.id)),
            ("otp", ctx.db().otp_uri(handle.id)),
            ("notes", ctx.db().entry_notes(handle.id)),
        ];
        let new_values = [
            ("title", fields.title.clone()),
            ("username", fields.username.clone()),
            ("password", fields.password.clone()),
            ("url", fields.url.clone()),
            ("otp", fields.otp.clone()),
            ("notes", fields.notes.clone()),
        ];
        let mut changed = false;
        for ((name, old), (_, new)) in original.iter().zip(new_values.iter()) {
            if old != new {
                ctx.db_mut().set_field(handle.id, name, new);
                if *name == "title" {
                    *report_path = with_title(report_path, new);
                }
                changed = true;
            }
        }
        Ok(changed)
    }
}

fn with_title(path: &str, title: &str) -> String {
    let mut parts = runtimex::split_path(path);
    if parts.is_empty() {
        return title.to_string();
    }
    let last = parts.len() - 1;
    parts[last] = title.to_string();
    runtimex::join_path(&parts)
}

#[derive(Args, Debug)]
pub struct GenerateCmd {
    #[arg(
        value_name = "ENTRY",
        help = "Entry path(s) or glob pattern(s). Use with --all."
    )]
    pub entry: Vec<String>,
    #[arg(long, help = "Generate new passwords for all existing entries.")]
    pub all: bool,
    #[arg(long, default_value_t = -1, help = "Clipboard timeout when --copy is set (seconds).")]
    pub timeout: i64,
    #[arg(long, short = 'u', help = "Set username on a new entry.")]
    pub username: Option<String>,
    #[arg(long, help = "Set URL on a new entry.")]
    pub url: Option<String>,
    #[arg(long, help = "Set notes on a new entry.")]
    pub notes: Option<String>,
    #[arg(long, help = "Set OTP/TOTP URI on a new entry.")]
    pub otp: Option<String>,
    #[arg(long, short = 'f', help = "Replace password of existing entries.")]
    pub force: bool,
    #[arg(
        long,
        short = 'L',
        default_value_t = 24,
        help = "Generated password length."
    )]
    pub length: usize,
    #[arg(long, help = "Allow lowercase in generated password.")]
    pub lower: bool,
    #[arg(long, help = "Allow uppercase in generated password.")]
    pub upper: bool,
    #[arg(long, help = "Allow digits in generated password.")]
    pub digits: bool,
    #[arg(long, help = "Allow symbols in generated password.")]
    pub symbols: bool,
    #[arg(long, help = "Exclude lowercase from generated password.")]
    pub no_lower: bool,
    #[arg(long, help = "Exclude uppercase from generated password.")]
    pub no_upper: bool,
    #[arg(long, help = "Exclude digits from generated password.")]
    pub no_digits: bool,
    #[arg(long, help = "Exclude symbols from generated password.")]
    pub no_symbols: bool,
    #[arg(long, value_name = "CHARS", help = "Custom set of symbol characters.")]
    pub symbol_chars: Option<String>,
    #[arg(
        long,
        alias = "clip",
        help = "Copy the generated password to the clipboard."
    )]
    pub copy: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(
        long = "tag-any",
        value_delimiter = ',',
        help = "Filter by tag (OR — at least one matches). Repeatable."
    )]
    pub tag_any: Vec<String>,
}

impl GenerateCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        if self.entry.is_empty() && !self.all {
            return Err(help_requested());
        }
        ctx.open_database()?;
        let targets = self.resolve_targets(ctx)?;
        let (lower, upper, digits, symbols) = super::resolve_charset_flags(
            self.lower,
            self.upper,
            self.digits,
            self.symbols,
            self.no_lower,
            self.no_upper,
            self.no_digits,
            self.no_symbols,
        );
        let symbol_chars = self.symbol_chars.clone().unwrap_or_default();
        let single = targets.len() == 1;
        let mut generated = 0usize;
        for target in &targets {
            let Some((id, password)) =
                self.apply_generation(ctx, target, lower, upper, digits, symbols, &symbol_chars)?
            else {
                continue;
            };
            self.print_entry_result(ctx, id, &password, single)?;
            generated += 1;
        }
        ctx.db_mut().save()?;
        self.report_final(ctx, generated)?;
        Ok(())
    }

    fn resolve_targets(&self, ctx: &mut Ctx) -> Result<Vec<String>> {
        if !self.all {
            return Ok(self.entry.clone());
        }
        let filter = self.entry.first().cloned().unwrap_or_default();
        let mut targets = Vec::new();
        for handle in ctx.db().sorted_entries() {
            let path = handle.display_path();
            if !filter.is_empty() && !match_glob(&filter, &path) {
                continue;
            }
            if !tag_matches(ctx.db(), &handle, &self.tag, &self.tag_any) {
                continue;
            }
            targets.push(path);
        }
        if targets.is_empty() {
            bail!("No matching entries found.");
        }
        let ok = ctx.confirm(
            &format!("Regenerate passwords for {} entries", targets.len()),
            &targets,
        )?;
        if !ok {
            bail!("Aborted.");
        }
        Ok(targets)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_generation(
        &self,
        ctx: &mut Ctx,
        target: &str,
        lower: bool,
        upper: bool,
        digits: bool,
        symbols: bool,
        symbol_chars: &str,
    ) -> Result<Option<(db::EntryId, String)>> {
        let normalized = runtimex::normalize_path(target);
        if normalized.is_empty() {
            return Ok(None);
        }
        let existing = ctx.db().find_entry_by_exact_path(&normalized);
        let id = match existing {
            Some(handle) if self.all => {
                ctx.db_mut().apply_fields(
                    handle.id,
                    self.username.as_deref(),
                    self.url.as_deref(),
                    self.notes.as_deref(),
                    self.otp.as_deref(),
                    false,
                );
                handle.id
            }
            None if self.all => return Ok(None),
            None => {
                let parts = runtimex::split_path(&normalized);
                let title = parts[parts.len() - 1].clone();
                let parent = ctx
                    .db_mut()
                    .ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
                let id = ctx
                    .db_mut()
                    .create_entry(parent.id, &title, "", "", "", "", "");
                ctx.db_mut().apply_fields(
                    id,
                    self.username.as_deref(),
                    self.url.as_deref(),
                    self.notes.as_deref(),
                    self.otp.as_deref(),
                    true,
                );
                id
            }
            Some(handle) if self.force => {
                ctx.db_mut().apply_fields(
                    handle.id,
                    self.username.as_deref(),
                    self.url.as_deref(),
                    self.notes.as_deref(),
                    self.otp.as_deref(),
                    false,
                );
                handle.id
            }
            Some(_) => {
                bail!("Entry already exists: {normalized}. Use --force to replace its password.");
            }
        };
        let password = pwgen::generate(self.length, lower, upper, digits, symbols, symbol_chars)?;
        ctx.db_mut().set_field(id, "password", &password);
        Ok(Some((id, password)))
    }

    fn print_entry_result(
        &self,
        ctx: &mut Ctx,
        id: db::EntryId,
        password: &str,
        single: bool,
    ) -> Result<()> {
        let path = ctx
            .db()
            .sorted_entries()
            .into_iter()
            .find(|handle| handle.id == id)
            .map(|handle| handle.display_path())
            .unwrap_or_default();
        if self.copy && single {
            let timeout = if self.timeout >= 0 {
                self.timeout
            } else {
                config::DEFAULT_CLIPBOARD_TIMEOUT
            };
            super::clipboard_write(password, timeout)?;
            writeln!(
                ctx.out,
                "{} {} {}",
                color::green("Generated new password for"),
                color::bold(&path),
                color::faint("and copied it to clipboard")
            )?;
            writeln!(
                ctx.out,
                "{}",
                color::faint(&password_strength_line(password))
            )?;
            return Ok(());
        }
        if single {
            writeln!(ctx.out, "{path}")?;
            writeln!(
                ctx.out,
                "{}",
                color::faint(&password_strength_line(password))
            )?;
            return Ok(());
        }
        writeln!(
            ctx.out,
            "  {} {} {}",
            color::green("✓"),
            color::bold(&path),
            color::faint(&password_strength_line(password))
        )?;
        Ok(())
    }

    fn report_final(&self, ctx: &mut Ctx, generated: usize) -> Result<()> {
        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "count": generated, "generated": generated})
            )?;
            return Ok(());
        }
        if generated > 1 {
            writeln!(
                ctx.out,
                "\n{}",
                color::green(&format!("Generated {generated} passwords."))
            )?;
        }
        Ok(())
    }
}
