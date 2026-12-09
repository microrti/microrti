//! End-to-end: the trace of a federate (configuration, stream, files), the traffic of a federation
//! execution, and the last values of the attributes, decoded with the FOM.

mod common;

use common::TempFile;
use common::admin::{self, Lunch, read_records};
use microrti_client::{AttributeHandleValueMap, Bytes, Callback, ExceptionKind, LogicalTime};
use serde_json::Value;

fn handle_of(api: &admin::Api, name: &str) -> u64 {
    let federates = api.get("/v1/federations/Lunch/federates").data();
    federates["items"].as_array().unwrap().iter().find(|item| item["name"] == name).unwrap()["handle"]
        .as_u64()
        .unwrap()
}

/// A temporary directory, removed on drop.
struct TempDirectory(std::path::PathBuf);

impl TempDirectory {
    fn new(name: &str) -> TempDirectory {
        let base = TempFile::new(name, "");
        std::fs::remove_file(&base.path).unwrap();
        TempDirectory(base.path.clone())
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_traced_federate_shows_its_calls_and_callbacks_decoded() {
    let traces = TempDirectory::new("traces");
    let directory = traces.0.clone();
    let (rti, api) = admin::start(move |settings| settings.admin.trace_directory = directory);
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let cook = handle_of(&api, "Cook");
    let path = |federate: u64| format!("/v1/federations/Lunch/federates/{federate}/trace");

    // Off by default, with the files of the RID.
    let off = api.get(&path(waiter)).data();
    assert_eq!((off["enabled"].as_bool(), off["destination"].as_str()), (Some(false), Some("stream")));
    assert_eq!(off["file"]["directory"], traces.0.display().to_string());
    assert_eq!(off["file"]["files_to_keep"], 10);

    let on = api.send("PUT", &path(waiter), &[], Some(r#"{"enabled": true, "destination": "both"}"#)).data();
    assert_eq!((on["enabled"].as_bool(), on["callbacks"].as_bool()), (Some(true), Some(true)));
    assert_eq!(api.get(&path(waiter)).data(), on);
    api.send(
        "PUT",
        &path(cook),
        &[],
        Some(r#"{"enabled": true, "services": ["ReflectAttributeValues", "group:time_management"]}"#),
    )
    .data();

    // The stream is subscribed once its headers are received.
    let (status, _, mut stream) =
        api.stream(&format!("{}/stream?max_records=2", path(waiter)), &[("accept", "application/x-ndjson")]);
    assert_eq!(status, 200);
    let reading = std::thread::spawn(move || read_records(&mut stream, false));
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 103]))]);
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"refill").unwrap();
    let unknown = lunch
        .waiter
        .rti
        .delete_object_instance(
            &microrti_client::ObjectInstanceHandle::from_encoded(Bytes::from_static(&[
                0, 0, 0, 0, 0, 0, 0x7f, 0xff,
            ])),
            b"",
        )
        .unwrap_err();
    assert_eq!(unknown.kind, ExceptionKind::ObjectInstanceNotKnown);
    let records = reading.join().unwrap();
    assert_eq!(records.len(), 2, "{records:?}");
    let update = &records[0];
    assert_eq!(
        (update["direction"].as_str(), update["service"].as_str()),
        (Some("call"), Some("UpdateAttributeValues"))
    );
    assert_eq!(update["federate"], waiter);
    assert_eq!(update["arguments"]["object"]["class"], "HLAobjectRoot.Food.Drink.Soda");
    assert_eq!(update["arguments"]["tag"], "726566696c6c");
    let flavor = &update["arguments"]["values"]["Flavor"];
    assert_eq!(flavor["raw"], "00000067");
    assert!(flavor["decoded"].to_string().contains("RootBeer"), "decoded with the FOM: {flavor}");
    assert_eq!(update["exception"], Value::Null);
    assert!(update["duration_us"].is_u64());
    let refused = &records[1];
    assert_eq!(refused["service"], "DeleteObjectInstance");
    assert_eq!(refused["exception"]["kind"], "ObjectInstanceNotKnown");

    // The cook traces its callbacks: the update reaches it when it advances (8.1).
    let (_, _, mut stream) = api.stream(&format!("{}/stream?since=0&max_records=3", path(cook)), &[]);
    let reading = std::thread::spawn(move || read_records(&mut stream, true));
    lunch.cook.rti.time_advance_request(LogicalTime::Integer64(3)).unwrap();
    lunch.cook.wait_for("the grant", |callback| matches!(callback, Callback::TimeAdvanceGrant { .. }));
    let records = reading.join().unwrap();
    let services: Vec<&str> = records.iter().map(|record| record["service"].as_str().unwrap()).collect();
    assert!(services.contains(&"TimeAdvanceRequest"), "{services:?}");
    let reflect =
        records.iter().find(|record| record["service"] == "ReflectAttributeValues").expect("the reflection");
    assert_eq!(reflect["direction"], "callback");
    assert_eq!(reflect["arguments"]["producing_federate"], waiter);
    let reflected = reflect["arguments"]["object"]["handle"].as_str().expect("a string of decimal digits");
    assert!(reflected.parse::<u64>().is_ok(), "{reflect}");
    assert!(
        reflect["arguments"]["values"]["Flavor"]["decoded"].is_object()
            || reflect["arguments"]["values"]["Flavor"]["decoded"].is_string()
    );
    assert!(!services.contains(&"UpdateAttributeValues"), "the cook traces what it chose");

    // The files of the waiter hold the same records, one per line.
    api.send("PUT", &path(waiter), &[], Some(r#"{"enabled": false}"#)).data();
    let action = admin::wait_for_event(
        &api,
        &format!("kind=admin_action&federation=Lunch&federate={waiter}"),
        |event| event["details"]["action"] == "set_trace",
    );
    assert_eq!(action["details"]["target"].as_str().unwrap(), format!("Lunch/{waiter}"));
    assert_eq!(action["federate"]["name"], "Waiter");
    assert!(action["session"].is_string(), "{action}");
    let files: Vec<_> = std::fs::read_dir(&traces.0).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("trace-Lunch-{waiter}-")) && name.ends_with("-1.jsonl"), "{name}");
    let lines: Vec<Value> = std::fs::read_to_string(&files[0])
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(lines.iter().any(|line| line["service"] == "UpdateAttributeValues"), "{lines:?}");

    for (body, code) in [
        (r#"{"services": ["group:everything"]}"#, "invalid_parameter"),
        (r#"{"destination": "printer"}"#, "bad_request"),
        (r#"{"enabld": true}"#, "bad_request"),
    ] {
        assert_eq!(api.send("PUT", &path(waiter), &[], Some(body)).error(), code, "{body}");
    }
    assert_eq!(api.get("/v1/federations/Lunch/federates/99/trace").error(), "federate_not_found");
    lunch.end();
    rti.shutdown();
}

#[test]
fn the_traffic_of_a_federation_is_streamed_decoded() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let (_, _, mut all) = api
        .stream("/v1/federations/Lunch/traffic/stream?max_records=3", &[("accept", "application/x-ndjson")]);
    let (_, _, mut updates) = api.stream(
        "/v1/federations/Lunch/traffic/stream?kind=update&class=Food.Drink&max_records=1",
        &[("accept", "application/x-ndjson")],
    );
    let (_, _, mut employees) = api.stream(
        "/v1/federations/Lunch/traffic/stream?class=Employee&max_seconds=1",
        &[("accept", "application/x-ndjson")],
    );
    let reading = std::thread::spawn(move || {
        (
            read_records(&mut all, false),
            read_records(&mut updates, false),
            read_records(&mut employees, false),
        )
    });
    let soda = lunch.waiter.rti.register_object_instance(&lunch.soda_class).unwrap();
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    lunch.waiter.rti.update_attribute_values(&soda, &values, b"t").unwrap();
    lunch.waiter.rti.delete_object_instance(&soda, b"gone").unwrap();
    let (all, updates, employees) = reading.join().unwrap();
    let kinds: Vec<&str> = all.iter().map(|record| record["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["register", "update", "delete"]);
    let register = &all[0];
    assert_eq!(
        (register["class"].as_str(), register["federate"].as_u64()),
        (Some("HLAobjectRoot.Food.Drink.Soda"), Some(waiter))
    );
    // A string of decimal digits, as every object instance handle of the API.
    let object = register["object"].as_str().expect("a string").to_owned();
    assert!(object.parse::<u64>().is_ok(), "{object}");
    assert_eq!(all[1]["object"], object.as_str());
    assert_eq!(all[1]["values"]["Flavor"]["raw"], "00000066");
    assert!(all[1]["values"]["Flavor"]["decoded"].to_string().contains("Orange"), "{}", all[1]);
    assert_eq!(all[1]["tag"], "74");
    assert_eq!(
        (all[2]["object"].as_str(), all[2]["tag"].as_str()),
        (Some(object.as_str()), Some("676f6e65"))
    );
    assert!(all.windows(2).all(|pair| pair[0]["seq"].as_u64() < pair[1]["seq"].as_u64()));
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["kind"], "update");
    assert!(employees.is_empty(), "no traffic of that class");
    assert_eq!(api.get("/v1/federations/Lunch/traffic/stream?kind=talk").error(), "invalid_parameter");
    assert_eq!(api.get("/v1/federations/Nope/traffic/stream").error(), "federation_not_found");
    lunch.end();
    rti.shutdown();
}

#[test]
fn the_last_value_of_each_attribute_is_kept_and_decoded() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let soda = api.get("/v1/federations/Lunch/objects?class=Food.Drink.Soda").data()["items"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let object = api.get(&format!("/v1/federations/Lunch/objects/{soda}")).data();
    let flavor = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attribute| attribute["name"] == "Flavor")
        .unwrap()
        .clone();
    let last = &flavor["last_value"];
    assert_eq!(last["value"]["raw"], "00000065");
    assert!(last["value"]["decoded"].to_string().contains("Cola"), "{last}");
    assert_eq!(last["value"]["error"], Value::Null);
    assert_eq!(last["producer"], waiter);
    assert!(last["updated_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(last["timestamp"], Value::Null);
    let cups = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attribute| attribute["name"] == "NumberCups")
        .unwrap()
        .clone();
    assert_eq!(cups["last_value"], Value::Null, "never updated");
    // A timestamped update replaces it.
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 103]))]);
    lunch
        .waiter
        .rti
        .update_attribute_values_with_time(&lunch.soda, &values, b"", LogicalTime::Integer64(9))
        .unwrap();
    let object = api.get(&format!("/v1/federations/Lunch/objects/{soda}")).data();
    let flavor = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attribute| attribute["name"] == "Flavor")
        .unwrap()
        .clone();
    assert_eq!(
        (flavor["last_value"]["value"]["raw"].as_str(), flavor["last_value"]["timestamp"].as_i64()),
        (Some("00000067"), Some(9))
    );
    lunch.end();
    rti.shutdown();

    // Without a cache, there is nothing to show.
    let (rti, api) = admin::start(|settings| settings.admin.last_values = 0);
    let lunch = Lunch::start(&rti);
    let soda = api.get("/v1/federations/Lunch/objects?class=Food.Drink.Soda").data()["items"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let object = api.get(&format!("/v1/federations/Lunch/objects/{soda}")).data();
    assert!(
        object["attributes"].as_array().unwrap().iter().all(|attribute| attribute["last_value"].is_null())
    );
    lunch.end();
    rti.shutdown();
}
