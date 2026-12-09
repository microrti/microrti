//! Tells the administration API what it was built for (`GET /v1/server/environment`): the target triple
//! and the version of the compiler, and the commit when the release build names one.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=MICRORTI_COMMIT");
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_owned());
    println!("cargo:rustc-env=MICRORTI_TARGET={target}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    // `rustc 1.88.0 (6b00bc388 2025-06-23)`: the second word.
    if let Ok(output) = Command::new(rustc).arg("--version").output()
        && let Ok(text) = String::from_utf8(output.stdout)
        && let Some(version) = text.split_whitespace().nth(1)
    {
        println!("cargo:rustc-env=MICRORTI_RUSTC_VERSION={version}");
    }
    if let Ok(commit) = std::env::var("MICRORTI_COMMIT")
        && !commit.trim().is_empty()
    {
        println!("cargo:rustc-env=MICRORTI_COMMIT={}", commit.trim());
    }
}
