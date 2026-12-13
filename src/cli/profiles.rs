//! Config profile management (`db`) and OS keyring commands.
use super::Ctx;
use crate::color;
use crate::config;
use crate::db;
use crate::runtimex;
use anyhow::{bail, Result};
use clap::{Args, Subcommand};
use serde::Serialize;

// --- db --------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct DbCmd {
    #[command(subcommand)]
    pub action: DbAction,
}

#[derive(Subcommand, Debug)]
pub enum DbAction {
    #[command(about = "List configured database profiles.")]
    Ls(DbLsCmd),
    #[command(about = "Register a new database profile in the config.")]
    Add(DbAddCmd),
    #[command(about = "Remove a database profile.")]
    Rm(DbRmCmd),
    #[command(about = "Show or change the default profile.")]
    Default(DbDefaultCmd),
}

impl DbCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        match &self.action {
            DbAction::Ls(cmd) => cmd.run(ctx),
            DbAction::Add(cmd) => cmd.run(ctx),
            DbAction::Rm(cmd) => cmd.run(ctx),
            DbAction::Default(cmd) => cmd.run(ctx),
        }
    }
}

#[derive(Serialize)]
struct ProfileJson {
    name: String,
    database: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    password_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    password_source: String,
}

#[derive(Args, Debug)]
pub struct DbLsCmd {
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl DbLsCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        if self.json {
            let profiles: Vec<ProfileJson> = super::sorted_profile_names(&ctx.file_config)
                .into_iter()
                .map(|name| {
                    let profile = &ctx.file_config.databases[&name];
                    ProfileJson {
                        name,
                        database: profile.database.clone(),
                        password_file: profile.password_file.clone(),
                        key_file: profile.key_file.clone(),
                        password_source: if profile.password_database.is_empty() {
                            String::new()
                        } else {
                            format!("{}:{}", profile.password_database, profile.password_entry)
                        },
                    }
                })
                .collect();
            writeln!(
                ctx.out,
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "default": ctx.file_config.default_database,
                    "profiles": profiles,
                }))?
            )?;
            return Ok(());
        }
        if ctx.file_config.databases.is_empty() {
            writeln!(
                ctx.out,
                "{}",
                color::yellow("No database profiles configured")
            )?;
            return Ok(());
        }
        if !ctx.file_config.default_database.is_empty() {
            writeln!(
                ctx.out,
                "{} {}",
                color::cyan("Default:"),
                ctx.file_config.default_database
            )?;
        }
        for name in super::sorted_profile_names(&ctx.file_config) {
            let profile = &ctx.file_config.databases[&name];
            let marker = if name == ctx.file_config.default_database {
                color::green("*")
            } else {
                " ".to_string()
            };
            writeln!(
                ctx.out,
                "{} {}: {} [{}]",
                marker,
                color::bold(&name),
                profile.database,
                color::faint(&super::password_source_description(profile))
            )?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct DbAddCmd {
    #[arg(value_name = "NAME", help = "Profile name (e.g. work).")]
    pub name: String,
    #[arg(value_name = "PATH", help = "Path to the KDBX file.")]
    pub database_path: String,
    #[arg(
        long = "password-database",
        value_name = "NAME",
        help = "Source profile name for password lookup."
    )]
    pub password_database: Option<String>,
    #[arg(
        long = "password-entry",
        value_name = "PATH",
        help = "Source entry path for password lookup."
    )]
    pub password_entry: Option<String>,
    #[arg(long, help = "Make this profile the default.")]
    pub default: bool,
}

impl DbAddCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            bail!("Database profile name cannot be empty.");
        }
        if ctx.file_config.databases.contains_key(&name) {
            bail!("Database profile already exists: {name}");
        }
        let password_database = self
            .password_database
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        if !password_database.is_empty() {
            if password_database == name {
                bail!("Database profile cannot use itself as a password source.");
            }
            if !ctx.file_config.databases.contains_key(&password_database) {
                bail!("Password database profile not found: {password_database}");
            }
        }
        let profile = config::Profile {
            database: runtimex::expand_path(&self.database_path),
            password_file: runtimex::expand_path(&ctx.gf.password_file),
            password_database,
            password_entry: self.password_entry.clone().unwrap_or_default(),
            key_file: runtimex::expand_path(&ctx.gf.key_file),
            cache_ttl: ctx.gf.cache_ttl,
            no_cache: ctx.gf.no_cache,
            use_keyring: false,
            backup_keep: 0,
            backup_max_age_days: 0,
        };
        if !profile.password_file.is_empty()
            && (!profile.password_database.is_empty() || !profile.password_entry.is_empty())
        {
            bail!(
                "KPass database profile '{name}' cannot combine 'password_file' with password lookup from another database."
            );
        }
        if profile.password_database.is_empty() != profile.password_entry.is_empty() {
            bail!(
                "KPass database profile '{name}' must set both 'password_database' and 'password_entry' together."
            );
        }

        let mut updated = config::FileConfig {
            default_database: ctx.file_config.default_database.clone(),
            databases: super::clone_profiles(&ctx.file_config),
        };
        updated.databases.insert(name.clone(), profile);
        if updated.default_database.is_empty() || self.default {
            updated.default_database = name.clone();
        }
        config::write_atomic(&ctx.config_path, &updated)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::green("Added database profile"),
            color::bold(&name)
        )?;
        if updated.default_database == name {
            writeln!(
                ctx.out,
                "{} {}",
                color::faint("Default database profile is now"),
                color::bold(&name)
            )?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct DbRmCmd {
    #[arg(value_name = "NAME", help = "Profile name to remove.")]
    pub name: String,
}

impl DbRmCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            bail!("Database profile name cannot be empty.");
        }
        if !ctx.file_config.databases.contains_key(&name) {
            bail!("Database profile not found: {name}");
        }
        if ctx.file_config.databases.len() == 1 {
            bail!("Cannot remove the last database profile.");
        }
        let mut updated = config::FileConfig {
            default_database: ctx.file_config.default_database.clone(),
            databases: super::clone_profiles(&ctx.file_config),
        };
        updated.databases.remove(&name);
        let mut switched = String::new();
        if updated.default_database == name {
            let first = super::sorted_profile_names(&config::FileConfig {
                default_database: String::new(),
                databases: updated.databases.clone(),
            })
            .into_iter()
            .next()
            .unwrap_or_default();
            switched = first.clone();
            updated.default_database = first;
        }
        for (profile_name, profile) in &updated.databases {
            if profile.password_database == name {
                bail!(
                    "Cannot remove database profile '{name}' because '{profile_name}' depends on it for password lookup."
                );
            }
        }
        config::write_atomic(&ctx.config_path, &updated)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::green("Removed database profile"),
            color::bold(&name)
        )?;
        if !switched.is_empty() {
            writeln!(
                ctx.out,
                "{} {}",
                color::faint("Default database profile is now"),
                color::bold(&switched)
            )?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct DbDefaultCmd {
    #[arg(
        value_name = "NAME",
        help = "Profile name to make default (omit to print current)."
    )]
    pub name: Option<String>,
}

impl DbDefaultCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let Some(name) = &self.name else {
            if ctx.file_config.default_database.is_empty() {
                bail!("No default database configured.");
            }
            writeln!(ctx.out, "{}", ctx.file_config.default_database)?;
            return Ok(());
        };
        let name = name.trim().to_string();
        if name.is_empty() {
            bail!("Database profile name cannot be empty.");
        }
        if !ctx.file_config.databases.contains_key(&name) {
            bail!("Database profile not found: {name}");
        }
        let updated = config::FileConfig {
            default_database: name.clone(),
            databases: super::clone_profiles(&ctx.file_config),
        };
        config::write_atomic(&ctx.config_path, &updated)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::faint("Default database profile is now"),
            color::bold(&name)
        )?;
        Ok(())
    }
}

// --- keyring ---------------------------------------------------------------

#[derive(Args, Debug)]
pub struct KeyringCmd {
    #[command(subcommand)]
    pub action: KeyringAction,
}

#[derive(Subcommand, Debug)]
pub enum KeyringAction {
    #[command(
        about = "Store the master password in the OS keyring and enable use_keyring for the profile."
    )]
    Set(KeyringSetCmd),
    #[command(about = "Remove the stored master password and disable use_keyring.")]
    Rm(KeyringRmCmd),
    #[command(about = "Show keyring backend availability and stored/config state.")]
    Status(KeyringStatusCmd),
}

impl KeyringCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        match &self.action {
            KeyringAction::Set(cmd) => cmd.run(ctx),
            KeyringAction::Rm(cmd) => cmd.run(ctx),
            KeyringAction::Status(cmd) => cmd.run(ctx),
        }
    }
}

fn keyring_profile_name(ctx: &Ctx) -> String {
    if !ctx.selector.is_empty() {
        ctx.selector.clone()
    } else {
        ctx.file_config.default_database.clone()
    }
}

fn set_profile_keyring(ctx: &mut Ctx, name: &str, on: bool) -> Result<bool> {
    if name.is_empty() {
        return Ok(false);
    }
    let Some(mut profile) = ctx.file_config.databases.get(name).cloned() else {
        return Ok(false);
    };
    if profile.use_keyring == on {
        return Ok(true);
    }
    profile.use_keyring = on;
    let mut updated = config::FileConfig {
        default_database: ctx.file_config.default_database.clone(),
        databases: super::clone_profiles(&ctx.file_config),
    };
    updated.databases.insert(name.to_string(), profile);
    config::write_atomic(&ctx.config_path, &updated)?;
    Ok(true)
}

#[derive(Args, Debug)]
pub struct KeyringSetCmd {}

impl KeyringSetCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let cfg = ctx.resolve_runtime()?;
        if !cfg.password_file.is_empty() {
            bail!("Cannot use the keyring with a password_file profile.");
        }
        if !cfg.password.is_empty() {
            bail!("Cannot use the keyring with a password_database profile (its password comes from another database).");
        }
        let password =
            runtimex::prompt_secret(&format!("KeePass password for {}: ", cfg.database), false)?;
        if password.is_empty() {
            bail!("Password cannot be empty.");
        }
        let mut verify = cfg.clone();
        verify.password = password.clone();
        verify.password_file = String::new();
        verify.use_keyring = false;
        verify.no_cache = true;
        if db::DB::open(&verify).is_err() {
            bail!("Password did not unlock the database; nothing stored.");
        }
        let account = crate::keyring::account(&cfg.database, &cfg.key_file);
        if let Err(err) = crate::keyring::set(&account, &password) {
            bail!("Failed to store password in keyring: {err}");
        }
        let name = keyring_profile_name(ctx);
        let enabled = set_profile_keyring(ctx, &name, true)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::green("Stored master password in keyring for"),
            color::bold(&cfg.database)
        )?;
        if enabled {
            writeln!(
                ctx.out,
                "{} {}",
                color::faint("Enabled use_keyring for profile"),
                color::bold(&name)
            )?;
        } else {
            writeln!(
                ctx.out,
                "{}",
                color::yellow("Note: no matching profile in config; use_keyring was not enabled.")
            )?;
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct KeyringRmCmd {}

impl KeyringRmCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let cfg = ctx.resolve_runtime()?;
        let account = crate::keyring::account(&cfg.database, &cfg.key_file);
        if let Err(err) = crate::keyring::delete(&account) {
            bail!("Failed to remove password from keyring: {err}");
        }
        let name = keyring_profile_name(ctx);
        let disabled = set_profile_keyring(ctx, &name, false)?;
        writeln!(
            ctx.out,
            "{} {}",
            color::green("Removed master password from keyring for"),
            color::bold(&cfg.database)
        )?;
        if disabled {
            writeln!(
                ctx.out,
                "{} {}",
                color::faint("Disabled use_keyring for profile"),
                color::bold(&name)
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct KeyringStatusJson {
    profile: String,
    database: String,
    backend_available: bool,
    password_stored: bool,
    use_keyring: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

#[derive(Args, Debug)]
pub struct KeyringStatusCmd {
    #[arg(long, help = "Output as JSON.")]
    pub json: bool,
}

impl KeyringStatusCmd {
    pub fn run(&self, ctx: &mut Ctx) -> Result<()> {
        let cfg = ctx.resolve_runtime()?;
        let name = keyring_profile_name(ctx);
        let mut status = KeyringStatusJson {
            profile: name.clone(),
            database: cfg.database.clone(),
            backend_available: false,
            password_stored: false,
            use_keyring: ctx
                .file_config
                .databases
                .get(&name)
                .map(|profile| profile.use_keyring)
                .unwrap_or(false),
            error: String::new(),
        };
        match crate::keyring::available() {
            Err(err) => status.error = err.to_string(),
            Ok(()) => {
                status.backend_available = true;
                let account = crate::keyring::account(&cfg.database, &cfg.key_file);
                if let Ok(password) = crate::keyring::get(&account) {
                    if !password.is_empty() {
                        status.password_stored = true;
                    }
                }
            }
        }
        if self.json {
            writeln!(ctx.out, "{}", serde_json::to_string_pretty(&status)?)?;
            return Ok(());
        }
        writeln!(ctx.out, "{} {}", color::cyan("Database:"), status.database)?;
        if status.backend_available {
            writeln!(
                ctx.out,
                "{} {}",
                color::cyan("Backend:"),
                color::green("available")
            )?;
        } else {
            writeln!(
                ctx.out,
                "{} {} ({})",
                color::cyan("Backend:"),
                color::red("unavailable"),
                color::faint(&status.error)
            )?;
        }
        let stored = if status.password_stored {
            color::green("yes")
        } else {
            color::yellow("no")
        };
        writeln!(ctx.out, "{} {stored}", color::cyan("Password stored:"))?;
        writeln!(
            ctx.out,
            "{} {}",
            color::cyan("use_keyring (config):"),
            status.use_keyring
        )?;
        Ok(())
    }
}
