//! Import/export and database merge commands.
use super::Ctx;
use crate::color;
use crate::db;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::Args;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use walkdir::WalkDir;

// --- export ----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct ExportCmd {
    #[arg(long, short = 'o', default_value = "json", value_parser = ["json", "csv"], help = "Output format.")]
    pub format: String,
    #[arg(long, value_name = "PATH", help = "Write to file instead of stdout.")]
    pub output: Option<String>,
    #[arg(long, short = 'f', help = "Overwrite an existing output file.")]
    pub force: bool,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(
        long = "tag-any",
        value_delimiter = ',',
        help = "Filter by tag (OR — at least one matches). Repeatable."
    )]
    pub tag_any: Vec<String>,
}

impl ExportCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let mut entries = ctx.db().sorted_entries();
        if !self.tag.is_empty() || !self.tag_any.is_empty() {
            entries.retain(|handle| super::tag_matches(ctx.db(), handle, &self.tag, &self.tag_any));
        }
        if entries.is_empty() {
            bail!("No entries to export.");
        }

        if let Some(output) = &self.output {
            let output_path = runtimex::expand_path(output);
            if std::fs::metadata(&output_path).is_ok() && !self.force {
                bail!("Output file already exists: {output_path}. Use --force to overwrite.");
            }
            let mut options = std::fs::OpenOptions::new();
            options.create(true).write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&output_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            }
            let database = ctx.db.as_ref().expect("database is open");
            export_to(&mut file, database, &entries, &self.format)
        } else {
            let database = ctx.db.as_ref().expect("database is open");
            export_to(&mut *ctx.out, database, &entries, &self.format)
        }
    }
}

fn export_to(
    out: &mut dyn Write,
    database: &db::DB,
    entries: &[db::EntryHandle],
    format: &str,
) -> Result<()> {
    match format {
        "csv" => export_csv(out, database, entries),
        _ => export_json(out, database, entries),
    }
}

fn export_json(out: &mut dyn Write, database: &db::DB, entries: &[db::EntryHandle]) -> Result<()> {
    let items: Vec<db::EntryJson> = entries
        .iter()
        .map(|entry| database.to_json_value(entry))
        .collect();
    serde_json::to_writer_pretty(&mut *out, &items)?;
    writeln!(out)?;
    Ok(())
}

fn export_csv(out: &mut dyn Write, database: &db::DB, entries: &[db::EntryHandle]) -> Result<()> {
    let mut writer = csv::Writer::from_writer(out);
    writer.write_record([
        "path", "title", "username", "password", "url", "notes", "otp",
    ])?;
    for entry in entries {
        let mut row = vec![
            entry.display_path(),
            database.entry_title(entry.id),
            database.entry_username(entry.id),
            database.entry_password(entry.id),
            database.entry_url(entry.id),
            database.entry_notes(entry.id),
            database.otp_uri(entry.id),
        ];
        for (key, value) in database.custom_fields(entry.id) {
            row.push(format!("{key}={value}"));
        }
        writer.write_record(&row)?;
    }
    writer.flush()?;
    Ok(())
}

// --- import ----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct ImportCmd {
    #[arg(value_name = "SOURCE", help = "Source file to import (CSV or JSON).")]
    pub source: String,
    #[arg(long, short = 'o', default_value = "json", value_parser = ["json", "csv"], help = "Input format.")]
    pub format: String,
    #[arg(long = "on-conflict", default_value = "skip", value_parser = ["error", "skip", "overwrite", "rename"], help = "On path conflict: error, skip, overwrite, rename.")]
    pub on_conflict: String,
    #[arg(long, short = 'f', help = "Skip confirmation prompt.")]
    pub force: bool,
}

impl ImportCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let data = std::fs::read_to_string(&self.source)?;
        let imported = match self.format.as_str() {
            "csv" => parse_csv_import(&data)?,
            _ => parse_json_import(&data)?,
        };
        apply_import(ctx, imported, &self.on_conflict, self.force)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ImportEntry {
    pub path: String,
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: String,
    pub notes: String,
    pub otp: String,
    pub custom: BTreeMap<String, String>,
}

fn str_val(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    match map.get(key) {
        Some(serde_json::Value::String(value)) => value.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(value) => value.to_string(),
    }
}

fn parse_json_import(data: &str) -> Result<Vec<ImportEntry>> {
    let raw: serde_json::Value =
        serde_json::from_str(data).map_err(|err| anyhow::anyhow!("invalid JSON: {err}"))?;
    let array = raw
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("invalid JSON: expected an array of entries"))?;
    let mut out = Vec::new();
    for item in array {
        let map = item
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("invalid JSON: entry is not an object"))?;
        let mut entry = ImportEntry {
            path: str_val(map, "path"),
            title: str_val(map, "title"),
            username: str_val(map, "username"),
            password: str_val(map, "password"),
            url: str_val(map, "url"),
            notes: str_val(map, "notes"),
            otp: str_val(map, "otp"),
            custom: BTreeMap::new(),
        };
        if let Some(custom) = map.get("custom_fields").and_then(|v| v.as_object()) {
            for (key, value) in custom {
                let value = match value {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                entry.custom.insert(key.clone(), value);
            }
        }
        if entry.path.is_empty() {
            bail!("entry missing 'path' field");
        }
        out.push(entry);
    }
    Ok(out)
}

fn parse_csv_import(data: &str) -> Result<Vec<ImportEntry>> {
    let mut reader = csv::Reader::from_reader(data.as_bytes());
    let headers = reader
        .headers()
        .map_err(|err| anyhow::anyhow!("invalid CSV: {err}"))?
        .clone();
    let mut columns: BTreeMap<String, usize> = BTreeMap::new();
    for (index, header) in headers.iter().enumerate() {
        columns.insert(header.trim().to_lowercase(), index);
    }
    let Some(path_index) = columns.get("path").copied() else {
        bail!("CSV must have a 'path' column");
    };
    let mut out = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|err| anyhow::anyhow!("invalid CSV: {err}"))?;
        let get = |name: &str| -> String {
            columns
                .get(name)
                .and_then(|index| record.get(*index))
                .unwrap_or("")
                .to_string()
        };
        let path = record.get(path_index).unwrap_or("").to_string();
        if path.is_empty() {
            continue;
        }
        let mut entry = ImportEntry {
            path,
            title: get("title"),
            username: get("username"),
            password: get("password"),
            url: get("url"),
            notes: get("notes"),
            otp: get("otp"),
            custom: BTreeMap::new(),
        };
        const KNOWN: [&str; 7] = [
            "path", "title", "username", "password", "url", "notes", "otp",
        ];
        for (column, index) in &columns {
            if KNOWN.contains(&column.as_str()) {
                continue;
            }
            let value = record.get(*index).unwrap_or("");
            if value.is_empty() {
                continue;
            }
            if let Some((key, val)) = value.split_once('=') {
                entry.custom.insert(key.to_string(), val.to_string());
            } else {
                entry.custom.insert(column.clone(), value.to_string());
            }
        }
        out.push(entry);
    }
    Ok(out)
}

pub fn apply_import(
    ctx: &mut Ctx,
    mut imported: Vec<ImportEntry>,
    on_conflict: &str,
    force: bool,
) -> Result<()> {
    if imported.is_empty() {
        bail!("No entries found in import file.");
    }
    if !force {
        let details: Vec<String> = imported.iter().map(|entry| entry.path.clone()).collect();
        let ok = ctx.confirm(&format!("Import {} entries", imported.len()), &details)?;
        if !ok {
            bail!("Aborted.");
        }
    }

    let mut created = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    for entry in &mut imported {
        let mut existing = ctx.db().find_entry_by_exact_path(&entry.path);
        if let Some(handle) = existing.clone() {
            match on_conflict {
                "error" => bail!("Entry already exists: {}", entry.path),
                "skip" => {
                    skipped += 1;
                    continue;
                }
                "overwrite" => {
                    apply_import_fields(ctx.db_mut(), handle.id, entry);
                    updated += 1;
                }
                "rename" => {
                    entry.path = find_available_path(ctx.db(), &entry.path);
                    entry.title = super::last_segment(&entry.path);
                    existing = None;
                }
                other => bail!("unknown conflict strategy: {other}"),
            }
        }
        if existing.is_none() {
            let id = create_entry_from_import(ctx.db_mut(), entry);
            apply_import_fields(ctx.db_mut(), id, entry);
            created += 1;
        }
    }
    ctx.db_mut().save()?;

    writeln!(
        ctx.out,
        "{} {}, {} {}, {} {}",
        color::green("Created:"),
        created,
        color::yellow("Updated:"),
        updated,
        color::faint("Skipped:"),
        skipped
    )?;
    Ok(())
}

fn apply_import_fields(database: &mut db::DB, id: db::EntryId, entry: &ImportEntry) {
    if !entry.title.is_empty() {
        database.set_title(id, &entry.title);
    }
    for (name, value) in [
        ("username", &entry.username),
        ("password", &entry.password),
        ("url", &entry.url),
        ("notes", &entry.notes),
        ("otp", &entry.otp),
    ] {
        if !value.is_empty() {
            database.set_field(id, name, value);
        }
    }
    for (key, value) in &entry.custom {
        database.set_field(id, key, value);
    }
}

fn create_entry_from_import(database: &mut db::DB, entry: &ImportEntry) -> db::EntryId {
    let parts = runtimex::split_path(&entry.path);
    let mut title = parts[parts.len() - 1].clone();
    if !entry.title.is_empty() {
        title = entry.title.clone();
    }
    let parent = database.ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
    database.create_entry(
        parent.id,
        &title,
        &entry.username,
        &entry.password,
        &entry.url,
        &entry.notes,
        &entry.otp,
    )
}

fn find_available_path(database: &db::DB, base: &str) -> String {
    let mut index = 1usize;
    loop {
        let candidate = format!("{base} ({index})");
        if database.find_entry_by_exact_path(&candidate).is_none() {
            return candidate;
        }
        index += 1;
    }
}

// --- import-pass -----------------------------------------------------------

#[derive(Args, Debug)]
pub struct ImportPassCmd {
    #[arg(
        value_name = "STORE",
        help = "Path to pass store (default $PASSWORD_STORE_DIR or ~/.password-store)."
    )]
    pub store: Option<String>,
    #[arg(
        long = "gpg-binary",
        default_value = "gpg",
        value_name = "BIN",
        help = "GPG binary to use for decryption."
    )]
    pub gpg_binary: String,
    #[arg(long = "on-conflict", default_value = "skip", value_parser = ["error", "skip", "overwrite", "rename"], help = "On path conflict: error, skip, overwrite, rename.")]
    pub on_conflict: String,
    #[arg(long, short = 'f', help = "Skip confirmation prompt.")]
    pub force: bool,
}

impl ImportPassCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let store = resolve_pass_store(self.store.as_deref().unwrap_or(""))?;
        ctx.open_database()?;
        let imported = walk_pass_store(&store, &self.gpg_binary)?;
        apply_import(ctx, imported, &self.on_conflict, self.force)
    }
}

fn resolve_pass_store(explicit: &str) -> Result<String> {
    let mut candidate = explicit.to_string();
    if candidate.is_empty() {
        candidate = std::env::var("PASSWORD_STORE_DIR").unwrap_or_default();
    }
    if candidate.is_empty() {
        candidate = "~/.password-store".to_string();
    }
    let candidate = runtimex::expand_path(&candidate);
    let meta = std::fs::metadata(&candidate)
        .map_err(|_| anyhow::anyhow!("pass store not found: {candidate}"))?;
    if !meta.is_dir() {
        bail!("pass store is not a directory: {candidate}");
    }
    Ok(candidate)
}

fn decrypt_with_gpg(binary: &str, path: &str) -> Result<Vec<u8>> {
    let output = std::process::Command::new(binary)
        .args(["--decrypt", "--quiet", path])
        .stderr(std::process::Stdio::inherit())
        .output()?;
    if !output.status.success() {
        bail!(
            "gpg decrypt failed for {path}: exit status {}",
            output.status.code().unwrap_or(-1)
        );
    }
    Ok(output.stdout)
}

fn walk_pass_store(root: &str, gpg_binary: &str) -> Result<Vec<ImportEntry>> {
    let mut entries = Vec::new();
    let root_path = Path::new(root).to_path_buf();
    let walker = WalkDir::new(root).into_iter().filter_entry(|entry| {
        !(entry.file_type().is_dir()
            && entry.path() != root_path
            && entry.file_name().to_string_lossy().starts_with('.'))
    });
    for item in walker {
        let item = item?;
        let path = item.path();
        if item.file_type().is_dir() {
            continue;
        }
        let name = item.file_name().to_string_lossy();
        if !name.ends_with(".gpg") || name.starts_with('.') {
            continue;
        }
        let relative = path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        let rel_path = relative.trim_end_matches(".gpg").to_string();
        let plaintext = decrypt_with_gpg(gpg_binary, &path.to_string_lossy())
            .map_err(|err| anyhow::anyhow!("{rel_path}: {err}"))?;
        entries.push(parse_pass_entry(&rel_path, &plaintext));
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn parse_pass_entry(rel_path: &str, content: &[u8]) -> ImportEntry {
    let text = String::from_utf8_lossy(content).replace("\r\n", "\n");
    let text = text.trim_end_matches('\n');
    let lines: Vec<&str> = text.split('\n').collect();
    let mut entry = ImportEntry {
        path: rel_path.to_string(),
        title: super::last_segment(rel_path),
        custom: BTreeMap::new(),
        ..Default::default()
    };
    if let Some(first) = lines.first() {
        entry.password = first.to_string();
    }
    let mut notes: Vec<String> = Vec::new();
    for line in lines.iter().skip(1) {
        if line.starts_with("otpauth://") {
            if entry.otp.is_empty() {
                entry.otp = line.trim().to_string();
            }
            continue;
        }
        if let Some((key, value)) = split_kv(line) {
            match key.to_lowercase().as_str() {
                "login" | "user" | "username" => {
                    if entry.username.is_empty() {
                        entry.username = value;
                        continue;
                    }
                }
                "url" | "website" => {
                    if entry.url.is_empty() {
                        entry.url = value;
                        continue;
                    }
                }
                "email" => {
                    if entry.username.is_empty() {
                        entry.username = value;
                        continue;
                    }
                    entry.custom.insert("email".to_string(), value);
                    continue;
                }
                "otp" | "otpauth" => {
                    if entry.otp.is_empty() {
                        entry.otp = value;
                        continue;
                    }
                }
                "password" | "pass" => {
                    continue;
                }
                other => {
                    entry.custom.insert(other.to_string(), value);
                    continue;
                }
            }
        }
        notes.push(line.to_string());
    }
    while notes
        .first()
        .map(|line| line.trim().is_empty())
        .unwrap_or(false)
    {
        notes.remove(0);
    }
    while notes
        .last()
        .map(|line| line.trim().is_empty())
        .unwrap_or(false)
    {
        notes.pop();
    }
    entry.notes = notes.join("\n");
    entry
}

fn split_kv(line: &str) -> Option<(String, String)> {
    let index = line.find(':')?;
    if index == 0 {
        return None;
    }
    let key = &line[..index];
    if key.contains(' ') || key.contains('\t') {
        return None;
    }
    let value = line[index + 1..].trim().to_string();
    Some((key.to_string(), value))
}

// --- merge -----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct MergeCmd {
    #[arg(value_name = "SOURCE", help = "Source database file to merge from.")]
    pub source: String,
    #[arg(
        long = "source-password-file",
        value_name = "PATH",
        help = "Password file for the source database."
    )]
    pub source_password_file: Option<String>,
    #[arg(
        long = "source-key-file",
        value_name = "PATH",
        help = "Key file for the source database."
    )]
    pub source_key_file: Option<String>,
    #[arg(long = "on-conflict", default_value = "rename", value_parser = ["error", "skip", "overwrite", "rename"], help = "On path conflict: error, skip, overwrite, or rename.")]
    pub on_conflict: String,
    #[arg(long = "rename-suffix", help = "Suffix appended to renamed entries.")]
    pub rename_suffix: Option<String>,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl MergeCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let target_cfg = ctx.cfg.as_ref().expect("config is resolved");
        let target_abs = super::abs_path(&target_cfg.database);
        let source_abs = super::abs_path(&self.source);
        if target_abs == source_abs {
            bail!("Source and target database must be different.");
        }
        let source = db::DB::open_simple(
            &self.source,
            self.source_password_file.as_deref().unwrap_or(""),
            self.source_key_file.as_deref().unwrap_or(""),
            "",
        )?;
        let strategy = db::ConflictStrategy::parse(&self.on_conflict)?;
        let stats = ctx.db_mut().merge(
            &source,
            &db::MergeOpts {
                on_conflict: strategy,
                rename_suffix: self.rename_suffix.clone().unwrap_or_default(),
            },
        )?;
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({
                    "status": "ok",
                    "imported": stats.imported,
                    "overwritten": stats.overwritten,
                    "skipped": stats.skipped,
                    "renamed": stats.renamed,
                })
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{} {}", color::cyan("Imported:"), stats.imported)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::yellow("Overwritten:"),
            stats.overwritten
        )?;
        writeln!(ctx.out, "{} {}", color::faint("Skipped:"), stats.skipped)?;
        writeln!(ctx.out, "{} {}", color::faint("Renamed:"), stats.renamed)?;
        Ok(())
    }
}
