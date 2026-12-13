//! TOML config: loading, validation, profile resolution and atomic writes.
use crate::runtimex;
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

pub const DEFAULT_CACHE_TTL: i64 = 300;
pub const DEFAULT_CLIPBOARD_TIMEOUT: i64 = 10;
pub const LARGE_ATTACHMENT_WARN_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub database: String,
    pub password_file: String,
    pub password: String,
    pub key_file: String,
    pub cache_ttl: i64,
    pub no_cache: bool,
    pub use_keyring: bool,
    pub backup_keep: u64,
    pub backup_max_age_days: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub database: String,
    pub password_file: String,
    pub password_database: String,
    pub password_entry: String,
    pub key_file: String,
    pub cache_ttl: Option<i64>,
    pub no_cache: Option<bool>,
    pub use_keyring: bool,
    pub backup_keep: u64,
    pub backup_max_age_days: u64,
}

#[derive(Debug, Clone, Default)]
pub struct FileConfig {
    pub default_database: String,
    pub databases: BTreeMap<String, Profile>,
}

#[derive(Debug, Default, Clone)]
pub struct RuntimeFlags {
    pub database: String,
    pub password_file: String,
    pub key_file: String,
    pub cache_ttl: Option<i64>,
    pub no_cache: Option<bool>,
    pub use_keyring: Option<bool>,
}

pub trait PasswordFetcher {
    fn fetch(&self, src: &Config, entry_path: &str) -> Result<String>;
}

const PROFILE_KEYS: [&str; 12] = [
    "database",
    "password_file",
    "password_database",
    "password_entry",
    "key_file",
    "session_ttl",
    "cache_ttl",
    "no_session",
    "no_cache",
    "use_keyring",
    "backup_keep",
    "backup_max_age_days",
];

const TOP_LEVEL_KEYS: [&str; 2] = ["default", "databases"];

pub fn load(explicit: &str) -> Result<(FileConfig, String)> {
    let path = runtimex::config_file_path(explicit);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((FileConfig::default(), path));
        }
        Err(_) => bail!("kpass config path is not accessible: {path}"),
    };
    if meta.is_dir() {
        bail!("kpass config path is not a file: {path}");
    }
    let data = std::fs::read_to_string(&path)
        .map_err(|err| anyhow::anyhow!("failed to read KPass config {path}: {err}"))?;
    let raw: toml::Value = toml::from_str(&data)
        .map_err(|err| anyhow::anyhow!("failed to parse KPass config {path}: {err}"))?;
    let table = raw
        .as_table()
        .ok_or_else(|| anyhow::anyhow!("failed to parse KPass config {path}: expected a table"))?;

    let unknown = unknown_keys(table.keys().map(String::as_str), &TOP_LEVEL_KEYS);
    if !unknown.is_empty() {
        bail!("unsupported KPass config key(s): {}", unknown.join(", "));
    }

    let default_db = table.get("default").and_then(|v| v.as_str()).unwrap_or("");
    if default_db.trim().is_empty() {
        bail!("kpass config must define a non-empty top-level 'default' database profile name");
    }

    let dbs_table = table
        .get("databases")
        .and_then(|v| v.as_table())
        .cloned()
        .unwrap_or_default();
    if dbs_table.is_empty() {
        bail!("kpass config must define at least one [databases.<name>] profile");
    }

    let mut databases = BTreeMap::new();
    for (name, value) in &dbs_table {
        let profile = parse_profile(name, value, &path)?;
        databases.insert(name.clone(), profile);
    }
    if !databases.contains_key(default_db) {
        bail!("default database profile not found: {default_db}");
    }
    Ok((
        FileConfig {
            default_database: default_db.to_string(),
            databases,
        },
        path,
    ))
}

fn unknown_keys<'a>(keys: impl Iterator<Item = &'a str>, known: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = keys
        .filter(|k| !known.contains(k))
        .map(str::to_string)
        .collect();
    out.sort();
    out
}

fn as_int(value: &toml::Value) -> Option<i64> {
    value.as_integer()
}

fn as_bool(value: &toml::Value) -> Option<bool> {
    value.as_bool()
}

fn parse_profile(name: &str, raw: &toml::Value, path: &str) -> Result<Profile> {
    let data = raw.as_table().ok_or_else(|| {
        anyhow::anyhow!("kpass database profile '{name}' must be a TOML table: {path}")
    })?;
    let unknown = unknown_keys(data.keys().map(String::as_str), &PROFILE_KEYS);
    if !unknown.is_empty() {
        bail!(
            "unsupported KPass config key(s) in profile '{name}': {}",
            unknown.join(", ")
        );
    }

    let database = data.get("database").and_then(|v| v.as_str()).unwrap_or("");
    if database.trim().is_empty() {
        bail!("kpass database profile '{name}' must define a non-empty 'database' path");
    }

    let mut cache_ttl = None;
    if let Some(v) = data.get("session_ttl") {
        cache_ttl = Some(as_int(v).ok_or_else(|| {
            anyhow::anyhow!("kpass config key 'session_ttl' in profile '{name}' must be an integer")
        })?);
    } else if let Some(v) = data.get("cache_ttl") {
        cache_ttl = Some(as_int(v).ok_or_else(|| {
            anyhow::anyhow!("kpass config key 'session_ttl' in profile '{name}' must be an integer")
        })?);
    }

    let mut no_cache = None;
    if let Some(v) = data.get("no_session") {
        no_cache = Some(as_bool(v).ok_or_else(|| {
            anyhow::anyhow!("kpass config key 'no_session' in profile '{name}' must be a boolean")
        })?);
    } else if let Some(v) = data.get("no_cache") {
        no_cache = Some(as_bool(v).ok_or_else(|| {
            anyhow::anyhow!("kpass config key 'no_session' in profile '{name}' must be a boolean")
        })?);
    }

    for key in [
        "password_file",
        "key_file",
        "password_database",
        "password_entry",
    ] {
        if let Some(v) = data.get(key) {
            if !v.is_str() {
                bail!("kpass config key '{key}' in profile '{name}' must be a string");
            }
        }
    }

    let mut use_keyring = false;
    if let Some(v) = data.get("use_keyring") {
        use_keyring = as_bool(v).ok_or_else(|| {
            anyhow::anyhow!("kpass config key 'use_keyring' in profile '{name}' must be a boolean")
        })?;
    }

    let password_file = data
        .get("password_file")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let password_database = data
        .get("password_database")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let password_entry = data
        .get("password_entry")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let key_file = data.get("key_file").and_then(|v| v.as_str()).unwrap_or("");

    if !password_file.is_empty() && (!password_database.is_empty() || !password_entry.is_empty()) {
        bail!("kpass database profile '{name}' cannot combine 'password_file' with password lookup from another database");
    }
    if use_keyring && !password_file.is_empty() {
        bail!("kpass database profile '{name}' cannot combine 'use_keyring' with 'password_file'");
    }
    if password_database.is_empty() != password_entry.is_empty() {
        bail!("kpass database profile '{name}' must set both 'password_database' and 'password_entry' together");
    }

    let mut backup_keep = 0u64;
    if let Some(v) = data.get("backup_keep") {
        let n = as_int(v).filter(|n| *n >= 0).ok_or_else(|| {
            anyhow::anyhow!(
                "kpass config key 'backup_keep' in profile '{name}' must be a non-negative integer"
            )
        })?;
        backup_keep = n as u64;
    }
    let mut backup_max_age_days = 0u64;
    if let Some(v) = data.get("backup_max_age_days") {
        let n = as_int(v).filter(|n| *n >= 0).ok_or_else(|| {
            anyhow::anyhow!(
                "kpass config key 'backup_max_age_days' in profile '{name}' must be a non-negative integer"
            )
        })?;
        backup_max_age_days = n as u64;
    }

    Ok(Profile {
        database: runtimex::expand_path(database),
        password_file: runtimex::expand_path(password_file),
        password_database: password_database.to_string(),
        password_entry: password_entry.to_string(),
        key_file: runtimex::expand_path(key_file),
        cache_ttl,
        no_cache,
        use_keyring,
        backup_keep,
        backup_max_age_days,
    })
}

pub fn resolve_profile(
    fc: &FileConfig,
    name: &str,
    fetcher: &dyn PasswordFetcher,
    log: &mut dyn Write,
) -> Result<Config> {
    resolve_profile_inner(fc, name, fetcher, log, &[])
}

fn resolve_profile_inner(
    fc: &FileConfig,
    name: &str,
    fetcher: &dyn PasswordFetcher,
    log: &mut dyn Write,
    resolving: &[String],
) -> Result<Config> {
    if resolving.iter().any(|n| n == name) {
        let mut chain: Vec<String> = resolving.to_vec();
        chain.push(name.to_string());
        bail!(
            "database password resolution loop detected: {}",
            chain.join(" -> ")
        );
    }
    let profile = match fc.databases.get(name) {
        Some(p) => p,
        None => bail!("unknown database profile: {name}"),
    };

    let mut password = String::new();
    if !profile.password_database.is_empty() && !profile.password_entry.is_empty() {
        let _ = writeln!(
            log,
            "Using password for database profile '{}' from '{}:{}'",
            name, profile.password_database, profile.password_entry
        );
        let mut next = resolving.to_vec();
        next.push(name.to_string());
        let src = resolve_profile_inner(fc, &profile.password_database, fetcher, log, &next)?;
        let pw = fetcher.fetch(&src, &profile.password_entry)?;
        if pw.is_empty() {
            bail!(
                "password entry '{}' in database profile '{}' does not contain a password",
                profile.password_entry,
                profile.password_database
            );
        }
        password = pw;
    }

    Ok(Config {
        database: profile.database.clone(),
        password_file: profile.password_file.clone(),
        password,
        key_file: profile.key_file.clone(),
        cache_ttl: profile.cache_ttl.unwrap_or(DEFAULT_CACHE_TTL),
        no_cache: profile.no_cache.unwrap_or(false),
        use_keyring: profile.use_keyring,
        backup_keep: profile.backup_keep,
        backup_max_age_days: profile.backup_max_age_days,
    })
}

pub fn resolve_runtime(
    fc: &FileConfig,
    selected_database: &str,
    flags: &RuntimeFlags,
    fetcher: &dyn PasswordFetcher,
    log: &mut dyn Write,
) -> Result<Config> {
    if !selected_database.is_empty() && !flags.database.is_empty() {
        bail!("cannot combine @db with --database");
    }

    let mut profile_name = selected_database.to_string();
    if profile_name.is_empty() {
        profile_name = fc.default_database.clone();
    }

    let mut profile_config: Option<Config> = None;
    if !profile_name.is_empty() {
        if fc.databases.contains_key(&profile_name) {
            profile_config = Some(resolve_profile(fc, &profile_name, fetcher, log)?);
        } else if !selected_database.is_empty() {
            bail!("unknown database profile: {selected_database}");
        }
    }

    let mut database = flags.database.clone();
    if database.is_empty() {
        database = std::env::var("KEEPASS_DB_PATH").unwrap_or_default();
    }
    if database.is_empty() {
        if let Some(profile) = &profile_config {
            database = profile.database.clone();
        }
    }
    if database.is_empty() {
        database = runtimex::expand_path(runtimex::DEFAULT_DB_PATH);
    }

    let mut password_file = flags.password_file.clone();
    if password_file.is_empty() {
        password_file = std::env::var("KPASS_PASSWORD_FILE").unwrap_or_default();
    }
    if password_file.is_empty() {
        if let Some(profile) = &profile_config {
            password_file = profile.password_file.clone();
        }
    }

    let mut key_file = flags.key_file.clone();
    if key_file.is_empty() {
        key_file = std::env::var("KPASS_KEY_FILE").unwrap_or_default();
    }
    if key_file.is_empty() {
        if let Some(profile) = &profile_config {
            key_file = profile.key_file.clone();
        }
    }

    let password = match &profile_config {
        Some(profile) if password_file.is_empty() => profile.password.clone(),
        _ => String::new(),
    };

    let ttl_override = env_cache_ttl()?;
    let cache_ttl = if let Some(ttl) = flags.cache_ttl {
        ttl
    } else if ttl_override >= 0 {
        ttl_override
    } else if let Some(profile) = &profile_config {
        profile.cache_ttl
    } else {
        DEFAULT_CACHE_TTL
    };

    let no_cache = if let Some(v) = flags.no_cache {
        v
    } else {
        profile_config.as_ref().map(|p| p.no_cache).unwrap_or(false)
    };

    let use_keyring = if let Some(v) = flags.use_keyring {
        v
    } else if let Some(v) = env_use_keyring() {
        v
    } else {
        profile_config
            .as_ref()
            .map(|p| p.use_keyring)
            .unwrap_or(false)
    };

    Ok(Config {
        database,
        password_file,
        password,
        key_file,
        cache_ttl,
        no_cache,
        use_keyring,
        backup_keep: profile_config.as_ref().map(|p| p.backup_keep).unwrap_or(0),
        backup_max_age_days: profile_config
            .as_ref()
            .map(|p| p.backup_max_age_days)
            .unwrap_or(0),
    })
}

pub fn env_use_keyring() -> Option<bool> {
    let raw = std::env::var("KPASS_USE_KEYRING").ok()?;
    let raw = raw.trim().to_lowercase();
    if raw.is_empty() {
        return None;
    }
    Some(matches!(raw.as_str(), "1" | "true" | "yes" | "on"))
}

pub fn env_cache_ttl() -> Result<i64> {
    let mut raw = std::env::var("KPASS_SESSION_TTL").unwrap_or_default();
    if raw.is_empty() {
        raw = std::env::var("KPASS_CACHE_TTL").unwrap_or_default();
    }
    if raw.is_empty() {
        return Ok(-1);
    }
    raw.parse::<i64>()
        .map_err(|_| anyhow::anyhow!("invalid KPASS_SESSION_TTL: must be an integer"))
}

pub fn read_password_file(path: &str) -> Result<String> {
    let expanded = runtimex::expand_path(path);
    let meta = std::fs::metadata(&expanded).ok();
    if meta.as_ref().map(|m| m.is_dir()).unwrap_or(true) {
        bail!("password file not found: {expanded}");
    }
    let data = std::fs::read_to_string(&expanded)
        .map_err(|_| anyhow::anyhow!("password file not found: {expanded}"))?;
    Ok(match data.find('\n') {
        Some(i) => data[..i].to_string(),
        None => data,
    })
}

pub fn write_atomic(path: &str, fc: &FileConfig) -> Result<()> {
    if fc.default_database.is_empty() {
        bail!("kpass config must define a default database profile name");
    }
    if fc.databases.is_empty() {
        bail!("kpass config must define at least one [databases.<name>] profile");
    }
    let body = dump(fc);
    if let Some(dir) = Path::new(path).parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    std::fs::write(path, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn dump(fc: &FileConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "default = {}\n\n",
        toml_quote(&fc.default_database)
    ));
    for (name, p) in &fc.databases {
        out.push_str(&format!("[databases.{}]\n", toml_key(name)));
        out.push_str(&format!("database = {}\n", toml_quote(&p.database)));
        if !p.password_file.is_empty() {
            out.push_str(&format!(
                "password_file = {}\n",
                toml_quote(&p.password_file)
            ));
        }
        if !p.password_database.is_empty() {
            out.push_str(&format!(
                "password_database = {}\n",
                toml_quote(&p.password_database)
            ));
        }
        if !p.password_entry.is_empty() {
            out.push_str(&format!(
                "password_entry = {}\n",
                toml_quote(&p.password_entry)
            ));
        }
        if !p.key_file.is_empty() {
            out.push_str(&format!("key_file = {}\n", toml_quote(&p.key_file)));
        }
        if let Some(ttl) = p.cache_ttl {
            out.push_str(&format!("session_ttl = {ttl}\n"));
        }
        if let Some(no_cache) = p.no_cache {
            out.push_str(&format!(
                "no_session = {}\n",
                if no_cache { "true" } else { "false" }
            ));
        }
        if p.use_keyring {
            out.push_str("use_keyring = true\n");
        }
        if p.backup_keep > 0 {
            out.push_str(&format!("backup_keep = {}\n", p.backup_keep));
        }
        if p.backup_max_age_days > 0 {
            out.push_str(&format!(
                "backup_max_age_days = {}\n",
                p.backup_max_age_days
            ));
        }
        out.push('\n');
    }
    out
}

fn toml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn toml_key(k: &str) -> String {
    if k.is_empty() {
        return toml_quote(k);
    }
    let mut chars = k.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphabetic() {
        return toml_quote(k);
    }
    if k.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        k.to_string()
    } else {
        toml_quote(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn write_config(text: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        (dir, path.to_string_lossy().into_owned())
    }

    struct NoFetcher;
    impl PasswordFetcher for NoFetcher {
        fn fetch(&self, _src: &Config, _entry: &str) -> Result<String> {
            bail!("unexpected fetch")
        }
    }

    #[test]
    fn missing_file_is_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope.toml");
        let (fc, got) = load(&path.to_string_lossy()).unwrap();
        assert!(fc.databases.is_empty());
        assert_eq!(got, path.to_string_lossy());
    }

    #[test]
    fn loads_minimal_profile() {
        let (_dir, path) =
            write_config("default = \"work\"\n\n[databases.work]\ndatabase = \"/tmp/work.kdbx\"\n");
        let (fc, _) = load(&path).unwrap();
        assert_eq!(fc.default_database, "work");
        assert_eq!(fc.databases["work"].database, "/tmp/work.kdbx");
        let cfg = resolve_profile(&fc, "work", &NoFetcher, &mut Vec::new()).unwrap();
        assert_eq!(cfg.cache_ttl, DEFAULT_CACHE_TTL);
        assert!(!cfg.no_cache);
    }

    #[test]
    fn rejects_bad_configs() {
        for text in [
            "",
            "default = \"\"\n[databases.a]\ndatabase = \"/x\"\n",
            "default = \"a\"\n",
            "default = \"a\"\nbogus = 1\n[databases.a]\ndatabase = \"/x\"\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"\"\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\nnope = 1\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\nsession_ttl = \"x\"\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\nno_session = 1\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\npassword_file = \"p\"\npassword_database = \"b\"\npassword_entry = \"e\"\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\npassword_database = \"b\"\n",
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\nbackup_keep = -1\n",
            "default = \"missing\"\n[databases.a]\ndatabase = \"/x\"\n",
        ] {
            let (_dir, path) = write_config(text);
            assert!(load(&path).is_err(), "expected error for {text:?}");
        }
    }

    #[test]
    fn aliases_are_accepted() {
        let (_dir, path) = write_config(
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\ncache_ttl = 42\nno_cache = true\n",
        );
        let (fc, _) = load(&path).unwrap();
        assert_eq!(fc.databases["a"].cache_ttl, Some(42));
        assert_eq!(fc.databases["a"].no_cache, Some(true));
    }

    #[test]
    fn runtime_flag_precedence() {
        let (_dir, path) = write_config(
            "default = \"a\"\n[databases.a]\ndatabase = \"/x\"\nsession_ttl = 10\nno_session = true\nuse_keyring = true\n",
        );
        let (fc, _) = load(&path).unwrap();
        let flags = RuntimeFlags {
            cache_ttl: Some(99),
            no_cache: Some(false),
            use_keyring: Some(false),
            ..Default::default()
        };
        let cfg = resolve_runtime(&fc, "", &flags, &NoFetcher, &mut Vec::new()).unwrap();
        assert_eq!(cfg.database, "/x");
        assert_eq!(cfg.cache_ttl, 99);
        assert!(!cfg.no_cache);
        assert!(!cfg.use_keyring);
        assert!(resolve_runtime(
            &fc,
            "a",
            &RuntimeFlags {
                database: "/y".into(),
                ..Default::default()
            },
            &NoFetcher,
            &mut Vec::new()
        )
        .is_err());
    }

    #[test]
    fn chained_password_and_loop() {
        let (_dir, path) = write_config(
            "default = \"a\"\n[databases.a]\ndatabase = \"/a\"\n[databases.b]\ndatabase = \"/b\"\npassword_database = \"a\"\npassword_entry = \"e\"\n",
        );
        let (fc, _) = load(&path).unwrap();
        struct Fetcher;
        impl PasswordFetcher for Fetcher {
            fn fetch(&self, _src: &Config, _entry: &str) -> Result<String> {
                Ok("pw".into())
            }
        }
        let cfg = resolve_profile(&fc, "b", &Fetcher, &mut Vec::new()).unwrap();
        assert_eq!(cfg.password, "pw");

        let (_loop_dir, loop_path) = write_config(
            "default = \"a\"\n[databases.a]\ndatabase = \"/a\"\npassword_database = \"b\"\npassword_entry = \"e\"\n[databases.b]\ndatabase = \"/b\"\npassword_database = \"a\"\npassword_entry = \"e\"\n",
        );
        let (fc, _) = load(&loop_path).unwrap();
        let err = resolve_profile(&fc, "a", &Fetcher, &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("resolution loop detected"));
    }

    #[test]
    fn dump_roundtrips() {
        let mut fc = FileConfig {
            default_database: "default".into(),
            databases: BTreeMap::new(),
        };
        fc.databases.insert(
            "default".into(),
            Profile {
                database: "/tmp/a.kdbx".into(),
                cache_ttl: Some(0),
                no_cache: Some(false),
                use_keyring: true,
                backup_keep: 3,
                ..Default::default()
            },
        );
        let text = dump(&fc);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        let (loaded, _) = load(&path.to_string_lossy()).unwrap();
        assert_eq!(loaded.default_database, "default");
        assert_eq!(loaded.databases["default"].cache_ttl, Some(0));
        assert_eq!(loaded.databases["default"].backup_keep, 3);
    }

    #[test]
    fn password_file_reads_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pw");
        std::fs::write(&path, "secret\nignored\n").unwrap();
        assert_eq!(
            read_password_file(&path.to_string_lossy()).unwrap(),
            "secret"
        );
        let missing = PathBuf::from(&path).with_file_name("missing");
        assert!(read_password_file(&missing.to_string_lossy()).is_err());
    }
}
