//! Validation and reporting commands: doctor, audit, open, init, stats.
use super::Ctx;
use crate::color;
use crate::config;
use crate::db;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::Args;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

// --- doctor ----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct DoctorCmd {
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

#[derive(Serialize)]
struct ProfileStatus {
    name: String,
    status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    issues: Vec<String>,
}

impl DoctorCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let fc = ctx.file_config.clone();
        if fc.databases.is_empty() {
            return self.render_empty(ctx);
        }
        let statuses = collect_statuses(ctx, &fc);
        if self.json {
            return self.render_json(ctx, &statuses);
        }
        self.render_text(ctx, &statuses)
    }

    fn render_empty(&self, ctx: &mut Ctx) -> Result<()> {
        let message = format!("No database profiles configured in {}", ctx.config_path);
        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "config": ctx.config_path,
                    "default": "",
                    "profiles": [],
                    "error": message,
                }))?
            )?;
            return Ok(());
        }
        bail!("{message}")
    }

    fn render_json(&self, ctx: &mut Ctx, statuses: &[ProfileStatus]) -> Result<()> {
        let issues_count: usize = statuses.iter().map(|status| status.issues.len()).sum();
        writeln!(
            ctx.out,
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "config": ctx.config_path,
                "default": ctx.file_config.default_database,
                "profiles": statuses,
                "issues_count": issues_count,
            }))?
        )?;
        Ok(())
    }

    fn render_text(&self, ctx: &mut Ctx, statuses: &[ProfileStatus]) -> Result<()> {
        let fc = ctx.file_config.clone();
        writeln!(ctx.out, "{} {}", color::cyan("Config:"), ctx.config_path)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::cyan("Default:"),
            fc.default_database
        )?;
        let mut total = 0usize;
        for status in statuses {
            let profile = &fc.databases[&status.name];
            let state = if status.issues.is_empty() {
                color::green("OK")
            } else {
                color::red("ERROR")
            };
            writeln!(
                ctx.out,
                "{} {}: database={} password={}",
                state,
                color::bold(&status.name),
                profile.database,
                super::password_source_description(profile)
            )?;
            for issue in &status.issues {
                writeln!(ctx.out, "  {} {issue}", color::red("-"))?;
            }
            total += status.issues.len();
        }
        if total > 0 {
            writeln!(
                ctx.out,
                "{} {}",
                color::red("Doctor"),
                color::red(&format!("found {total} issue(s)"))
            )?;
            bail!("");
        }
        writeln!(ctx.out, "{}", color::green("Doctor found no issues"))?;
        Ok(())
    }
}

fn collect_statuses(ctx: &mut Ctx, fc: &config::FileConfig) -> Vec<ProfileStatus> {
    let mut out = Vec::new();
    for name in super::sorted_profile_names(fc) {
        let issues = profile_issues(ctx, fc, &name);
        out.push(ProfileStatus {
            name,
            status: if issues.is_empty() { "OK" } else { "ERROR" }.to_string(),
            issues,
        });
    }
    out
}

fn profile_issues(ctx: &mut Ctx, fc: &config::FileConfig, name: &str) -> Vec<String> {
    let profile = &fc.databases[name];
    let mut issues = Vec::new();
    if !file_exists(&profile.database) {
        issues.push(format!("database not found: {}", profile.database));
    }
    if !profile.password_file.is_empty() && !file_exists(&profile.password_file) {
        issues.push(format!(
            "password file not found: {}",
            profile.password_file
        ));
    }
    if !profile.key_file.is_empty() && !file_exists(&profile.key_file) {
        issues.push(format!("key file not found: {}", profile.key_file));
    }
    if !profile.password_database.is_empty()
        && !fc.databases.contains_key(&profile.password_database)
    {
        issues.push(format!(
            "password database profile not found: {}",
            profile.password_database
        ));
    }
    if profile.use_keyring {
        if let Err(err) = crate::keyring::available() {
            issues.push(format!("system keyring not available: {err}"));
        }
    }
    if issues.is_empty() {
        if let Err(err) = config::resolve_profile(fc, name, &super::RealFetcher, &mut *ctx.errw) {
            issues.push(err.to_string());
        }
    }
    issues
}

fn file_exists(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    std::fs::metadata(runtimex::expand_path(path))
        .map(|meta| !meta.is_dir())
        .unwrap_or(false)
}

// --- audit -----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct AuditCmd {
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

#[derive(Serialize, Clone)]
struct AuditIssue {
    entry: String,
    kind: String,
    detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    field: String,
}

impl AuditCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entries = ctx.db().sorted_entries();
        let mut issues = Vec::new();
        issues.extend(weak_password_issues(ctx.db(), &entries));
        issues.extend(reused_password_issues(ctx.db(), &entries));
        issues.extend(missing_field_issues(ctx.db(), &entries));
        issues.extend(duplicate_otp_issues(ctx.db(), &entries));

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "issues": issues,
                    "count": issues.len(),
                }))?
            )?;
            return Ok(());
        }
        if issues.is_empty() {
            writeln!(ctx.out, "{}", color::green("Audit: no issues found"))?;
            return Ok(());
        }
        let kinds = [
            ("weak_password", "Weak passwords"),
            ("reused_password", "Reused passwords"),
            ("missing_field", "Missing fields"),
            ("duplicate_otp", "Duplicate OTP seeds"),
        ];
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for issue in &issues {
            *counts.entry(issue.kind.as_str()).or_insert(0) += 1;
        }
        for (kind, label) in kinds {
            let count = counts.get(kind).copied().unwrap_or(0);
            if count == 0 {
                continue;
            }
            writeln!(ctx.out, "\n{} ({count}):", color::yellow(label))?;
            for issue in &issues {
                if issue.kind != kind {
                    continue;
                }
                let entry_part = if kind == "reused_password" || kind == "duplicate_otp" {
                    issue
                        .entry
                        .split(", ")
                        .map(color::bold)
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    color::bold(&issue.entry)
                };
                writeln!(ctx.out, "  {entry_part}: {}", issue.detail)?;
            }
        }
        writeln!(
            ctx.out,
            "\n{}",
            color::red(&format!("Audit: {} issue(s) found", issues.len()))
        )?;
        Ok(())
    }
}

fn weak_password_issues(database: &db::DB, entries: &[db::EntryHandle]) -> Vec<AuditIssue> {
    let mut out = Vec::new();
    for entry in entries {
        let password = database.entry_password(entry.id);
        if password.is_empty() {
            continue;
        }
        if let Some(reason) = weak_password_reason(&password) {
            out.push(AuditIssue {
                entry: entry.display_path(),
                kind: "weak_password".into(),
                detail: reason,
                field: "password".into(),
            });
        }
    }
    out
}

fn reused_password_issues(database: &db::DB, entries: &[db::EntryHandle]) -> Vec<AuditIssue> {
    let mut groups: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for entry in entries {
        let password = database.entry_password(entry.id);
        if password.is_empty() {
            continue;
        }
        let mut hasher = Sha256::new();
        hasher.update(password.as_bytes());
        let key: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        match groups.get_mut(&key) {
            Some((plain, paths)) => {
                if *plain == password {
                    paths.push(entry.display_path());
                }
            }
            None => {
                groups.insert(key, (password, vec![entry.display_path()]));
            }
        }
    }
    let mut out = Vec::new();
    for (_, (_, paths)) in groups {
        if paths.len() > 1 {
            out.push(AuditIssue {
                entry: paths.join(", "),
                kind: "reused_password".into(),
                detail: format!("Same password used by {} entries", paths.len()),
                field: "password".into(),
            });
        }
    }
    out
}

fn missing_field_issues(database: &db::DB, entries: &[db::EntryHandle]) -> Vec<AuditIssue> {
    let mut out = Vec::new();
    for entry in entries {
        if database.entry_username(entry.id).is_empty() {
            out.push(AuditIssue {
                entry: entry.display_path(),
                kind: "missing_field".into(),
                detail: "Username is empty".into(),
                field: "username".into(),
            });
        }
        if database.entry_url(entry.id).is_empty() {
            out.push(AuditIssue {
                entry: entry.display_path(),
                kind: "missing_field".into(),
                detail: "URL is empty".into(),
                field: "url".into(),
            });
        }
    }
    out
}

fn duplicate_otp_issues(database: &db::DB, entries: &[db::EntryHandle]) -> Vec<AuditIssue> {
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in entries {
        let otp = database.otp_uri(entry.id);
        if otp.is_empty() {
            continue;
        }
        groups.entry(otp).or_default().push(entry.display_path());
    }
    let mut out = Vec::new();
    for (_, paths) in groups {
        if paths.len() > 1 {
            out.push(AuditIssue {
                entry: paths.join(", "),
                kind: "duplicate_otp".into(),
                detail: format!("Same TOTP seed used by {} entries", paths.len()),
                field: "otp".into(),
            });
        }
    }
    out
}

pub fn weak_password_reason(password: &str) -> Option<String> {
    let length = password.chars().count();
    if length < 8 {
        return Some(format!("Too short ({length} characters, minimum 8)"));
    }
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut has_symbol = false;
    for c in password.chars() {
        if c.is_uppercase() {
            has_upper = true;
        } else if c.is_lowercase() {
            has_lower = true;
        } else if c.is_numeric() {
            has_digit = true;
        } else if crate::pwgen::is_symbol(c) {
            has_symbol = true;
        }
    }
    let classes = [has_upper, has_lower, has_digit, has_symbol]
        .iter()
        .filter(|v| **v)
        .count();
    if classes < 2 {
        return Some(
            "Only one character class (need at least 2: upper, lower, digit, symbol)".into(),
        );
    }
    if length < 12 && classes < 3 {
        return Some(format!(
            "Short password with only {classes} character classes"
        ));
    }
    if is_common_password(password) {
        return Some("Common/easily guessable password".into());
    }
    None
}

fn is_common_password(password: &str) -> bool {
    COMMON_PASSWORDS.contains(&password.to_lowercase().as_str())
}

const COMMON_PASSWORDS: [&str; 28] = [
    "password",
    "123456",
    "12345678",
    "123456789",
    "1234567890",
    "qwerty",
    "qwerty123",
    "abc123",
    "111111",
    "123123",
    "admin",
    "letmein",
    "welcome",
    "monkey",
    "dragon",
    "master",
    "football",
    "baseball",
    "iloveyou",
    "trustno1",
    "sunshine",
    "princess",
    "1234",
    "12345",
    "1234567",
    "passw0rd",
    "password1",
    "p@ssword",
];

// --- open ------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct OpenCmd {
    #[arg(value_name = "ENTRY", help = "Entry path or partial path.")]
    pub entry: String,
}

impl OpenCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        let url = ctx.db().entry_url(entry.id);
        if url.is_empty() {
            bail!("Entry '{}' has no URL.", entry.display_path());
        }
        let argv = super::pick::open_command();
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
}

// --- init ------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct InitCmd {
    #[arg(
        long,
        value_name = "PATH",
        default_value = "~/.local/share/kpass/default.kdbx",
        help = "Path for the new database file."
    )]
    pub path: String,
    #[arg(long, short = 'f', help = "Overwrite an existing database.")]
    pub force: bool,
    #[arg(
        long = "no-config",
        help = "Skip writing a config profile — only create the database."
    )]
    pub no_config: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl InitCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let db_path = runtimex::expand_path(&self.path);
        if db_path.is_empty() {
            bail!("Database path cannot be empty.");
        }
        if std::fs::metadata(&db_path).is_ok() {
            if !self.force {
                bail!("Database already exists: {db_path} (use --force to overwrite)");
            }
            std::fs::remove_file(&db_path)
                .map_err(|err| anyhow::anyhow!("Cannot remove existing database: {err}"))?;
        }
        let password = runtimex::prompt_secret("New master password: ", false)?;
        let confirmed = runtimex::prompt_secret("Confirm master password: ", false)?;
        if password != confirmed {
            bail!("Passwords do not match.");
        }
        db::create(&db_path, &password, "")?;

        let mut config_path = String::new();
        let mut profile_written = false;
        if !self.no_config {
            match ensure_config(&db_path, "") {
                Ok(path) => {
                    config_path = path;
                    profile_written = true;
                }
                Err(err) => {
                    writeln!(
                        ctx.errw,
                        "Warning: database created but config not written: {err}"
                    )?;
                }
            }
        }

        if self.json {
            let mut payload = serde_json::json!({"status": "ok", "database": db_path});
            if profile_written {
                payload["config"] = serde_json::Value::String(config_path.clone());
            }
            writeln!(ctx.out, "{payload}")?;
            return Ok(());
        }
        writeln!(ctx.out, "Created {db_path}")?;
        if profile_written {
            writeln!(ctx.out, "Config written to {config_path}")?;
        }
        writeln!(ctx.out, "\nTry:")?;
        writeln!(ctx.out, "  kpass ls")?;
        writeln!(ctx.out, "  kpass insert work/email")?;
        Ok(())
    }
}

fn ensure_config(db_path: &str, key_file: &str) -> Result<String> {
    let config_path = runtimex::config_file_path("");
    if let Some(dir) = Path::new(&config_path).parent() {
        std::fs::create_dir_all(dir)
            .map_err(|err| anyhow::anyhow!("cannot create config directory: {err}"))?;
    }
    let mut fc = config::FileConfig {
        default_database: "default".to_string(),
        databases: BTreeMap::new(),
    };
    if let Ok((existing, _)) = config::load(&config_path) {
        fc = existing;
    }
    if fc.default_database.is_empty() {
        fc.default_database = "default".to_string();
    }
    if !fc.databases.contains_key("default") {
        fc.default_database = "default".to_string();
        fc.databases.insert(
            "default".to_string(),
            config::Profile {
                database: db_path.to_string(),
                key_file: key_file.to_string(),
                ..Default::default()
            },
        );
    }
    config::write_atomic(&config_path, &fc)
        .map_err(|err| anyhow::anyhow!("cannot write config: {err}"))?;
    Ok(config_path)
}

// --- stats -----------------------------------------------------------------

#[derive(Args, Debug)]
pub struct StatsCmd {
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

#[derive(Serialize)]
struct TagPair {
    tag: String,
    count: usize,
}

#[derive(Default)]
struct DbStats {
    database: String,
    file_size: u64,
    file_modified: String,
    entry_count: usize,
    group_count: usize,
    tag_count: usize,
    with_password: usize,
    with_url: usize,
    with_otp: usize,
    with_notes: usize,
    with_attach: usize,
    weak_count: usize,
    top_tags: Vec<TagPair>,
}

impl StatsCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let stats = collect_stats(ctx);
        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::to_string(&serde_json::json!({
                    "database": stats.database,
                    "size_bytes": stats.file_size,
                    "modified": stats.file_modified,
                    "entries": stats.entry_count,
                    "groups": stats.group_count,
                    "tags": stats.tag_count,
                    "with_password": stats.with_password,
                    "with_url": stats.with_url,
                    "with_otp": stats.with_otp,
                    "with_notes": stats.with_notes,
                    "with_attach": stats.with_attach,
                    "weak_passwords": stats.weak_count,
                    "top_tags": stats.top_tags,
                }))?
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{} {}", color::bold("Database:"), stats.database)?;
        if stats.file_size > 0 {
            writeln!(
                ctx.out,
                "  {} {} ({})",
                color::faint("File:"),
                db::format_size(stats.file_size),
                stats.file_modified
            )?;
        }
        writeln!(ctx.out)?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::cyan("Entries:"),
            stats.entry_count
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::cyan("Groups:"),
            stats.group_count
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::cyan("Unique tags:"),
            stats.tag_count
        )?;
        writeln!(ctx.out)?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("With password:"),
            stats.with_password
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("With URL:"),
            stats.with_url
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("With OTP:"),
            stats.with_otp
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("With notes:"),
            stats.with_notes
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("With attachments:"),
            stats.with_attach
        )?;
        if stats.weak_count > 0 {
            writeln!(
                ctx.out,
                "  {} {}",
                color::red("Weak passwords:"),
                stats.weak_count
            )?;
        }
        if !stats.top_tags.is_empty() {
            writeln!(ctx.out, "\n{}", color::faint("Top tags:"))?;
            for pair in &stats.top_tags {
                writeln!(
                    ctx.out,
                    "  {} {}",
                    color::bold(&pair.tag),
                    color::faint(&format!("({})", pair.count))
                )?;
            }
        }
        Ok(())
    }
}

fn collect_stats(ctx: &mut Ctx) -> DbStats {
    let entries = ctx.db().sorted_entries();
    let groups = ctx.db().sorted_groups();
    let tags = ctx.db().all_tags();
    let database = ctx
        .cfg
        .as_ref()
        .map(|cfg| cfg.database.clone())
        .unwrap_or_default();
    let mut stats = DbStats {
        database,
        entry_count: entries.len(),
        group_count: groups.len(),
        tag_count: tags.len(),
        top_tags: top_tags(&tags, 5),
        ..Default::default()
    };
    for entry in &entries {
        let password = ctx.db().entry_password(entry.id);
        if !password.is_empty() {
            stats.with_password += 1;
            if weak_password_reason(&password).is_some() {
                stats.weak_count += 1;
            }
        }
        if !ctx.db().entry_url(entry.id).is_empty() {
            stats.with_url += 1;
        }
        if !ctx.db().otp_uri(entry.id).is_empty() {
            stats.with_otp += 1;
        }
        if !ctx.db().entry_notes(entry.id).is_empty() {
            stats.with_notes += 1;
        }
        if !ctx.db().attachment_list(entry.id).is_empty() {
            stats.with_attach += 1;
        }
    }
    if let Ok(meta) = std::fs::metadata(&stats.database) {
        stats.file_size = meta.len();
        if let Ok(modified) = meta.modified() {
            let modified: chrono::DateTime<chrono::Local> = modified.into();
            stats.file_modified = modified.format("%Y-%m-%d %H:%M:%S").to_string();
        }
    }
    stats
}

fn top_tags(tags: &BTreeMap<String, usize>, limit: usize) -> Vec<TagPair> {
    let mut pairs: Vec<TagPair> = tags
        .iter()
        .map(|(tag, count)| TagPair {
            tag: tag.clone(),
            count: *count,
        })
        .collect();
    pairs.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    pairs.truncate(limit);
    pairs
}
