# kpass

[![CI](https://github.com/irasikhin/kpass/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/irasikhin/kpass/actions/workflows/ci.yml?query=branch%3Amain)
[![Rust](https://img.shields.io/badge/Rust-1.85+-000000?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Another CLI for [KeePass](https://keepass.info/), built vibe-coding style:
human designs, AI drives.

> ⚠️ **Pre-1.0.** CLI flags, config schema and on-disk layout may change
> between minor versions until 1.0. Always back up your `.kdbx` file before
> destructive operations.

> Vibe-coded by Claude Opus, DeepSeek, and GPT.

KDBX 3.1 and 4 files are read; databases are written as KDBX 4. A KDBX 3.1
file is upgraded on its first save (a timestamped `.bak` is written first).

## Install

```bash
nix profile install github:irasikhin/kpass   # Nix (bundles fzf, xclip, wl-clipboard)
cargo install --path .                       # Cargo
```

Or grab a [pre-built binary](https://github.com/irasikhin/kpass/releases).
Outside Nix, install `fzf` (picker) and `xclip`/`wl-clipboard` (clipboard)
yourself if you want those features.

## Quick start

```bash
kpass init                       # one-time: create a database + config
kpass insert work/github         # add an entry
kpass ls                         # tree view
kpass get work/github            # show fields
kpass copy work/github -F otp    # copy OTP to clipboard
kpass search gh                  # fuzzy search by name, path, or field
kpass keyring set                # stash the master password in the OS keyring
```

Use `@profile` to address a non-default database: `kpass ls @personal`.

## Config

`~/.config/kpass/config.toml`:

```toml
default = "work"

[databases.work]
database = "~/keepass/work.kdbx"
```

`kpass init` writes this for you. The full schema — every per-profile
key, environment variable, and global flag that can override config,
plus worked examples (chained passwords, key files, backup retention) —
is in [docs/CONFIG.md](./docs/CONFIG.md). `kpass db add NAME PATH` /
`kpass db remove NAME` / `kpass db default NAME` edit profiles from the
command line.

Set `use_keyring = true` (or run `kpass keyring set`) to store the master
password in the OS keyring — gnome-keyring / Secret Service, macOS Keychain,
or Windows Credential Manager — instead of the plaintext session cache.

## Docs

- `kpass --help` — full command list and global flags
- `kpass <cmd> --help` — per-command options and examples
- [docs/CONFIG.md](./docs/CONFIG.md) — full config reference (TOML keys, env vars, examples)
- [SECURITY.md](./SECURITY.md) — vulnerability reporting and secret-handling notes
- [CHANGELOG.md](./CHANGELOG.md) — what's in this release
- [CONTRIBUTING.md](./CONTRIBUTING.md) — development setup, conventions, releases

## Testing

```bash
cargo test --all-targets                # unit + integration tests
cargo fmt --all -- --check              # formatting
cargo clippy --all-targets -- -D warnings
cargo build --release                   # optimized binary at target/release/kpass
```

## License

MIT — see [LICENSE](./LICENSE).
