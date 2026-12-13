//! Rich tree and long-table rendering for `ls` and `search`.
use crate::color;
use crate::runtimex;

#[derive(Debug, Default, Clone)]
pub struct EntryInfo {
    pub path: String,
    pub username: String,
    pub url: String,
    pub tags: String,
    pub has_password: bool,
    pub has_url: bool,
    pub has_notes: bool,
    pub has_otp: bool,
    pub attach_count: usize,
    pub suffix: String,
}

impl EntryInfo {
    pub fn indicators(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.has_password {
            parts.push("🔑".to_string());
        }
        if self.has_url {
            parts.push("🔗".to_string());
        }
        if self.has_otp {
            parts.push("⏱".to_string());
        }
        if self.has_notes {
            parts.push("📝".to_string());
        }
        if self.attach_count > 0 {
            parts.push(format!("📎{}", self.attach_count));
        }
        if !self.suffix.is_empty() {
            parts.push(self.suffix.clone());
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" {}", parts.concat())
        }
    }
}

struct RichNode {
    children: Vec<(String, RichNode)>,
    entry_count: usize,
    indicator: String,
}

impl RichNode {
    fn new() -> Self {
        RichNode {
            children: Vec::new(),
            entry_count: 0,
            indicator: String::new(),
        }
    }

    fn child_mut(&mut self, name: &str) -> &mut RichNode {
        if let Some(i) = self.children.iter().position(|(n, _)| n == name) {
            return &mut self.children[i].1;
        }
        self.children.push((name.to_string(), RichNode::new()));
        let last = self.children.len() - 1;
        &mut self.children[last].1
    }
}

fn build_rich(entries: &[EntryInfo]) -> RichNode {
    let mut root = RichNode::new();
    for e in entries {
        let parts = runtimex::split_path(&e.path);
        let mut cur = &mut root;
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            cur = cur.child_mut(part);
            if last {
                cur.indicator = e.indicators();
            }
        }
    }
    compute_counts(&mut root);
    root
}

fn compute_counts(n: &mut RichNode) -> usize {
    let mut count = 0;
    for (_, child) in n.children.iter_mut() {
        if child.children.is_empty() {
            count += 1;
        } else {
            count += compute_counts(child);
        }
    }
    n.entry_count = count;
    count
}

pub fn render_rich(entries: &[EntryInfo], root_label: &str, depth: usize) -> String {
    let mut out = String::new();
    out.push_str(&color::bold(root_label));
    let root = build_rich(entries);
    walk_rich(&mut out, &root, "", 0, depth);
    out
}

fn walk_rich(out: &mut String, n: &RichNode, prefix: &str, current_depth: usize, max_depth: usize) {
    let mut names: Vec<&(String, RichNode)> = n.children.iter().collect();
    names.sort_by_key(|(name, _)| name.to_lowercase());
    let count = names.len();
    for (i, (name, child)) in names.iter().enumerate() {
        let is_last = i + 1 == count;
        let (connector, next_prefix) = if is_last {
            ("└── ", format!("{prefix}    "))
        } else {
            ("├── ", format!("{prefix}│   "))
        };
        out.push('\n');
        out.push_str(&color::faint(prefix));
        out.push_str(&color::faint(connector));
        if child.children.is_empty() {
            out.push_str(&color::bold(name));
            out.push_str(&color::faint(&child.indicator));
        } else {
            out.push_str(name);
            if child.entry_count > 0 {
                out.push_str(&color::faint(&format!(" ({})", child.entry_count)));
            }
            if max_depth == 0 || current_depth + 1 < max_depth {
                walk_rich(out, child, &next_prefix, current_depth + 1, max_depth);
            }
        }
    }
}

pub fn render_long(entries: &[EntryInfo]) -> String {
    let mut max_path = 4usize;
    let mut max_user = 4usize;
    let mut max_url = 3usize;
    for e in entries {
        max_path = max_path.max(e.path.chars().count());
        max_user = max_user.max(e.username.chars().count());
        max_url = max_url.max(e.url.chars().count());
    }
    let header = format!(
        "{:<mp$}  {:<mu$}  {:<murl$}  {:<4}  {:<6}  {}",
        "PATH",
        "USER",
        "URL",
        "TOTP",
        "ATTACH",
        "TAGS",
        mp = max_path,
        mu = max_user,
        murl = max_url,
    );
    let sep = "─".repeat(header.chars().count());

    let mut out = String::new();
    out.push_str(&color::faint(&header));
    out.push('\n');
    out.push_str(&color::faint(&sep));
    for e in entries {
        let totp = if e.has_otp { "  ✓" } else { "  —" };
        let attach = if e.attach_count > 0 {
            format!("  {:>2}", e.attach_count)
        } else {
            "    —".to_string()
        };
        out.push('\n');
        out.push_str(&format!(
            "{:<mp$}  {:<mu$}  {:<murl$}  {}  {}  {}",
            e.path,
            e.username,
            truncate(&e.url, max_url),
            totp,
            attach,
            e.tags,
            mp = max_path,
            mu = max_user,
            murl = max_url,
        ));
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_tree_shows_counts_and_indicators() {
        color::disable();
        let entries = vec![
            EntryInfo {
                path: "work/gh".into(),
                has_password: true,
                has_url: true,
                ..Default::default()
            },
            EntryInfo {
                path: "work/mail".into(),
                has_password: true,
                has_notes: true,
                attach_count: 2,
                ..Default::default()
            },
            EntryInfo {
                path: "home/bank".into(),
                ..Default::default()
            },
        ];
        let out = render_rich(&entries, "Store", 0);
        assert!(out.starts_with("Store\n"));
        assert!(out.contains("work (2)"));
        assert!(out.contains("    ├── gh 🔑🔗"));
        assert!(out.contains("mail 🔑📝📎2"));
        assert!(out.contains("home (1)"));
        assert!(out.contains("bank"));
    }

    #[test]
    fn depth_limits_recursion() {
        color::disable();
        let entries = vec![EntryInfo {
            path: "a/b/c".into(),
            has_password: true,
            ..Default::default()
        }];
        let shallow = render_rich(&entries, "S", 1);
        assert!(shallow.contains("a (1)"));
        assert!(!shallow.contains("b"));
        let full = render_rich(&entries, "S", 0);
        assert!(full.contains("c"));
    }

    #[test]
    fn long_table_aligns() {
        color::disable();
        let entries = vec![
            EntryInfo {
                path: "work/gh".into(),
                username: "alice".into(),
                url: "https://github.com".into(),
                tags: "dev,work".into(),
                has_password: true,
                has_otp: true,
                attach_count: 2,
                ..Default::default()
            },
            EntryInfo {
                path: "h/b".into(),
                ..Default::default()
            },
        ];
        let out = render_long(&entries);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("PATH"));
        assert!(lines[0].contains("TOTP"));
        assert!(lines[0].contains("ATTACH"));
        assert!(out.contains("  ✓"));
        assert!(out.contains("   2"));
    }
}
