//! OS keyring storage for the master password.
use crate::runtimex;
use anyhow::{bail, Result};
use std::path::Path;

pub const SERVICE: &str = "kpass";

fn abs_resolve(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|_| {
            let path = Path::new(p);
            if path.is_absolute() {
                Ok(path.to_string_lossy().into_owned())
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(path).to_string_lossy().into_owned())
                    .map_err(|_| anyhow::anyhow!("cannot resolve path"))
            }
        })
        .unwrap_or_else(|_| p.to_string())
}

pub fn account(database: &str, key_file: &str) -> String {
    let mut account = abs_resolve(&runtimex::expand_path(database));
    if !key_file.is_empty() {
        account.push_str("::");
        account.push_str(&abs_resolve(&runtimex::expand_path(key_file)));
    }
    account
}

fn entry(account: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, account)?)
}

pub fn set(account: &str, password: &str) -> Result<()> {
    entry(account)?.set_password(password)?;
    Ok(())
}

pub fn get(account: &str) -> Result<String> {
    match entry(account)?.get_password() {
        Ok(password) => Ok(password),
        Err(keyring::Error::NoEntry) => bail!("no matching entry found in secure storage"),
        Err(err) => Err(err.into()),
    }
}

pub fn delete(account: &str) -> Result<()> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub fn available() -> Result<()> {
    match entry("__kpass_probe__")?.get_password() {
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}
