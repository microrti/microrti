//! End-to-end: the authorization state (with passwords per federation execution) and the diagnosis of
//! joins: a password refused, a download of a FOM module that keeps a join waiting, a missing federation.

use crate::common;

use std::net::TcpListener;
use std::time::Duration;

use common::admin;
use common::{Connect, WAIT};
use microrti::TransportKind;
use microrti_client::{ExceptionKind, FomModule};

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

#[test]
fn authorization_and_the_diagnosis_of_a_refused_join() {
    let (rti, api) = admin::start(|settings| {
        let authorization = &mut settings.engine.authorization;
        authorization.enabled = true;
        authorization.password = "global-secret".to_owned();
        authorization.federation_passwords.insert("Lunch".to_owned(), "lunch-secret".to_owned());
    });
    let state = api.get("/v1/server/authorization").data();
    assert_eq!(
        state,
        serde_json::json!({ "enabled": true, "authorizer": "HLAauthorizer", "federations_with_own_password": ["Lunch"] })
    );
    let rows = api.get("/v1/server/settings").data()["settings"].clone();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "authorization.federation_passwords")
        .unwrap()
        .clone();
    assert_eq!(row["value"], serde_json::json!({ "map": { "entries": { "Lunch": "<redacted>" } } }));
    assert!(!rows.to_string().contains("secret"));

    let address = rti.address(TransportKind::Tcp);
    let owner = Connect::to(&address).password("lunch-secret").connect().unwrap();
    owner.rti.create_federation_execution("Lunch", &restaurant()).unwrap();
    let guest = Connect::to(&address).password("global-secret").connect().unwrap();
    let refused = guest.rti.join_federation_execution_with_name("Guest", "Diner", "Lunch").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::Unauthorized);

    let report = api.send("POST", "/v1/federations/Lunch/diagnose-join", &[], None).data()["report"].clone();
    assert_eq!(
        (report["federation_exists"].as_bool(), report["joined_federates"].as_u64()),
        (Some(true), Some(0))
    );
    assert_eq!(report["authorization"]["federation_has_own_password"], true);
    assert_eq!(report.get("save_in_progress"), None, "no save: absent");
    let last = &report["recent_join_exceptions"][0];
    assert_eq!(last["details"]["service_exception"]["exception"], "Unauthorized");
    let findings = report["findings"].to_string();
    assert!(findings.contains("password of its own") && findings.contains("Unauthorized"), "{findings}");
    let event = admin::wait_for_event(&api, "kind=diagnostic_report", |_| true);
    assert_eq!(event["federation"], "Lunch");
    assert_eq!(event["details"]["diagnostic_report"]["report"], report);

    let missing = api.send("POST", "/v1/federations/Nope/diagnose-join", &[], None).data()["report"].clone();
    assert_eq!(missing["federation_exists"], false);
    assert!(missing["findings"][0].as_str().unwrap().contains("does not exist"));
    owner.rti.destroy_federation_execution("Lunch").unwrap();
    owner.disconnect();
    guest.disconnect();
    rti.shutdown();
}

#[test]
fn a_join_waiting_for_its_fom_modules_shows_in_the_diagnosis() {
    // A server of FOM modules that accepts the connection and never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/Slow.xml", silent.local_addr().unwrap());
    let (rti, api) = admin::start(|settings| settings.fom_url_timeout = Duration::from_secs(3));
    let address = rti.address(TransportKind::Tcp);
    let owner = common::Federate::connect(&address);
    owner.rti.create_federation_execution("Lunch", &restaurant()).unwrap();
    let joining = std::thread::spawn(move || {
        let guest = common::Federate::connect(&address);
        let outcome = guest.rti.join_federation_execution_with_name_and_modules(
            "Guest",
            "Diner",
            "Lunch",
            &[FomModule::url(url)],
        );
        (guest, outcome.map(|_| ()))
    });
    let deadline = std::time::Instant::now() + WAIT;
    let report = loop {
        let report =
            api.send("POST", "/v1/federations/Lunch/diagnose-join", &[], None).data()["report"].clone();
        if !report["reading_fom_urls"].as_array().unwrap().is_empty() {
            break report;
        }
        assert!(std::time::Instant::now() < deadline, "the reading never showed: {report}");
        std::thread::sleep(Duration::from_millis(50));
    };
    let reading = &report["reading_fom_urls"][0];
    assert_eq!(reading["service"], "JoinFederationExecution");
    assert!(reading["urls"][0].as_str().unwrap().ends_with("/Slow.xml"));
    assert!(reading["elapsed_seconds"].is_number() && reading["session"].as_str().unwrap().len() == 16);
    assert!(report["findings"].to_string().contains("reading FOM modules named by URL"));
    let (guest, outcome) = joining.join().unwrap();
    assert!(outcome.is_err(), "the module never came");
    let after = api.send("POST", "/v1/federations/Lunch/diagnose-join", &[], None).data()["report"].clone();
    assert!(after["reading_fom_urls"].as_array().unwrap().is_empty(), "the reading is over");
    drop(silent);
    guest.disconnect();
    owner.rti.destroy_federation_execution("Lunch").unwrap();
    owner.disconnect();
    rti.shutdown();
}
