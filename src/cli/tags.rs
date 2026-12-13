//! Tag listing and bulk tag operations.
use super::Ctx;
use crate::color;
use crate::db;
use anyhow::{bail, Result};
use clap::{Args, Subcommand};
use serde::Serialize;

#[derive(Serialize)]
struct TagCount {
    tag: String,
    count: usize,
}

#[derive(Args, Debug)]
pub struct TagsCmd {
    #[arg(long, default_value = "count", value_parser = ["count", "name"], help = "Sort by count (desc) or name (asc).")]
    pub sort: String,
    #[arg(long, help = "Print just tag names, no counts.")]
    pub names: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl TagsCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let counts = ctx.db().all_tags();
        let mut pairs: Vec<TagCount> = counts
            .into_iter()
            .map(|(tag, count)| TagCount { tag, count })
            .collect();
        if self.sort == "name" {
            pairs.sort_by(|a, b| a.tag.cmp(&b.tag));
        } else {
            pairs.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
        }

        if self.json {
            writeln!(ctx.out, "{}", serde_json::to_string_pretty(&pairs)?)?;
            return Ok(());
        }
        if self.names {
            for pair in &pairs {
                writeln!(ctx.out, "{}", pair.tag)?;
            }
            return Ok(());
        }
        if pairs.is_empty() {
            writeln!(ctx.out, "{}", color::faint("No tags."))?;
            return Ok(());
        }
        let width = pairs
            .iter()
            .map(|pair| pair.tag.chars().count())
            .max()
            .unwrap_or(0);
        for pair in &pairs {
            writeln!(
                ctx.out,
                "{:<width$}  {}",
                pair.tag,
                color::faint(&pair.count.to_string()),
                width = width
            )?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct TagCmd {
    #[command(subcommand)]
    pub action: TagAction,
}

#[derive(Subcommand, Debug)]
pub enum TagAction {
    #[command(about = "Add a tag to one or more entries.")]
    Add(TagAddCmd),
    #[command(alias = "rm", about = "Remove a tag from one or more entries.")]
    Remove(TagRemoveCmd),
    #[command(alias = "mv", about = "Rename a tag everywhere it occurs.")]
    Rename(TagRenameCmd),
}

impl TagCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        match &self.action {
            TagAction::Add(cmd) => cmd.run(ctx),
            TagAction::Remove(cmd) => cmd.run(ctx),
            TagAction::Rename(cmd) => cmd.run(ctx),
        }
    }
}

#[derive(Args, Debug)]
pub struct TagAddCmd {
    #[arg(value_name = "TAG", help = "Tag to add.")]
    pub tag: String,
    #[arg(value_name = "ENTRY", required = true, num_args = 1.., help = "One or more entry paths.")]
    pub entries: Vec<String>,
}

impl TagAddCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let mut changed = 0usize;
        for entry_path in &self.entries {
            let entry = ctx.db().resolve_entry(entry_path)?;
            if add_tag(ctx.db_mut(), entry.id, &self.tag) {
                changed += 1;
            }
        }
        if changed == 0 {
            writeln!(ctx.out, "{}", color::faint("No entries needed updates."))?;
            return Ok(());
        }
        ctx.db_mut().save()?;
        writeln!(
            ctx.out,
            "{} {} {} {} {}",
            color::green("Added"),
            color::bold(&self.tag),
            color::faint("to"),
            changed,
            color::faint("entries")
        )?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct TagRemoveCmd {
    #[arg(value_name = "TAG", help = "Tag to remove.")]
    pub tag: String,
    #[arg(value_name = "ENTRY", required = true, num_args = 1.., help = "One or more entry paths.")]
    pub entries: Vec<String>,
}

impl TagRemoveCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let mut changed = 0usize;
        for entry_path in &self.entries {
            let entry = ctx.db().resolve_entry(entry_path)?;
            if remove_tag(ctx.db_mut(), entry.id, &self.tag) {
                changed += 1;
            }
        }
        if changed == 0 {
            writeln!(ctx.out, "{}", color::faint("No entries had that tag."))?;
            return Ok(());
        }
        ctx.db_mut().save()?;
        writeln!(
            ctx.out,
            "{} {} {} {} {}",
            color::yellow("Removed"),
            color::bold(&self.tag),
            color::faint("from"),
            changed,
            color::faint("entries")
        )?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct TagRenameCmd {
    #[arg(value_name = "OLD", help = "Existing tag name.")]
    pub old: String,
    #[arg(value_name = "NEW", help = "Replacement tag name.")]
    pub new: String,
}

impl TagRenameCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        if self.new.trim().is_empty() {
            bail!("New tag name cannot be empty.");
        }
        if self.old.eq_ignore_ascii_case(&self.new) {
            bail!("Old and new tag are the same.");
        }
        let mut changed = 0usize;
        for handle in ctx.db().sorted_entries() {
            let tags = ctx.db().tags(handle.id);
            if tags.is_empty() {
                continue;
            }
            let mut hit = false;
            let mut out: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for tag in tags {
                if tag.eq_ignore_ascii_case(&self.old) {
                    hit = true;
                    let key = self.new.to_lowercase();
                    if seen.insert(key) {
                        out.push(self.new.clone());
                    }
                    continue;
                }
                let key = tag.to_lowercase();
                if seen.insert(key) {
                    out.push(tag);
                }
            }
            if hit {
                ctx.db_mut().set_tags(handle.id, &out);
                changed += 1;
            }
        }
        if changed == 0 {
            writeln!(ctx.out, "{}", color::faint("No entries had that tag."))?;
            return Ok(());
        }
        ctx.db_mut().save()?;
        writeln!(
            ctx.out,
            "{} {} {} {} {} {} {}",
            color::green("Renamed"),
            color::bold(&self.old),
            color::faint("→"),
            color::bold(&self.new),
            color::faint("in"),
            changed,
            color::faint("entries")
        )?;
        Ok(())
    }
}

fn add_tag(database: &mut db::DB, entry: db::EntryId, tag: &str) -> bool {
    let tag = tag.trim();
    if tag.is_empty() {
        return false;
    }
    let tags = database.tags(entry);
    if tags
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(tag))
    {
        return false;
    }
    let mut updated = tags;
    updated.push(tag.to_string());
    database.set_tags(entry, &updated);
    true
}

fn remove_tag(database: &mut db::DB, entry: db::EntryId, tag: &str) -> bool {
    let tags = database.tags(entry);
    let mut out: Vec<String> = Vec::new();
    let mut hit = false;
    for existing in tags {
        if existing.eq_ignore_ascii_case(tag) {
            hit = true;
            continue;
        }
        out.push(existing);
    }
    if !hit {
        return false;
    }
    database.set_tags(entry, &out);
    true
}
