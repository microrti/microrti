//! End-to-end: the administration API of a real server on ports chosen by the system: the server
//! resources, the envelope, the settings with their sources, the actions the host carries out, the OpenAPI
//! document against the routes, the coded errors, HTTPS.

use crate::common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use common::admin::{self, Api};
use common::{Federate, TempFile, TestRti, WAIT};
use microrti::{
    AdminListen, AdminToken, LogControl, Rid, RidAdmin, RtiServer, ServerError, ServerSettings, TransportKind,
};
use microrti_client::{FomModule, ResignAction};
use serde_json::Value;

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

#[test]
fn the_api_is_off_without_an_admin_table() {
    let rti = TestRti::start();
    assert_eq!(rti.server().admin_listener(), None);
    assert_eq!(rti.server().admin_endpoint(), None);
    assert_eq!(rti.server().listeners().len(), 4, "only the Federate Protocol listeners");
    rti.shutdown();
}

/// A second server does not start when its administration API would share the port of another server,
/// on the same address or on one that overlaps it (Windows and macOS let two sockets listen so, each taking
/// part of the requests); once the first server is gone, the port is free.
#[test]
fn a_port_whose_administration_api_another_server_serves_is_refused() {
    let settings = |ip: Ipv4Addr, port: u16| {
        let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
        settings.admin.listen = Some(AdminListen { address: (ip, port).into(), https: false });
        settings.admin.admin_token = Some(AdminToken::new(admin::TOKEN).unwrap());
        settings
    };
    let (any, loopback) = (Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST);
    for (first, second) in [(any, loopback), (loopback, any), (loopback, loopback)] {
        let server = RtiServer::start(settings(first, 0)).unwrap();
        let port = server.admin_listener().unwrap().address.port();
        match RtiServer::start(settings(second, port)) {
            Err(ServerError::Admin(text)) => {
                assert!(text.contains(&format!("cannot listen on http://{second}:{port}")), "{text}");
            }
            other => panic!("{second} shares the port of {first}: {other:?}"),
        }
        // The first one still serves its API.
        let api = Api::new(&server.admin_endpoint().unwrap()).token(admin::TOKEN);
        assert_eq!(api.get("/v1/server").status, 200);
        server.shutdown();
        let again = RtiServer::start(settings(second, port)).expect("the port is free again");
        again.shutdown();
    }
}

#[test]
fn the_server_resource_tells_listeners_counts_totals_and_revision() {
    let (rti, api) = admin::start(|settings| settings.name = "Kitchen".to_owned());
    assert_eq!(api.get("/healthz").json(), serde_json::json!({ "status": "ok" }));
    let first = api.get("/v1/server");
    let server = first.data();
    assert_eq!(server["name"], "Kitchen");
    assert_eq!(server["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(server["license"], "Apache-2.0");
    assert_eq!(server["log_level"], "info", "the level of the settings: no log control is given");
    assert_eq!(
        server["authorization"],
        serde_json::json!({ "enabled": false, "authorizer": "HLAauthorizer" })
    );
    assert!(server["started_at"].as_str().unwrap().ends_with('Z'));
    assert!(server["uptime_seconds"].as_f64().unwrap() >= 0.0);
    let listeners = server["listeners"].as_array().unwrap();
    let transports: Vec<&str> =
        listeners.iter().map(|listener| listener["transport"].as_str().unwrap()).collect();
    assert_eq!(transports, ["tcp", "tls", "ws", "wss", "admin"]);
    assert_eq!(listeners[4]["endpoint"], rti.server().admin_endpoint().unwrap());
    assert_eq!(listeners[0]["endpoint"], rti.address(TransportKind::Tcp));
    assert_eq!(
        server["counts"],
        serde_json::json!({ "sessions": 0, "connected": 0, "federates": 0, "federations": 0 })
    );

    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    federate.rti.create_federation_execution("Lunch", &restaurant()).unwrap();
    federate.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
    let second = api.get("/v1/server");
    let server = second.data();
    assert_eq!(
        server["counts"],
        serde_json::json!({ "sessions": 1, "connected": 1, "federates": 1, "federations": 1 })
    );
    // Integers of 64 bits are strings of decimal digits.
    assert_eq!(server["totals"]["sessions_opened"], "1");
    // Connect, Create and Join at least.
    assert!(admin::uint64(&server["totals"]["calls"]).unwrap() >= 3, "{server}");
    let revision = |reply: &common::admin::Reply| admin::uint64(&reply.json()["revision"]).unwrap();
    assert!(revision(&second) > revision(&first), "every engine call counts in the revision");
    federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    federate.disconnect();
    rti.shutdown();
}

#[test]
fn settings_show_every_value_with_its_source_and_never_a_secret() {
    let token = TempFile::new("settings-admin.token", "settings-token-secret\n");
    let rid = TempFile::new(
        "settings.toml",
        "name = \"Restaurant RTI\"\nrti_timeout_purge = 90\n[[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:0\"\n\
         [authorization]\nenabled = true\npassword = \"settings-password-secret\"\n\
         [admin]\nlisten = \"127.0.0.1:0\"\n",
    );
    let overrides = Rid {
        rti_timeout_heart: Some(45.0),
        admin: RidAdmin { admin_token_file: Some(token.path.clone()), ..RidAdmin::default() },
        ..Rid::default()
    };
    let settings = ServerSettings::load(Some(&rid.path), overrides).unwrap();
    let server = RtiServer::start(settings).unwrap();
    let api = Api::new(&server.admin_endpoint().unwrap()).token("settings-token-secret");
    let reply = api.get("/v1/server/settings");
    assert!(
        !reply.text.contains("settings-password-secret") && !reply.text.contains("settings-token-secret")
    );
    let data = reply.data();
    assert_eq!(data["rid_file"], rid.path_text());
    let rows = data["settings"].as_array().unwrap();
    let row =
        |key: &str| rows.iter().find(|row| row["key"] == key).unwrap_or_else(|| panic!("no {key}")).clone();
    // `value` is a SettingValue, absent when the setting has none.
    let expect = |key: &str, value: Option<Value>, source: &str| {
        let found = row(key);
        assert_eq!(
            (found.get("value").cloned(), found["source"].as_str().unwrap()),
            (value, source),
            "{key}"
        );
    };
    let value = |value: Value| Some(value);
    expect("name", value(serde_json::json!({ "text": "Restaurant RTI" })), "rid");
    expect("rti_timeout_purge", value(serde_json::json!({ "number": 90.0 })), "rid");
    expect("rti_timeout_heart", value(serde_json::json!({ "number": 45.0 })), "command_line");
    expect("max_message_size", value(serde_json::json!({ "integer": "67108864" })), "default");
    expect("authorization.enabled", value(serde_json::json!({ "flag": true })), "rid");
    expect("authorization.password", value(serde_json::json!({ "text": "<redacted>" })), "rid");
    expect("admin.admin_token", value(serde_json::json!({ "text": "<redacted>" })), "command_line");
    expect("admin.reader_token", None, "default");
    expect("admin.listen", value(serde_json::json!({ "text": "http://127.0.0.1:0" })), "rid");
    expect("listener", value(serde_json::json!({ "texts": { "items": ["tcp://127.0.0.1:0"] } })), "rid");
    let changeable: Vec<&Value> = rows.iter().filter(|row| row["runtime_changeable"] == true).collect();
    assert_eq!(changeable.len(), 1);
    assert_eq!(changeable[0]["key"], "log_level");
    assert!(rows.len() >= 29, "one row per setting: {}", rows.len());
    server.shutdown();
}

#[test]
fn the_environment_describes_host_process_and_build() {
    let (rti, api) = admin::start(|_| {});
    let environment = api.get("/v1/server/environment").data();
    assert_eq!(environment["host"]["os"], std::env::consts::OS);
    assert_eq!(environment["host"]["arch"], std::env::consts::ARCH);
    assert!(environment["host"]["cpus"].as_u64().unwrap() >= 1);
    assert!(!environment["host"]["name"].as_str().unwrap().is_empty());
    assert!(environment["host"]["addresses"].is_array());
    assert_eq!(environment["process"]["pid"], std::process::id(), "the server runs in this process");
    assert!(environment["build"]["target"].as_str().unwrap().contains(std::env::consts::ARCH));
    assert!(environment.get("environment").is_none() && environment["process"].get("environment").is_none());
    rti.shutdown();
}

/// A log control that records what it was given and refuses `refuse`.
struct RecordingControl(Mutex<String>);

impl LogControl for RecordingControl {
    fn filter(&self) -> String {
        self.0.lock().unwrap().clone()
    }

    fn set_filter(&self, filter: &str) -> Result<(), String> {
        if filter == "refuse" {
            return Err("not a filter".to_owned());
        }
        *self.0.lock().unwrap() = filter.to_owned();
        Ok(())
    }
}

#[test]
fn the_log_filter_is_changed_through_the_control_the_host_gives() {
    let (rti, api) = admin::start(|_| {});
    let body = r#"{"filter": "debug"}"#;
    let without = api.send("PUT", "/v1/server/log", &[], Some(body));
    assert_eq!((without.status, without.error()), (501, "not_implemented".to_owned()));

    let control = Arc::new(RecordingControl(Mutex::new("info".to_owned())));
    rti.server().set_log_control(Arc::clone(&control) as Arc<dyn LogControl>);
    let reply = api.send("PUT", "/v1/server/log", &[], Some(body));
    assert_eq!(reply.data(), serde_json::json!({ "filter": "debug" }));
    assert_eq!(control.filter(), "debug");
    assert_eq!(api.get("/v1/server").data()["log_level"], "debug");
    let rows = api.get("/v1/server/settings").data()["settings"].clone();
    let log_level = rows.as_array().unwrap().iter().find(|row| row["key"] == "log_level").unwrap().clone();
    assert_eq!(
        (log_level["value"]["text"].as_str(), log_level["source"].as_str()),
        (Some("debug"), Some("api"))
    );
    let changed = admin::wait_for_event(&api, "kind=log_filter_changed", |_| true);
    assert_eq!(changed["details"]["log_filter_changed"]["filter"], "debug");
    let action = admin::wait_for_event(&api, "kind=admin_action", |_| true);
    assert_eq!(
        action["details"],
        serde_json::json!({
            "admin_action": { "action": "set_log_filter", "target": "server", "role": "admin", "resigned": [] }
        })
    );
    assert_eq!(action["host"], "127.0.0.1", "where the administrator calls from");
    // The server is no federation, federate or session: none is written.
    assert_eq!([action.get("federation"), action.get("federate"), action.get("session")], [None, None, None]);

    for (wrong, code) in [
        (r#"{"filter": "refuse"}"#, "invalid_parameter"),
        (r#"{"filter": ""}"#, "invalid_parameter"),
        (r#"{"level": "debug"}"#, "bad_request"),
        ("not json", "bad_request"),
        ("", "bad_request"),
    ] {
        let reply = api.send("PUT", "/v1/server/log", &[], Some(wrong));
        assert_eq!((reply.status, reply.error()), (400, code.to_owned()), "{wrong}");
    }
    assert_eq!(control.filter(), "debug", "a refused filter changes nothing");
    rti.shutdown();
}

#[test]
fn a_shutdown_is_asked_of_the_host() {
    let (rti, api) = admin::start(|_| {});
    let without = api.send("POST", "/v1/server/shutdown", &[], None);
    assert_eq!((without.status, without.error()), (501, "not_implemented".to_owned()));

    let (asked, requests) = mpsc::channel();
    let asked = Mutex::new(asked);
    rti.server().on_stop_request(move |grace| {
        let _ = asked.lock().unwrap().send(grace);
    });
    for wrong in [r#"{"grace_seconds": -1}"#, r#"{"grace_seconds": 4000}"#, r#"{"grace": 1}"#] {
        let reply = api.send("POST", "/v1/server/shutdown", &[], Some(wrong));
        assert_eq!(reply.status, 400, "{wrong}: {}", reply.text);
    }
    assert!(requests.try_recv().is_err(), "a refused request asks nothing");
    let reply = api.send("POST", "/v1/server/shutdown", &[], Some(r#"{"grace_seconds": 1.5}"#));
    assert_eq!(reply.status, 202, "{}", reply.text);
    assert_eq!(reply.json()["data"], serde_json::json!({ "shutting_down": true }));
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), Duration::from_millis(1500));
    let action = admin::wait_for_event(&api, "kind=admin_action", |_| true);
    assert_eq!(action["details"]["admin_action"]["action"], "shutdown");
    assert_eq!(action["details"]["admin_action"]["grace_seconds"], 1.5);
    // Without a body, no grace period.
    assert_eq!(api.send("POST", "/v1/server/shutdown", &[], None).status, 202);
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), Duration::ZERO);
    rti.shutdown();
}

/// Every operation of the contract (docs/ADMIN-API.md, written independently of the code).
const CONTRACT: [(&str, &str); 47] = [
    ("get", "/healthz"),
    ("get", "/v1/trace-rules"),
    ("post", "/v1/trace-rules"),
    ("delete", "/v1/trace-rules/{rule}"),
    ("get", "/v1/overview"),
    ("get", "/v1/caller"),
    ("post", "/v1/page/ticket"),
    ("post", "/v1/page/token"),
    ("delete", "/v1/page/token"),
    ("get", "/v1/server"),
    ("get", "/v1/server/settings"),
    ("get", "/v1/server/environment"),
    ("put", "/v1/server/log"),
    ("get", "/v1/server/authorization"),
    ("get", "/v1/server/dump"),
    ("post", "/v1/server/shutdown"),
    ("get", "/v1/events"),
    ("get", "/v1/events/{seq}"),
    ("get", "/v1/events/stream"),
    ("get", "/v1/sessions"),
    ("get", "/v1/sessions/{id}"),
    ("delete", "/v1/sessions/{id}"),
    ("get", "/v1/federations"),
    ("get", "/v1/federations/{federation}"),
    ("delete", "/v1/federations/{federation}"),
    ("get", "/v1/federations/{federation}/fom"),
    ("get", "/v1/federations/{federation}/fom/modules"),
    ("get", "/v1/federations/{federation}/fom/modules/{index}"),
    ("get", "/v1/federations/{federation}/time"),
    ("get", "/v1/federations/{federation}/sync-points"),
    ("get", "/v1/federations/{federation}/objects"),
    ("get", "/v1/federations/{federation}/objects/{object}"),
    ("get", "/v1/federations/{federation}/lost-federates"),
    ("post", "/v1/federations/{federation}/diagnose-join"),
    ("get", "/v1/federations/{federation}/traffic/stream"),
    ("get", "/v1/federations/{federation}/federates"),
    ("get", "/v1/federations/{federation}/federates/{federate}"),
    ("get", "/v1/federations/{federation}/federates/{federate}/declarations"),
    ("get", "/v1/federations/{federation}/federates/{federate}/ddm"),
    ("get", "/v1/federations/{federation}/federates/{federate}/known-objects"),
    ("get", "/v1/federations/{federation}/federates/{federate}/performance"),
    ("get", "/v1/federations/{federation}/federates/{federate}/exceptions"),
    ("get", "/v1/federations/{federation}/federates/{federate}/trace"),
    ("put", "/v1/federations/{federation}/federates/{federate}/trace"),
    ("get", "/v1/federations/{federation}/federates/{federate}/trace/stream"),
    ("post", "/v1/federations/{federation}/federates/{federate}/resign"),
    ("get", "/v1/openapi.json"),
];

#[test]
fn the_openapi_document_describes_every_route_of_the_router() {
    let (rti, api) = admin::start(|_| {});
    let document = api.get("/v1/openapi.json").json();
    assert_eq!(document["openapi"], "3.1.0");
    let paths = document["paths"].as_object().unwrap();
    let mut documented = Vec::new();
    for (path, methods) in paths {
        for (method, operation) in methods.as_object().unwrap() {
            documented.push((method.clone(), path.clone(), operation.clone()));
        }
    }
    // The contract and the document list the same operations.
    let mut contract: Vec<(String, String)> =
        CONTRACT.iter().map(|(method, path)| ((*method).to_owned(), (*path).to_owned())).collect();
    contract.sort();
    let mut listed: Vec<(String, String)> =
        documented.iter().map(|(method, path, _)| (method.clone(), path.clone())).collect();
    listed.sort();
    assert_eq!(listed, contract);

    // Every documented operation is routed and answers.
    for (method, path, operation) in &documented {
        let mut concrete = path
            .replace("{federation}", "Lunch")
            .replace("{federate}", "1")
            .replace("{object}", "1")
            .replace("{id}", "00000000000000ff")
            .replace("{seq}", "1")
            .replace("{rule}", "1")
            .replace("{index}", "0");
        if concrete.ends_with("/stream") {
            concrete.push_str("?max_seconds=0.1");
        }
        let reply = api.send(&method.to_ascii_uppercase(), &concrete, &[], None);
        assert!(reply.status != 405, "{method} {path} is not routed");
        assert!(reply.status != 404 || reply.error() != "not_found", "{method} {path} is not routed");
        // Every operation is served: it answers, at worst that the arguments name nothing (404 with the code of
        // what is missing), or that the program gives no log control or stop handler (501).
        assert!(reply.status < 500 || reply.error() == "not_implemented", "{method} {path}: {}", reply.text);
        if reply.status == 501 {
            assert!(["/v1/server/log", "/v1/server/shutdown"].contains(&path.as_str()), "{method} {path}");
        }
        // Reading needs the reader role, acting the admin role (a diagnosis only reads; the dump is for admins).
        let expected = match (method.as_str(), path.as_str()) {
            (_, "/healthz") | ("post", "/v1/page/token") => "none",
            (_, "/v1/page/ticket" | "/v1/page/token") => "reader",
            (_, "/v1/server/dump") => "admin",
            ("post", path) if path.ends_with("/diagnose-join") => "reader",
            ("get", _) => "reader",
            _ => "admin",
        };
        assert_eq!(operation["x-role"], expected, "{method} {path}");
    }
    rti.shutdown();
}

#[test]
fn unknown_paths_methods_and_parameters_are_coded_errors() {
    let (rti, api) = admin::start(|_| {});
    let missing = api.get("/v1/nothing");
    assert_eq!((missing.status, missing.error()), (404, "not_found".to_owned()));
    assert!(missing.json()["error"]["hint"].as_str().unwrap().contains("openapi"));
    let method = api.send("DELETE", "/v1/server", &[], None);
    assert_eq!((method.status, method.error()), (405, "method_not_allowed".to_owned()));
    for path in [
        "/v1/server?verbose=1",
        "/v1/events?limit=0",
        "/v1/events?limit=1001",
        "/v1/events?level=loud",
        "/v1/events?kind=nothing",
        "/v1/events?cursor=17",
        "/v1/events?session=xyz",
        "/v1/events/abc",
        "/v1/events/stream?max_records=0",
    ] {
        let reply = api.get(path);
        assert_eq!(
            (reply.status, reply.error()),
            (400, "invalid_parameter".to_owned()),
            "{path}: {}",
            reply.text
        );
    }
    let event = api.get("/v1/events/999999");
    assert_eq!((event.status, event.error()), (404, "event_not_found".to_owned()));
    rti.shutdown();
}

#[test]
fn https_serves_the_api_with_the_certificate_of_the_tls_listeners() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.listen = Some(AdminListen::https(([127, 0, 0, 1], 0).into()));
    });
    let endpoint = rti.server().admin_endpoint().unwrap();
    assert!(endpoint.starts_with("https://127.0.0.1:"), "{endpoint}");
    let server = api.get("/v1/server").data();
    let admin = server["listeners"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listener| listener["transport"] == "admin-tls")
        .cloned();
    assert_eq!(admin.unwrap()["endpoint"], endpoint);
    assert_eq!(api.get("/healthz").json()["status"], "ok");
    rti.shutdown();
}
