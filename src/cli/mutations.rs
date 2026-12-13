//! Mutating commands: remove, move, duplicate, mkdir, clean.
use super::{match_glob, Ctx};
use crate::color;
use crate::db;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::Args;
use std::io::Write;

#[derive(Args, Debug)]
pub struct RemoveCmd {
    #[arg(value_name = "ENTRY", required = true, num_args = 1.., help = "Entry path(s) or glob pattern(s) to delete.")]
    pub entry: Vec<String>,
    #[arg(long, short = 'f', help = "Skip the y/N confirmation prompt.")]
    pub force: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[arg(
        long = "dry-run",
        help = "Show what would be deleted without actually deleting."
    )]
    pub dry_run: bool,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(
        long = "tag-any",
        value_delimiter = ',',
        help = "Filter by tag (OR — at least one matches). Repeatable."
    )]
    pub tag_any: Vec<String>,
}

impl RemoveCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let mut entries = expand_entries(ctx.db(), &self.entry)?;
        if !self.tag.is_empty() || !self.tag_any.is_empty() {
            entries.retain(|handle| super::tag_matches(ctx.db(), handle, &self.tag, &self.tag_any));
        }
        if entries.is_empty() {
            bail!("No matching entries found.");
        }

        if !self.force {
            self.confirm_deletion(ctx, &entries)?;
        }

        if self.dry_run {
            writeln!(
                ctx.out,
                "{} {}",
                color::yellow("Would delete"),
                color::bold(&format!("{} entries", entries.len()))
            )?;
            for entry in &entries {
                writeln!(ctx.out, "  {}", color::bold(&entry.display_path()))?;
            }
            return Ok(());
        }

        let mut parent_paths: Vec<String> = Vec::new();
        for entry in &entries {
            let parent = entry.parent_path();
            if !parent.is_empty() && !parent_paths.contains(&parent) {
                parent_paths.push(parent);
            }
            ctx.db_mut().delete_entry(entry.id)?;
        }

        if !self.force {
            parent_paths.sort();
            for parent in parent_paths {
                let still_has_entries = ctx
                    .db()
                    .sorted_entries()
                    .iter()
                    .any(|entry| entry.parent_path() == parent);
                if still_has_entries {
                    continue;
                }
                if ctx.db().resolve_group(&parent).is_err() {
                    continue;
                }
                let ok = ctx.confirm("Remove empty group", std::slice::from_ref(&parent))?;
                if ok {
                    ctx.db_mut().remove_group(&parent)?;
                }
            }
        }

        ctx.db_mut().save()?;
        self.report(ctx, &entries)?;
        Ok(())
    }

    fn confirm_deletion(&self, ctx: &mut Ctx, entries: &[db::EntryHandle]) -> Result<()> {
        if entries.len() == 1 {
            let database = ctx.db.as_ref().expect("database is open");
            print_entry_context(&mut *ctx.out, database, &entries[0])?;
            let path = entries[0].display_path();
            let ok = ctx.confirm("Delete", &[path])?;
            if !ok {
                bail!("Aborted.");
            }
            return Ok(());
        }
        let details: Vec<String> = entries
            .iter()
            .map(|entry| {
                let username = ctx.db().entry_username(entry.id);
                if username.is_empty() {
                    entry.display_path()
                } else {
                    format!("{} ({username})", entry.display_path())
                }
            })
            .collect();
        let ok = ctx.confirm(&format!("Delete {} entries", entries.len()), &details)?;
        if !ok {
            bail!("Aborted.");
        }
        Ok(())
    }

    fn report(&self, ctx: &mut Ctx, entries: &[db::EntryHandle]) -> Result<()> {
        if self.json {
            let paths: Vec<String> = entries.iter().map(db::EntryHandle::display_path).collect();
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "count": entries.len(), "paths": paths})
            )?;
            return Ok(());
        }
        if entries.len() == 1 {
            writeln!(ctx.out, "{}", color::green("Deleted 1 entry."))?;
        } else {
            writeln!(
                ctx.out,
                "{}",
                color::green(&format!("Deleted {} entries.", entries.len()))
            )?;
        }
        Ok(())
    }
}

pub fn print_entry_context(
    out: &mut dyn Write,
    database: &db::DB,
    entry: &db::EntryHandle,
) -> Result<()> {
    writeln!(out)?;
    writeln!(out, "{}", color::bold(&entry.display_path()))?;
    let username = database.entry_username(entry.id);
    if !username.is_empty() {
        writeln!(out, "  {} {username}", color::cyan("Username:"))?;
    }
    let url = database.entry_url(entry.id);
    if !url.is_empty() {
        writeln!(out, "  {} {url}", color::cyan("URL:"))?;
    }
    if !database.otp_uri(entry.id).is_empty() {
        writeln!(out, "  {} {}", color::cyan("TOTP:"), color::green("yes"))?;
    }
    let attachments = database.attachment_list(entry.id);
    if !attachments.is_empty() {
        writeln!(
            out,
            "  {} {}",
            color::cyan("Attachments:"),
            attachments.join(", ")
        )?;
    }
    let notes = database.entry_notes(entry.id);
    if !notes.is_empty() {
        let first_line = notes.split('\n').next().unwrap_or("");
        let first_line: String = if first_line.chars().count() > 60 {
            let mut truncated: String = first_line.chars().take(57).collect();
            truncated.push('…');
            truncated
        } else {
            first_line.to_string()
        };
        writeln!(out, "  {} {first_line}", color::cyan("Notes:"))?;
    }
    Ok(())
}

pub fn expand_entries(database: &db::DB, patterns: &[String]) -> Result<Vec<db::EntryHandle>> {
    let all = database.sorted_entries();
    let mut result: Vec<db::EntryHandle> = Vec::new();
    for pattern in patterns {
        let mut matched = false;
        for entry in &all {
            if entry.display_path() == *pattern {
                result.push(entry.clone());
                matched = true;
            }
        }
        if matched {
            continue;
        }
        let mut glob_matched = false;
        for entry in &all {
            if match_glob(pattern, &entry.display_path()) {
                result.push(entry.clone());
                glob_matched = true;
            }
        }
        if !glob_matched {
            result.push(database.resolve_entry(pattern)?);
        }
    }
    let mut seen = std::collections::HashSet::new();
    result.retain(|entry| seen.insert(entry.display_path()));
    Ok(result)
}

#[derive(Args, Debug)]
pub struct MoveCmd {
    #[arg(value_name = "SOURCE", help = "Source entry path or partial path.")]
    pub source: String,
    #[arg(value_name = "DESTINATION", help = "Destination entry path.")]
    pub destination: String,
    #[arg(long, short = 'f', help = "Overwrite an existing destination.")]
    pub force: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl MoveCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let source = ctx.db().resolve_entry(&self.source)?;
        let source_path = source.display_path();
        let destination = runtimex::normalize_path(&self.destination);
        if destination.is_empty() {
            bail!("Destination path cannot be empty.");
        }
        for candidate in ctx.db().sorted_entries() {
            if candidate.display_path() == source_path {
                continue;
            }
            if candidate.display_path() == destination && !self.force {
                bail!("Destination already exists: {destination}");
            }
        }
        let parts = runtimex::split_path(&destination);
        ctx.db_mut()
            .ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
        let entry = ctx.db().resolve_entry(&source_path)?;
        let dst_group = ctx
            .db()
            .resolve_group(&runtimex::join_path(&parts[..parts.len() - 1]))?;
        if entry.parent != dst_group.id {
            ctx.db_mut().move_entry(entry.id, dst_group.id)?;
        }
        ctx.db_mut().set_title(entry.id, &parts[parts.len() - 1]);
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "source": source_path, "target": destination})
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{destination}")?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct DuplicateCmd {
    #[arg(value_name = "SOURCE", help = "Source entry path or partial path.")]
    pub source: String,
    #[arg(
        value_name = "DESTINATION",
        help = "Destination entry path for the duplicate."
    )]
    pub destination: String,
    #[arg(long, short = 'f', help = "Overwrite an existing destination.")]
    pub force: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl DuplicateCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let source = ctx.db().resolve_entry(&self.source)?;
        let source_path = source.display_path();
        let destination = runtimex::normalize_path(&self.destination);
        if destination.is_empty() {
            bail!("Destination path cannot be empty.");
        }
        for candidate in ctx.db().sorted_entries() {
            if candidate.display_path() == destination && !self.force {
                bail!("Destination already exists: {destination}");
            }
        }
        let parts = runtimex::split_path(&destination);
        ctx.db_mut()
            .ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
        let entry = ctx.db().resolve_entry(&source_path)?;
        let dst_group = ctx
            .db()
            .resolve_group(&runtimex::join_path(&parts[..parts.len() - 1]))?;
        ctx.db_mut()
            .clone_entry(entry.id, dst_group.id, &parts[parts.len() - 1], true)?;
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "source": source_path, "target": destination})
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{destination}")?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct MkdirCmd {
    #[arg(
        value_name = "GROUP",
        help = "Group path to create (e.g. work/projects)."
    )]
    pub group: String,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl MkdirCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let path = runtimex::normalize_path(&self.group);
        if path.is_empty() {
            bail!("Group path cannot be empty.");
        }
        ctx.open_database()?;
        ctx.db_mut().ensure_group(&path);
        ctx.db_mut().save()?;
        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"status": "ok", "path": path})
            )?;
            return Ok(());
        }
        writeln!(ctx.out, "{path}")?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct CleanCmd {
    #[arg(long, short = 'f', help = "Skip confirmation prompts.")]
    pub force: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[arg(long = "dry-run", help = "Show empty groups without removing them.")]
    pub dry_run: bool,
}

impl CleanCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let empty = ctx.db().empty_groups();
        if empty.is_empty() {
            if self.json {
                writeln!(
                    ctx.out,
                    "{}",
                    serde_json::json!({"removed": [], "count": 0})
                )?;
            } else {
                writeln!(ctx.out, "{}", color::green("No empty groups found."))?;
            }
            return Ok(());
        }

        if self.dry_run {
            if self.json {
                writeln!(
                    ctx.out,
                    "{}",
                    serde_json::json!({"would_remove": empty, "count": empty.len()})
                )?;
            } else {
                writeln!(
                    ctx.out,
                    "{} {}",
                    color::yellow("Would remove"),
                    color::bold(&format!("{} empty groups", empty.len()))
                )?;
                for group in &empty {
                    writeln!(ctx.out, "  {}", color::faint(group))?;
                }
            }
            return Ok(());
        }

        if !self.force {
            let count = empty.len();
            let ok = ctx.confirm(&format!("Remove {count} empty groups"), &empty)?;
            if !ok {
                bail!("Aborted.");
            }
        }

        let mut removed = 0usize;
        for group in &empty {
            ctx.db_mut().remove_group(group)?;
            removed += 1;
        }
        ctx.db_mut().save()?;

        if self.json {
            writeln!(
                ctx.out,
                "{}",
                serde_json::json!({"removed": removed, "count": empty.len()})
            )?;
        } else {
            writeln!(
                ctx.out,
                "{}",
                color::green(&format!("Removed {removed} empty group(s)."))
            )?;
        }
        Ok(())
    }
}
