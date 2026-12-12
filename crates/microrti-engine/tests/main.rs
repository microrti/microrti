//! The integration tests of `microrti-engine`, built as one executable: each file of this directory is a
//! module of it, so a change compiles and links one program instead of one per file. The tests of one
//! file: `cargo test -p microrti-engine --test integration <file>::`.

mod common;
mod fuzz;
mod om;

mod admin;
mod advisories;
mod advisory_order;
mod audit_c10;
mod audit_c4;
mod audit_c4_b;
mod audit_c6;
mod audit_c6_b;
mod audit_c7;
mod audit_c7_b;
mod audit_c8;
mod audit_c9;
mod authorization;
mod connect;
mod convert;
mod coordination;
mod create;
mod ddm;
mod ddm_object;
mod declaration;
mod declaration_full;
mod directed;
mod fom_urls;
mod handles;
mod hostile_calls;
mod inspect;
mod join_resign;
mod meta;
mod mom;
mod mom_adjust;
mod mom_callback_outcome;
mod mom_federate;
mod mom_objects;
mod mom_service;
mod object;
mod object_full;
mod ownership;
mod routing;
mod scope;
mod stubs;
mod support;
mod time;
mod time_ddm;
mod transportation;
mod update_advisories;

/// The files of `tests/` with an executable of their own (see `Cargo.toml`).
const OWN_EXECUTABLE: &[&str] = &[];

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
