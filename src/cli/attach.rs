//! `kpass attach` subcommands.
use super::Ctx;
use crate::color;
use crate::config;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::{Args, Subcommand};
use std::path::Path;

#[derive(Args, Debug)]
pub struct AttachCmd {
    #[command(subcommand)]
    pub action: AttachAction,
}

#[derive(Subcommand, Debug)]
pub enum AttachAction {
    #[command(about = "List attachments on an entry.")]
    Ls(AttachLsCmd),
    #[command(about = "Add (or replace, with -f) an attachment.")]
    Add(AttachAddCmd),
    #[command(about = "Remove an attachment by name.")]
    Remove(AttachRemoveCmd),
    #[command(about = "Write an attachment to disk.")]
    Extract(AttachExtractCmd),
}

impl AttachCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        match &self.action {
            AttachAction::Ls(cmd) => cmd.run(ctx),
            AttachAction::Add(cmd) => cmd.run(ctx),
            AttachAction::Remove(cmd) => cmd.run(ctx),
            AttachAction::Extract(cmd) => cmd.run(ctx),
        }
    }
}

#[derive(Args, Debug)]
pub struct AttachLsCmd {
    #[arg(value_name = "ENTRY", help = "Entry to list attachments for.")]
    pub entry: String,
}

impl AttachLsCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        for name in ctx.db().attachment_list(entry.id) {
            writeln!(ctx.out, "{name}")?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct AttachAddCmd {
    #[arg(value_name = "ENTRY", help = "Entry to attach the file to.")]
    pub entry: String,
    #[arg(value_name = "FILE", help = "Path to the file to attach.")]
    pub file: String,
    #[arg(
        long,
        help = "Stored attachment name (defaults to the source basename)."
    )]
    pub name: Option<String>,
    #[arg(
        long,
        short = 'f',
        help = "Replace an existing attachment with the same name."
    )]
    pub force: bool,
}

impl AttachAddCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let source_path = runtimex::expand_path(&self.file);
        let meta = std::fs::metadata(&source_path).ok();
        match meta {
            Some(meta) if !meta.is_dir() => {
                if meta.len() >= config::LARGE_ATTACHMENT_WARN_BYTES {
                    writeln!(
                        ctx.errw,
                        "{} attachment '{}' is {:.1} MiB and will increase the KeePass database size.",
                        color::yellow("Warning:"),
                        Path::new(&source_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        meta.len() as f64 / (1024.0 * 1024.0)
                    )?;
                }
            }
            _ => bail!("Attachment file not found: {source_path}"),
        }
        let data = std::fs::read(&source_path)?;

        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        let attachment_name = self.name.clone().unwrap_or_else(|| {
            Path::new(&source_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        ctx.db_mut()
            .add_attachment(entry.id, &attachment_name, &data, self.force)?;
        ctx.db_mut().save()?;
        let path = entry.display_path();
        writeln!(
            ctx.out,
            "{} {} {} {}",
            color::green("Added attachment"),
            color::bold(&attachment_name),
            color::faint("to"),
            color::bold(&path)
        )?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct AttachRemoveCmd {
    #[arg(value_name = "ENTRY", help = "Entry holding the attachment.")]
    pub entry: String,
    #[arg(value_name = "FILENAME", help = "Stored attachment name to remove.")]
    pub filename: String,
}

impl AttachRemoveCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        ctx.db_mut().remove_attachment(entry.id, &self.filename)?;
        ctx.db_mut().save()?;
        let path = entry.display_path();
        writeln!(
            ctx.out,
            "{} {} {} {}",
            color::green("Removed attachment"),
            color::bold(&self.filename),
            color::faint("from"),
            color::bold(&path)
        )?;
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct AttachExtractCmd {
    #[arg(value_name = "ENTRY", help = "Entry holding the attachment.")]
    pub entry: String,
    #[arg(value_name = "FILENAME", help = "Stored attachment name to extract.")]
    pub filename: String,
    #[arg(
        value_name = "OUTPUT",
        help = "Destination file (or directory). Defaults to the attachment name."
    )]
    pub output: Option<String>,
    #[arg(long, short = 'f', help = "Overwrite an existing output file.")]
    pub force: bool,
}

impl AttachExtractCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        ctx.open_database()?;
        let entry = ctx.db().resolve_entry(&self.entry)?;
        let data = ctx.db().attachment_content(entry.id, &self.filename)?;

        if self.filename != last_segment(&self.filename)
            || self.filename == ".."
            || self.filename.contains('/')
        {
            bail!(
                "Attachment name contains path separators, refusing to write: {}",
                self.filename
            );
        }
        let mut output_path = self.filename.clone();
        if let Some(output) = &self.output {
            output_path = runtimex::expand_path(output);
        }
        if let Ok(meta) = std::fs::metadata(&output_path) {
            if meta.is_dir() {
                output_path = Path::new(&output_path)
                    .join(&self.filename)
                    .to_string_lossy()
                    .into_owned();
            }
        }
        if std::fs::metadata(&output_path).is_ok() && !self.force {
            bail!("Output file already exists: {output_path}. Use --force to overwrite it.");
        }
        if let Some(dir) = Path::new(&output_path).parent() {
            if !dir.as_os_str().is_empty() && dir != Path::new(".") {
                std::fs::create_dir_all(dir)?;
            }
        }
        std::fs::write(&output_path, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&output_path, std::fs::Permissions::from_mode(0o600));
        }
        writeln!(ctx.out, "{output_path}")?;
        Ok(())
    }
}

fn last_segment(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}
