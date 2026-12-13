//! Read-only commands: ls, search, get, copy.
use super::{clipboard_write, match_glob, normalize_fields, resolve_field_value, tag_matches, Ctx};
use crate::color;
use crate::config;
use crate::db::{self, mask_password};
use crate::tree;
use anyhow::{bail, Result};
use clap::Args;
use serde::Serialize;
use std::io::Write;

#[derive(Args, Debug)]
pub struct LsCmd {
    #[arg(value_name = "GROUP", help = "Limit to this group path.")]
    pub group: Option<String>,
    #[arg(long, help = "Print plain entry paths instead of a tree.")]
    pub flat: bool,
    #[arg(long, help = "List groups only.")]
    pub groups: bool,
    #[arg(
        long,
        short = 'l',
        help = "Table format with username, URL, TOTP, and attachment columns."
    )]
    pub long: bool,
    #[arg(long, default_value_t = 0, help = "Limit tree depth (0 = unlimited).")]
    pub depth: i64,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(
        long = "tag-any",
        value_delimiter = ',',
        help = "Filter by tag (OR — at least one matches). Repeatable."
    )]
    pub tag_any: Vec<String>,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl LsCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let prefix = if let Some(group) = &self.group {
            ctx.db().resolve_group(group)?.display_path()
        } else {
            String::new()
        };

        if self.json {
            if self.groups {
                let groups: Vec<String> = ctx
                    .db()
                    .sorted_groups()
                    .iter()
                    .map(db::GroupHandle::display_path)
                    .filter(|p| in_prefix(p, &prefix))
                    .collect();
                print_json(&mut *ctx.out, &groups)?;
                return Ok(());
            }
            let mut infos = Vec::new();
            for handle in ctx.db().sorted_entries() {
                let path = handle.display_path();
                if !in_prefix(&path, &prefix) {
                    continue;
                }
                if !tag_matches(ctx.db(), &handle, &self.tag, &self.tag_any) {
                    continue;
                }
                infos.push(ctx.db().to_info_json(&handle));
            }
            print_json(&mut *ctx.out, &infos)?;
            return Ok(());
        }

        if self.groups {
            for group in ctx.db().sorted_groups() {
                let path = group.display_path();
                if in_prefix(&path, &prefix) {
                    writeln!(ctx.out, "{path}")?;
                }
            }
            return Ok(());
        }

        let mut entries: Vec<tree::EntryInfo> = Vec::new();
        for handle in ctx.db().sorted_entries() {
            let path = handle.display_path();
            if !in_prefix(&path, &prefix) {
                continue;
            }
            if !tag_matches(ctx.db(), &handle, &self.tag, &self.tag_any) {
                continue;
            }
            entries.push(tree_entry_info(ctx.db(), &handle));
        }

        if self.flat {
            for entry in &entries {
                writeln!(ctx.out, "{}", entry.path)?;
            }
            return Ok(());
        }
        if self.long {
            write!(ctx.out, "{}", tree::render_long(&entries))?;
            return Ok(());
        }
        let root_label = if prefix.is_empty() {
            "Password Store".to_string()
        } else {
            prefix
        };
        let depth = if self.depth < 0 {
            1
        } else {
            self.depth as usize
        };
        writeln!(
            ctx.out,
            "{}",
            tree::render_rich(&entries, &root_label, depth)
        )?;
        Ok(())
    }
}

fn in_prefix(path: &str, prefix: &str) -> bool {
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn print_json<T: Serialize>(out: &mut dyn Write, value: &T) -> Result<()> {
    writeln!(out, "{}", serde_json::to_string_pretty(value)?)?;
    Ok(())
}

pub fn tree_entry_info(database: &db::DB, handle: &db::EntryHandle) -> tree::EntryInfo {
    let tags = database.tags(handle.id);
    tree::EntryInfo {
        path: handle.display_path(),
        username: database.entry_username(handle.id),
        url: database.entry_url(handle.id),
        tags: tags.join(","),
        has_password: !database.entry_password(handle.id).is_empty(),
        has_url: !database.entry_url(handle.id).is_empty(),
        has_notes: !database.entry_notes(handle.id).is_empty(),
        has_otp: !database.otp_uri(handle.id).is_empty(),
        attach_count: database.attachment_list(handle.id).len(),
        suffix: String::new(),
    }
}

#[derive(Args, Debug)]
pub struct SearchCmd {
    #[arg(value_name = "TERM", help = "Term to match.")]
    pub term: String,
    #[arg(
        long,
        short = 'F',
        value_delimiter = ',',
        help = "Field to search. Repeatable. Default: path,title."
    )]
    pub field: Vec<String>,
    #[arg(long, help = "Show which fields matched for each result.")]
    pub show_field: bool,
    #[arg(long, short = 'o', default_value = "tree", value_parser = ["tree", "flat", "verbose"], help = "Output format.")]
    pub format: String,
    #[arg(long, short = 'i', num_args = 0..=1, default_missing_value = "true", help = "Case-insensitive match (default).")]
    pub ignore_case: Option<bool>,
    #[arg(long, value_delimiter = ',', help = "Filter by tag (AND). Repeatable.")]
    pub tag: Vec<String>,
    #[arg(
        long = "tag-any",
        value_delimiter = ',',
        help = "Filter by tag (OR — at least one matches). Repeatable."
    )]
    pub tag_any: Vec<String>,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

#[derive(Serialize)]
struct SearchResult {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hit_fields: Option<Vec<String>>,
}

impl SearchCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let mut fields = normalize_fields(&self.field);
        if fields.is_empty() {
            fields = vec!["path".to_string(), "title".to_string()];
        }
        ctx.open_database()?;
        let ignore_case = self.ignore_case.unwrap_or(true);
        let needle = if ignore_case {
            self.term.to_lowercase()
        } else {
            self.term.clone()
        };

        let mut matches: Vec<(db::EntryHandle, Vec<String>)> = Vec::new();
        for handle in ctx.db().sorted_entries() {
            if !tag_matches(ctx.db(), &handle, &self.tag, &self.tag_any) {
                continue;
            }
            let mut hits = Vec::new();
            for field in &fields {
                let hay = ctx.db().searchable_field(&handle, field);
                let hay = if ignore_case { hay.to_lowercase() } else { hay };
                if hay.contains(&needle) {
                    hits.push(field.clone());
                }
            }
            if !hits.is_empty() {
                matches.push((handle, hits));
            }
        }

        if self.json {
            let results: Vec<SearchResult> = matches
                .iter()
                .map(|(handle, hits)| SearchResult {
                    path: handle.display_path(),
                    hit_fields: if self.show_field {
                        Some(hits.clone())
                    } else {
                        None
                    },
                })
                .collect();
            print_json(&mut *ctx.out, &results)?;
            return Ok(());
        }

        match self.format.as_str() {
            "flat" => {
                for (handle, hits) in &matches {
                    if self.show_field {
                        writeln!(
                            ctx.out,
                            "{} {}",
                            handle.display_path(),
                            color::faint(&format!("({})", hits.join(", ")))
                        )?;
                    } else {
                        writeln!(ctx.out, "{}", handle.display_path())?;
                    }
                }
            }
            "verbose" => {
                for (index, (handle, hits)) in matches.iter().enumerate() {
                    if index > 0 {
                        writeln!(ctx.out)?;
                    }
                    writeln!(ctx.out, "{}", color::bold(&handle.display_path()))?;
                    if self.show_field {
                        writeln!(
                            ctx.out,
                            "  {} {}",
                            color::faint("matched:"),
                            hits.join(", ")
                        )?;
                    }
                    for field in hits {
                        let value = ctx.db().searchable_field(handle, field);
                        writeln!(ctx.out, "  {} {}", color::cyan(&format!("{field}:")), value)?;
                    }
                }
            }
            _ => {
                let entries: Vec<tree::EntryInfo> = matches
                    .iter()
                    .map(|(handle, hits)| tree::EntryInfo {
                        path: handle.display_path(),
                        suffix: if self.show_field {
                            format!(" ({})", hits.join(", "))
                        } else {
                            String::new()
                        },
                        ..Default::default()
                    })
                    .collect();
                writeln!(
                    ctx.out,
                    "{}",
                    tree::render_rich(&entries, &format!("Search: {}", self.term), 0)
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct GetCmd {
    #[arg(value_name = "ENTRY", help = "Entry path or partial path.")]
    pub entry: String,
    #[arg(
        long,
        short = 'F',
        value_delimiter = ',',
        help = "Field to print. Repeatable."
    )]
    pub field: Vec<String>,
    #[arg(long, short = 'a', help = "Show all fields including password.")]
    pub all: bool,
    #[arg(long, short = 'P', help = "Show only the password.")]
    pub show_password: bool,
    #[arg(long, short = 'm', help = "Mask password characters.")]
    pub mask: bool,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
    #[arg(long, help = "Treat <entry> as a glob pattern (e.g. 'work/*').")]
    pub glob: bool,
}

impl GetCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let mut fields = normalize_fields(&self.field);
        if self.show_password {
            fields = vec!["password".to_string()];
        }
        ctx.open_database()?;

        let mut entries: Vec<db::EntryHandle> = Vec::new();
        if self.glob {
            for handle in ctx.db().sorted_entries() {
                if match_glob(&self.entry, &handle.display_path()) {
                    entries.push(handle);
                }
            }
            if entries.is_empty() {
                bail!("No entries match pattern: {}", self.entry);
            }
        } else {
            entries.push(ctx.db().resolve_entry(&self.entry)?);
        }

        if self.json {
            return self.run_json(ctx, &entries, &fields);
        }

        for (index, entry) in entries.iter().enumerate() {
            if index > 0 {
                writeln!(ctx.out)?;
            }
            if entries.len() > 1 {
                writeln!(ctx.out, "{}", color::bold(&entry.display_path()))?;
            }
            if fields.is_empty() {
                let text = if self.all {
                    ctx.db().format_full_with_password(entry, self.mask)
                } else {
                    ctx.db().format_full(entry)
                };
                writeln!(ctx.out, "{text}")?;
            } else {
                for field in &fields {
                    let value = ctx.db().get_attribute(entry, field)?;
                    let mut value = resolve_field_value(field, &value)?;
                    if (field == "password" || field == "pass") && self.mask {
                        value = mask_password(&value);
                    }
                    if entries.len() > 1 && fields.len() == 1 {
                        writeln!(ctx.out, "{}: {}", color::bold(&entry.display_path()), value)?;
                    } else {
                        writeln!(ctx.out, "{value}")?;
                    }
                }
            }
        }
        Ok(())
    }

    fn run_json(
        &self,
        ctx: &mut Ctx,
        entries: &[db::EntryHandle],
        fields: &[String],
    ) -> Result<()> {
        if entries.len() == 1 {
            let entry = &entries[0];
            if fields.is_empty() {
                let value = ctx.db().to_json_value(entry);
                print_json(&mut *ctx.out, &value)?;
                return Ok(());
            }
            if fields.len() == 1 {
                let value = ctx.db().get_attribute(entry, &fields[0])?;
                let value = resolve_field_value(&fields[0], &value)?;
                print_json(&mut *ctx.out, &value)?;
                return Ok(());
            }
            let mut object = serde_json::Map::new();
            for field in fields {
                let value = ctx.db().get_attribute(entry, field)?;
                let value = resolve_field_value(field, &value)?;
                object.insert(field.clone(), serde_json::Value::String(value));
            }
            print_json(&mut *ctx.out, &serde_json::Value::Object(object))?;
            return Ok(());
        }

        if fields.is_empty() {
            let items: Vec<db::EntryJson> = entries
                .iter()
                .map(|entry| ctx.db().to_json_value(entry))
                .collect();
            print_json(&mut *ctx.out, &items)?;
            return Ok(());
        }
        if fields.len() == 1 {
            let mut object = serde_json::Map::new();
            for entry in entries {
                let value = ctx.db().get_attribute(entry, &fields[0])?;
                let value = resolve_field_value(&fields[0], &value)?;
                object.insert(entry.display_path(), serde_json::Value::String(value));
            }
            print_json(&mut *ctx.out, &serde_json::Value::Object(object))?;
            return Ok(());
        }
        let mut items: Vec<serde_json::Value> = Vec::new();
        for entry in entries {
            let mut object = serde_json::Map::new();
            object.insert(
                "path".to_string(),
                serde_json::Value::String(entry.display_path()),
            );
            for field in fields {
                let value = ctx.db().get_attribute(entry, field)?;
                let value = resolve_field_value(field, &value)?;
                object.insert(field.clone(), serde_json::Value::String(value));
            }
            items.push(serde_json::Value::Object(object));
        }
        print_json(&mut *ctx.out, &items)?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct CopyCmd {
    #[arg(value_name = "ENTRY", help = "Entry path or partial path.")]
    pub entry: String,
    #[arg(
        value_name = "TIMEOUT",
        help = "Seconds to keep the value on the clipboard (0 = forever)."
    )]
    pub timeout: Option<i64>,
    #[arg(long, short = 'F', default_value = "password", help = "Field to copy.")]
    pub field: String,
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl CopyCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let timeout = self.timeout.unwrap_or(config::DEFAULT_CLIPBOARD_TIMEOUT);
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        let value = ctx.db().get_attribute(&entry, &self.field)?;
        let value = resolve_field_value(&self.field, &value)?;
        clipboard_write(&value, timeout)?;

        if self.json {
            let payload = serde_json::json!({
                "status": "ok",
                "path": entry.display_path(),
                "field": self.field,
                "timeout": timeout,
            });
            writeln!(ctx.out, "{payload}")?;
            return Ok(());
        }
        writeln!(
            ctx.out,
            "{} {} {} {} {}",
            color::green("Copied"),
            color::bold(&self.field),
            color::faint("for"),
            color::bold(&entry.display_path()),
            color::faint("to clipboard")
        )?;
        Ok(())
    }
}
