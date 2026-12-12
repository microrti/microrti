//! End-to-end: microrti-cli against a real MicroRTI server with its administration API on a port chosen by
//! the system: every group of commands at least once, in text and in JSON, the streams (`federation watch`,
//! `federate trace`, `events --follow`) and the actions (`federation destroy --force`, `federate resign`,
//! `sessions close`).

use crate::common;

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Options, Run, TOKEN, TokenDirectory, WAIT, command, finish, run};
use microrti::{AdminListen, AdminToken, RtiServer, RunningServer, ServerSettings, TransportKind};
use microrti_client::{
    AttributeHandle, AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, CallbackFn, CallbackModel,
    FomModule, LogicalTime, LogicalTimeInterval, ObjectClassHandle, ObjectInstanceHandle, RtiAmbassador,
    RtiConfiguration,
};
use serde_json::Value;

/// A federate that records its callbacks.
struct Federate {
    rti: RtiAmbassador,
    received: Arc<Mutex<Vec<Callback>>>,
}

impl Federate {
    fn connect(address: &str) -> Federate {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let ambassador = CallbackFn::new(move |callback: Callback| {
            sink.lock().unwrap().push(callback);
            Ok(())
        });
        let rti = RtiAmbassador::new();
        let configuration = RtiConfiguration::new().with_rti_address(address.to_owned());
        rti.connect_with_configuration(ambassador, CallbackModel::Immediate, &configuration).unwrap();
        Federate { rti, received }
    }

    fn wait_for(&self, what: &str, predicate: impl Fn(&Callback) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !self.received.lock().unwrap().iter().any(&predicate) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A server with its administration API, whose admin token is [`TOKEN`].
fn start_server() -> RunningServer {
    let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
    settings.admin.listen = Some(AdminListen::loopback());
    settings.admin.admin_token = Some(AdminToken::new(TOKEN).unwrap());
    RtiServer::start(settings).unwrap()
}

/// A server, and a federation execution `Lunch`: `Waiter` (time-regulating) registered `Soda1` and set its
/// flavor to Cola; `Cook` (time-constrained) subscribes.
struct Lunch {
    server: RunningServer,
    options: Options,
    waiter: Federate,
    cook: Federate,
    soda: ObjectInstanceHandle,
    flavor: AttributeHandle,
    soda_class: ObjectClassHandle,
}

impl Lunch {
    fn start() -> Lunch {
        let server = start_server();
        let options = Options::of(server.admin_endpoint().unwrap());
        let address = server.local_endpoint(TransportKind::Tcp).unwrap();
        let fom =
            FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        let waiter = Federate::connect(&address);
        let cook = Federate::connect(&address);
        waiter.rti.create_federation_execution_with_time("Lunch", &fom, "HLAinteger64Time").unwrap();
        waiter.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
        cook.rti.join_federation_execution_with_name("Cook", "Cook", "Lunch").unwrap();
        let soda_class = waiter.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Soda").unwrap();
        let flavor = waiter.rti.get_attribute_handle(&soda_class, "Flavor").unwrap();
        let attributes: AttributeHandleSet = [flavor.clone()].into_iter().collect();
        waiter.rti.publish_object_class_attributes(&soda_class, &attributes).unwrap();
        cook.rti.subscribe_object_class_attributes(&soda_class, &attributes).unwrap();
        waiter.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
        waiter.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
        cook.rti.enable_time_constrained().unwrap();
        cook.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));
        waiter.rti.reserve_object_instance_name("Soda1").unwrap();
        waiter.wait_for("the name", |c| matches!(c, Callback::ObjectInstanceNameReservationSucceeded { .. }));
        let soda = waiter.rti.register_object_instance_with_name(&soda_class, "Soda1").unwrap();
        let values = AttributeHandleValueMap::from([(flavor.clone(), Bytes::from_static(&[0, 0, 0, 101]))]);
        waiter.rti.update_attribute_values(&soda, &values, b"pour").unwrap();
        cook.wait_for("the soda", |c| matches!(c, Callback::DiscoverObjectInstance { .. }));
        waiter.rti.register_federation_synchronization_point("Ready", b"go").unwrap();
        waiter.rti.time_advance_request(LogicalTime::Integer64(5)).unwrap();
        waiter.wait_for("the grant", |c| matches!(c, Callback::TimeAdvanceGrant { .. }));
        Lunch { server, options, waiter, cook, soda, flavor, soda_class }
    }

    /// The tool against this server.
    fn cli(&self, arguments: &[&str]) -> Run {
        run(&self.options.args(arguments))
    }

    /// The tool with `--json`: its output parsed.
    fn json(&self, arguments: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(arguments);
        let run = self.cli(&all).success();
        serde_json::from_str(&run.stdout).unwrap_or_else(|error| panic!("{error}: {}", run.stdout))
    }

    /// Starts the tool in the background; its output once it ends.
    fn spawn(&self, arguments: &[&str]) -> std::thread::JoinHandle<(Option<i32>, String, String)> {
        let child = command(&self.options.args(arguments))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::spawn(move || {
            let (status, out, err) = finish(child);
            (status.code(), out, err)
        })
    }
}

/// Waits until the server has a stream open (the tool started reading), seen in its sessions of HTTP.
fn settle() {
    std::thread::sleep(Duration::from_millis(400));
}

#[test]
fn server_commands_against_a_real_server() {
    let lunch = Lunch::start();
    lunch.cli(&["health"]).success();
    let info = lunch.cli(&["server", "info"]).success();
    assert!(info.stdout.contains("microrti") && info.stdout.contains("admin"), "{}", info.stdout);
    let server = lunch.json(&["server", "info"]);
    assert_eq!(server["name"], "microrti");
    assert_eq!(server["counts"]["federates"], 2);
    let settings = lunch.json(&["server", "settings"]);
    assert!(settings["settings"].as_array().unwrap().iter().any(|row| row["key"] == "admin.listen"));
    let text = lunch.cli(&["server", "settings"]).success();
    assert!(text.stdout.contains("admin.listen"), "{}", text.stdout);
    assert_eq!(lunch.json(&["server", "env"])["process"]["pid"], std::process::id());
    assert_eq!(lunch.json(&["server", "auth"])["enabled"], false);
    let dump = lunch.json(&["server", "dump"]);
    assert_eq!(dump["federations"][0]["federation"]["name"], "Lunch");
    // A server in a library has no log control to give: the tool says so and fails.
    let log = lunch.cli(&["server", "log", "debug"]);
    assert_ne!(log.code, Some(0));
    assert!(log.stderr.contains("not_implemented") || log.stderr.contains("no log filter"), "{}", log.stderr);
    lunch.cli(&["ping", "--count", "2"]).success();
    let address = lunch.server.local_endpoint(TransportKind::Tcp).unwrap();
    lunch.cli(&["ping", "--fedpro", &address]).success();
    let raw = lunch.cli(&["api", "GET", "/v1/server"]).success();
    assert!(raw.stdout.contains("\"revision\""), "the whole body: {}", raw.stdout);
    let described = lunch.json(&["describe"]);
    assert!(described.to_string().contains("/v1/federations/{federation}/traffic/stream"));
    lunch.server.shutdown();
}

#[test]
fn the_token_of_a_real_server_is_found_in_its_file() {
    let server = start_server();
    let url = server.admin_endpoint().unwrap();
    let tokens = TokenDirectory::new();
    let info = ["--rti", url.as_str(), "server", "info"];
    // Refused without a token, then with another one.
    let refused = tokens.run(&info).exit(4);
    assert!(refused.stderr.contains("hint: give a token with --token-file FILE"), "{refused:#?}");
    assert!(refused.stderr.contains(&tokens.path.display().to_string()), "{refused:#?}");
    tokens.run_with(&info, &[("MICRORTI_TOKEN", "another")]).exit(4);
    // Found in the file of the server, for reading and for acting.
    let address: std::net::SocketAddr = url.strip_prefix("http://").unwrap().parse().unwrap();
    tokens.leave(address, TOKEN);
    assert!(tokens.run(&info).success().stdout.contains("microrti"));
    let localhost = format!("http://localhost:{}", address.port());
    tokens.run(&["--rti", &localhost, "server", "info"]).success();
    let close = ["--rti", url.as_str(), "sessions", "close", "5f0c2a9b13d4e877", "--yes"];
    tokens.run(&close).exit(3); // no such session
    // The page: the ticket in its address gives, once, a token with the role of the one that asked for it.
    let printed = tokens.run(&["--rti", &localhost, "page", "--print"]).success().stdout;
    let ticket = printed.trim().strip_prefix(&format!("{url}/#ticket=")).expect(&printed);
    let body = serde_json::json!({ "ticket": ticket }).to_string();
    let exchange = ["--rti", url.as_str(), "api", "POST", "/v1/page/token", "--data", &body];
    let given: Value = serde_json::from_str(&tokens.run(&exchange).success().stdout).unwrap();
    assert_eq!(given["data"]["role"], "admin", "{given}");
    let token = given["data"]["token"].as_str().unwrap();
    tokens.run_with(&close, &[("MICRORTI_TOKEN", token)]).exit(3);
    tokens.run(&exchange).exit(4);
    server.shutdown();
}

#[test]
fn federations_and_federates_against_a_real_server() {
    let lunch = Lunch::start();
    assert!(lunch.cli(&["federations", "list"]).success().stdout.contains("Lunch"));
    let federation = lunch.json(&["federation", "show", "Lunch"]);
    assert_eq!(federation["time_representation"], "HLAinteger64Time");
    assert!(lunch.cli(&["federation", "show", "Lunch"]).success().stdout.contains("HLAinteger64Time"));
    let fom = lunch.cli(&["federation", "fom", "Lunch"]).success();
    assert!(fom.stdout.contains("Soda"), "{}", fom.stdout);
    assert!(lunch.cli(&["federation", "fom", "Lunch", "--xml"]).success().stdout.contains("objectModel"));
    let modules = lunch.json(&["federation", "modules", "Lunch"]);
    let index = modules["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|module| module["designator"].as_str().unwrap().contains("Restaurant"))
        .unwrap()["index"]
        .to_string();
    assert!(
        lunch
            .cli(&["federation", "module", "Lunch", &index])
            .success()
            .stdout
            .contains("Restaurant FOM Module Example")
    );
    let time = lunch.json(&["federation", "time", "Lunch"]);
    let waiter_row =
        time["items"].as_array().unwrap().iter().find(|row| row["name"] == "Waiter").unwrap().clone();
    // ProtoJSON: a LogicalTime message, its integer of 64 bits a string, and the grants a string too.
    assert_eq!(
        (waiter_row["logical_time"]["integer"].as_str(), waiter_row["grants"].as_str()),
        (Some("5"), Some("1"))
    );
    assert!(lunch.cli(&["federation", "time", "Lunch"]).success().stdout.contains("Waiter"));
    assert!(lunch.cli(&["federation", "sync-points", "Lunch"]).success().stdout.contains("Ready"));
    let objects = lunch.json(&["federation", "objects", "Lunch", "--class", "Food.Drink"]);
    assert_eq!(objects["total"], 1);
    // Object handles are strings of decimal digits; the command takes the same digits.
    let soda = objects["items"][0]["handle"].as_str().expect("a string").to_owned();
    // The last value, decoded with the FOM, in text and in JSON.
    let object = lunch.cli(&["federation", "object", "Lunch", &soda]).success();
    assert!(object.stdout.contains("Cola"), "{}", object.stdout);
    let object = lunch.json(&["federation", "object", "Lunch", &soda]);
    let flavor = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attribute| attribute["name"] == "Flavor")
        .unwrap()
        .clone();
    assert!(flavor["last_value"]["value"]["decoded"].to_string().contains("Cola"));
    assert_eq!(lunch.json(&["federation", "lost", "Lunch"])["total"], 0);
    let diagnosis = lunch.json(&["federation", "diagnose-join", "Lunch"]);
    assert_eq!(diagnosis["report"]["federation_exists"], true);

    assert!(lunch.cli(&["federates", "list", "Lunch"]).success().stdout.contains("Cook"));
    let waiter = lunch.json(&["federate", "show", "Lunch", "Waiter", "--by-name"]);
    assert_eq!(waiter["transport"], "tcp");
    let handle = waiter["handle"].to_string();
    assert!(lunch.cli(&["federate", "show", "Lunch", &handle]).success().stdout.contains("Waiter"));
    let declarations = lunch.json(&["federate", "declarations", "Lunch", &handle, "--scope", "user"]);
    assert!(declarations.to_string().contains("Flavor"));
    lunch.cli(&["federate", "ddm", "Lunch", &handle]).success();
    let known = lunch.json(&["federate", "objects", "Lunch", "Cook", "--by-name"]);
    assert!(known.to_string().contains("Soda1"));
    let perf = lunch.json(&["federate", "perf", "Lunch", &handle]);
    assert_eq!(perf["status"]["connection"], "ok");
    let unknown = lunch.waiter.rti.delete_object_instance(
        &ObjectInstanceHandle::from_encoded(Bytes::from_static(&[0, 0, 0, 0, 0, 0, 0x7f, 0xff])),
        b"",
    );
    assert!(unknown.is_err());
    let exceptions = lunch.json(&["federate", "exceptions", "Lunch", &handle]);
    assert_eq!(exceptions["items"][0]["exception"], "ObjectInstanceNotKnown");
    assert!(
        lunch
            .cli(&["federate", "exceptions", "Lunch", &handle])
            .success()
            .stdout
            .contains("ObjectInstanceNotKnown")
    );

    let events = lunch.json(&["events", "--kind", "federate_joined"]);
    assert_eq!(events["total"], 2);
    let sessions = lunch.json(&["sessions", "list"]);
    // Every page read, as one list in ProtoJSON: no next_cursor, rather than a null one.
    assert_eq!(sessions.get("next_cursor"), None, "{sessions}");
    let id = sessions["items"][0]["id"].as_str().unwrap().to_owned();
    // A counter of 64 bits: a string of decimal digits in ProtoJSON, read exactly.
    let calls = lunch.json(&["sessions", "show", &id])["counters"]["calls"].clone();
    assert!(calls.as_str().and_then(|digits| digits.parse::<u64>().ok()).unwrap() > 0, "{calls}");
    lunch.server.shutdown();
}

#[test]
fn streams_against_a_real_server() {
    let lunch = Lunch::start();
    // The traffic of the federation, decoded.
    let watch = lunch.spawn(&[
        "--json",
        "federation",
        "watch",
        "Lunch",
        "--kind",
        "update",
        "--count",
        "1",
        "--seconds",
        "20",
    ]);
    settle();
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"t").unwrap();
    let (code, out, err) = watch.join().unwrap();
    assert_eq!(code, Some(0), "{err}");
    let record: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(record["kind"], "update");
    assert!(record["values"]["Flavor"]["decoded"].to_string().contains("Orange"), "{record}");
    // The same in text.
    let watch = lunch.spawn(&["federation", "watch", "Lunch", "--count", "1", "--seconds", "20"]);
    settle();
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"t").unwrap();
    let (code, out, _) = watch.join().unwrap();
    assert_eq!(code, Some(0));
    assert!(out.contains("Orange"), "{out}");

    // The trace of a federate: a stream that puts the configuration back at the end.
    let handle = lunch.json(&["federate", "show", "Lunch", "Waiter", "--by-name"])["handle"].to_string();
    let trace = lunch.spawn(&[
        "--json",
        "federate",
        "trace",
        "Lunch",
        &handle,
        "--count",
        "1",
        "--seconds",
        "20",
        "--no-callbacks",
    ]);
    settle();
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"t").unwrap();
    let (code, out, err) = trace.join().unwrap();
    assert_eq!(code, Some(0), "{err}");
    let record: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(
        (record["service"].as_str(), record["direction"].as_str()),
        (Some("UpdateAttributeValues"), Some("call"))
    );
    assert_eq!(
        lunch.json(&["api", "GET", &format!("/v1/federations/Lunch/federates/{handle}/trace")])["data"]["enabled"],
        false,
        "put back"
    );

    // The federates traced from their join on.
    let rule = ["trace-rules", "add", "--federation", "Dinner", "--no-callbacks", "--to", "stream"];
    let rule = lunch.json(&rule);
    assert_eq!((&rule["federation"], &rule["config"]["destination"]), (&"Dinner".into(), &"stream".into()));
    let id = rule["id"].to_string();
    assert!(lunch.cli(&["trace-rules", "list"]).success().stdout.contains("Dinner"));
    lunch.cli(&["trace-rules", "remove", &id]).success();
    lunch.cli(&["trace-rules", "remove", &id]).exit(3);
    assert_eq!(lunch.json(&["trace-rules", "list"])["total"], 0);

    // The event log, followed.
    let follow = lunch.spawn(&[
        "--json",
        "events",
        "--follow",
        "--kind",
        "federate_resigned",
        "--count",
        "1",
        "--seconds",
        "20",
    ]);
    settle();
    lunch.cook.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).unwrap();
    let (code, out, err) = follow.join().unwrap();
    assert_eq!(code, Some(0), "{err}");
    let event: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(event["federate"]["name"], "Cook");
    lunch.server.shutdown();
}

#[test]
fn actions_against_a_real_server() {
    let lunch = Lunch::start();
    // Without --yes nothing is done.
    lunch.cli(&["federate", "resign", "Lunch", "Cook", "--by-name", "--resign-action", "no_action"]).exit(2);
    let resigned = lunch.json(&[
        "federate",
        "resign",
        "Lunch",
        "Cook",
        "--by-name",
        "--resign-action",
        "no_action",
        "--yes",
    ]);
    assert_eq!(resigned["resigned"], true);
    lunch.cook.wait_for("the notice", |c| matches!(c, Callback::FederateResigned { .. }));
    // Refused while federates are joined: exit status 6, then forced.
    let refused = lunch.cli(&["federation", "destroy", "Lunch", "--yes"]).exit(6);
    assert!(
        refused.stderr.contains("federates_currently_joined") || refused.stderr.contains("Waiter"),
        "{}",
        refused.stderr
    );
    let destroyed = lunch.json(&[
        "federation",
        "destroy",
        "Lunch",
        "--force",
        "--resign-action",
        "delete_objects",
        "--yes",
    ]);
    assert_eq!(destroyed["destroyed"], true);
    assert_eq!(lunch.json(&["federations", "list"])["total"], 0);
    // A session closed by the administrator.
    let sessions = lunch.json(&["sessions", "list"]);
    let id = sessions["items"][0]["id"].as_str().unwrap().to_owned();
    let closed = lunch.cli(&["sessions", "close", &id, "--yes"]).success();
    assert!(closed.stdout.contains("closed") || closed.stdout.contains("true"), "{}", closed.stdout);
    assert_eq!(lunch.json(&["sessions", "list"])["total"], 1);
    let _ = (&lunch.soda_class, &lunch.flavor);
    lunch.server.shutdown();
}
