//! Plaintext master-password cache in $XDG_RUNTIME_DIR (mode 0600, TTL).
use crate::config::Config;
use crate::runtimex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    expires_at: i64,
    password: String,
}

#[cfg(test)]
static TEST_RUNTIME_DIR: std::sync::Mutex<Option<Result<String, ()>>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn set_test_runtime_dir(value: Option<Result<String, ()>>) {
    *TEST_RUNTIME_DIR.lock().unwrap() = value;
}

fn runtime_dir() -> Option<String> {
    #[cfg(test)]
    {
        if let Some(value) = TEST_RUNTIME_DIR.lock().unwrap().clone() {
            return value.ok();
        }
    }
    std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|value| !value.is_empty())
}

pub fn enabled(config: &Config) -> bool {
    if !config.password_file.is_empty() {
        return false;
    }
    if config.no_cache {
        return false;
    }
    if config.cache_ttl <= 0 {
        return false;
    }
    runtime_dir().is_some()
}

pub fn path(database: &str, key_file: &str) -> std::io::Result<Option<PathBuf>> {
    let Some(runtime_dir) = runtime_dir() else {
        return Ok(None);
    };
    let db_abs = abs_resolve(&runtimex::expand_path(database));
    let key_abs = if key_file.is_empty() {
        String::new()
    } else {
        abs_resolve(&runtimex::expand_path(key_file))
    };
    let mut hasher = Sha256::new();
    hasher.update(format!("{db_abs}::{key_abs}").as_bytes());
    let digest = hex(&hasher.finalize());
    let cache_dir = Path::new(&runtime_dir).join("kpass");
    std::fs::create_dir_all(&cache_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(Some(cache_dir.join(format!("{digest}.json"))))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn abs_resolve(p: &str) -> String {
    let abs = match std::fs::canonicalize(p) {
        Ok(path) => path,
        Err(_) => {
            let path = Path::new(p);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(path))
                    .unwrap_or_else(|_| path.to_path_buf())
            }
        }
    };
    abs.to_string_lossy().into_owned()
}

pub fn load(database: &str, key_file: &str) -> std::io::Result<String> {
    let Some(p) = path(database, key_file)? else {
        return Ok(String::new());
    };
    let meta = match std::fs::metadata(&p) {
        Ok(meta) if !meta.is_dir() => meta,
        _ => return Ok(String::new()),
    };
    let _ = meta;
    let data = match std::fs::read(&p) {
        Ok(data) => data,
        Err(_) => {
            let _ = std::fs::remove_file(&p);
            return Ok(String::new());
        }
    };
    let entry: Entry = match serde_json::from_slice(&data) {
        Ok(entry) => entry,
        Err(_) => {
            let _ = std::fs::remove_file(&p);
            return Ok(String::new());
        }
    };
    let now = chrono::Utc::now().timestamp();
    if entry.password.is_empty() || entry.expires_at <= now {
        let _ = std::fs::remove_file(&p);
        return Ok(String::new());
    }
    Ok(entry.password)
}

pub fn store(database: &str, key_file: &str, password: &str, ttl: i64) -> std::io::Result<()> {
    let Some(p) = path(database, key_file)? else {
        return Ok(());
    };
    let entry = Entry {
        expires_at: chrono::Utc::now().timestamp() + ttl,
        password: password.to_string(),
    };
    let data = serde_json::to_vec(&entry).unwrap_or_default();
    std::fs::write(&p, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn clear(database: &str, key_file: &str) -> std::io::Result<bool> {
    let Some(p) = path(database, key_file)? else {
        return Ok(false);
    };
    if !p.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&p)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(ttl: i64) -> Config {
        Config {
            database: "/tmp/x.kdbx".into(),
            password_file: String::new(),
            password: String::new(),
            key_file: String::new(),
            cache_ttl: ttl,
            no_cache: false,
            use_keyring: false,
            backup_keep: 0,
            backup_max_age_days: 0,
        }
    }

    #[test]
    fn disabled_without_runtime_dir() {
        set_test_runtime_dir(Some(Err(())));
        assert!(!enabled(&config(300)));
        set_test_runtime_dir(None);
    }

    #[test]
    fn roundtrip_with_ttl() {
        let dir = tempfile::tempdir().unwrap();
        set_test_runtime_dir(Some(Ok(dir.path().to_string_lossy().into_owned())));
        store("/tmp/a.kdbx", "", "pw", 300).unwrap();
        assert_eq!(load("/tmp/a.kdbx", "").unwrap(), "pw");
        assert!(clear("/tmp/a.kdbx", "").unwrap());
        assert_eq!(load("/tmp/a.kdbx", "").unwrap(), "");
        set_test_runtime_dir(None);
    }
}
