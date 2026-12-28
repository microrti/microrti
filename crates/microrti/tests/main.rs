//! The integration tests of `microrti`, built as one executable: each file of this directory is a
//! module of it, so a change compiles and links one program instead of one per file. The tests of one
//! file: `cargo test -p microrti --test integration <file>::`.

mod common;

mod admin_access;
mod admin_actions;
mod admin_api;
mod admin_binary;
mod admin_diagnosis;
mod admin_engine;
mod admin_events;
mod admin_page;
mod admin_protojson;
mod admin_sessions;
mod admin_trace;
mod audit_c4;
mod audit_c6;
mod audit_c7;
mod audit_c8;
mod audit_c9;
mod binary;
mod close;
mod connect;
mod ends;
mod federates;
mod fom_urls;
mod key_exchange;
mod mom_adjust;
mod mom_reports;
mod mom_service;
mod reproducibility;
mod resilience;
mod saves;

/// The files of `tests/` with an executable of their own (see `Cargo.toml`).
const OWN_EXECUTABLE: &[&str] = &["hostile_wire"];

/// Cargo does not build the files of `tests/` on its own (`autotests = false`): a file missing from the
/// list above would never run.
#[test]
fn every_test_file_is_a_module_of_this_executable() {
    let declared = include_str!("main.rs");
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut checked = 0;
    for entry in std::fs::read_dir(&directory).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let Some(module) = file.strip_suffix(".rs") else { continue };
        if module == "main" || OWN_EXECUTABLE.contains(&module) {
            continue;
        }
        let line = format!("mod {module};");
        assert!(declared.lines().any(|l| l.trim() == line), "tests/{file} is not a module of tests/main.rs");
        checked += 1;
    }
    assert!(checked > 0, "no test file in {}", directory.display());
}
