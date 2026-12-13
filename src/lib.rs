//! kpass — another CLI for KeePass.
pub mod cache;
pub mod cli;
pub mod clip;
pub mod color;
pub mod config;
pub mod db;
pub mod editor;
pub mod keyring;
pub mod otp;
pub mod picker;
pub mod pwgen;
pub mod runtimex;
pub mod tree;

/// Version string in the shape the Go implementation printed:
/// `kpass <version> <os>/<arch>`.
pub fn version_line() -> String {
    let version = option_env!("KPASS_VERSION").unwrap_or("dev");
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("kpass {version} {os}/{arch}")
}
