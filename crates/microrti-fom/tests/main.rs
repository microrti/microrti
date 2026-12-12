//! The integration tests of `microrti-fom`, built as one executable: each file of this directory is a
//! module of it, so a change compiles and links one program instead of one per file. The tests of one
//! file: `cargo test -p microrti-fom --test integration <file>::`.

mod common;
mod fuzz;

mod hostile;
mod mim;
mod omt_merge;
mod omt_tables;
mod parse;
mod rejection;
mod restaurant;
mod roundtrip;
mod user_mim;

/// The files of `tests/` with an executable of their own (see `Cargo.toml`).
const OWN_EXECUTABLE: &[&str] = &["markup"];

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
