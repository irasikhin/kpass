//! KDBX database wrapper: entry/group resolution, mutations, backups, merge.
use crate::color;
use crate::config::Config;
use crate::pwgen;
use crate::runtimex;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{Local, NaiveDateTime};
use keepass::config::DatabaseConfig;
use keepass::db::{fields, CustomDataItem, History, Icon, Value};
pub use keepass::db::{Entry, EntryId, GroupId};
use keepass::{Database, DatabaseKey, DatabaseVersion};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntryHandle {
    pub id: EntryId,
    pub parent: GroupId,
    pub path: Vec<String>,
}

impl EntryHandle {
    fn new(id: EntryId, parent: GroupId, path: Vec<String>) -> Self {
        EntryHandle { id, parent, path }
    }
    pub fn display_path(&self) -> String {
        runtimex::join_path(&self.path)
    }
    pub fn parent_path(&self) -> String {
        if self.path.len() <= 1 {
            return String::new();
        }
        runtimex::join_path(&self.path[..self.path.len() - 1])
    }
    pub fn title(&self) -> String {
        self.path.last().cloned().unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct GroupHandle {
    pub id: GroupId,
    pub path: Vec<String>,
}

impl GroupHandle {
    pub fn display_path(&self) -> String {
        runtimex::join_path(&self.path)
    }
    pub fn name(&self) -> String {
        self.path.last().cloned().unwrap_or_default()
    }
}

pub struct DB {
    pub path: String,
    pub key_file: String,
    password: String,
    pub raw: Database,
    pub backup_keep: u64,
    pub backup_max_age_days: u64,
}

impl DB {
    pub fn open(cfg: &Config) -> Result<DB> {
        let db_path = runtimex::expand_path(&cfg.database);
        let meta = std::fs::metadata(&db_path);
        match meta {
            Ok(meta) if !meta.is_dir() => {}
            _ => bail!("KeePass database not found: {db_path}"),
        }
        let try_open = |password: &str| -> Result<DB> {
            let key = database_key(password, &cfg.key_file)?;
            let mut file = std::fs::File::open(&db_path)
                .map_err(|err| anyhow!("failed to open KeePass database: {err}"))?;
            let raw = Database::open(&mut file, key)
                .map_err(|err| anyhow!("failed to open KeePass database: {err}"))?;
            Ok(DB {
                path: db_path.clone(),
                key_file: cfg.key_file.clone(),
                password: password.to_string(),
                raw,
                backup_keep: cfg.backup_keep,
                backup_max_age_days: cfg.backup_max_age_days,
            })
        };

        let keyring_ok = cfg.use_keyring && cfg.password_file.is_empty() && cfg.password.is_empty();
        let mut account = String::new();
        if keyring_ok {
            account = crate::keyring::account(&db_path, &cfg.key_file);
            if let Ok(cached) = crate::keyring::get(&account) {
                if !cached.is_empty() {
                    if let Ok(db) = try_open(&cached) {
                        return Ok(db);
                    }
                    let _ = crate::keyring::delete(&account);
                }
            }
        } else if crate::cache::enabled(cfg) {
            if let Ok(cached) = crate::cache::load(&db_path, &cfg.key_file) {
                if !cached.is_empty() {
                    match try_open(&cached) {
                        Ok(db) => {
                            if cfg.cache_ttl > 0 {
                                let _ = crate::cache::store(
                                    &db_path,
                                    &cfg.key_file,
                                    &cached,
                                    cfg.cache_ttl,
                                );
                            }
                            return Ok(db);
                        }
                        Err(_) => {
                            let _ = crate::cache::clear(&db_path, &cfg.key_file);
                        }
                    }
                }
            }
        }

        let password = if !cfg.password.is_empty() {
            cfg.password.clone()
        } else if !cfg.password_file.is_empty() {
            crate::config::read_password_file(&cfg.password_file)?
        } else {
            runtimex::prompt_secret(&format!("KeePass password for {db_path}: "), false)?
        };

        let db = try_open(&password)?;
        if !password.is_empty() {
            if keyring_ok {
                let _ = crate::keyring::set(&account, &password);
            } else if crate::cache::enabled(cfg) {
                let _ = crate::cache::store(&db_path, &cfg.key_file, &password, cfg.cache_ttl);
            }
        }
        Ok(db)
    }

    /// Open a database with explicitly supplied credentials (used by merge).
    pub fn open_simple(
        db_path: &str,
        password_file: &str,
        key_file: &str,
        inline_password: &str,
    ) -> Result<DB> {
        let expanded = runtimex::expand_path(db_path);
        let mut password = inline_password.to_string();
        if password.is_empty() && !password_file.is_empty() {
            password = crate::config::read_password_file(password_file)?;
        }
        if password.is_empty() && password_file.is_empty() && key_file.is_empty() {
            bail!("openSimple requires at least a password or key file");
        }
        let key = database_key(&password, key_file)?;
        let mut file = std::fs::File::open(&expanded)
            .map_err(|_| anyhow!("KeePass database not found: {expanded}"))?;
        let raw = Database::open(&mut file, key)
            .map_err(|err| anyhow!("failed to open KeePass database: {err}"))?;
        Ok(DB {
            path: expanded,
            key_file: key_file.to_string(),
            password,
            raw,
            backup_keep: 0,
            backup_max_age_days: 0,
        })
    }

    pub fn root_group_id(&self) -> GroupId {
        self.raw.root().id()
    }

    pub fn entry(&self, id: EntryId) -> Option<keepass::db::EntryRef<'_>> {
        self.raw.entry(id)
    }

    pub fn entry_mut(&mut self, id: EntryId) -> Option<keepass::db::EntryMut<'_>> {
        self.raw.entry_mut(id)
    }

    pub fn group(&self, id: GroupId) -> Option<keepass::db::GroupRef<'_>> {
        self.raw.group(id)
    }

    pub fn group_mut(&mut self, id: GroupId) -> Option<keepass::db::GroupMut<'_>> {
        self.raw.group_mut(id)
    }

    // --- tree walking -----------------------------------------------------

    pub fn sorted_entries(&self) -> Vec<EntryHandle> {
        let mut out = Vec::new();
        let root = self.raw.root();
        collect_entries(root, &[], &mut out, true);
        out.sort_by_key(|e| e.display_path().to_lowercase());
        out
    }

    pub fn sorted_groups(&self) -> Vec<GroupHandle> {
        let mut out = Vec::new();
        let root = self.raw.root();
        collect_groups(root, &[], &mut out, true);
        out.sort_by_key(|g| g.display_path().to_lowercase());
        out
    }

    pub fn root_group(&self) -> GroupHandle {
        GroupHandle {
            id: self.raw.root().id(),
            path: Vec::new(),
        }
    }

    // --- resolution -------------------------------------------------------

    pub fn resolve_entry(&self, query: &str) -> Result<EntryHandle> {
        let normalized = runtimex::normalize_path(query);
        if normalized.is_empty() {
            bail!("Entry path cannot be empty.");
        }
        let entries = self.sorted_entries();
        let exact: Vec<EntryHandle> = entries
            .iter()
            .filter(|e| e.display_path() == normalized)
            .cloned()
            .collect();
        if !exact.is_empty() {
            return unique_or_error(exact, query, "entry");
        }
        let titles: Vec<EntryHandle> = entries
            .iter()
            .filter(|e| e.title() == normalized)
            .cloned()
            .collect();
        if !titles.is_empty() {
            return unique_or_error(titles, query, "entry");
        }
        let needle = normalized.to_lowercase();
        let partial: Vec<EntryHandle> = entries
            .iter()
            .filter(|e| {
                e.display_path().to_lowercase().contains(&needle)
                    || e.title().to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        unique_or_error(partial, query, "entry")
    }

    pub fn find_entry_by_exact_path(&self, path: &str) -> Option<EntryHandle> {
        let normalized = runtimex::normalize_path(path);
        if normalized.is_empty() {
            return None;
        }
        self.sorted_entries()
            .into_iter()
            .find(|e| e.display_path() == normalized)
    }

    pub fn resolve_group(&self, query: &str) -> Result<GroupHandle> {
        let normalized = runtimex::normalize_path(query);
        if normalized.is_empty() {
            return Ok(self.root_group());
        }
        let groups = self.sorted_groups();
        let exact: Vec<GroupHandle> = groups
            .iter()
            .filter(|g| g.display_path() == normalized)
            .cloned()
            .collect();
        if !exact.is_empty() {
            return unique_or_error_group(exact, query);
        }
        let names: Vec<GroupHandle> = groups
            .iter()
            .filter(|g| g.name() == normalized)
            .cloned()
            .collect();
        if !names.is_empty() {
            return unique_or_error_group(names, query);
        }
        let needle = normalized.to_lowercase();
        let partial: Vec<GroupHandle> = groups
            .iter()
            .filter(|g| {
                g.display_path().to_lowercase().contains(&needle)
                    || g.name().to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        unique_or_error_group(partial, query)
    }

    /// Walk/create the group path beneath root.
    pub fn ensure_group(&mut self, path: &str) -> GroupHandle {
        let parts = runtimex::split_path(path);
        let mut current = self.root_group_id();
        let mut current_path: Vec<String> = Vec::new();
        for part in parts {
            current_path.push(part.clone());
            let existing = self
                .raw
                .group(current)
                .and_then(|g| g.groups().find(|sub| sub.name == part).map(|sub| sub.id()));
            current = match existing {
                Some(id) => id,
                None => {
                    let mut parent = self.raw.group_mut(current).expect("group exists");
                    let mut group = parent.add_group();
                    group.name = part.clone();
                    group.id()
                }
            };
        }
        GroupHandle {
            id: current,
            path: current_path,
        }
    }

    // --- field access -----------------------------------------------------

    pub fn entry_field(&self, id: EntryId, key: &str) -> String {
        self.entry(id)
            .and_then(|e| e.get(key).map(str::to_string))
            .unwrap_or_default()
    }

    pub fn entry_title(&self, id: EntryId) -> String {
        self.entry_field(id, fields::TITLE)
    }

    pub fn entry_password(&self, id: EntryId) -> String {
        self.entry_field(id, fields::PASSWORD)
    }

    pub fn entry_username(&self, id: EntryId) -> String {
        self.entry_field(id, fields::USERNAME)
    }

    pub fn entry_url(&self, id: EntryId) -> String {
        self.entry_field(id, fields::URL)
    }

    pub fn entry_notes(&self, id: EntryId) -> String {
        self.entry_field(id, fields::NOTES)
    }

    pub fn otp_uri(&self, id: EntryId) -> String {
        self.entry_field(id, fields::OTP)
    }

    pub fn get_attribute(&self, handle: &EntryHandle, attr: &str) -> Result<String> {
        match attr.to_lowercase().as_str() {
            "title" | "name" => Ok(self.entry_title(handle.id)),
            "username" | "user" | "login" => Ok(self.entry_username(handle.id)),
            "password" | "pass" => Ok(self.entry_password(handle.id)),
            "url" => Ok(self.entry_url(handle.id)),
            "notes" => Ok(self.entry_notes(handle.id)),
            "path" => Ok(handle.display_path()),
            "otp" | "totp" | "code" => Ok(self.otp_uri(handle.id)),
            _ => {
                if let Some(e) = self.entry(handle.id) {
                    if let Some(value) = e.get(attr) {
                        return Ok(value.to_string());
                    }
                }
                bail!("field not found: {attr}")
            }
        }
    }

    pub fn searchable_field(&self, handle: &EntryHandle, field: &str) -> String {
        match field {
            "path" => handle.display_path(),
            "title" => self.entry_title(handle.id),
            "username" => self.entry_username(handle.id),
            "password" => self.entry_password(handle.id),
            "url" => self.entry_url(handle.id),
            "notes" => self.entry_notes(handle.id),
            "otp" => self.otp_uri(handle.id),
            other => self.entry_field(handle.id, other),
        }
    }

    pub fn set_field(&mut self, id: EntryId, name: &str, value: &str) {
        let key = match name.to_lowercase().as_str() {
            "title" => fields::TITLE,
            "username" => fields::USERNAME,
            "password" => fields::PASSWORD,
            "url" => fields::URL,
            "notes" => fields::NOTES,
            "otp" => fields::OTP,
            _ => name,
        };
        if let Some(mut entry) = self.entry_mut(id) {
            entry_set(&mut entry, key, value);
        }
    }

    pub fn set_title(&mut self, id: EntryId, title: &str) {
        self.set_field(id, "title", title);
    }

    pub fn set_tags(&mut self, id: EntryId, tags: &[String]) {
        let filtered: Vec<String> = tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if let Some(mut entry) = self.entry_mut(id) {
            entry.tags = filtered;
        }
    }

    pub fn tags(&self, id: EntryId) -> Vec<String> {
        self.entry(id)
            .map(|e| {
                e.tags
                    .iter()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn all_tags(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for handle in self.sorted_entries() {
            for tag in self.tags(handle.id) {
                *counts.entry(tag).or_insert(0) += 1;
            }
        }
        counts
    }

    pub fn custom_fields(&self, id: EntryId) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if let Some(entry) = self.entry(id) {
            for (key, value) in &entry.fields {
                if is_standard_field(key) || key.is_empty() {
                    continue;
                }
                if value.is_protected() {
                    out.insert(key.clone(), "<protected>".to_string());
                } else {
                    out.insert(key.clone(), value.get().clone());
                }
            }
        }
        out
    }

    // --- creation / mutation ---------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_entry(
        &mut self,
        parent: GroupId,
        title: &str,
        username: &str,
        password: &str,
        url: &str,
        notes: &str,
        otp: &str,
    ) -> EntryId {
        let mut group = self.raw.group_mut(parent).expect("parent group exists");
        let mut entry = group.add_entry();
        let id = entry.id();
        entry_set(&mut entry, fields::TITLE, title);
        entry_set(&mut entry, fields::USERNAME, username);
        entry_set(&mut entry, fields::PASSWORD, password);
        if !url.is_empty() {
            entry_set(&mut entry, fields::URL, url);
        }
        if !notes.is_empty() {
            entry_set(&mut entry, fields::NOTES, notes);
        }
        if !otp.is_empty() {
            entry_set(&mut entry, fields::OTP, otp);
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_fields(
        &mut self,
        id: EntryId,
        username: Option<&str>,
        url: Option<&str>,
        notes: Option<&str>,
        otp: Option<&str>,
        replace_missing: bool,
    ) {
        let fields_to_set: [(&str, Option<&str>); 4] = [
            (fields::USERNAME, username),
            (fields::URL, url),
            (fields::NOTES, notes),
            (fields::OTP, otp),
        ];
        if let Some(mut entry) = self.entry_mut(id) {
            for (key, value) in fields_to_set {
                if replace_missing || value.is_some() {
                    entry_set(&mut entry, key, value.unwrap_or(""));
                }
            }
        }
    }

    pub fn delete_entry(&mut self, id: EntryId) -> Result<()> {
        match self.raw.entry_mut(id) {
            Some(entry) => {
                entry.remove();
                Ok(())
            }
            None => bail!("entry not found in parent during delete"),
        }
    }

    pub fn move_entry(&mut self, id: EntryId, dst: GroupId) -> Result<()> {
        let mut entry = self
            .raw
            .entry_mut(id)
            .ok_or_else(|| anyhow!("entry not found during move"))?;
        entry
            .move_to(dst)
            .map_err(|_| anyhow!("destination group not found during move"))?;
        Ok(())
    }

    /// Deep-copy `src` into `dst` under `title`. Attachments are duplicated in
    /// the target database; history is copied only for same-database clones.
    pub fn clone_entry(
        &mut self,
        src: EntryId,
        dst: GroupId,
        title: &str,
        keep_history: bool,
    ) -> Result<EntryId> {
        let snapshot = {
            let entry = self
                .raw
                .entry(src)
                .ok_or_else(|| anyhow!("source entry not found during clone"))?;
            let attachments: Vec<(String, Vec<u8>)> = entry
                .attachments_named()
                .map(|(name, att)| (name.to_string(), att.data.get().clone()))
                .collect();
            EntrySnapshot {
                fields: entry.fields.clone(),
                tags: entry.tags.clone(),
                times: entry.times.clone(),
                autotype: entry.autotype.clone(),
                custom_data: entry.custom_data.clone(),
                foreground_color: entry.foreground_color.clone(),
                background_color: entry.background_color.clone(),
                override_url: entry.override_url.clone(),
                quality_check: entry.quality_check,
                history: if keep_history {
                    entry.history.clone()
                } else {
                    None
                },
                icon: entry.icon().cloned(),
                attachments,
            }
        };
        let mut group = self.raw.group_mut(dst).expect("destination group exists");
        let mut entry = group.add_entry();
        let id = entry.id();
        entry.fields = snapshot.fields;
        entry.tags = snapshot.tags;
        entry.times = snapshot.times;
        entry.autotype = snapshot.autotype;
        entry.custom_data = snapshot.custom_data;
        entry.foreground_color = snapshot.foreground_color;
        entry.background_color = snapshot.background_color;
        entry.override_url = snapshot.override_url;
        entry.quality_check = snapshot.quality_check;
        entry.history = snapshot.history;
        if let Some(icon) = snapshot.icon {
            match icon {
                Icon::BuiltIn(index) => entry.set_icon_builtin(index),
                Icon::Custom(custom_id) => {
                    let _ = entry.set_icon_custom(custom_id);
                }
            }
        }
        entry_set(&mut entry, fields::TITLE, title);
        for (name, data) in snapshot.attachments {
            entry.add_attachment(name, Value::unprotected(data));
        }
        Ok(id)
    }

    // --- attachments ------------------------------------------------------

    pub fn attachment_list(&self, id: EntryId) -> Vec<String> {
        let mut names: Vec<String> = match self.entry(id) {
            Some(entry) => entry
                .attachments_named()
                .map(|(n, _)| n.to_string())
                .collect(),
            None => Vec::new(),
        };
        names.sort_by_key(|n| n.to_lowercase());
        names
    }

    pub fn attachment_content(&self, id: EntryId, name: &str) -> Result<Vec<u8>> {
        let entry = self.entry(id).ok_or_else(|| anyhow!("entry not found"))?;
        let attachment = entry
            .attachment_by_name(name)
            .ok_or_else(|| anyhow!("attachment not found: {name}"))?;
        Ok(attachment.data.get().clone())
    }

    pub fn attachment_exists(&self, id: EntryId, name: &str) -> bool {
        self.entry(id)
            .map(|e| e.attachment_by_name(name).is_some())
            .unwrap_or(false)
    }

    pub fn add_attachment(
        &mut self,
        id: EntryId,
        name: &str,
        data: &[u8],
        force: bool,
    ) -> Result<()> {
        let exists = self.attachment_exists(id, name);
        if exists && !force {
            bail!("attachment already exists: {name}. Use --force to replace it");
        }
        let mut entry = self
            .entry_mut(id)
            .ok_or_else(|| anyhow!("entry not found"))?;
        if exists {
            entry.remove_attachment_by_name(name);
        }
        entry.add_attachment(name, Value::unprotected(data.to_vec()));
        Ok(())
    }

    pub fn remove_attachment(&mut self, id: EntryId, name: &str) -> Result<()> {
        if !self.attachment_exists(id, name) {
            bail!("attachment not found: {name}");
        }
        if let Some(mut entry) = self.entry_mut(id) {
            entry.remove_attachment_by_name(name);
        }
        Ok(())
    }

    // --- groups -----------------------------------------------------------

    pub fn remove_group(&mut self, path: &str) -> Result<()> {
        let normalized = runtimex::normalize_path(path);
        if normalized.is_empty() {
            bail!("cannot remove root group");
        }
        let parts = runtimex::split_path(&normalized);
        let mut current = self.root_group_id();
        for (index, part) in parts.iter().enumerate() {
            let child = self
                .raw
                .group(current)
                .and_then(|g| g.groups().find(|sub| &sub.name == part).map(|sub| sub.id()));
            match child {
                Some(id) if index + 1 == parts.len() => {
                    if let Some(group) = self.raw.group_mut(id) {
                        group.remove();
                    }
                    return Ok(());
                }
                Some(id) => current = id,
                None => bail!("group not found: {part}"),
            }
        }
        Ok(())
    }

    pub fn empty_groups(&self) -> Vec<String> {
        let mut out = Vec::new();
        let root = self.raw.root();
        let root_id = root.id();
        collect_empty(&self.raw, root, &mut Vec::new(), &mut out, true, root_id);
        out
    }

    // --- formatting -------------------------------------------------------

    pub fn format_full(&self, handle: &EntryHandle) -> String {
        let mut lines = vec![
            format!("{} {}", color::cyan("Path:"), handle.display_path()),
            format!("{} {}", color::cyan("Title:"), self.entry_title(handle.id)),
            format!(
                "{} {}",
                color::cyan("UserName:"),
                self.entry_username(handle.id)
            ),
            format!("{} {}", color::cyan("URL:"), self.entry_url(handle.id)),
            format!("{} {}", color::cyan("Notes:"), self.entry_notes(handle.id)),
        ];
        let otp_state = if self.otp_uri(handle.id).is_empty() {
            "no"
        } else {
            "yes"
        };
        lines.push(format!("{} {}", color::cyan("TOTP:"), otp_state));
        let tags = self.tags(handle.id);
        if !tags.is_empty() {
            lines.push(format!("{} {}", color::cyan("Tags:"), tags.join(", ")));
        }
        for (key, value) in self.custom_fields(handle.id) {
            lines.push(format!("{} {}", color::cyan(&format!("{key}:")), value));
        }
        lines.join("\n")
    }

    pub fn format_full_with_password(&self, handle: &EntryHandle, mask: bool) -> String {
        let mut password = self.entry_password(handle.id);
        let strength_line = if !mask && !password.is_empty() {
            let s = pwgen::assess(&password);
            Some(format!(
                "{} {} {}",
                color::faint("Strength:"),
                color::faint(&s.bar),
                color::faint(&format!("{} ({:.0} bits)", s.label, s.bits))
            ))
        } else {
            None
        };
        if mask {
            password = mask_password(&password);
        }
        let mut lines = vec![
            format!("{} {}", color::cyan("Path:"), handle.display_path()),
            format!("{} {}", color::cyan("Title:"), self.entry_title(handle.id)),
            format!(
                "{} {}",
                color::cyan("UserName:"),
                self.entry_username(handle.id)
            ),
            format!("{} {}", color::cyan("Password:"), password),
        ];
        if let Some(line) = strength_line {
            lines.push(line);
        }
        lines.push(format!(
            "{} {}",
            color::cyan("URL:"),
            self.entry_url(handle.id)
        ));
        lines.push(format!(
            "{} {}",
            color::cyan("Notes:"),
            self.entry_notes(handle.id)
        ));
        lines.push(format!(
            "{} {}",
            color::cyan("TOTP:"),
            if self.otp_uri(handle.id).is_empty() {
                "no"
            } else {
                "yes"
            }
        ));
        let tags = self.tags(handle.id);
        if !tags.is_empty() {
            lines.push(format!("{} {}", color::cyan("Tags:"), tags.join(", ")));
        }
        for (key, value) in self.custom_fields(handle.id) {
            lines.push(format!("{} {}", color::cyan(&format!("{key}:")), value));
        }
        lines.join("\n")
    }

    fn to_json(&self, handle: &EntryHandle) -> EntryJson {
        let otp = self.otp_uri(handle.id);
        let custom = self.custom_fields(handle.id);
        EntryJson {
            path: handle.display_path(),
            title: self.entry_title(handle.id),
            username: self.entry_username(handle.id),
            password: self.entry_password(handle.id),
            url: self.entry_url(handle.id),
            notes: self.entry_notes(handle.id),
            otp: otp.clone(),
            has_otp: !otp.is_empty(),
            attachments: self.attachment_list(handle.id),
            custom_fields: if custom.is_empty() {
                None
            } else {
                Some(custom)
            },
        }
    }

    pub fn to_json_value(&self, handle: &EntryHandle) -> EntryJson {
        self.to_json(handle)
    }

    pub fn to_info_json(&self, handle: &EntryHandle) -> EntryInfoJson {
        EntryInfoJson {
            path: handle.display_path(),
            has_password: !self.entry_password(handle.id).is_empty(),
            has_url: !self.entry_url(handle.id).is_empty(),
            has_otp: !self.otp_uri(handle.id).is_empty(),
            has_notes: !self.entry_notes(handle.id).is_empty(),
            attach_count: self.attachment_list(handle.id).len(),
        }
    }

    // --- history ----------------------------------------------------------

    pub fn history_versions(&self, id: EntryId) -> Vec<HistoryVersion> {
        let Some(entry) = self.entry(id) else {
            return Vec::new();
        };
        let Some(history) = &entry.history else {
            return Vec::new();
        };
        history
            .get_entries()
            .iter()
            .enumerate()
            .map(|(index, version)| HistoryVersion {
                index,
                time: version.times.last_modification,
                title: version.get_title().unwrap_or("").to_string(),
                entry: version.clone(),
            })
            .collect()
    }

    pub fn restore_history(&mut self, id: EntryId, version_index: usize) -> Result<()> {
        let versions = self.history_versions(id);
        let version = versions
            .get(version_index)
            .ok_or_else(|| anyhow!("history version not found"))?;
        let source = version.entry.clone();
        let mut entry = self
            .raw
            .entry_mut(id)
            .ok_or_else(|| anyhow!("entry not found"))?;
        for key in [
            fields::TITLE,
            fields::USERNAME,
            fields::PASSWORD,
            fields::URL,
            fields::NOTES,
            fields::OTP,
        ] {
            entry_set(&mut entry, key, source.get(key).unwrap_or(""));
        }
        for (key, value) in &source.fields {
            if is_standard_field(key) {
                continue;
            }
            entry.set(key.clone(), Value::unprotected(value.get().clone()));
        }
        Ok(())
    }

    // --- save / backup ----------------------------------------------------

    pub fn save(&mut self) -> Result<()> {
        if let Err(err) = self.backup() {
            eprintln!("warning: backup failed before save ({err}); proceeding anyway");
        }
        if self.backup_keep > 0 || self.backup_max_age_days > 0 {
            let _ = self.prune_old_backups();
        }
        let version = self.raw.config.version.clone();
        if !matches!(version, DatabaseVersion::KDB4(_)) {
            eprintln!("note: saving the database as KDBX4 (input format was {version})");
        }
        let key = database_key(&self.password, &self.key_file)?;
        let parent = Path::new(&self.path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        std::fs::create_dir_all(&parent)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".kpass-save-")
            .tempfile_in(&parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        if matches!(version, DatabaseVersion::KDB4(_)) {
            self.raw
                .save(&mut tmp, key)
                .map_err(|err| anyhow!("failed to save KeePass database: {err}"))?;
        } else {
            let mut upgraded = Database::new_with_root_id(self.raw.root().id());
            upgraded
                .merge(&self.raw)
                .map_err(|err| anyhow!("failed to convert database to KDBX4: {err}"))?;
            upgraded.config = DatabaseConfig::default();
            upgraded
                .save(&mut tmp, key)
                .map_err(|err| anyhow!("failed to save KeePass database: {err}"))?;
        }
        tmp.as_file_mut().flush()?;
        tmp.persist(&self.path)
            .map_err(|err| anyhow!("failed to replace database file: {}", err.error))?;
        Ok(())
    }

    pub fn backup(&self) -> Result<String> {
        let timestamp = Local::now().format("%Y%m%d-%H%M%S");
        let (base, _ext) = split_extension(&self.path);
        let backup_path = format!("{base}.{timestamp}.bak");
        let src = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(err) => return Err(err.into()),
        };
        let mut dst = backup_file(&backup_path)?;
        let mut src = src;
        std::io::copy(&mut src, &mut dst)?;
        Ok(backup_path)
    }

    pub fn list_backups(&self) -> Result<Vec<String>> {
        let (base, _ext) = split_extension(&self.path);
        let parent = Path::new(&base).parent().unwrap_or_else(|| Path::new("."));
        let file_name = Path::new(&base)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let prefix = format!("{file_name}.");
        let mut out: Vec<String> = Vec::new();
        if let Ok(dir) = std::fs::read_dir(parent) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) && name.ends_with(".bak") {
                    out.push(entry.path().to_string_lossy().into_owned());
                }
            }
        }
        out.sort();
        out.reverse();
        Ok(out)
    }

    fn prune_old_backups(&self) -> Result<()> {
        let backups = self.list_backups()?;
        if backups.is_empty() {
            return Ok(());
        }
        let now = Local::now();
        let mut to_delete: Vec<String> = Vec::new();
        for (i, path) in backups.iter().enumerate() {
            if self.backup_keep > 0 && (i as u64) >= self.backup_keep {
                to_delete.push(path.clone());
            }
            if self.backup_max_age_days > 0 {
                if let Ok(meta) = std::fs::metadata(path) {
                    if let Ok(modified) = meta.modified() {
                        let modified: chrono::DateTime<Local> = modified.into();
                        let age = now.signed_duration_since(modified);
                        if age.num_hours() > (self.backup_max_age_days as i64) * 24 {
                            to_delete.push(path.clone());
                        }
                    }
                }
            }
        }
        to_delete.sort();
        to_delete.dedup();
        for path in to_delete {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    // --- merge ------------------------------------------------------------

    pub fn merge(&mut self, source: &DB, opts: &MergeOpts) -> Result<MergeStats> {
        let mut stats = MergeStats::default();
        for src in source.sorted_entries() {
            let entry_path = src.display_path();
            let existing = self.find_entry_by_exact_path(&entry_path);
            if let Some(existing) = existing {
                match opts.on_conflict {
                    ConflictStrategy::Error => bail!("merge conflict on entry: {entry_path}"),
                    ConflictStrategy::Skip => {
                        stats.skipped += 1;
                        continue;
                    }
                    ConflictStrategy::Overwrite => {
                        self.replace_entry_data(existing.id, source, &src)?;
                        stats.overwritten += 1;
                        continue;
                    }
                    ConflictStrategy::Rename => {
                        let parts = runtimex::split_path(&entry_path);
                        let group_path = runtimex::join_path(&parts[..parts.len() - 1]);
                        let title = parts[parts.len() - 1].clone();
                        let new_path =
                            self.unique_entry_path(&group_path, &title, &opts.rename_suffix);
                        self.import_entry(source, &src, &new_path)?;
                        stats.renamed += 1;
                        continue;
                    }
                }
            }
            self.import_entry(source, &src, &entry_path)?;
            stats.imported += 1;
        }
        Ok(stats)
    }

    pub fn unique_entry_path(&self, group_path: &str, title: &str, suffix: &str) -> String {
        let base = if group_path.is_empty() {
            title.to_string()
        } else {
            format!("{group_path}/{title}")
        };
        if self.find_entry_by_exact_path(&base).is_none() {
            return base;
        }
        let mut candidate;
        let mut index = 2;
        if !suffix.is_empty() {
            candidate = format!("{title} ({suffix})");
        } else {
            candidate = format!("{title} (2)");
            index = 3;
        }
        loop {
            let path = if group_path.is_empty() {
                candidate.clone()
            } else {
                format!("{group_path}/{candidate}")
            };
            if self.find_entry_by_exact_path(&path).is_none() {
                return path;
            }
            if !suffix.is_empty() {
                candidate = format!("{title} ({suffix} {index})");
            } else {
                candidate = format!("{title} ({index})");
            }
            index += 1;
        }
    }

    fn import_entry(&mut self, source: &DB, src: &EntryHandle, destination: &str) -> Result<()> {
        let parts = runtimex::split_path(destination);
        let parent = self.ensure_group(&runtimex::join_path(&parts[..parts.len() - 1]));
        let title = &parts[parts.len() - 1];
        // clone_entry reads from `self`; import from another database by
        // copying the source snapshot field by field.
        let snapshot = source.snapshot_entry(src.id);
        let mut group = self.raw.group_mut(parent.id).expect("parent exists");
        let mut entry = group.add_entry();
        entry.fields = snapshot.fields;
        entry.tags = snapshot.tags;
        entry.times = snapshot.times;
        entry.autotype = snapshot.autotype;
        entry.custom_data = snapshot.custom_data;
        entry.foreground_color = snapshot.foreground_color;
        entry.background_color = snapshot.background_color;
        entry.override_url = snapshot.override_url;
        entry.quality_check = snapshot.quality_check;
        entry.history = None;
        entry_set(&mut entry, fields::TITLE, title);
        for (name, data) in snapshot.attachments {
            entry.add_attachment(name, Value::unprotected(data));
        }
        Ok(())
    }

    fn snapshot_entry(&self, id: EntryId) -> EntrySnapshot {
        self.entry(id)
            .map(|entry| EntrySnapshot {
                fields: entry.fields.clone(),
                tags: entry.tags.clone(),
                times: entry.times.clone(),
                autotype: entry.autotype.clone(),
                custom_data: entry.custom_data.clone(),
                foreground_color: entry.foreground_color.clone(),
                background_color: entry.background_color.clone(),
                override_url: entry.override_url.clone(),
                quality_check: entry.quality_check,
                history: None,
                icon: entry.icon().cloned(),
                attachments: entry
                    .attachments_named()
                    .map(|(name, att)| (name.to_string(), att.data.get().clone()))
                    .collect(),
            })
            .unwrap_or_else(|| EntrySnapshot {
                fields: HashMap::new(),
                tags: Vec::new(),
                times: Default::default(),
                autotype: None,
                custom_data: HashMap::new(),
                foreground_color: None,
                background_color: None,
                override_url: None,
                quality_check: true,
                history: None,
                icon: None,
                attachments: Vec::new(),
            })
    }

    fn replace_entry_data(
        &mut self,
        target: EntryId,
        source: &DB,
        src: &EntryHandle,
    ) -> Result<()> {
        let snapshot = source.snapshot_entry(src.id);
        let existing: Vec<String> = self
            .entry(target)
            .map(|e| e.attachments_named().map(|(n, _)| n.to_string()).collect())
            .unwrap_or_default();
        {
            let mut entry = self
                .raw
                .entry_mut(target)
                .ok_or_else(|| anyhow!("target entry not found"))?;
            entry_set(&mut entry, fields::USERNAME, snapshot.get(fields::USERNAME));
            entry_set(&mut entry, fields::PASSWORD, snapshot.get(fields::PASSWORD));
            entry_set(&mut entry, fields::URL, snapshot.get(fields::URL));
            entry_set(&mut entry, fields::NOTES, snapshot.get(fields::NOTES));
            entry_set(&mut entry, fields::OTP, snapshot.get(fields::OTP));
            entry.tags = snapshot.tags.clone();
            entry.fields.retain(|key, _| is_standard_field(key));
            for (key, value) in &snapshot.fields {
                if !is_standard_field(key) {
                    entry.fields.insert(key.clone(), value.clone());
                }
            }
            for name in existing {
                entry.remove_attachment_by_name(&name);
            }
            for (name, data) in &snapshot.attachments {
                entry.add_attachment(name.clone(), Value::unprotected(data.clone()));
            }
        }
        Ok(())
    }
}

struct EntrySnapshot {
    fields: HashMap<String, Value<String>>,
    tags: Vec<String>,
    times: keepass::db::Times,
    autotype: Option<keepass::db::AutoType>,
    custom_data: HashMap<String, CustomDataItem>,
    foreground_color: Option<keepass::db::Color>,
    background_color: Option<keepass::db::Color>,
    override_url: Option<String>,
    quality_check: bool,
    history: Option<History>,
    icon: Option<Icon>,
    attachments: Vec<(String, Vec<u8>)>,
}

impl EntrySnapshot {
    fn get(&self, key: &str) -> &str {
        self.fields.get(key).map(|v| v.get().as_str()).unwrap_or("")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictStrategy {
    Error,
    Skip,
    Overwrite,
    #[default]
    Rename,
}

impl ConflictStrategy {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "error" => Ok(Self::Error),
            "skip" => Ok(Self::Skip),
            "overwrite" => Ok(Self::Overwrite),
            "rename" => Ok(Self::Rename),
            other => bail!("unknown conflict strategy: {other}"),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct MergeOpts {
    pub on_conflict: ConflictStrategy,
    pub rename_suffix: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MergeStats {
    pub imported: usize,
    pub overwritten: usize,
    pub skipped: usize,
    pub renamed: usize,
}

#[derive(Debug, Clone)]
pub struct HistoryVersion {
    pub index: usize,
    pub time: Option<NaiveDateTime>,
    pub title: String,
    pub entry: Entry,
}

#[derive(Debug, Serialize)]
pub struct EntryJson {
    pub path: String,
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: String,
    pub notes: String,
    pub otp: String,
    pub has_otp: bool,
    pub attachments: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_fields: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Serialize)]
pub struct EntryInfoJson {
    pub path: String,
    pub has_password: bool,
    pub has_url: bool,
    pub has_otp: bool,
    pub has_notes: bool,
    pub attach_count: usize,
}

pub fn mask_password(password: &str) -> String {
    let chars: Vec<char> = password.chars().collect();
    if chars.len() <= 4 {
        return "****".to_string();
    }
    let mut out = String::new();
    out.extend(&chars[..2]);
    out.push_str(&"•".repeat(chars.len() - 4));
    out.extend(&chars[chars.len() - 2..]);
    out
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Create a new empty KDBX4 database at `path`.
pub fn create(path: &str, password: &str, key_file: &str) -> Result<()> {
    let expanded = runtimex::expand_path(path);
    if expanded.is_empty() {
        bail!("database path cannot be empty");
    }
    if std::fs::metadata(&expanded).is_ok() {
        bail!("database already exists: {expanded} (use --force to overwrite)");
    }
    let dir = Path::new(&expanded)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let key = database_key(password, key_file)?;
    let mut db = Database::new();
    let root_name = Path::new(&expanded)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Root".to_string());
    db.root_mut().name = root_name;
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&expanded)
        .map_err(|err| anyhow!("cannot create database file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    db.save(&mut file, key)
        .map_err(|err| anyhow!("cannot write database: {err}"))?;
    Ok(())
}

/// Copy a backup over the database (or another destination).
pub fn restore_backup(backup_path: &str, db_path: &str) -> Result<()> {
    let src =
        std::fs::File::open(backup_path).map_err(|err| anyhow!("cannot open backup: {err}"))?;
    let mut dst = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(db_path)
        .map_err(|err| anyhow!("cannot write database: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        dst.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|err| anyhow!("cannot set database permissions: {err}"))?;
    }
    std::io::copy(&mut &src, &mut dst)?;
    Ok(())
}

fn database_key(password: &str, key_file: &str) -> Result<DatabaseKey> {
    let expanded_key = runtimex::expand_path(key_file);
    let mut key = DatabaseKey::new();
    if !password.is_empty() {
        key = key.with_password(password);
    }
    if !expanded_key.is_empty() {
        let mut file = std::fs::File::open(&expanded_key)
            .with_context(|| format!("cannot read key file: {expanded_key}"))?;
        key = key.with_keyfile(&mut file)?;
    }
    if password.is_empty() && expanded_key.is_empty() {
        bail!("no credentials provided");
    }
    Ok(key)
}

fn entry_set(entry: &mut Entry, key: &str, value: &str) {
    let protected = entry
        .fields
        .get(key)
        .map(|v| v.is_protected())
        .unwrap_or(key == fields::PASSWORD || key == fields::OTP);
    if protected {
        entry.set_protected(key, value);
    } else {
        entry.set_unprotected(key, value);
    }
}

fn is_standard_field(key: &str) -> bool {
    matches!(
        key,
        fields::TITLE
            | fields::USERNAME
            | fields::PASSWORD
            | fields::URL
            | fields::NOTES
            | fields::OTP
    )
}

fn collect_entries(
    group: keepass::db::GroupRef<'_>,
    prefix: &[String],
    out: &mut Vec<EntryHandle>,
    is_root: bool,
) {
    let group_path: Vec<String> = if prefix.is_empty() && is_root {
        Vec::new()
    } else {
        let mut p = prefix.to_vec();
        p.push(group.name.clone());
        p
    };
    for entry in group.entries() {
        let mut path = group_path.clone();
        path.push(entry.get_title().unwrap_or("").to_string());
        out.push(EntryHandle::new(entry.id(), group.id(), path));
    }
    for sub in group.groups() {
        collect_entries(sub, &group_path, out, false);
    }
}

fn collect_groups(
    group: keepass::db::GroupRef<'_>,
    prefix: &[String],
    out: &mut Vec<GroupHandle>,
    is_root: bool,
) {
    let group_path: Vec<String> = if prefix.is_empty() && is_root {
        Vec::new()
    } else {
        let mut p = prefix.to_vec();
        p.push(group.name.clone());
        p
    };
    if !group_path.is_empty() {
        out.push(GroupHandle {
            id: group.id(),
            path: group_path.clone(),
        });
    }
    for sub in group.groups() {
        collect_groups(sub, &group_path, out, false);
    }
}

fn collect_empty(
    db: &Database,
    group: keepass::db::GroupRef<'_>,
    path: &mut Vec<String>,
    out: &mut Vec<String>,
    is_root: bool,
    root_id: GroupId,
) {
    let pushed = if path.is_empty() && is_root {
        false
    } else {
        path.push(group.name.clone());
        true
    };
    let mut child_has_content = false;
    for sub in group.groups() {
        let sub_id = sub.id();
        collect_empty(db, sub, path, out, false, root_id);
        let sub_empty = db.group(sub_id).map(is_empty_group).unwrap_or(true);
        if !sub_empty {
            child_has_content = true;
        }
    }
    let self_empty = db.group(group.id()).map(is_empty_group).unwrap_or(true);
    if group.id() != root_id && self_empty && !child_has_content {
        out.push(runtimex::join_path(path));
    }
    if pushed {
        path.pop();
    }
}

fn is_empty_group(group: keepass::db::GroupRef<'_>) -> bool {
    if group.entries().next().is_some() {
        return false;
    }
    group.groups().all(is_empty_group)
}

fn unique_or_error(matches: Vec<EntryHandle>, query: &str, kind: &str) -> Result<EntryHandle> {
    match matches.len() {
        0 => bail!("{} not found: {query}", capitalize(kind)),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            let rendered: Vec<String> = matches
                .iter()
                .take(8)
                .map(EntryHandle::display_path)
                .collect();
            let suffix = if matches.len() > 8 { " ..." } else { "" };
            bail!(
                "Ambiguous {kind} '{query}': {}{suffix}",
                rendered.join(", ")
            )
        }
    }
}

fn unique_or_error_group(matches: Vec<GroupHandle>, query: &str) -> Result<GroupHandle> {
    match matches.len() {
        0 => bail!("Group not found: {query}"),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            let rendered: Vec<String> = matches
                .iter()
                .take(8)
                .map(GroupHandle::display_path)
                .collect();
            let suffix = if matches.len() > 8 { " ..." } else { "" };
            bail!("Ambiguous group '{query}': {}{suffix}", rendered.join(", "))
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn split_extension(path: &str) -> (String, String) {
    let separator = path.rfind('/');
    let dot = path.rfind('.');
    match dot {
        Some(dot) if separator.is_none_or(|sep| dot > sep) => {
            (path[..dot].to_string(), path[dot..].to_string())
        }
        _ => (path.to_string(), String::new()),
    }
}

fn backup_file(path: &str) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (tempfile::TempDir, DB) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.kdbx");
        create(path.to_str().unwrap(), "pw", "").unwrap();
        let db = DB::open_simple(path.to_str().unwrap(), "", "", "pw").unwrap();
        (dir, db)
    }

    #[test]
    fn create_and_reopen() {
        let (_dir, mut db) = temp_db();
        assert!(db.sorted_entries().is_empty());
        let root = db.root_group_id();
        let id = db.create_entry(root, "entry", "user", "pass", "https://x", "notes", "");
        db.save().unwrap();
        let handle = db.sorted_entries()[0].clone();
        assert_eq!(handle.path, vec!["entry"]);
        assert_eq!(db.entry_title(id), "entry");
        assert_eq!(db.entry_password(id), "pass");
        // reopen
        let reopened = DB::open_simple(&db.path, "", "", "pw").unwrap();
        assert_eq!(reopened.sorted_entries()[0].display_path(), "entry");
        assert_eq!(reopened.entry_password(id), "pass");
    }

    #[test]
    fn groups_and_resolution() {
        let (_dir, mut db) = temp_db();
        let group = db.ensure_group("work/projects");
        assert_eq!(group.display_path(), "work/projects");
        let id = db.create_entry(group.id, "gh", "alice", "pw", "", "", "");
        assert_eq!(db.sorted_entries()[0].display_path(), "work/projects/gh");
        assert_eq!(db.resolve_entry("work/projects/gh").unwrap().id, id);
        assert_eq!(db.resolve_entry("gh").unwrap().id, id);
        assert_eq!(db.resolve_entry("proj").unwrap().id, id);
        assert!(db.resolve_entry("nope").is_err());
        assert_eq!(db.resolve_group("work").unwrap().display_path(), "work");
        assert_eq!(db.resolve_group("").unwrap().display_path(), "");
        let mut ambiguous = tempfile::tempdir().unwrap();
        let _ = &mut ambiguous;
    }

    #[test]
    fn tags_and_attachments() {
        let (_dir, mut db) = temp_db();
        let root = db.root_group_id();
        let id = db.create_entry(root, "e", "", "pw", "", "", "");
        db.set_tags(id, &[" b ".into(), "".into(), "a".into()]);
        assert_eq!(db.tags(id), vec!["b", "a"]);
        assert_eq!(db.all_tags().get("a"), Some(&1));
        db.add_attachment(id, "a.txt", b"hello", false).unwrap();
        assert_eq!(db.attachment_list(id), vec!["a.txt"]);
        assert_eq!(db.attachment_content(id, "a.txt").unwrap(), b"hello");
        assert!(db.add_attachment(id, "a.txt", b"x", false).is_err());
        db.add_attachment(id, "a.txt", b"x", true).unwrap();
        assert_eq!(db.attachment_content(id, "a.txt").unwrap(), b"x");
        db.remove_attachment(id, "a.txt").unwrap();
        assert!(db.attachment_list(id).is_empty());
    }

    #[test]
    fn empty_groups_and_remove() {
        let (_dir, mut db) = temp_db();
        db.ensure_group("a/b");
        db.ensure_group("keep");
        let keep = db.resolve_group("keep").unwrap();
        db.create_entry(keep.id, "e", "", "", "", "", "");
        assert_eq!(db.empty_groups(), vec!["a/b".to_string(), "a".to_string()]);
        db.remove_group("a/b").unwrap();
        assert_eq!(db.empty_groups(), vec!["a".to_string()]);
        assert!(db.remove_group("").is_err());
        assert!(db.remove_group("nope").is_err());
    }

    #[test]
    fn merge_conflict_strategies() {
        let (_dir_a, mut db) = temp_db();
        let root = db.root_group_id();
        let group = db.ensure_group("g");
        db.create_entry(group.id, "e", "u", "p", "", "", "");
        let _ = root;

        let (_dir_b, mut src) = temp_db();
        let sgroup = src.ensure_group("g");
        src.create_entry(sgroup.id, "e", "u", "new", "", "", "");
        src.create_entry(sgroup.id, "f", "", "", "", "", "");

        let stats = db
            .merge(
                &src,
                &MergeOpts {
                    on_conflict: ConflictStrategy::Skip,
                    rename_suffix: String::new(),
                },
            )
            .unwrap();
        assert_eq!(stats.skipped, 1);
        assert_eq!(stats.imported, 1);

        let stats = db
            .merge(
                &src,
                &MergeOpts {
                    on_conflict: ConflictStrategy::Overwrite,
                    rename_suffix: String::new(),
                },
            )
            .unwrap();
        assert_eq!(stats.overwritten, 2);
        let resolved = db.resolve_entry("g/e").unwrap();
        assert_eq!(db.entry_password(resolved.id), "new");

        let stats = db
            .merge(
                &src,
                &MergeOpts {
                    on_conflict: ConflictStrategy::Rename,
                    rename_suffix: "imported".into(),
                },
            )
            .unwrap();
        assert_eq!(stats.renamed, 2);
        assert!(db.find_entry_by_exact_path("g/e (imported)").is_some());

        assert!(db
            .merge(
                &src,
                &MergeOpts {
                    on_conflict: ConflictStrategy::Error,
                    rename_suffix: String::new(),
                },
            )
            .is_err());
    }

    #[test]
    fn backups_are_created_and_listed() {
        let (_dir, mut db) = temp_db();
        let root = db.root_group_id();
        db.create_entry(root, "e", "", "pw", "", "", "");
        db.save().unwrap();
        let backups = db.list_backups().unwrap();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].ends_with(".bak"));
    }

    #[test]
    fn history_restore() {
        let (_dir, mut db) = temp_db();
        let root = db.root_group_id();
        let id = db.create_entry(root, "e", "u", "old", "", "", "");
        // Attach a synthetic history version.
        let mut version = db.entry(id).unwrap().clone();
        version.set_protected(fields::PASSWORD, "older");
        if let Some(mut entry) = db.entry_mut(id) {
            entry
                .history
                .get_or_insert_with(Default::default)
                .add_entry(version);
        }
        let versions = db.history_versions(id);
        assert_eq!(versions.len(), 1);
        db.restore_history(id, 0).unwrap();
        assert_eq!(db.entry_password(id), "older");
    }
}
