use std::path::{Path, PathBuf};

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    db: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let guard = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let runtime = dir.path().join("runtime");
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CACHE_HOME", &cache);
        std::env::remove_var("KPASS_CONFIG");
        std::env::remove_var("KPASS_PASSWORD_FILE");
        std::env::remove_var("KPASS_KEY_FILE");
        std::env::remove_var("KEEPASS_DB_PATH");
        std::env::set_var("NO_COLOR", "1");

        let db = home.join("test.kdbx");
        let other = home.join("other.kdbx");
        kpass::db::create(db.to_str().unwrap(), "pw", "").unwrap();
        kpass::db::create(other.to_str().unwrap(), "pw", "").unwrap();
        {
            let mut database =
                kpass::db::DB::open_simple(db.to_str().unwrap(), "", "", "pw").unwrap();
            let group = database.ensure_group("work/imported");
            database.create_entry(group.id, "mail", "bob", "old", "", "", "");
            database.save().unwrap();
        }
        let pw = home.join("pw");
        std::fs::write(&pw, "pw\n").unwrap();
        let config = home.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "default = \"main\"\n\n[databases.main]\ndatabase = \"{}\"\npassword_file = \"{}\"\n\n[databases.other]\ndatabase = \"{}\"\npassword_file = \"{}\"\n",
                db.display(),
                pw.display(),
                other.display(),
                pw.display()
            ),
        )
        .unwrap();
        Fixture {
            _guard: guard,
            _dir: dir,
            home,
            config,
            db,
        }
    }

    fn run(&self, args: &[&str]) -> (String, String, i32) {
        self.run_with_input(args, "")
    }

    fn run_config(&self, config: &Path, args: &[&str]) -> (String, String, i32) {
        let mut argv: Vec<String> = Vec::new();
        argv.push("--config".into());
        argv.push(config.to_string_lossy().into_owned());
        argv.extend(args.iter().map(|s| s.to_string()));
        self.exec(argv, "")
    }

    fn run_with_input(&self, args: &[&str], input: &str) -> (String, String, i32) {
        let mut argv: Vec<String> = Vec::new();
        argv.push("--config".into());
        argv.push(self.config.to_string_lossy().into_owned());
        argv.extend(args.iter().map(|s| s.to_string()));
        self.exec(argv, input)
    }

    fn exec(&self, argv: Vec<String>, input: &str) -> (String, String, i32) {
        let mut stdin: &[u8] = input.as_bytes();
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = kpass::cli::run(&argv, &mut stdin, &mut stdout, &mut stderr);
        (
            String::from_utf8_lossy(&stdout).into_owned(),
            String::from_utf8_lossy(&stderr).into_owned(),
            code,
        )
    }
}

fn assert_ok(result: &(String, String, i32), context: &str) {
    assert_eq!(result.2, 0, "{context}: stderr={}", result.1);
}

fn version_help_and_errors(f: &Fixture) {
    let (out, err, code) = f.run(&["--version"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("kpass "), "out={out}");
    assert!(err.is_empty());

    let (out, _, code) = f.run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("ls"));
    assert!(out.contains("--config"));

    let (out, err, code) = f.run(&["nosuch"]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("invalid choice: 'nosuch'"), "stderr={err}");
    assert!(err.contains("Use 'kpass --help' for usage."));

    for (command, hint) in [
        ("show", "show was removed; use: kpass get"),
        ("clip", "clip was removed; use: kpass copy"),
        ("grep", "grep was removed; use: kpass search"),
    ] {
        let (_, err, code) = f.run(&[command]);
        assert_eq!(code, 1);
        assert!(err.contains(hint), "stderr={err}");
    }

    let (out, err, code) = f.run(&["get"]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.contains("Usage:"), "stdout={out}");
}

#[test]
fn full_workflow() {
    let f = Fixture::new();
    version_help_and_errors(&f);

    assert_ok(&f.run(&["ls", "--flat"]), "ls initial");
    let (out, _, _) = f.run(&["ls", "--flat"]);
    assert!(out.contains("work/imported/mail"), "out={out}");

    // insert
    let (out, err, code) = f.run(&[
        "insert",
        "work/github",
        "-u",
        "alice",
        "--password",
        "s3cret",
        "--url",
        "https://github.com",
        "--notes",
        "dev account",
        "--tags",
        "dev,work",
        "--field",
        "env=prod",
    ]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out.trim(), "work/github");

    // duplicate insert without force fails
    let (_, err, code) = f.run(&["insert", "work/github", "--password", "x"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("Entry already exists: work/github"),
        "err={err}"
    );

    // ls tree / long / json / groups
    let (out, _, _) = f.run(&["ls"]);
    assert!(out.contains("Password Store"), "out={out}");
    assert!(out.contains("github 🔑🔗📝"), "out={out}");
    let (out, _, _) = f.run(&["ls", "--long"]);
    assert!(out.contains("PATH"), "out={out}");
    assert!(out.contains("alice"), "out={out}");
    let (out, _, _) = f.run(&["ls", "--json"]);
    assert!(out.contains("\"path\": \"work/github\""), "out={out}");
    assert!(out.contains("\"has_password\": true"));
    let (out, _, _) = f.run(&["ls", "--groups"]);
    assert!(out.contains("work/imported"), "out={out}");
    let (out, _, _) = f.run(&["ls", "work"]);
    assert!(out.contains("github"), "out={out}");
    assert!(out.contains("imported"), "out={out}");

    // get
    let (out, _, _) = f.run(&["get", "work/github", "--field", "username"]);
    assert_eq!(out.trim(), "alice");
    let (out, _, _) = f.run(&["get", "work/github", "--field", "password"]);
    assert_eq!(out.trim(), "s3cret");
    let (out, _, _) = f.run(&["get", "work/github", "--all"]);
    assert!(out.contains("Password: s3cret"), "out={out}");
    assert!(out.contains("Strength:"), "out={out}");
    let (out, _, _) = f.run(&["get", "work/github", "--all", "--mask"]);
    assert!(out.contains("Password: s3"), "out={out}");
    let (out, _, _) = f.run(&["get", "work/github", "--json"]);
    assert!(out.contains("\"custom_fields\""), "out={out}");
    assert!(out.contains("\"env\": \"prod\""), "out={out}");
    let (out, _, _) = f.run(&["get", "work/*", "--glob", "--field", "path"]);
    assert!(out.contains("work/github"), "out={out}");
    let (_, err, code) = f.run(&["get", "nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("Entry not found: nope"), "err={err}");

    // search
    let (out, _, _) = f.run(&["search", "github", "-o", "flat"]);
    assert_eq!(out.trim(), "work/github");
    let (out, _, _) = f.run(&["search", "github", "-o", "flat", "--show-field"]);
    assert!(out.contains("(path, title)"), "out={out}");
    let (out, _, _) = f.run(&["search", "alice", "-F", "username", "-o", "verbose"]);
    assert!(out.contains("username: alice"), "out={out}");
    let (out, _, _) = f.run(&["search", "github", "--json", "--show-field"]);
    assert!(out.contains("\"hit_fields\""), "out={out}");

    // tags
    let (out, _, _) = f.run(&["tags"]);
    assert!(out.contains("dev"), "out={out}");
    let (out, _, _) = f.run(&["tags", "--names"]);
    assert_eq!(out.trim(), "dev\nwork");
    let (out, _, _) = f.run(&["tags", "--json"]);
    assert!(out.contains("\"tag\": \"dev\""), "out={out}");
    assert_ok(&f.run(&["tag", "add", "extra", "work/github"]), "tag add");
    let (_, err, code) = f.run(&["get", "work/github", "--field", "tags"]);
    assert_eq!(code, 1);
    assert!(err.contains("field not found: tags"), "err={err}");
    let (out, _, _) = f.run(&["get", "work/github"]);
    assert!(out.contains("Tags: dev, work, extra"), "out={out}");
    assert_ok(
        &f.run(&["tag", "remove", "extra", "work/github"]),
        "tag remove",
    );
    assert_ok(
        &f.run(&["tag", "rename", "dev", "development"]),
        "tag rename",
    );
    let (out, _, _) = f.run(&["tags", "--names"]);
    assert!(out.contains("development"), "out={out}");

    // export
    let (out, _, _) = f.run(&["export"]);
    assert!(out.contains("\"path\": \"work/github\""), "out={out}");
    assert!(out.contains("\"custom_fields\""), "out={out}");
    let (out, _, _) = f.run(&["export", "-o", "csv"]);
    assert!(
        out.starts_with("path,title,username,password,url,notes,otp"),
        "out={out}"
    );
    let export_path = f.home.join("export.json");
    let (_, err, code) = f.run(&["export", "--output", export_path.to_str().unwrap()]);
    assert_eq!(code, 0, "err={err}");
    assert!(export_path.exists());
    let (_, err, code) = f.run(&["export", "--output", export_path.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(err.contains("already exists"), "err={err}");

    // import (rename conflicts)
    let import_path = f.home.join("import.json");
    std::fs::write(
        &import_path,
        r#"[{"path":"work/github","title":"github","username":"bob","password":"new","url":"u","notes":"n","otp":"","custom_fields":{"team":"blue"}},{"path":"new/entry","username":"carol","password":"p"}]"#,
    )
    .unwrap();
    let (out, err, code) = f.run(&[
        "import",
        import_path.to_str().unwrap(),
        "--on-conflict",
        "rename",
        "-f",
    ]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Created: 2"), "out={out}");
    let (out, _, _) = f.run(&["ls", "--flat"]);
    assert!(out.contains("work/github (1)"), "out={out}");
    assert!(out.contains("new/entry"), "out={out}");

    // move + duplicate
    assert_ok(&f.run(&["move", "new/entry", "work/moved", "-f"]), "move");
    let (out, _, _) = f.run(&["ls", "--flat"]);
    assert!(out.contains("work/moved"), "out={out}");
    assert_ok(
        &f.run(&["duplicate", "work/moved", "work/copy", "-f"]),
        "duplicate",
    );
    let (out, _, _) = f.run(&["get", "work/copy", "--field", "username"]);
    assert_eq!(out.trim(), "carol");

    // mkdir + clean
    assert_ok(&f.run(&["mkdir", "empty/nested"]), "mkdir");
    let (out, _, _) = f.run(&["clean", "--dry-run"]);
    assert!(out.contains("empty/nested"), "out={out}");
    let (_, err, code) = f.run(&["clean", "-f"]);
    assert_eq!(code, 0, "err={err}");
    let (out, _, _) = f.run(&["ls", "--groups"]);
    assert!(!out.contains("empty"), "out={out}");

    // remove with dry-run then force
    let (out, _, _) = f.run(&["remove", "work/copy", "--dry-run", "-f"]);
    assert!(out.contains("Would delete"), "out={out}");
    let (out, _, _) = f.run(&["remove", "work/copy", "-f"]);
    assert!(out.contains("Deleted 1 entry."), "out={out}");
    let (_, err, _) = f.run(&["get", "work/copy"]);
    assert!(!err.is_empty());

    // stats / audit / doctor
    let (out, _, _) = f.run(&["stats"]);
    assert!(out.contains("Database:"), "out={out}");
    assert!(out.contains("Entries:"), "out={out}");
    let (out, _, _) = f.run(&["stats", "--json"]);
    assert!(out.contains("\"entries\""), "out={out}");
    let (out, _, _) = f.run(&["audit"]);
    assert!(out.contains("Audit:"), "out={out}");
    let (out, _, _) = f.run(&["audit", "--json"]);
    assert!(out.contains("\"issues\""), "out={out}");
    let (out, _, _) = f.run(&["doctor"]);
    assert!(out.contains("OK main"), "out={out}");
    assert!(out.contains("Doctor found no issues"), "out={out}");

    // undo list
    let (out, _, _) = f.run(&["undo", "--list"]);
    assert!(out.contains("Backups for"), "out={out}");

    // combine dry-run
    assert_ok(
        &f.run(&[
            "insert",
            "work/otp",
            "--password",
            "p",
            "--otp",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP",
        ]),
        "insert otp",
    );
    let (out, _, _) = f.run(&[
        "combine",
        "work/otp",
        "work/moved",
        "--dry-run",
        "--on-conflict",
        "keep",
    ]);
    assert!(out.contains("Combine plan:"), "out={out}");
    assert!(out.contains("field/otp"), "out={out}");

    // history (no entries)
    let (out, _, _) = f.run(&["history", "work/github"]);
    assert!(out.contains("No history entries."), "out={out}");

    // profile selector
    let (out, _, _) = f.run(&["ls", "@other", "--flat"]);
    assert!(out.trim().is_empty(), "out={out}");
    let (_, err, code) = f.run(&["doctor", "@other"]);
    assert_eq!(code, 1);
    assert!(err.contains("does not accept @db"), "err={err}");

    // completion
    let (out, _, _) = f.run(&["completion", "bash"]);
    assert!(out.contains("_kpass"), "out={out}");
    let (out, _, _) = f.run(&["__complete", "profiles", "", "", ""]);
    assert!(out.contains("main"), "out={out}");
    let (out, _, _) = f.run(&["__complete", "entries", "", "", "work"]);
    assert!(out.contains("work/github"), "out={out}");

    // merge a second database
    let source = f.home.join("source.kdbx");
    kpass::db::create(source.to_str().unwrap(), "pw", "").unwrap();
    {
        let mut database =
            kpass::db::DB::open_simple(source.to_str().unwrap(), "", "", "pw").unwrap();
        let root = database.root_group_id();
        database.create_entry(root, "merged", "u", "p", "", "", "");
        database.save().unwrap();
    }
    let pw_file = f.home.join("pw");
    let (out, err, code) = f.run(&[
        "merge",
        source.to_str().unwrap(),
        "--source-password-file",
        pw_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Imported: 1"), "out={out}");
    let (out, _, _) = f.run(&["get", "merged", "--field", "username"]);
    assert_eq!(out.trim(), "u");
}

fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn extended_workflow() {
    let f = Fixture::new();

    // fake clipboard tool
    let bin = f.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let clip_file = f.home.join("clipboard.txt");
    let xclip = bin.join("xclip");
    std::fs::write(
        &xclip,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"-o\" ]; then cat '{}'; else cat > '{}'; fi\n",
            clip_file.display(),
            clip_file.display()
        ),
    )
    .unwrap();
    make_executable(&xclip);
    std::env::set_var(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    std::env::remove_var("WAYLAND_DISPLAY");

    // fake fzf: select the first line
    let fzf = bin.join("fzf");
    std::fs::write(
        &fzf,
        "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' \"$line\"\n",
    )
    .unwrap();
    make_executable(&fzf);

    // fake gpg: print the file named by the last argument
    let gpg = bin.join("fakegpg");
    std::fs::write(&gpg, "#!/bin/sh\nfor last; do :; done\ncat \"$last\"\n").unwrap();
    make_executable(&gpg);

    // create some content
    assert_ok(
        &f.run(&[
            "insert",
            "work/github",
            "-u",
            "alice",
            "--password",
            "s3cret",
            "--url",
            "https://x",
            "--notes",
            "note",
            "--tags",
            "development",
        ]),
        "insert github",
    );
    assert_ok(
        &f.run(&[
            "insert",
            "work/moved",
            "-u",
            "bob",
            "--password",
            "password",
            "--otp",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP",
        ]),
        "insert moved",
    );

    // generate
    let (_, err, code) = f.run(&["generate", "work/moved"]);
    assert_eq!(code, 1);
    assert!(err.contains("Entry already exists"), "err={err}");
    let (out, err, code) = f.run(&["generate", "work/moved", "-f", "-L", "20"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("work/moved"), "out={out}");
    assert!(out.contains("Strength:"), "out={out}");
    let (out, _, code) = f.run(&["generate", "work/brandnew", "--password"]);
    assert_eq!(code, 1, "password flag without value must fail");
    let _ = out;
    let (out, err, code) = f.run(&["generate", "work/brandnew", "-L", "16"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("work/brandnew"), "out={out}");
    let (out, err, code) = f.run(&["generate", "--all", "--tag", "development", "-y"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("work/github"), "out={out}");

    // edit via flags
    assert_ok(
        &f.run(&[
            "edit",
            "work/github",
            "-u",
            "newuser",
            "--field",
            "team=red",
            "--tags",
            "prod",
        ]),
        "edit flags",
    );
    let (out, _, _) = f.run(&["get", "work/github", "--field", "username"]);
    assert_eq!(out.trim(), "newuser");
    let (out, _, _) = f.run(&["get", "work/github", "--json"]);
    assert!(out.contains("\"team\": \"red\""), "out={out}");
    assert_ok(
        &f.run(&["edit", "work/github", "--clear", "notes"]),
        "edit clear",
    );
    let (out, _, _) = f.run(&["get", "work/github", "--json"]);
    assert!(out.contains("\"notes\": \"\""), "out={out}");

    // edit via editor script
    let editor = bin.join("fakeeditor");
    std::fs::write(
        &editor,
        "#!/bin/sh\nsed -i 's/^username: .*/username: fromeditor/' \"$1\"\n",
    )
    .unwrap();
    make_executable(&editor);
    assert_ok(
        &f.run(&["edit", "work/github", "--editor", editor.to_str().unwrap()]),
        "edit editor",
    );
    let (out, _, _) = f.run(&["get", "work/github", "--field", "username"]);
    assert_eq!(out.trim(), "fromeditor");

    // copy to fake clipboard
    let (out, err, code) = f.run(&["copy", "work/github", "0"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Copied"), "out={out}");
    // password was regenerated by --all, so compare against get output
    let (pw, _, _) = f.run(&["get", "work/github", "--field", "password"]);
    assert_eq!(std::fs::read_to_string(&clip_file).unwrap(), pw.trim());

    // pick uses fake fzf
    let (out, err, code) = f.run(&["pick", "work", "--action", "get", "--field", "password"]);
    assert_eq!(code, 0, "err={err}");
    assert!(!out.trim().is_empty(), "out={out}");

    // tag filters and search
    let (out, _, _) = f.run(&["ls", "--tag", "prod", "--flat"]);
    assert!(out.contains("work/github"), "out={out}");
    let (out, _, _) = f.run(&["ls", "--tag-any", "nope,prod", "--flat"]);
    assert!(out.contains("work/github"), "out={out}");
    let (out, _, _) = f.run(&["search", "GITHUB", "-o", "flat"]);
    assert!(out.contains("work/github"), "out={out}");

    // combine applies OTP from src to dst
    let (out, err, code) = f.run(&[
        "combine",
        "work/otpseed",
        "work/github",
        "--on-conflict",
        "keep",
        "-f",
        "--dry-run",
    ]);
    assert_eq!(code, 1, "missing entry should fail: {out} {err}");
    assert_ok(
        &f.run(&[
            "insert",
            "work/otpseed",
            "--password",
            "p",
            "--otp",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP",
        ]),
        "insert otpseed",
    );
    let (_, err, code) = f.run(&[
        "combine",
        "work/otpseed",
        "work/github",
        "--on-conflict",
        "keep",
        "-f",
    ]);
    assert_eq!(code, 0, "err={err}");
    let (out, _, _) = f.run(&["get", "work/github", "--json"]);
    assert!(out.contains("\"has_otp\": true"), "out={out}");
    assert!(out.contains("otpauth://"), "out={out}");

    // history: seed a version and exercise list/diff/restore
    {
        let mut database =
            kpass::db::DB::open_simple(f.db.to_str().unwrap(), "", "", "pw").unwrap();
        let handle = database.resolve_entry("work/github").unwrap();
        let mut version: kpass::db::Entry = (*database.entry(handle.id).unwrap()).clone();
        version.set_protected("Password", "older-pass");
        if let Some(mut entry) = database.entry_mut(handle.id) {
            entry
                .history
                .get_or_insert_with(Default::default)
                .add_entry(version);
        }
        database.save().unwrap();
    }
    let (out, _, _) = f.run(&["history", "work/github"]);
    assert!(out.contains("#0"), "out={out}");
    assert!(out.contains("1 version(s)"), "out={out}");
    let (out, _, _) = f.run(&["history", "work/github", "--diff"]);
    assert!(out.contains("Diff vs"), "out={out}");
    let (out, err, code) = f.run(&["history", "work/github", "--restore", "0"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Restored version"), "out={out}");
    let (out, _, _) = f.run(&["get", "work/github", "--field", "password"]);
    assert_eq!(out.trim(), "older-pass");

    // import-pass with fake gpg
    let store = f.home.join("pass-store");
    std::fs::create_dir_all(store.join("web")).unwrap();
    std::fs::create_dir_all(store.join(".hidden")).unwrap();
    std::fs::write(store.join(".gpg-id"), "abc").unwrap();
    std::fs::write(store.join(".hidden/skip.gpg"), "x").unwrap();
    std::fs::write(
        store.join("web/site.gpg"),
        "pass123\nusername: bob\nurl: https://site\nnotes line\n",
    )
    .unwrap();
    let (out, err, code) = f.run(&[
        "import-pass",
        store.to_str().unwrap(),
        "--gpg-binary",
        gpg.to_str().unwrap(),
        "-f",
    ]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Created: 1"), "out={out}");
    let (out, _, _) = f.run(&["get", "web/site", "--field", "username"]);
    assert_eq!(out.trim(), "bob");
    let (out, _, _) = f.run(&["get", "web/site", "--json"]);
    assert!(out.contains("notes line"), "out={out}");
    assert!(!out.contains("skip"), "hidden dir must be skipped: {out}");

    // audit flags weak/reused
    let (out, _, _) = f.run(&["audit", "--json"]);
    assert!(out.contains("weak_password"), "out={out}");

    // db profile management
    let pw = f.home.join("pw");
    let other = f.home.join("other.kdbx");
    let (out, err, code) = f.run(&[
        "db",
        "add",
        "extra",
        other.to_str().unwrap(),
        "--password-file",
        pw.to_str().unwrap(),
        "--default",
    ]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Added database profile extra"), "out={out}");
    let (out, _, _) = f.run(&["db", "ls"]);
    assert!(out.contains("extra"), "out={out}");
    assert!(out.contains("Default: extra"), "out={out}");
    let (out, _, _) = f.run(&["db", "default", "main"]);
    assert!(out.contains("Default database profile is now"), "out={out}");
    let (out, err, code) = f.run(&["db", "rm", "extra"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Removed database profile"), "out={out}");
    let (out, _, _) = f.run(&["db", "ls", "--json"]);
    assert!(out.contains("\"default\": \"main\""), "out={out}");

    // doctor JSON
    let (out, _, _) = f.run(&["doctor", "--json"]);
    assert!(out.contains("\"profiles\""), "out={out}");
    assert!(out.contains("\"issues_count\": 0"), "out={out}");

    // keyring status must not crash without a backend
    let (out, _, code) = f.run(&["keyring", "status", "--json"]);
    assert_eq!(code, 0);
    assert!(out.contains("\"database\""), "out={out}");

    // remove with auto-yes also cleans up the now-empty group
    assert_ok(&f.run(&["mkdir", "rmtest"]), "mkdir rmtest");
    assert_ok(
        &f.run(&["insert", "rmtest/e", "--password", "p"]),
        "insert rmtest",
    );
    let (out, err, code) = f.run(&["remove", "rmtest/e", "-y"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Deleted 1 entry."), "out={out}");
    let (out, _, _) = f.run(&["ls", "--groups"]);
    assert!(
        !out.contains("rmtest"),
        "empty group should be removed: {out}"
    );

    // session cache: a profile without password_file unlocks from the cache
    let cached_config = f.home.join("cached.toml");
    std::fs::write(
        &cached_config,
        format!(
            "default = \"cached\"\n[databases.cached]\ndatabase = \"{}\"\n",
            f.db.display()
        ),
    )
    .unwrap();
    kpass::cache::store(f.db.to_str().unwrap(), "", "pw", 60).unwrap();
    let (_, err, code) = f.run_config(&cached_config, &["ls", "--flat"]);
    assert_eq!(code, 0, "cached open failed: {err}");
    let _ = kpass::cache::clear(f.db.to_str().unwrap(), "");

    // undo: list, prune, restore
    let (out, _, _) = f.run(&["undo", "--list"]);
    assert!(out.contains("Total:"), "out={out}");
    let (out, err, code) = f.run(&["undo", "--prune", "1", "-f"]);
    assert_eq!(code, 0, "err={err}");
    assert!(out.contains("Deleted"), "out={out}");
    let (_, err, code) = f.run(&["undo", "--index", "0", "-f"]);
    assert_eq!(code, 0, "err={err}");
}
