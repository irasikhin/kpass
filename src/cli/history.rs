//! History browsing/restoring and backup undo.
use super::Ctx;
use crate::color;
use crate::db;
use anyhow::{bail, Result};
use chrono::NaiveDateTime;
use clap::Args;

fn format_time(time: Option<NaiveDateTime>) -> String {
    time.unwrap_or_else(|| chrono::Local::now().naive_local())
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

#[derive(Args, Debug)]
pub struct HistoryCmd {
    #[arg(value_name = "ENTRY", help = "Entry path or partial path.")]
    pub entry: String,
    #[arg(long, help = "Show fields that differ from the current version.")]
    pub diff: bool,
    #[arg(long, default_value_t = -1, help = "Restore a history version by index (0 = most recent).")]
    pub restore: i64,
}

impl HistoryCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        let versions = ctx.db().history_versions(entry.id);
        if versions.is_empty() {
            writeln!(ctx.out, "{}", color::faint("No history entries."))?;
            return Ok(());
        }
        if self.restore >= 0 {
            return self.run_restore(ctx, &entry, &versions);
        }
        if self.diff {
            return self.run_diff(ctx, &entry, &versions);
        }
        self.run_list(ctx, &entry, &versions)
    }

    fn run_restore(
        &self,
        ctx: &mut Ctx,
        entry: &db::EntryHandle,
        versions: &[db::HistoryVersion],
    ) -> Result<()> {
        let index = self.restore as usize;
        if index >= versions.len() {
            bail!(
                "History index {index} out of range (0-{}).",
                versions.len() - 1
            );
        }
        let version = &versions[index];
        ctx.db_mut().restore_history(entry.id, index)?;
        ctx.db_mut().save()?;
        writeln!(
            ctx.out,
            "{} {}",
            color::green("Restored version"),
            color::bold(&format!("#{index}"))
        )?;
        writeln!(
            ctx.out,
            "  {} {}",
            color::faint("from"),
            format_time(version.time)
        )?;
        Ok(())
    }

    fn run_diff(
        &self,
        ctx: &mut Ctx,
        entry: &db::EntryHandle,
        versions: &[db::HistoryVersion],
    ) -> Result<()> {
        let latest = &versions[versions.len() - 1];
        let keys = ["Title", "UserName", "Password", "URL", "Notes", "otp"];
        let mut changes = Vec::new();
        for key in keys {
            let current = ctx.db().entry_field(entry.id, key);
            let previous = latest.entry.get(key).unwrap_or("").to_string();
            if current != previous {
                changes.push((key.to_lowercase(), previous, current));
            }
        }
        if changes.is_empty() {
            writeln!(
                ctx.out,
                "{}",
                color::faint("No differences from current version.")
            )?;
            return Ok(());
        }
        writeln!(
            ctx.out,
            "{} {}",
            color::bold("Diff vs"),
            color::faint(&format!(
                "version #{} ({})",
                latest.index,
                latest
                    .time
                    .unwrap_or_else(|| chrono::Local::now().naive_local())
                    .format("%Y-%m-%d %H:%M")
            ))
        )?;
        for (field, old, new) in changes {
            writeln!(
                ctx.out,
                "  {} {} {} {}",
                color::cyan(&format!("{field}:")),
                color::red(&truncate_diff(&old)),
                color::faint("→"),
                color::green(&truncate_diff(&new))
            )?;
        }
        Ok(())
    }

    fn run_list(
        &self,
        ctx: &mut Ctx,
        entry: &db::EntryHandle,
        versions: &[db::HistoryVersion],
    ) -> Result<()> {
        writeln!(ctx.out, "{}", color::bold(&entry.display_path()))?;
        for index in (0..versions.len()).rev() {
            let version = &versions[index];
            let marker = if index == versions.len() - 1 {
                color::green("*")
            } else {
                " ".to_string()
            };
            writeln!(
                ctx.out,
                "{} {} {} {}",
                marker,
                color::faint(&format!("#{}", version.index)),
                format_time(version.time),
                color::faint(&version.title)
            )?;
        }
        writeln!(
            ctx.out,
            "\n{} {}",
            color::faint("Total:"),
            color::bold(&format!("{} version(s)", versions.len()))
        )?;
        Ok(())
    }
}

fn truncate_diff(value: &str) -> String {
    if value.is_empty() {
        return "(empty)".to_string();
    }
    if value.chars().count() <= 40 {
        return value.to_string();
    }
    let mut out: String = value.chars().take(37).collect();
    out.push_str("...");
    out
}

#[derive(Args, Debug)]
pub struct UndoCmd {
    #[arg(long, short = 'l', help = "List available backups.")]
    pub list: bool,
    #[arg(long, short = 'f', help = "Skip confirmation prompts.")]
    pub force: bool,
    #[arg(long, default_value_t = -1, help = "Restore a specific backup by index (0 = most recent).")]
    pub index: i64,
    #[arg(long, default_value_t = -1, help = "Delete old backups. 0 = all, N = keep last N.")]
    pub prune: i64,
    #[arg(
        long = "restore-to",
        value_name = "PATH",
        help = "Restore backup to a different path."
    )]
    pub restore_to: Option<String>,
}

impl UndoCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let backups = ctx.db().list_backups()?;
        if self.prune >= 0 {
            return run_prune(ctx, &backups, self.prune, self.force);
        }
        if self.list {
            if backups.is_empty() {
                writeln!(ctx.out, "{}", color::faint("No backups found."))?;
                return Ok(());
            }
            let database_path = ctx
                .cfg
                .as_ref()
                .map(|c| c.database.clone())
                .unwrap_or_default();
            writeln!(
                ctx.out,
                "{}",
                color::bold(&format!("Backups for {database_path}:"))
            )?;
            for (index, backup) in backups.iter().enumerate() {
                let marker = if index == 0 {
                    color::green("*")
                } else {
                    " ".to_string()
                };
                let (time, size) = backup_time_and_size(backup);
                writeln!(
                    ctx.out,
                    "{} {} {} {}",
                    marker,
                    color::faint(&format!("#{index}")),
                    color::faint(&time),
                    color::faint(&size)
                )?;
            }
            writeln!(
                ctx.out,
                "\n{} {}",
                color::faint("Total:"),
                color::bold(&format!("{} backups", backups.len()))
            )?;
            return Ok(());
        }

        if backups.is_empty() {
            bail!("No backups available to restore.");
        }
        let mut index = self.index;
        if index < 0 {
            index = 0;
        }
        if index as usize >= backups.len() {
            bail!(
                "Backup index {index} out of range (0-{}).",
                backups.len() - 1
            );
        }
        let backup = &backups[index as usize];
        let stat = std::fs::metadata(backup)
            .map_err(|_| anyhow::anyhow!("Backup not accessible: {backup}"))?;
        let target_path = self.restore_to.clone().unwrap_or_else(|| {
            ctx.cfg
                .as_ref()
                .map(|c| c.database.clone())
                .unwrap_or_default()
        });
        let modified = file_time(&stat);

        writeln!(
            ctx.out,
            "{} {}",
            color::yellow("Backup:"),
            color::faint(backup)
        )?;
        writeln!(ctx.out, "{} {}", color::faint("Modified:"), modified)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::faint("Size:"),
            db::format_size(stat.len())
        )?;
        if self.restore_to.is_some() {
            writeln!(ctx.out, "{} {target_path}", color::faint("Restore to:"))?;
        }

        if !self.force {
            let action = if self.restore_to.is_some() {
                format!("Restore to {target_path}")
            } else {
                "Restore this backup".to_string()
            };
            let details = vec![
                format!("File: {backup}"),
                format!("Modified: {modified}"),
                format!("Size: {}", db::format_size(stat.len())),
            ];
            let ok = ctx.confirm(&action, &details)?;
            if !ok {
                bail!("Aborted.");
            }
        }

        db::restore_backup(backup, &target_path)?;
        writeln!(
            ctx.out,
            "{}",
            color::green("Database restored from backup.")
        )?;
        Ok(())
    }
}

fn file_time(stat: &std::fs::Metadata) -> String {
    stat.modified()
        .ok()
        .map(|time| {
            let time: chrono::DateTime<chrono::Local> = time.into();
            time.format("%Y-%m-%d %H:%M:%S").to_string()
        })
        .unwrap_or_default()
}

fn backup_time_and_size(path: &str) -> (String, String) {
    match std::fs::metadata(path) {
        Ok(stat) => {
            let time = stat
                .modified()
                .ok()
                .map(|time| {
                    let time: chrono::DateTime<chrono::Local> = time.into();
                    time.format("%Y-%m-%d %H:%M").to_string()
                })
                .unwrap_or_default();
            (time, db::format_size(stat.len()))
        }
        Err(_) => (String::new(), String::new()),
    }
}

fn run_prune(ctx: &mut Ctx, backups: &[String], keep: i64, force: bool) -> Result<()> {
    if backups.is_empty() {
        writeln!(ctx.out, "{}", color::faint("No backups to prune."))?;
        return Ok(());
    }
    let mut to_delete: Vec<String> = Vec::new();
    if keep == 0 {
        to_delete = backups.to_vec();
    } else if (keep as usize) < backups.len() {
        to_delete = backups[keep as usize..].to_vec();
    }
    if to_delete.is_empty() {
        writeln!(
            ctx.out,
            "{} {} {}",
            color::faint("Only"),
            backups.len(),
            color::faint("backups — nothing to prune.")
        )?;
        return Ok(());
    }
    if !force {
        let mut details: Vec<String> = Vec::new();
        let action = if keep == 0 {
            format!("Delete all {} backups", to_delete.len())
        } else {
            details.push(color::faint(&format!("Keeping last {keep}")));
            format!("Delete {} old backups", to_delete.len())
        };
        for backup in &to_delete {
            let (time, _) = backup_time_and_size(backup);
            details.push(format!("{}  {backup}", color::faint(&time)));
        }
        let ok = ctx.confirm(&action, &details)?;
        if !ok {
            bail!("Aborted.");
        }
    }
    let mut deleted = 0usize;
    for backup in &to_delete {
        if let Err(err) = std::fs::remove_file(backup) {
            writeln!(
                ctx.errw,
                "{} {backup}: {err}",
                color::red("Failed to delete")
            )?;
            continue;
        }
        deleted += 1;
    }
    if keep == 0 {
        writeln!(
            ctx.out,
            "{}",
            color::green(&format!("Deleted all {deleted} backups."))
        )?;
    } else {
        writeln!(
            ctx.out,
            "{} {keep} {}",
            color::green(&format!("Deleted {deleted} backups,")),
            color::faint("kept.")
        )?;
    }
    Ok(())
}
