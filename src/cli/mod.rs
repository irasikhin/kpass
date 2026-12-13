//! CLI surface and dispatch. Argument parsing is delegated to clap; the
//! `@profile` selector is extracted from argv before parsing, as in the Go
//! implementation.
pub mod admin;
pub mod attach;
pub mod basic;
pub mod combine;
pub mod completion;
mod completion_scripts;
pub mod entries;
pub mod history;
pub mod mutations;
pub mod pick;
pub mod profiles;
pub mod tags;
pub mod transfer;

use crate::color;
use crate::config::{self, FileConfig, PasswordFetcher, Profile, RuntimeFlags};
use crate::db;
use anyhow::{bail, Result};
use clap::{ArgAction, Args, CommandFactory, Parser, Subcommand};
use std::io::{Read, Write};

/// Sentinel used by commands that want their own `--help` rendered.
#[derive(Debug)]
pub struct HelpRequested;
impl std::fmt::Display for HelpRequested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("help requested")
    }
}
impl std::error::Error for HelpRequested {}

pub fn help_requested() -> anyhow::Error {
    anyhow::Error::new(HelpRequested)
}

#[derive(Parser, Debug)]
#[command(
    name = "kpass",
    about = "Another CLI for KeePass.",
    disable_version_flag = true,
    disable_help_subcommand = true,
    infer_subcommands = false
)]
pub struct Cli {
    #[arg(
        long,
        short = 'c',
        global = true,
        value_name = "PATH",
        help = "Path to config file (default ~/.config/kpass/config.toml)."
    )]
    pub config: Option<String>,
    #[arg(
        long,
        short = 'd',
        global = true,
        value_name = "PATH",
        help = "Override default database path."
    )]
    pub database: Option<String>,
    #[arg(
        long,
        short = 'p',
        global = true,
        value_name = "PATH",
        help = "Read master password from file."
    )]
    pub password_file: Option<String>,
    #[arg(
        long,
        short = 'k',
        global = true,
        value_name = "PATH",
        help = "Composite key file."
    )]
    pub key_file: Option<String>,
    #[arg(
        long,
        global = true,
        alias = "session-ttl",
        value_name = "N",
        help = "Master-password cache TTL in seconds."
    )]
    pub cache_ttl: Option<i64>,
    #[arg(
        long,
        global = true,
        alias = "no-session",
        help = "Disable master-password cache."
    )]
    pub no_cache: bool,
    #[arg(
        long,
        global = true,
        help = "Read/store the master password in the OS keyring."
    )]
    pub use_keyring: bool,
    #[arg(
        long,
        global = true,
        help = "Disable the OS keyring for this invocation."
    )]
    pub no_keyring: bool,
    #[arg(long, short = 'C', global = true, help = "Disable colored output.")]
    pub no_color: bool,
    #[arg(
        long,
        short = 'y',
        global = true,
        help = "Auto-answer yes to all confirmation prompts."
    )]
    pub yes: bool,
    #[arg(long, short = 'V', global = true, action = ArgAction::SetTrue, help = "Print version and exit.")]
    pub version: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    #[command(about = "List entries as a tree.")]
    Ls(basic::LsCmd),
    #[command(about = "Find entries by name, path, or fields.")]
    Search(basic::SearchCmd),
    #[command(about = "Show one entry or one field.")]
    Get(basic::GetCmd),
    #[command(about = "Copy a field to the clipboard.")]
    Copy(basic::CopyCmd),
    #[command(about = "Manage entry attachments.")]
    Attach(attach::AttachCmd),
    #[command(about = "Pick an entry interactively (fzf).")]
    Pick(pick::PickCmd),
    #[command(about = "Create a new entry.")]
    Insert(entries::InsertCmd),
    #[command(about = "Edit an existing entry.")]
    Edit(entries::EditCmd),
    #[command(about = "Generate and store a new password.")]
    Generate(entries::GenerateCmd),
    #[command(about = "Delete an entry.")]
    Remove(mutations::RemoveCmd),
    #[command(about = "Move or rename an entry.")]
    Move(mutations::MoveCmd),
    #[command(about = "Duplicate an entry to a new path.")]
    Duplicate(mutations::DuplicateCmd),
    #[command(about = "Create a group path.")]
    Mkdir(mutations::MkdirCmd),
    #[command(about = "Import entries from another database.")]
    Merge(transfer::MergeCmd),
    #[command(about = "Validate config and profiles.")]
    Doctor(admin::DoctorCmd),
    #[command(about = "Check database for security issues.")]
    Audit(admin::AuditCmd),
    #[command(about = "Open an entry's URL in the browser.")]
    Open(admin::OpenCmd),
    #[command(about = "Remove empty groups from the database.")]
    Clean(mutations::CleanCmd),
    #[command(about = "Export entries to JSON or CSV.")]
    Export(transfer::ExportCmd),
    #[command(about = "Import entries from JSON or CSV.")]
    Import(transfer::ImportCmd),
    #[command(
        name = "import-pass",
        about = "Import entries from a pass(1) password store."
    )]
    ImportPass(transfer::ImportPassCmd),
    #[command(about = "List all unique tags with entry counts.")]
    Tags(tags::TagsCmd),
    #[command(about = "Bulk tag operations on entries (add, remove, rename).")]
    Tag(tags::TagCmd),
    #[command(about = "Merge two entries (e.g., attach OTP-only entry into existing login).")]
    Combine(combine::CombineCmd),
    #[command(about = "View or restore entry history versions.")]
    History(history::HistoryCmd),
    #[command(about = "Restore database from a backup or list backups.")]
    Undo(history::UndoCmd),
    #[command(about = "Initialize a new KeePass database and config.")]
    Init(admin::InitCmd),
    #[command(about = "Show database statistics.")]
    Stats(admin::StatsCmd),
    #[command(about = "Manage database profiles in config.")]
    Db(profiles::DbCmd),
    #[command(about = "Manage OS keyring storage of the master password.")]
    Keyring(profiles::KeyringCmd),
    #[command(about = "Generate shell completion script.")]
    Completion(completion::CompletionCmd),
    #[command(
        name = "__complete",
        hide = true,
        about = "Internal helper for shell completion."
    )]
    Complete(completion::CompleteCmd),
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Ls(_) => "ls",
            Command::Search(_) => "search",
            Command::Get(_) => "get",
            Command::Copy(_) => "copy",
            Command::Attach(_) => "attach",
            Command::Pick(_) => "pick",
            Command::Insert(_) => "insert",
            Command::Edit(_) => "edit",
            Command::Generate(_) => "generate",
            Command::Remove(_) => "remove",
            Command::Move(_) => "move",
            Command::Duplicate(_) => "duplicate",
            Command::Mkdir(_) => "mkdir",
            Command::Merge(_) => "merge",
            Command::Doctor(_) => "doctor",
            Command::Audit(_) => "audit",
            Command::Open(_) => "open",
            Command::Clean(_) => "clean",
            Command::Export(_) => "export",
            Command::Import(_) => "import",
            Command::ImportPass(_) => "import-pass",
            Command::Tags(_) => "tags",
            Command::Tag(_) => "tag",
            Command::Combine(_) => "combine",
            Command::History(_) => "history",
            Command::Undo(_) => "undo",
            Command::Init(_) => "init",
            Command::Stats(_) => "stats",
            Command::Db(_) => "db",
            Command::Keyring(_) => "keyring",
            Command::Completion(_) => "completion",
            Command::Complete(_) => "__complete",
        }
    }
}

const SELECTOR_COMMANDS: [&str; 27] = [
    "ls",
    "search",
    "get",
    "copy",
    "pick",
    "attach",
    "insert",
    "edit",
    "generate",
    "remove",
    "move",
    "duplicate",
    "mkdir",
    "merge",
    "audit",
    "open",
    "clean",
    "export",
    "import",
    "import-pass",
    "tags",
    "tag",
    "combine",
    "history",
    "undo",
    "stats",
    "keyring",
];

pub struct Ctx<'a> {
    pub input: &'a mut dyn Read,
    pub out: &'a mut dyn Write,
    pub errw: &'a mut dyn Write,
    pub file_config: FileConfig,
    pub config_path: String,
    pub gf: RuntimeFlags,
    pub yes: bool,
    pub selector: String,
    pub cfg: Option<config::Config>,
    pub db: Option<db::DB>,
}

impl Ctx<'_> {
    pub fn resolve_runtime(&mut self) -> Result<config::Config> {
        let cfg = config::resolve_runtime(
            &self.file_config,
            &self.selector,
            &self.gf,
            &RealFetcher,
            self.errw,
        )?;
        Ok(cfg)
    }

    pub fn open_database(&mut self) -> Result<()> {
        let cfg = self.resolve_runtime()?;
        let opened = db::DB::open(&cfg)?;
        self.db = Some(opened);
        self.cfg = Some(cfg);
        if let Some(opened) = &self.db {
            refresh_completion_cache(&self.selector, opened);
        }
        Ok(())
    }

    pub fn db(&self) -> &db::DB {
        self.db.as_ref().expect("database is open")
    }

    pub fn db_mut(&mut self) -> &mut db::DB {
        self.db.as_mut().expect("database is open")
    }

    pub fn read_line(&mut self) -> std::io::Result<String> {
        read_line(&mut *self.input)
    }

    pub fn confirm(&mut self, action: &str, details: &[String]) -> Result<bool> {
        confirm(&mut *self.input, &mut *self.out, action, details, self.yes)
    }
}

/// Read exactly one line without over-reading the underlying stream (keeps
/// subsequent prompts working when stdin is shared).
pub fn read_line(input: &mut dyn Read) -> std::io::Result<String> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match input.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                out.push(byte[0]);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub fn confirm(
    input: &mut dyn Read,
    out: &mut dyn Write,
    action: &str,
    details: &[String],
    auto_yes: bool,
) -> Result<bool> {
    if auto_yes {
        if details.is_empty() {
            writeln!(
                out,
                "\n{} {}",
                color::yellow(action),
                color::faint("(auto-yes)")
            )?;
        } else {
            writeln!(
                out,
                "\n{}: {}",
                color::yellow(action),
                color::faint("(auto-yes)")
            )?;
            for detail in details {
                writeln!(out, "  {}", color::faint(detail))?;
            }
        }
        return Ok(true);
    }
    if details.is_empty() {
        write!(out, "\n{}?", color::yellow(action))?;
    } else {
        writeln!(out, "\n{}:", color::yellow(action))?;
        for detail in details {
            writeln!(out, "  {}", color::faint(detail))?;
        }
    }
    write!(out, "\n{} ", color::faint("[y/N]:"))?;
    out.flush()?;
    let line = read_line(input)?;
    let reply = line.trim().to_lowercase();
    Ok(reply == "y" || reply == "yes")
}

pub struct RealFetcher;
impl PasswordFetcher for RealFetcher {
    fn fetch(&self, src: &config::Config, entry_path: &str) -> Result<String> {
        let source_db = db::DB::open(src)?;
        let handle = source_db.resolve_entry(entry_path)?;
        Ok(source_db.entry_password(handle.id))
    }
}

fn refresh_completion_cache(profile: &str, opened: &db::DB) {
    let profile = if profile.is_empty() {
        "default"
    } else {
        profile
    };
    let paths: Vec<String> = opened
        .sorted_entries()
        .iter()
        .map(db::EntryHandle::display_path)
        .collect();
    let _ = write_entry_cache(profile, &paths);
}

fn completion_cache_dir() -> std::path::PathBuf {
    let root = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache")
        });
    root.join("kpass").join("completions")
}

pub fn write_entry_cache(profile: &str, paths: &[String]) -> std::io::Result<()> {
    let dir = completion_cache_dir();
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let safe: String = profile
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{safe}.paths"));
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    for p in paths {
        writeln!(file, "{p}")?;
    }
    Ok(())
}

pub fn run(
    argv: &[String],
    input: &mut dyn Read,
    out: &mut dyn Write,
    errw: &mut dyn Write,
) -> i32 {
    color::init();

    if argv.first().map(String::as_str) == Some("__clear-clipboard") {
        return run_clear_clipboard(argv, input);
    }

    let explicit_config = prescan_config(argv);
    let (file_config, config_path) = match config::load(&explicit_config) {
        Ok(loaded) => loaded,
        Err(err) => {
            let _ = writeln!(errw, "{}", color::red(&err.to_string()));
            return 1;
        }
    };

    let (filtered, selector) = match extract_selector(argv) {
        Ok(result) => result,
        Err(err) => {
            let _ = writeln!(errw, "{}", color::red(&err.to_string()));
            return 1;
        }
    };

    let mut parse_argv: Vec<String> = Vec::with_capacity(filtered.len() + 1);
    parse_argv.push("kpass".to_string());
    if filtered.is_empty() {
        parse_argv.push("--help".to_string());
    } else {
        parse_argv.extend(filtered.iter().cloned());
    }

    let cli = match Cli::try_parse_from(&parse_argv) {
        Ok(cli) => cli,
        Err(err) => return handle_parse_error(err, &filtered, out, errw),
    };

    if cli.no_color {
        color::disable();
    }
    if cli.version {
        let _ = writeln!(out, "{}", crate::version_line());
        return 0;
    }

    let use_keyring = match (cli.use_keyring, cli.no_keyring) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    };
    let gf = RuntimeFlags {
        database: cli.database.clone().unwrap_or_default(),
        password_file: cli.password_file.clone().unwrap_or_default(),
        key_file: cli.key_file.clone().unwrap_or_default(),
        cache_ttl: cli.cache_ttl.filter(|ttl| *ttl >= 0),
        no_cache: if cli.no_cache { Some(true) } else { None },
        use_keyring,
    };

    let mut ctx = Ctx {
        input,
        out,
        errw,
        file_config,
        config_path,
        gf,
        yes: cli.yes,
        selector: selector.clone(),
        cfg: None,
        db: None,
    };

    let Some(command) = cli.command else {
        let _ = writeln!(ctx.out, "{}", Cli::command().render_help());
        return 0;
    };

    if !selector.is_empty() && !SELECTOR_COMMANDS.contains(&command.name()) {
        let _ = writeln!(
            ctx.errw,
            "{}",
            color::red(&format!(
                "Command '{}' does not accept @db.",
                command.name()
            ))
        );
        return 1;
    }

    let result = dispatch(command, &mut ctx);
    match result {
        Ok(()) => 0,
        Err(err) => {
            if err.downcast_ref::<HelpRequested>().is_some() {
                print_help_for(&filtered, ctx.out);
                return 0;
            }
            if is_broken_pipe(&err) {
                return 0;
            }
            let message = err.to_string();
            if !message.is_empty() {
                let _ = writeln!(ctx.errw, "{}", color::red(&message));
            }
            1
        }
    }
}

fn is_broken_pipe(err: &anyhow::Error) -> bool {
    if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
        return io_err.kind() == std::io::ErrorKind::BrokenPipe;
    }
    err.to_string().contains("Broken pipe")
}

fn dispatch(command: Command, ctx: &mut Ctx) -> Result<()> {
    match command {
        Command::Ls(cmd) => cmd.run(ctx),
        Command::Search(cmd) => cmd.run(ctx),
        Command::Get(cmd) => cmd.run(ctx),
        Command::Copy(cmd) => cmd.run(ctx),
        Command::Attach(cmd) => cmd.run(ctx),
        Command::Pick(cmd) => cmd.run(ctx),
        Command::Insert(cmd) => cmd.run(ctx),
        Command::Edit(cmd) => cmd.run(ctx),
        Command::Generate(cmd) => cmd.run(ctx),
        Command::Remove(cmd) => cmd.run(ctx),
        Command::Move(cmd) => cmd.run(ctx),
        Command::Duplicate(cmd) => cmd.run(ctx),
        Command::Mkdir(cmd) => cmd.run(ctx),
        Command::Merge(cmd) => cmd.run(ctx),
        Command::Doctor(cmd) => cmd.run(ctx),
        Command::Audit(cmd) => cmd.run(ctx),
        Command::Open(cmd) => cmd.run(ctx),
        Command::Clean(cmd) => cmd.run(ctx),
        Command::Export(cmd) => cmd.run(ctx),
        Command::Import(cmd) => cmd.run(ctx),
        Command::ImportPass(cmd) => cmd.run(ctx),
        Command::Tags(cmd) => cmd.run(ctx),
        Command::Tag(cmd) => cmd.run(ctx),
        Command::Combine(cmd) => cmd.run(ctx),
        Command::History(cmd) => cmd.run(ctx),
        Command::Undo(cmd) => cmd.run(ctx),
        Command::Init(cmd) => cmd.run(ctx),
        Command::Stats(cmd) => cmd.run(ctx),
        Command::Db(cmd) => cmd.run(ctx),
        Command::Keyring(cmd) => cmd.run(ctx),
        Command::Completion(cmd) => cmd.run(ctx),
        Command::Complete(cmd) => cmd.run(ctx),
    }
}

fn handle_parse_error(
    err: clap::Error,
    filtered: &[String],
    out: &mut dyn Write,
    errw: &mut dyn Write,
) -> i32 {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    match err.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = write!(out, "{err}");
            0
        }
        ErrorKind::MissingRequiredArgument | ErrorKind::MissingSubcommand => {
            print_help_for(filtered, out);
            0
        }
        ErrorKind::InvalidSubcommand => {
            let value = err
                .context()
                .find_map(|(kind, value)| match (kind, value) {
                    (ContextKind::InvalidSubcommand, ContextValue::String(s)) => Some(s.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            let value = value.trim().to_string();
            if let Some(hint) = removed_command_hint(&value) {
                let _ = writeln!(errw, "{hint}");
                let _ = writeln!(errw, "Use 'kpass --help' for usage.");
                return 1;
            }
            let _ = writeln!(errw, "kpass: argument command: invalid choice: '{value}'");
            let _ = writeln!(errw, "Use 'kpass --help' for usage.");
            1
        }
        _ => {
            let message = plain_error_message(&err);
            let _ = writeln!(errw, "kpass: {message}");
            let _ = writeln!(errw, "Use 'kpass --help' for usage.");
            1
        }
    }
}

fn plain_error_message(err: &clap::Error) -> String {
    let mut msg = err.to_string();
    for prefix in ["kpass: error: ", "kpass: ", "error: "] {
        if let Some(rest) = msg.strip_prefix(prefix) {
            msg = rest.to_string();
        }
    }
    if let Some(index) = msg.find("\n\nUsage:") {
        msg.truncate(index);
    }
    msg.trim().to_string()
}

fn print_help_for(filtered: &[String], out: &mut dyn Write) {
    let mut argv: Vec<String> = vec!["kpass".to_string()];
    argv.extend(filtered.iter().cloned());
    argv.push("--help".to_string());
    if let Err(err) = Cli::try_parse_from(&argv) {
        let _ = write!(out, "{err}");
    }
}

fn removed_command_hint(command: &str) -> Option<String> {
    let hint = match command {
        "show" => "show was removed; use: kpass get [@db] <entry> [--field ...]",
        "pass" => "pass was removed; use: kpass get [@db] <entry> --field password",
        "clip" => "clip was removed; use: kpass copy [@db] <entry> [--field ...]",
        "otp" => "otp was removed; use: kpass get [@db] <entry> --field otp or kpass copy [@db] <entry> --field otp",
        "grep" => "grep was removed; use: kpass search [@db] <term> [--field ...]",
        "close" => "close was removed; session handling is automatic.",
        "cp" => "cp was removed; use: kpass duplicate [@db] <source> <destination> or kpass copy [@db] <entry>",
        "clone" => "clone was removed; use: kpass duplicate [@db] <source> <destination>",
        _ => return None,
    };
    Some(hint.to_string())
}

fn prescan_config(argv: &[String]) -> String {
    for (i, token) in argv.iter().enumerate() {
        if token == "--config" || token == "-c" {
            if let Some(value) = argv.get(i + 1) {
                return value.clone();
            }
        }
        if let Some(value) = token.strip_prefix("--config=") {
            return value.to_string();
        }
    }
    String::new()
}

fn extract_selector(argv: &[String]) -> Result<(Vec<String>, String)> {
    for (i, token) in argv.iter().enumerate() {
        if !token.starts_with('@') {
            continue;
        }
        if token == "@" {
            bail!("Database selector cannot be empty.");
        }
        if i > 0 && argv[i - 1].starts_with('-') {
            continue;
        }
        let mut out: Vec<String> = argv[..i].to_vec();
        out.extend(argv[i + 1..].iter().cloned());
        return Ok((out, token[1..].to_string()));
    }
    Ok((argv.to_vec(), String::new()))
}

fn run_clear_clipboard(argv: &[String], input: &mut dyn Read) -> i32 {
    let timeout = match argv.get(1).and_then(|v| v.parse::<i64>().ok()) {
        Some(timeout) if timeout > 0 => timeout,
        _ => return 1,
    };
    let mut secret = Vec::new();
    if input.read_to_end(&mut secret).is_err() || secret.is_empty() {
        return 1;
    }
    std::thread::sleep(std::time::Duration::from_secs(timeout as u64));
    let current = match crate::clip::read() {
        Ok(current) => current,
        Err(_) => return 1,
    };
    if current != String::from_utf8_lossy(&secret) {
        return 0;
    }
    match crate::clip::clear() {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

// --- shared helpers for commands -----------------------------------------

pub fn tag_matches(
    db: &db::DB,
    handle: &db::EntryHandle,
    all_of: &[String],
    any_of: &[String],
) -> bool {
    if all_of.is_empty() && any_of.is_empty() {
        return true;
    }
    let tags = db.tags(handle.id);
    if tags.is_empty() {
        return false;
    }
    let set: std::collections::HashSet<String> = tags.iter().map(|t| t.to_lowercase()).collect();
    for want in all_of {
        if !set.contains(&want.to_lowercase()) {
            return false;
        }
    }
    if !any_of.is_empty() && !any_of.iter().any(|want| set.contains(&want.to_lowercase())) {
        return false;
    }
    true
}

pub fn parse_only_filter(raw: &[String]) -> Result<Option<std::collections::HashSet<String>>> {
    if raw.is_empty() {
        return Ok(None);
    }
    let mut out = std::collections::HashSet::new();
    for chunk in raw {
        for token in chunk.split(',') {
            let token = token.trim().to_lowercase();
            if token.is_empty() {
                continue;
            }
            match token.as_str() {
                "title" | "username" | "password" | "url" | "notes" | "otp" | "tags"
                | "attachments" | "custom" => {
                    out.insert(token);
                }
                other => bail!("unknown field in --only: {other}"),
            }
        }
    }
    Ok(Some(out))
}

pub fn want_field(only: &Option<std::collections::HashSet<String>>, name: &str) -> bool {
    match only {
        None => true,
        Some(set) => set.contains(name),
    }
}

/// Shared password-source flags used by insert, edit and generate.
#[derive(Args, Debug, Default)]
pub struct PasswordFlags {
    #[arg(
        long,
        allow_hyphen_values = true,
        help = "Provide password inline (omit to be prompted)."
    )]
    pub password: Option<String>,
    #[arg(long, help = "Read password from stdin.")]
    pub password_stdin: bool,
    #[arg(long, short = 'g', help = "Generate a random password.")]
    pub generate: bool,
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
}

impl PasswordFlags {
    pub fn touched(&self) -> bool {
        self.password.is_some() || self.password_stdin || self.generate
    }

    pub fn charset(&self) -> (bool, bool, bool, bool) {
        resolve_charset_flags(
            self.lower,
            self.upper,
            self.digits,
            self.symbols,
            self.no_lower,
            self.no_upper,
            self.no_digits,
            self.no_symbols,
        )
    }

    pub fn select(&self, ctx: &mut Ctx, prompt: &str, confirm: bool) -> Result<String> {
        let provided = [self.password.is_some(), self.password_stdin, self.generate]
            .iter()
            .filter(|v| **v)
            .count();
        if provided > 1 {
            bail!("Choose only one of --password, --password-stdin, or --generate.");
        }
        if let Some(password) = &self.password {
            return Ok(password.clone());
        }
        if self.password_stdin {
            return crate::runtimex::read_secret_from_stdin(ctx.input).map_err(Into::into);
        }
        if self.generate {
            let (lower, upper, digits, symbols) = self.charset();
            let symbols_chars = self.symbol_chars.clone().unwrap_or_default();
            return crate::pwgen::generate(
                self.length,
                lower,
                upper,
                digits,
                symbols,
                &symbols_chars,
            );
        }
        crate::runtimex::prompt_secret(prompt, confirm)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_charset_flags(
    lower: bool,
    upper: bool,
    digits: bool,
    symbols: bool,
    no_lower: bool,
    no_upper: bool,
    no_digits: bool,
    no_symbols: bool,
) -> (bool, bool, bool, bool) {
    if lower || upper || digits || symbols {
        (lower, upper, digits, symbols)
    } else {
        (!no_lower, !no_upper, !no_digits, !no_symbols)
    }
}

pub fn match_glob(pattern: &str, path: &str) -> bool {
    glob::Pattern::new(pattern)
        .map(|p| p.matches(path))
        .unwrap_or(false)
}

/// Profile keys sorted by name (used by db/doctor output).
pub fn sorted_profile_names(fc: &FileConfig) -> Vec<String> {
    fc.databases.keys().cloned().collect()
}

pub fn clone_profiles(fc: &FileConfig) -> std::collections::BTreeMap<String, Profile> {
    fc.databases.clone()
}

pub fn password_source_description(profile: &Profile) -> String {
    if !profile.password_file.is_empty() {
        return format!("file:{}", profile.password_file);
    }
    if !profile.password_database.is_empty() && !profile.password_entry.is_empty() {
        return format!(
            "profile:{}:{}",
            profile.password_database, profile.password_entry
        );
    }
    "prompt".to_string()
}

/// Resolve `--field` values; empty entries are dropped.
pub fn normalize_fields(fields: &[String]) -> Vec<String> {
    fields
        .iter()
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .collect()
}

pub fn is_otp_field(field: &str) -> bool {
    matches!(field, "otp" | "totp" | "code")
}

pub fn resolve_field_value(field: &str, raw: &str) -> Result<String> {
    if !is_otp_field(field) {
        return Ok(raw.to_string());
    }
    crate::otp::generate(raw, None)
}

pub fn clipboard_write(value: &str, timeout: i64) -> Result<()> {
    crate::clip::write_with_auto_clear(value, timeout)
}

pub fn last_segment(path: &str) -> String {
    crate::runtimex::last_segment(path).to_string()
}

pub fn abs_path(p: &str) -> String {
    let p = crate::runtimex::expand_path(p);
    let path = std::path::Path::new(&p);
    if path.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path).to_string_lossy().into_owned())
            .unwrap_or(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_extraction() {
        let argv: Vec<String> = ["ls", "@work", "--flat"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (rest, selector) = extract_selector(&argv).unwrap();
        assert_eq!(selector, "work");
        assert_eq!(rest, vec!["ls", "--flat"]);
        let argv: Vec<String> = ["ls", "--tag", "@work"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (rest, selector) = extract_selector(&argv).unwrap();
        assert_eq!(selector, "");
        assert_eq!(rest, argv);
        let argv: Vec<String> = ["ls", "@"].iter().map(|s| s.to_string()).collect();
        assert!(extract_selector(&argv).is_err());
    }

    #[test]
    fn prescan_finds_config() {
        let argv: Vec<String> = ["--config", "/x", "ls"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(prescan_config(&argv), "/x");
        let argv: Vec<String> = ["ls", "--config=/y"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(prescan_config(&argv), "/y");
        let argv: Vec<String> = ["ls"].iter().map(|s| s.to_string()).collect();
        assert_eq!(prescan_config(&argv), "");
    }

    #[test]
    fn tag_filter_requires_all_and_any() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.kdbx");
        crate::db::create(path.to_str().unwrap(), "pw", "").unwrap();
        let mut database =
            crate::db::DB::open_simple(path.to_str().unwrap(), "", "", "pw").unwrap();
        let root = database.root_group_id();
        let id = database.create_entry(root, "e", "", "", "", "", "");
        database.set_tags(id, &["a".into(), "b".into()]);
        let handle = database.sorted_entries().into_iter().next().unwrap();
        assert!(tag_matches(
            &database,
            &handle,
            &["a".into()],
            &["b".into()]
        ));
        assert!(!tag_matches(
            &database,
            &handle,
            &["a".into(), "c".into()],
            &[]
        ));
        assert!(!tag_matches(&database, &handle, &[], &["c".into()]));
    }

    #[test]
    fn only_filter_parsing() {
        let filter = parse_only_filter(&["title,username".into(), "tags".into()]).unwrap();
        assert!(want_field(&filter, "title"));
        assert!(want_field(&filter, "tags"));
        assert!(!want_field(&filter, "password"));
        assert!(parse_only_filter(&["bogus".into()]).is_err());
    }
}
