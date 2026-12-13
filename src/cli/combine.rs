//! `kpass combine`: merge two entries within one database.
use super::{parse_only_filter, want_field, Ctx};
use crate::color;
use crate::db;
use anyhow::{bail, Result};
use clap::Args;
use std::collections::HashSet;
use std::io::{Read, Write};

const STANDARD_FIELDS: [&str; 6] = ["title", "username", "password", "url", "notes", "otp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Skip,
    Adopt,
    Overwrite,
    Both,
}

#[derive(Debug, Clone)]
struct Item {
    kind: String,
    name: String,
    src_val: String,
    dst_val: String,
    action: Action,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
struct Plan {
    items: Vec<Item>,
    tags: Vec<String>,
}

impl Plan {
    fn has_changes(&self) -> bool {
        !self.tags.is_empty() || self.items.iter().any(|item| item.action != Action::Skip)
    }
}

#[derive(Args, Debug)]
pub struct CombineCmd {
    #[arg(
        value_name = "SRC",
        help = "Source entry (provides fields to merge into Dst)."
    )]
    pub src: String,
    #[arg(
        value_name = "DST",
        help = "Destination entry (receives merged fields)."
    )]
    pub dst: String,
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "FIELD",
        help = "Restrict merge to these fields. Repeatable or comma-separated."
    )]
    pub only: Vec<String>,
    #[arg(long = "on-conflict", default_value = "ask", value_parser = ["ask", "keep", "overwrite", "both"], help = "On per-field conflict: ask, keep, overwrite, both.")]
    pub on_conflict: String,
    #[arg(long = "delete-src", help = "Delete src after a successful merge.")]
    pub delete_src: bool,
    #[arg(long = "dry-run", help = "Show the merge plan without applying it.")]
    pub dry_run: bool,
    #[arg(long, short = 'f', help = "Skip the y/N confirmation prompt.")]
    pub force: bool,
}

impl CombineCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let src = ctx.db().resolve_entry(&self.src)?;
        let dst = ctx.db().resolve_entry(&self.dst)?;
        if src.display_path() == dst.display_path() {
            bail!("Source and destination are the same entry.");
        }
        let only = parse_only_filter(&self.only)?;

        let plan = {
            let database = ctx.db.as_ref().expect("database is open");
            build_plan(
                database,
                &src,
                &dst,
                &only,
                &self.on_conflict,
                &mut *ctx.input,
                &mut *ctx.out,
                ctx.yes,
            )?
        };

        print_plan(&mut *ctx.out, &plan, &src, &dst, self.delete_src)?;

        if self.dry_run {
            return Ok(());
        }
        if !plan.has_changes() && !self.delete_src {
            writeln!(ctx.out, "{}", color::faint("Nothing to do."))?;
            return Ok(());
        }
        if self.delete_src && !self.force {
            let lost = lossy_src_fields(&plan, &only);
            if !lost.is_empty() {
                bail!(
                    "--delete-src would discard src values: {}\nOptions:\n  - drop --delete-src to keep src as a separate entry\n  - --on-conflict=overwrite or both to migrate the values\n  - --force to delete anyway",
                    lost.join(", ")
                );
            }
        }

        if !self.force {
            if ctx.yes {
                writeln!(
                    ctx.out,
                    "\n{} {}",
                    color::yellow("Apply"),
                    color::faint("(auto-yes)")
                )?;
            } else {
                write!(ctx.out, "\n{}? [y/N]: ", color::red("Apply"))?;
                ctx.out.flush()?;
                let line = ctx.read_line().unwrap_or_default();
                let reply = line.trim().to_lowercase();
                if reply != "y" && reply != "yes" {
                    bail!("Aborted.");
                }
            }
        }

        let src_path = src.display_path();
        apply_plan(ctx.db_mut(), dst.id, &plan)?;
        if self.delete_src {
            ctx.db_mut().delete_entry(src.id)?;
        }
        ctx.db_mut().save()?;
        let dst_path = ctx
            .db()
            .sorted_entries()
            .into_iter()
            .find(|handle| handle.id == dst.id)
            .map(|handle| handle.display_path())
            .unwrap_or_else(|| dst.display_path());

        writeln!(
            ctx.out,
            "{} {} {} {}",
            color::green("Combined"),
            color::bold(&src_path),
            color::faint("→"),
            color::bold(&dst_path)
        )?;
        if self.delete_src {
            writeln!(
                ctx.out,
                "{} {}",
                color::yellow("Deleted"),
                color::bold(&src_path)
            )?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn build_plan(
    database: &db::DB,
    src: &db::EntryHandle,
    dst: &db::EntryHandle,
    only: &Option<HashSet<String>>,
    policy: &str,
    input: &mut dyn Read,
    out: &mut dyn Write,
    auto_yes: bool,
) -> Result<Plan> {
    let mut plan = Plan::default();

    for field in STANDARD_FIELDS {
        if !want_field(only, field) {
            continue;
        }
        let src_val = database.get_attribute(src, field).unwrap_or_default();
        let dst_val = database.get_attribute(dst, field).unwrap_or_default();
        if src_val.is_empty() {
            continue;
        }
        if dst_val.is_empty() {
            plan.items.push(Item {
                kind: "field".into(),
                name: field.into(),
                src_val,
                dst_val,
                action: Action::Adopt,
                data: Vec::new(),
            });
            continue;
        }
        if src_val == dst_val {
            continue;
        }
        let action = resolve_conflict(
            input, out, auto_yes, "field", field, &src_val, &dst_val, policy,
        )?;
        plan.items.push(Item {
            kind: "field".into(),
            name: field.into(),
            src_val,
            dst_val,
            action,
            data: Vec::new(),
        });
    }

    if want_field(only, "custom") {
        let src_custom = database.custom_fields(src.id);
        let dst_custom = database.custom_fields(dst.id);
        for (key, src_val) in src_custom {
            if src_val.is_empty() {
                continue;
            }
            let dst_val = dst_custom.get(&key).cloned().unwrap_or_default();
            if dst_val.is_empty() {
                plan.items.push(Item {
                    kind: "custom".into(),
                    name: key,
                    src_val,
                    dst_val,
                    action: Action::Adopt,
                    data: Vec::new(),
                });
                continue;
            }
            if src_val == dst_val {
                continue;
            }
            let action = resolve_conflict(
                input, out, auto_yes, "custom", &key, &src_val, &dst_val, policy,
            )?;
            plan.items.push(Item {
                kind: "custom".into(),
                name: key,
                src_val,
                dst_val,
                action,
                data: Vec::new(),
            });
        }
    }

    if want_field(only, "tags") {
        let mut dst_set: HashSet<String> = database
            .tags(dst.id)
            .into_iter()
            .map(|tag| tag.to_lowercase())
            .collect();
        for tag in database.tags(src.id) {
            if dst_set.insert(tag.to_lowercase()) {
                plan.tags.push(tag);
            }
        }
    }

    if want_field(only, "attachments") {
        for name in database.attachment_list(src.id) {
            let data = database.attachment_content(src.id, &name)?;
            if !database.attachment_exists(dst.id, &name) {
                plan.items.push(Item {
                    kind: "attachment".into(),
                    name,
                    src_val: format!("{} bytes", data.len()),
                    dst_val: String::new(),
                    action: Action::Adopt,
                    data,
                });
                continue;
            }
            let dst_data = database
                .attachment_content(dst.id, &name)
                .unwrap_or_default();
            if data == dst_data {
                continue;
            }
            let action = resolve_conflict(
                input,
                out,
                auto_yes,
                "attachment",
                &name,
                &format!("{} bytes (src)", data.len()),
                &format!("{} bytes (dst)", dst_data.len()),
                policy,
            )?;
            plan.items.push(Item {
                kind: "attachment".into(),
                name,
                src_val: format!("{} bytes", data.len()),
                dst_val: format!("{} bytes", dst_data.len()),
                action,
                data,
            });
        }
    }

    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
fn resolve_conflict(
    input: &mut dyn Read,
    out: &mut dyn Write,
    auto_yes: bool,
    kind: &str,
    name: &str,
    src_val: &str,
    dst_val: &str,
    policy: &str,
) -> Result<Action> {
    match policy {
        "keep" => return Ok(Action::Skip),
        "overwrite" => return Ok(Action::Overwrite),
        "both" => return Ok(Action::Both),
        _ => {}
    }
    if auto_yes {
        writeln!(
            out,
            "  {} {kind}/{name} {}",
            color::faint("Conflict:"),
            color::faint("(auto-yes → keep dst)")
        )?;
        return Ok(Action::Skip);
    }
    writeln!(
        out,
        "\n{} {}",
        color::yellow("Conflict:"),
        color::bold(&format!("{kind}/{name}"))
    )?;
    writeln!(
        out,
        "  {} {}",
        color::faint("[1] src:"),
        truncate_display(src_val)
    )?;
    writeln!(
        out,
        "  {} {}",
        color::faint("[2] dst:"),
        truncate_display(dst_val)
    )?;
    writeln!(
        out,
        "  {}",
        color::faint(&format!("[b] keep both (src saved as {name}.alt)"))
    )?;
    writeln!(out, "  {}", color::faint("[s] skip (keep dst, drop src)"))?;
    writeln!(out, "  {}", color::faint("[a] abort"))?;
    write!(out, "{} [1/2/b/s/a]: ", color::bold("Choose"))?;
    out.flush()?;
    let line = super::read_line(input).unwrap_or_default();
    let reply = line.trim().to_lowercase();
    match reply.as_str() {
        "1" => Ok(Action::Overwrite),
        "2" | "" => Ok(Action::Skip),
        "b" | "both" => Ok(Action::Both),
        "s" | "skip" => Ok(Action::Skip),
        "a" | "abort" => bail!("Aborted."),
        other => bail!("Unknown choice: {other:?}"),
    }
}

fn apply_plan(database: &mut db::DB, dst: db::EntryId, plan: &Plan) -> Result<()> {
    for item in &plan.items {
        match item.kind.as_str() {
            "field" | "custom" => match item.action {
                Action::Adopt | Action::Overwrite => {
                    database.set_field(dst, &item.name, &item.src_val);
                }
                Action::Both => {
                    database.set_field(dst, &format!("{}.alt", item.name), &item.src_val);
                }
                Action::Skip => {}
            },
            "attachment" => match item.action {
                Action::Adopt => {
                    database.add_attachment(dst, &item.name, &item.data, false)?;
                }
                Action::Overwrite => {
                    database.add_attachment(dst, &item.name, &item.data, true)?;
                }
                Action::Both => {
                    database.add_attachment(
                        dst,
                        &alt_attachment_name(&item.name),
                        &item.data,
                        true,
                    )?;
                }
                Action::Skip => {}
            },
            _ => {}
        }
    }
    if !plan.tags.is_empty() {
        let mut merged = database.tags(dst);
        merged.extend(plan.tags.iter().cloned());
        database.set_tags(dst, &merged);
    }
    Ok(())
}

fn lossy_src_fields(plan: &Plan, _only: &Option<HashSet<String>>) -> Vec<String> {
    let mut lost = Vec::new();
    for item in &plan.items {
        if item.action != Action::Skip {
            continue;
        }
        match item.kind.as_str() {
            "field" | "custom" => lost.push(format!("{}/{}", item.kind, item.name)),
            "attachment" => lost.push(format!("attachment:{}", item.name)),
            _ => {}
        }
    }
    lost
}

fn alt_attachment_name(name: &str) -> String {
    match name.rfind('.') {
        Some(index) if index > 0 => {
            format!("{}.alt{}", &name[..index], &name[index..])
        }
        _ => format!("{name}.alt"),
    }
}

fn print_plan(
    out: &mut dyn Write,
    plan: &Plan,
    src: &db::EntryHandle,
    dst: &db::EntryHandle,
    delete_src: bool,
) -> Result<()> {
    writeln!(
        out,
        "{} {} {} {}",
        color::bold("Combine plan:"),
        color::bold(&src.display_path()),
        color::faint("→"),
        color::bold(&dst.display_path())
    )?;
    if !plan.has_changes() {
        return Ok(());
    }
    for item in &plan.items {
        let (verb, value) = match item.action {
            Action::Adopt => (color::green("+"), item.src_val.clone()),
            Action::Overwrite => (
                color::yellow("~"),
                format!(
                    "{} {} {}",
                    truncate_display(&item.dst_val),
                    color::faint("→"),
                    truncate_display(&item.src_val)
                ),
            ),
            Action::Both => (
                color::cyan("b"),
                format!("dst kept; src → {}.alt", item.name),
            ),
            Action::Skip => (color::faint("="), "keep dst".to_string()),
        };
        writeln!(
            out,
            "  {} {} {}",
            verb,
            color::bold(&format!("{}/{}", item.kind, item.name)),
            value
        )?;
    }
    if !plan.tags.is_empty() {
        writeln!(
            out,
            "  {} {} {}",
            color::green("+"),
            color::bold("tags"),
            plan.tags.join(", ")
        )?;
    }
    if delete_src {
        writeln!(
            out,
            "  {} {}",
            color::yellow("-"),
            color::bold("delete src")
        )?;
    }
    Ok(())
}

fn truncate_display(value: &str) -> String {
    let value = value.replace('\n', "\\n");
    if value.chars().count() > 60 {
        let mut out: String = value.chars().take(57).collect();
        out.push_str("...");
        out
    } else {
        value
    }
}
