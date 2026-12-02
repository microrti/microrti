//! Which FOM modules and MIMs named by URL (12.13.3.3 a) 1)) the RTI reads on its host: the policy a host
//! sets with `Rti::set_fom_url_policy`, as Create Federation Execution (4.5, FOM modules and MIM) and Join
//! Federation Execution (4.11) apply it. The whole matrix of the directory policy (relative paths, `..`,
//! symbolic links, file states) runs against the server in `crates/microrti/tests/fom_urls.rs`.

mod common;

use common::*;
use microrti_engine::FomUrlPolicy;

fn repository_file(relative: &str) -> String {
    format!("{}/../../{relative}", env!("CARGO_MANIFEST_DIR"))
}

fn create(name: &str, module: proto::FomModule) -> proto::CreateFederationExecutionRequest {
    proto::CreateFederationExecutionRequest { federation_name: name.into(), fom_module: Some(module) }
}

fn create_with_mim(
    name: &str,
    module: proto::FomModule,
    mim: proto::FomModule,
) -> proto::CreateFederationExecutionWithMimRequest {
    proto::CreateFederationExecutionWithMimRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set([module])),
        mim_module: Some(mim),
    }
}

fn join_with(federation: &str, module: proto::FomModule) -> proto::JoinFederationExecutionWithModulesRequest {
    proto::JoinFederationExecutionWithModulesRequest {
        federate_type: "test".into(),
        federation_name: federation.into(),
        additional_fom_modules: Some(module_set([module])),
    }
}

fn refusal(role: &str, url: &str) -> String {
    format!("could not open {role} '{url}': {}", FomUrlPolicy::REFUSAL)
}

#[test]
fn a_new_rti_reads_every_path_until_its_host_refuses_them() {
    let rti = TestRti::new();
    assert!(rti.with_rti(|rti| rti.fom_url_policy().is_unrestricted()), "the default of the engine");
    let conn = rti.connect();
    let restaurant = repository_file("fom/RestaurantFOMmodule-2025.xml");
    let mim = repository_file("fom/HLAstandardMIM-2025.xml");
    conn.call_ok(create("Open", url_module(&restaurant)));
    conn.call_ok(create_with_mim("OpenMim", url_module(&restaurant), url_module(&mim)));

    rti.with_rti(|rti| rti.set_fom_url_policy(FomUrlPolicy::refused()));
    let e = conn.expect_exception(create("Closed", url_module(&restaurant)), ExceptionKind::CouldNotOpenFOM);
    assert_eq!(e.message, refusal("FOM module", &restaurant));
    let e = conn.expect_exception(
        create_with_mim("Closed", restaurant_module(), url_module(&mim)),
        ExceptionKind::CouldNotOpenMIM,
    );
    assert_eq!(e.message, refusal("MIM", &mim));
    let guest = rti.connect();
    let e =
        guest.expect_exception(join_with("Open", url_module(&restaurant)), ExceptionKind::CouldNotOpenFOM);
    assert_eq!(e.message, refusal("FOM module", &restaurant));
    // The same module sent by content is not concerned.
    conn.call_ok(create("Content", restaurant_module()));
    guest.call_ok(join_with("Open", restaurant_module()));
}

#[test]
fn a_directory_policy_reads_the_files_of_its_directory_only() {
    let rti = TestRti::new();
    let directory = FomUrlPolicy::directory(repository_file("fom")).expect("the fom directory");
    rti.with_rti(|rti| rti.set_fom_url_policy(directory));
    let conn = rti.connect();
    // Relative to the directory, for the FOM modules and the MIM.
    conn.call_ok(create("Relative", url_module("RestaurantFOMmodule-2025.xml")));
    conn.call_ok(create_with_mim(
        "RelativeMim",
        url_module("RestaurantFOMmodule-2025.xml"),
        url_module("HLAstandardMIM-2025.xml"),
    ));
    let guest = rti.connect();
    guest.call_ok(join_with("Relative", url_module("file:RestaurantExtensionFOMmodule-2025.xml")));
    // A file of the repository outside the directory, valid FOM module or not.
    for url in ["../crates/microrti-engine/tests/data/VehicleFOM.xml", "../Cargo.toml"] {
        let e = conn.expect_exception(create("Outside", url_module(url)), ExceptionKind::CouldNotOpenFOM);
        assert_eq!(e.message, refusal("FOM module", url));
    }
    let e = conn.expect_exception(
        create_with_mim("Outside", restaurant_module(), url_module("../fom/HLAstandardMIM-2025.xml")),
        ExceptionKind::CouldNotOpenMIM,
    );
    assert_eq!(e.message, refusal("MIM", "../fom/HLAstandardMIM-2025.xml"));
    // The directory itself is no module: refused like a path outside, where an RTI that reads every
    // path answers that it is not a regular file.
    let directory = std::fs::canonicalize(repository_file("fom")).unwrap().display().to_string();
    for url in [".", directory.as_str()] {
        let e = conn.expect_exception(create("Directory", url_module(url)), ExceptionKind::CouldNotOpenFOM);
        assert_eq!(e.message, refusal("FOM module", url));
    }
    rti.with_rti(|rti| rti.set_fom_url_policy(FomUrlPolicy::unrestricted()));
    let e =
        conn.expect_exception(create("Directory", url_module(&directory)), ExceptionKind::ErrorReadingFOM);
    assert!(e.message.ends_with("not a regular file"), "{}", e.message);
}
