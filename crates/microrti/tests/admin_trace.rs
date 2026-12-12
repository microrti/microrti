//! End-to-end: the trace of a federate (configuration, stream, files), the traffic of a federation
//! execution, and the last values of the attributes, decoded with the FOM.

use crate::common;

use common::TempDirectory;
use common::admin::{self, Lunch, read_records};
use microrti_client::{AttributeHandleValueMap, Bytes, Callback, ExceptionKind, LogicalTime};
use serde_json::Value;

fn handle_of(api: &admin::Api, name: &str) -> u64 {
    let federates = api.get("/v1/federations/Lunch/federates").data();
    federates["items"].as_array().unwrap().iter().find(|item| item["name"] == name).unwrap()["handle"]
        .as_u64()
        .unwrap()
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
    assert_eq!(flavor["decoded"]["enumerator"]["name"], "RootBeer", "decoded with the FOM: {flavor}");
    assert_eq!(update.get("exception"), None, "no exception: absent");
    assert!(admin::uint64(&update["duration_us"]).is_some(), "{update}");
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
        reflect["arguments"]["values"]["Flavor"]["decoded"]["enumerator"]["name"].is_string(),
        "{reflect}"
    );
    assert!(!services.contains(&"UpdateAttributeValues"), "the cook traces what it chose");

    // The files of the waiter hold the same records, one per line.
    api.send("PUT", &path(waiter), &[], Some(r#"{"enabled": false}"#)).data();
    let action = admin::wait_for_event(
        &api,
        &format!("kind=admin_action&federation=Lunch&federate={waiter}"),
        |event| event["details"]["admin_action"]["action"] == "set_trace",
    );
    assert_eq!(action["details"]["admin_action"]["target"].as_str().unwrap(), format!("Lunch/{waiter}"));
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

    // The files stay in the directory of the settings, whatever the state asked for; what `GET` answers
    // goes back as it is.
    let outside = traces.0.with_extension("outside");
    let before = api.get(&path(waiter)).data();
    for directory in [
        outside.display().to_string(),
        traces.0.join("..").display().to_string(),
        traces.0.join("..").join(outside.file_name().unwrap()).display().to_string(),
        "/".to_owned(),
        "traces".to_owned(),
        String::new(),
    ] {
        for enabled in [true, false] {
            let body = serde_json::json!({
                "enabled": enabled, "destination": "file", "file": { "directory": directory }
            });
            let refused = api.send("PUT", &path(waiter), &[], Some(&body.to_string()));
            assert_eq!((refused.status, refused.error()), (400, "invalid_parameter".to_owned()), "{body}");
            let error = refused.json()["error"].clone();
            assert!(error["message"].as_str().unwrap().contains("file.directory"), "{error}");
            assert!(error["hint"].as_str().unwrap().contains("trace_directory"), "{error}");
        }
    }
    assert!(!outside.exists(), "nothing is created");
    assert_eq!(api.get(&path(waiter)).data(), before, "nothing is changed");
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&outside).unwrap();
        let outside = TempDirectory(outside.clone());
        std::os::unix::fs::symlink(&outside.0, traces.0.join("link")).unwrap();
        for directory in [traces.0.join("link"), traces.0.join("link").join("sub")] {
            let body = serde_json::json!({
                "enabled": true, "destination": "file", "file": { "directory": directory }
            });
            let refused = api.send("PUT", &path(waiter), &[], Some(&body.to_string()));
            assert_eq!((refused.status, refused.error()), (400, "invalid_parameter".to_owned()), "{body}");
        }
        assert_eq!(std::fs::read_dir(&outside.0).unwrap().count(), 0, "no file went through the link");
    }
    assert_eq!(api.send("PUT", &path(waiter), &[], Some(&before.to_string())).data(), before);
    let inside = traces.0.join("lunch").join("waiter").display().to_string();
    let body = serde_json::json!({ "enabled": true, "destination": "file", "file": { "directory": inside } });
    let on = api.send("PUT", &path(waiter), &[], Some(&body.to_string())).data();
    assert_eq!(on["file"]["directory"], inside, "as it was asked for");
    let files = || -> Vec<(String, String)> {
        let mut files: Vec<_> = std::fs::read_dir(&inside)
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                (name, std::fs::read_to_string(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    };
    assert_eq!(files().len(), 1, "its file is there");
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"once").unwrap();
    common::wait_until("the trace is in the file", || files()[0].1.contains("UpdateAttributeValues"));
    // The same configuration again: the trace goes on in another file, and the first one stays.
    let before = files();
    assert_eq!(api.send("PUT", &path(waiter), &[], Some(&on.to_string())).data(), on);
    let after = files();
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(after[0], before[0], "nothing is lost");
    assert!(after[0].0.ends_with("-1.jsonl") && after[1].0.ends_with("-2.jsonl"), "{after:?}");
    // A federate that leaves takes its trace with it: the last call is in the file.
    let called = |name: &str| files().last().unwrap().1.contains(name);
    let twin = common::Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    twin.rti.join_federation_execution_with_name("Twin", "Waiter", "Lunch").unwrap();
    let handle = handle_of(&api, "Twin");
    let body = serde_json::json!({ "enabled": true, "destination": "file",
        "file": { "directory": traces.0.join("lunch").join("twin") } });
    assert_eq!(api.send("PUT", &path(handle), &[], Some(&body.to_string())).status, 200);
    twin.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).unwrap();
    twin.disconnect();
    let written = || -> String {
        let directory = traces.0.join("lunch").join("twin");
        let entries = std::fs::read_dir(directory).unwrap();
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    };
    common::wait_until("the last call is in the file", || written().contains("ResignFederationExecution"));
    assert!(!called("ResignFederationExecution"), "the file of another federate");
    api.send("PUT", &path(waiter), &[], Some(r#"{"enabled": false}"#)).data();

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
    let (_, _, mut bare) = api.stream(
        "/v1/federations/Lunch/traffic/stream?values=false&max_records=3",
        &[("accept", "application/x-ndjson")],
    );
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
            read_records(&mut bare, false),
            read_records(&mut updates, false),
            read_records(&mut employees, false),
        )
    });
    let soda = lunch.waiter.rti.register_object_instance(&lunch.soda_class).unwrap();
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    lunch.waiter.rti.update_attribute_values(&soda, &values, b"t").unwrap();
    let name = lunch.waiter.rti.get_object_instance_name(&soda).unwrap();
    lunch.waiter.rti.delete_object_instance(&soda, b"gone").unwrap();
    let (all, bare, updates, employees) = reading.join().unwrap();
    for record in &all {
        // The name the RTI gave the instance, and the one of the federate.
        assert_eq!(record["object_name"], name, "{record}");
        assert_eq!(record["federate_name"], "Waiter", "{record}");
    }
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
    assert_eq!(all[1]["values"]["Flavor"]["decoded"]["enumerator"]["name"], "Orange", "{}", all[1]);
    assert_eq!(all[1]["tag"], "74");
    assert_eq!(
        (all[2]["object"].as_str(), all[2]["tag"].as_str()),
        (Some(object.as_str()), Some("676f6e65"))
    );
    // The same without their values.
    let mut stripped = all.clone();
    stripped[1]["values"] = serde_json::json!({});
    assert_eq!(bare, stripped);
    let seqs: Vec<u64> = all.iter().map(|record| admin::uint64(&record["seq"]).unwrap()).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["kind"], "update");
    assert!(employees.is_empty(), "no traffic of that class");
    for wrong in ["kind=talk", "values=no"] {
        let path = format!("/v1/federations/Lunch/traffic/stream?{wrong}");
        assert_eq!(api.get(&path).error(), "invalid_parameter", "{wrong}");
    }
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
    assert_eq!(
        last["value"]["decoded"],
        serde_json::json!({ "enumerator": { "name": "Cola", "int32": 101 } }),
        "{last}"
    );
    assert_eq!(last["value"].get("error"), None, "decoded: no error");
    assert_eq!(last["producer"], waiter);
    assert!(last["updated_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(last.get("timestamp"), None, "an update without timestamp");
    let cups = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attribute| attribute["name"] == "NumberCups")
        .unwrap()
        .clone();
    assert_eq!(cups.get("last_value"), None, "never updated");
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
        (
            flavor["last_value"]["value"]["raw"].as_str(),
            flavor["last_value"]["timestamp"]["integer"].as_str()
        ),
        (Some("00000067"), Some("9"))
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
    let attributes = object["attributes"].as_array().unwrap();
    assert!(
        !attributes.is_empty() && attributes.iter().all(|attribute| attribute.get("last_value").is_none())
    );
    lunch.end();
    rti.shutdown();
}

/// A FOM with integers of 64 bits: an attribute `Clock.Now` (a simple data type on `HLAinteger64BE`),
/// an attribute `Clock.Ticks` (`HLAinteger32BE`) and an interaction `Tick` with a parameter `At`
/// (`HLAunsignedInteger64BE`).
const CLOCK_FOM: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><objects><objectClass>\
    <name>HLAobjectRoot</name><objectClass><name>Clock</name><sharing>PublishSubscribe</sharing>\
    <attribute><name>Now</name><dataType>Nanoseconds</dataType><updateType>Conditional</updateType>\
    <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>\
    <transportation>HLAreliable</transportation><order>Receive</order></attribute>\
    <attribute><name>Ticks</name><dataType>HLAinteger32BE</dataType><updateType>Conditional</updateType>\
    <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>\
    <transportation>HLAreliable</transportation><order>Receive</order></attribute>\
    </objectClass></objectClass></objects><interactions><interactionClass><name>HLAinteractionRoot</name>\
    <interactionClass><name>Tick</name><sharing>PublishSubscribe</sharing>\
    <transportation>HLAreliable</transportation><order>Receive</order><parameter><name>At</name>\
    <dataType>HLAunsignedInteger64BE</dataType></parameter></interactionClass></interactionClass>\
    </interactions><dataTypes><simpleDataTypes><simpleData><name>Nanoseconds</name>\
    <representation>HLAinteger64BE</representation></simpleData></simpleDataTypes></dataTypes></objectModel>";

/// Integers of 64 bits stay exact for a reader that holds numbers as doubles (JavaScript, exact up to
/// 2^53), in the traffic, the last values and the time of the federates: a decoded integer of a 64-bit
/// data type is `{"int64": "<digits>"}` or `{"uint64": "<digits>"}`, one of 32 bits `{"int32": <number>}`,
/// an `HLAinteger64Time` value `{"integer": "<digits>"}`.
#[test]
fn integers_of_64_bits_are_exact_in_every_view() {
    use microrti_client::{
        AttributeHandleSet, FomModule, LogicalTimeInterval, ParameterHandleValueMap, ResignAction,
    };
    const BEYOND: i64 = 9_007_199_254_740_993; // 2^53 + 1: a double takes it for 2^53.
    let (rti, api) = admin::start(|_| {});
    let keeper = common::Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    let fom = FomModule::content("ClockFOM.xml", Bytes::from_static(CLOCK_FOM.as_bytes()));
    keeper.rti.create_federation_execution_with_time("Clock", &fom, "HLAinteger64Time").unwrap();
    keeper.rti.join_federation_execution_with_name("Keeper", "Keeper", "Clock").unwrap();
    let clock = keeper.rti.get_object_class_handle("HLAobjectRoot.Clock").unwrap();
    let now = keeper.rti.get_attribute_handle(&clock, "Now").unwrap();
    let ticks = keeper.rti.get_attribute_handle(&clock, "Ticks").unwrap();
    keeper
        .rti
        .publish_object_class_attributes(&clock, &AttributeHandleSet::from([now.clone(), ticks.clone()]))
        .unwrap();
    let tick = keeper.rti.get_interaction_class_handle("HLAinteractionRoot.Tick").unwrap();
    let at = keeper.rti.get_parameter_handle(&tick, "At").unwrap();
    keeper.rti.publish_interaction_class(&tick).unwrap();
    let instance = keeper.rti.register_object_instance(&clock).unwrap();

    let (_, _, mut traffic) = api
        .stream("/v1/federations/Clock/traffic/stream?max_records=2", &[("accept", "application/x-ndjson")]);
    let reading = std::thread::spawn(move || read_records(&mut traffic, false));
    let values = AttributeHandleValueMap::from([
        (now.clone(), Bytes::copy_from_slice(&BEYOND.to_be_bytes())),
        (ticks.clone(), Bytes::from_static(&[0, 0, 0, 7])),
    ]);
    keeper.rti.update_attribute_values(&instance, &values, b"").unwrap();
    let parameters =
        ParameterHandleValueMap::from([(at.clone(), Bytes::copy_from_slice(&u64::MAX.to_be_bytes()))]);
    keeper.rti.send_interaction(&tick, &parameters, b"").unwrap();
    let records = reading.join().unwrap();
    let kinds: Vec<&str> = records.iter().map(|record| record["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["update", "interaction"]);
    // The data type gives the width: Now (a simple data type on HLAinteger64BE) and At
    // (HLAunsignedInteger64BE) are strings of digits, Ticks (HLAinteger32BE) a number.
    assert_eq!(records[0]["values"]["Now"]["decoded"], serde_json::json!({"int64": "9007199254740993"}));
    assert_eq!(records[0]["values"]["Ticks"]["decoded"], serde_json::json!({"int32": 7}));
    assert_eq!(
        records[1]["parameters"]["At"]["decoded"],
        serde_json::json!({"uint64": "18446744073709551615"})
    );

    let handle = records[0]["object"].as_str().expect("a string of digits");
    let object = api.get(&format!("/v1/federations/Clock/objects/{handle}")).data();
    let last = |name: &str| {
        object["attributes"].as_array().unwrap().iter().find(|attribute| attribute["name"] == name).unwrap()
            ["last_value"]["value"]["decoded"]
            .clone()
    };
    assert_eq!(last("Now"), serde_json::json!({"int64": "9007199254740993"}));
    assert_eq!(last("Ticks"), serde_json::json!({"int32": 7}));

    // A logical time beyond 2^53 and a lookahead of HLAinteger64Time.
    keeper.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
    keeper.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
    keeper.rti.time_advance_request(LogicalTime::Integer64(BEYOND)).unwrap();
    keeper.wait_for("the grant", |c| matches!(c, Callback::TimeAdvanceGrant { .. }));
    let time = api.get("/v1/federations/Clock/time").data();
    let row = &time["items"][0];
    assert_eq!(
        (&row["logical_time"], &row["lookahead"]),
        (&serde_json::json!({"integer": "9007199254740993"}), &serde_json::json!({"integer": "1"}))
    );

    keeper.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    keeper.rti.destroy_federation_execution("Clock").unwrap();
    keeper.disconnect();
    rti.shutdown();
}

/// A FOM with a directed interaction (5.1.4): `Command`, with a parameter `Speed` (`HLAinteger32BE`), sent
/// to an object instance of class `Robot`.
const ROBOT_FOM: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><objects><objectClass>\
    <name>HLAobjectRoot</name><objectClass><name>Robot</name><sharing>PublishSubscribe</sharing>\
    <directedInteraction><name>HLAinteractionRoot.Command</name><sharing>PublishSubscribe</sharing>\
    </directedInteraction>\
    <attribute><name>Label</name><dataType>HLAunicodeString</dataType><updateType>Conditional</updateType>\
    <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>\
    <transportation>HLAreliable</transportation><order>Receive</order></attribute>\
    </objectClass></objectClass></objects><interactions><interactionClass><name>HLAinteractionRoot</name>\
    <interactionClass><name>Command</name><sharing>PublishSubscribe</sharing>\
    <transportation>HLAreliable</transportation><order>Receive</order><parameter><name>Speed</name>\
    <dataType>HLAinteger32BE</dataType></parameter></interactionClass></interactionClass>\
    </interactions></objectModel>";

/// Send Directed Interaction (6.14) and Receive Directed Interaction (6.15): in the traffic, with the object
/// instance the interaction is sent to, and in the traces of both federates, decoded like any interaction.
#[test]
fn directed_interactions_are_streamed_and_traced_decoded() {
    use microrti_client::{
        AttributeHandleSet, FomModule, InteractionClassHandleSet, ParameterHandleValueMap,
    };
    let (rti, api) = admin::start(|_| {});
    let address = rti.address(microrti::TransportKind::Tcp);
    let robot = common::Federate::connect(&address);
    let operator = common::Federate::connect(&address);
    let fom = FomModule::content("RobotFOM.xml", Bytes::from_static(ROBOT_FOM.as_bytes()));
    robot.rti.create_federation_execution("Robots", &fom).unwrap();
    robot.rti.join_federation_execution_with_name("Robot", "Robot", "Robots").unwrap();
    operator.rti.join_federation_execution_with_name("Operator", "Operator", "Robots").unwrap();
    let robot_class = robot.rti.get_object_class_handle("HLAobjectRoot.Robot").unwrap();
    let label = robot.rti.get_attribute_handle(&robot_class, "Label").unwrap();
    let command = robot.rti.get_interaction_class_handle("HLAinteractionRoot.Command").unwrap();
    let speed = robot.rti.get_parameter_handle(&command, "Speed").unwrap();
    let labels = AttributeHandleSet::from([label]);
    let commands = InteractionClassHandleSet::from([command.clone()]);
    robot.rti.publish_object_class_attributes(&robot_class, &labels).unwrap();
    robot.rti.subscribe_object_class_directed_interactions(&robot_class, &commands).unwrap();
    operator.rti.subscribe_object_class_attributes(&robot_class, &labels).unwrap();
    operator.rti.publish_object_class_directed_interactions(&robot_class, &commands).unwrap();
    let instance = robot.rti.register_object_instance(&robot_class).unwrap();
    operator.wait_for("the robot", |callback| matches!(callback, Callback::DiscoverObjectInstance { .. }));

    let federates = api.get("/v1/federations/Robots/federates").data();
    let handle = |name: &str| {
        federates["items"].as_array().unwrap().iter().find(|item| item["name"] == name).unwrap()["handle"]
            .as_u64()
            .unwrap()
    };
    let (robot_handle, operator_handle) = (handle("Robot"), handle("Operator"));
    let trace = |federate: u64, service: &str| {
        let path = format!("/v1/federations/Robots/federates/{federate}/trace");
        api.send("PUT", &path, &[], Some(&format!(r#"{{"enabled": true, "services": ["{service}"]}}"#)))
            .data();
        // Bounded, so that a record that never comes fails the test instead of blocking it.
        api.stream(
            &format!("{path}/stream?max_records=1&max_seconds=10"),
            &[("accept", "application/x-ndjson")],
        )
        .2
    };
    let mut sent = trace(operator_handle, "SendDirectedInteraction");
    let mut received = trace(robot_handle, "ReceiveDirectedInteraction");
    let (_, _, mut traffic) = api.stream(
        "/v1/federations/Robots/traffic/stream?kind=directed_interaction&max_records=1&max_seconds=10",
        &[("accept", "application/x-ndjson")],
    );
    let reading = std::thread::spawn(move || {
        (
            read_records(&mut traffic, false),
            read_records(&mut sent, false),
            read_records(&mut received, false),
        )
    });
    let values = ParameterHandleValueMap::from([(speed, Bytes::from_static(&[0, 0, 0, 7]))]);
    operator.rti.send_directed_interaction(&command, &instance, &values, b"go").unwrap();
    robot.wait_for("the command", |callback| matches!(callback, Callback::ReceiveDirectedInteraction { .. }));
    let (traffic, sent, received) = reading.join().unwrap();
    assert_eq!((traffic.len(), sent.len(), received.len()), (1, 1, 1), "{traffic:?} {sent:?} {received:?}");

    let object = traffic[0]["object"].as_str().expect("the object instance, a string of digits").to_owned();
    assert!(object.parse::<u64>().is_ok(), "{}", traffic[0]);
    assert_eq!(
        (traffic[0]["kind"].as_str(), traffic[0]["class"].as_str(), traffic[0]["federate"].as_u64()),
        (Some("directed_interaction"), Some("HLAinteractionRoot.Command"), Some(operator_handle)),
        "{}",
        traffic[0]
    );
    assert_eq!(traffic[0]["tag"], "676f");
    let name = operator.rti.get_object_instance_name(&instance).unwrap();
    assert_eq!(traffic[0]["object_name"], name);
    assert_eq!(traffic[0]["federate_name"], "Operator");
    assert_eq!(traffic[0]["parameters"]["Speed"]["decoded"], serde_json::json!({"int32": 7}));

    for (record, service, direction) in [
        (&sent[0], "SendDirectedInteraction", "call"),
        (&received[0], "ReceiveDirectedInteraction", "callback"),
    ] {
        assert_eq!(
            (record["service"].as_str(), record["direction"].as_str()),
            (Some(service), Some(direction))
        );
        let arguments = &record["arguments"];
        assert_eq!(arguments.get("debug"), None, "decoded, not shown as debug: {record}");
        assert_eq!(arguments["class"], "HLAinteractionRoot.Command", "{record}");
        assert_eq!(arguments["object"]["handle"], object.as_str(), "{record}");
        assert_eq!(arguments["object"]["class"], "HLAobjectRoot.Robot", "{record}");
        assert_eq!(arguments["parameters"]["Speed"]["decoded"], serde_json::json!({"int32": 7}), "{record}");
        assert_eq!(arguments["tag"], "676f", "{record}");
    }
    assert_eq!(received[0]["arguments"]["producing_federate"], operator_handle);

    operator.rti.resign_federation_execution(microrti_client::ResignAction::DeleteObjects).unwrap();
    robot.rti.resign_federation_execution(microrti_client::ResignAction::DeleteObjects).unwrap();
    robot.rti.destroy_federation_execution("Robots").unwrap();
    operator.disconnect();
    robot.disconnect();
    rti.shutdown();
}

/// A federate fails early: in its join, its declarations. A rule traces it from there on, and again when it
/// is started again, under a handle that nobody could name before.
#[test]
fn a_rule_traces_federates_from_their_join_on() {
    use microrti_client::{FomModule, ResignAction};

    let traces = TempDirectory::new("rules");
    let directory = traces.0.clone();
    let (rti, api) = admin::start(move |settings| {
        settings.admin.trace_directory = directory;
        settings.admin.reader_token = Some(microrti::AdminToken::new("a-reader").unwrap());
        settings.admin.admin_token = Some(microrti::AdminToken::new("an-admin").unwrap());
    });
    let (reader, api) = (api.token("a-reader"), api.token("an-admin"));
    let rules = || api.get("/v1/trace-rules").data();
    let add = |rule: &Value| api.send("POST", "/v1/trace-rules", &[], Some(&rule.to_string()));
    assert_eq!(rules(), serde_json::json!({ "items": [], "total": 0 }));
    let directory = traces.0.join("twin").display().to_string();
    let rule = serde_json::json!({ "federation": "Lunch", "federate_name": "Twin",
        "config": { "destination": "both", "file": { "directory": directory } } });
    let added = add(&rule).data();
    assert_eq!((added["id"].as_u64(), &added["config"]["enabled"]), (Some(1), &Value::from(true)));
    assert_eq!(
        (&added["federation"], &added["federate_name"]),
        (&rule["federation"], &rule["federate_name"])
    );
    assert_eq!(added.get("federate_type"), None);
    assert_eq!(added["config"]["file"]["directory"], directory);
    assert_eq!(rules()["items"], serde_json::json!([added]));
    assert_eq!(reader.get("/v1/trace-rules").data()["items"], serde_json::json!([added]));
    assert!(!traces.0.exists(), "nothing is written before there is something to write");

    // The others are not traced.
    let lunch = Lunch::start(&rti);
    let trace = |handle: u64| format!("/v1/federations/Lunch/federates/{handle}/trace");
    for name in ["Waiter", "Cook"] {
        assert_eq!(api.get(&trace(handle_of(&api, name))).data()["enabled"], false, "{name}");
    }

    // The one the rule is for is, its join included, which shows its modules without their content.
    let restaurant = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
    let twin = common::Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    let join = || {
        twin.rti
            .join_federation_execution_with_name_and_modules(
                "Twin",
                "Server",
                "Lunch",
                &[FomModule::file(restaurant)],
            )
            .unwrap();
        handle_of(&api, "Twin")
    };
    let first = join();
    twin.rti.get_object_class_handle("HLAobjectRoot.Nothing").unwrap_err();
    let records = |handle: u64, until: &str| -> Vec<Value> {
        let mut found = Vec::new();
        common::wait_until(until, || {
            let path = format!("{}/stream?since=0&max_seconds=0.2", trace(handle));
            let (status, _, mut stream) = api.stream(&path, &[("accept", "application/x-ndjson")]);
            assert_eq!(status, 200);
            found = read_records(&mut stream, false);
            found.iter().any(|record| record["service"] == until)
        });
        found
    };
    let configured = api.get(&trace(first)).data();
    assert_eq!(configured, added["config"]);
    let seen = records(first, "GetObjectClassHandle");
    let services: Vec<&str> = seen.iter().map(|record| record["service"].as_str().unwrap()).collect();
    // The synchronization point of the federation execution is announced to it at its join (4.16).
    assert_eq!(services, ["JoinFederationExecution", "AnnounceSynchronizationPoint", "GetObjectClassHandle"]);
    let joined = &seen[0];
    assert_eq!((&joined["direction"], &joined["federate"]), (&"call".into(), &first.into()));
    assert_eq!(joined["federation"], "Lunch");
    let arguments = joined["arguments"]["debug"].as_str().unwrap();
    assert!(
        arguments.contains("Twin") && arguments.contains("RestaurantFOMmodule-2025.xml ("),
        "{arguments}"
    );
    assert!(arguments.contains(" octets)") && arguments.len() < 1000, "{arguments}");
    assert!(joined["result"].is_object() && joined.get("exception").is_none(), "{joined}");
    assert_eq!(seen[2]["exception"]["kind"], "NameNotFound");
    let files = || -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    };
    assert_eq!(files().len(), 1);
    assert!(files()[0].starts_with("trace-rule-1-"), "{:?}", files());
    let file = std::path::Path::new(&directory).join(&files()[0]);
    common::wait_until("the file has the join", || {
        std::fs::read_to_string(&file).unwrap().contains("JoinFederationExecution")
    });

    // Started again, it has another handle, and is traced again. What is asked for it alone wins.
    let again = || {
        twin.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        join()
    };
    let second = again();
    assert_ne!(second, first);
    assert_eq!(records(second, "JoinFederationExecution")[0]["federate"], second);
    common::wait_until("it goes on in the file of the rule", || {
        let lines = std::fs::read_to_string(&file).unwrap();
        lines.lines().any(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            (&record["federate"], &record["service"]) == (&second.into(), &"JoinFederationExecution".into())
        })
    });
    assert_eq!(files().len(), 1);
    api.send("PUT", &trace(second), &[], Some(r#"{"enabled": false}"#)).data();
    assert_eq!(api.get(&trace(second)).data()["enabled"], false);
    twin.rti.get_object_class_handle("HLAobjectRoot.Nothing").unwrap_err();
    let third = again();
    assert_eq!(api.get(&trace(third)).data()["enabled"], true);

    // Of two rules that match, the last one added counts.
    let quiet = serde_json::json!({ "federate_type": "Server", "config": { "services": ["PublishObjectClassAttributes"] } });
    assert_eq!(add(&quiet).data()["id"], 2);
    let fourth = again();
    let narrow = api.get(&trace(fourth)).data();
    assert_eq!(
        (&narrow["destination"], &narrow["services"]),
        (&"stream".into(), &serde_json::json!(["PublishObjectClassAttributes"]))
    );

    // A rule that is removed is for nobody any more, but for those it traces already.
    for rule in [1, 2] {
        let path = format!("/v1/trace-rules/{rule}");
        assert_eq!(reader.send("DELETE", &path, &[], None).error(), "forbidden");
        let removed = api.send("DELETE", &path, &[], None).data();
        assert_eq!(removed, serde_json::json!({ "removed": true }));
        assert_eq!(api.send("DELETE", &path, &[], None).error(), "trace_rule_not_found");
    }
    assert_eq!(api.send("DELETE", "/v1/trace-rules/first", &[], None).error(), "invalid_parameter");
    assert_eq!(rules()["total"], 0);
    assert_eq!(api.get(&trace(fourth)).data()["enabled"], true);
    assert_eq!(api.get(&trace(again())).data()["enabled"], false);

    // The checks are those of the trace of a federate, and the actions are in the event log.
    assert_eq!(reader.send("POST", "/v1/trace-rules", &[], Some("{}")).error(), "forbidden");
    for (body, code) in [
        ("", "bad_request"),
        (r#"{"federate": "Twin"}"#, "bad_request"),
        (r#"{"federate_name": ""}"#, "invalid_parameter"),
        (r#"{"config": {"enabled": false}}"#, "invalid_parameter"),
        (r#"{"config": {"services": ["group:everything"]}}"#, "invalid_parameter"),
        (r#"{"config": {"file": {"directory": "/"}}}"#, "invalid_parameter"),
        (r#"{"config": {"file": {"files_to_keep": 0}}}"#, "invalid_parameter"),
    ] {
        let refused = api.send("POST", "/v1/trace-rules", &[], Some(body));
        assert_eq!((refused.status, refused.error()), (400, code.to_owned()), "{body}");
    }
    let actions = api.get("/v1/events?kind=admin_action").data();
    let targets: Vec<(&str, &str)> = actions["items"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .map(|event| &event["details"]["admin_action"])
        .map(|action| (action["action"].as_str().unwrap(), action["target"].as_str().unwrap()))
        .filter(|(action, _)| action.ends_with("_trace_rule"))
        .collect();
    assert_eq!(
        targets,
        [
            ("add_trace_rule", "trace rule 1"),
            ("add_trace_rule", "trace rule 2"),
            ("remove_trace_rule", "trace rule 1"),
            ("remove_trace_rule", "trace rule 2"),
        ]
    );
    twin.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    twin.disconnect();
    lunch.end();
    rti.shutdown();
}

/// Federates that come and go, as one that fails at its start and is started again and again, cost the
/// server neither a thread nor a file each, and what they write has a limit.
#[test]
fn what_a_rule_writes_is_bounded() {
    use microrti_client::ResignAction;

    const JOINS: usize = 40;
    let traces = TempDirectory::new("bounded");
    let directory = traces.0.clone();
    let (rti, api) = admin::start(move |settings| settings.admin.trace_directory = directory);
    let rule = serde_json::json!({ "federate_name": "Twin", "config": {
        "destination": "file", "file": { "files_to_keep": 1, "max_file_size_mb": "1" } } });
    assert_eq!(api.send("POST", "/v1/trace-rules", &[], Some(&rule.to_string())).data()["id"], 1);
    let lunch = Lunch::start(&rti);
    let twin = common::Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    let join = || twin.rti.join_federation_execution_with_name("Twin", "Server", "Lunch").unwrap();
    for _ in 0..JOINS {
        join();
        twin.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    }
    let files = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&traces.0).into_iter().flatten().map(|entry| entry.unwrap().path()).collect()
    };
    let joins = || {
        let text: String = files().iter().map(|file| std::fs::read_to_string(file).unwrap()).collect();
        text.lines().filter(|line| line.contains("\"JoinFederationExecution\"")).count()
    };
    common::wait_until("every join is written", || joins() == JOINS);
    assert_eq!(files().len(), 1, "{:?}", files());
    assert_eq!(api.get("/v1/events?kind=trace_limit_reached").data()["total"], 0);

    // More than the files of the rule hold: the oldest goes, which is told once.
    join();
    let attributes = [lunch.flavor.clone()].into_iter().collect();
    twin.rti.publish_object_class_attributes(&lunch.soda_class, &attributes).unwrap();
    let soda = twin.rti.register_object_instance(&lunch.soda_class).unwrap();
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from(vec![7; 100_000]))]);
    for _ in 0..30 {
        twin.rti.update_attribute_values(&soda, &values, b"").unwrap();
    }
    let told = admin::wait_for_event(&api, "kind=trace_limit_reached", |_| true);
    assert_eq!(told["level"], "warn");
    assert_eq!(
        told["details"],
        serde_json::json!({ "trace_limit_reached": { "rule": 1, "limit": "kept_files" } })
    );
    twin.rti.delete_object_instance(&soda, b"the end").unwrap();
    let last = || {
        let all = files();
        let newest = all.iter().max_by_key(|file| {
            let name = file.file_stem().unwrap().to_string_lossy().into_owned();
            name.rsplit('-').next().unwrap().parse::<u32>().unwrap()
        });
        // It may go at any time before.
        newest.and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default()
    };
    common::wait_until("the last call is written", || last().contains("\"DeleteObjectInstance\""));
    let sizes: Vec<u64> = files().iter().map(|file| file.metadata().unwrap().len()).collect();
    assert_eq!(sizes.len(), 1, "{:?}", files());
    assert!(sizes[0] <= 1024 * 1024, "{sizes:?}");
    assert_eq!(api.get("/v1/events?kind=trace_limit_reached").data()["total"], 1);
    twin.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    twin.disconnect();
    lunch.end();
    rti.shutdown();
}

/// A call whose arguments have no structured form is traced by its protobuf message, cut beyond 4 KiB: a
/// name may be of any length.
#[test]
fn a_trace_record_has_a_bounded_text() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let path = format!("/v1/federations/Lunch/federates/{waiter}/trace");
    api.send("PUT", &path, &[], Some(r#"{"enabled": true}"#)).data();
    let (_, _, mut stream) = api.stream(&format!("{path}/stream?max_records=1"), &[]);
    let reading = std::thread::spawn(move || read_records(&mut stream, true));
    let long = format!("HLAobjectRoot.{}", "é".repeat(100_000));
    lunch.waiter.rti.get_object_class_handle(&long).unwrap_err();
    let record = reading.join().unwrap().remove(0);
    assert_eq!(record["service"], "GetObjectClassHandle");
    let debug = record["arguments"]["debug"].as_str().unwrap();
    assert!(debug.len() <= 4096 && debug.ends_with('…') && debug.contains("ééé"), "{}", debug.len());
    let message = record["exception"]["message"].as_str().unwrap();
    assert!(message.len() <= 4096, "{}", message.len());
    lunch.end();
    rti.shutdown();
}
