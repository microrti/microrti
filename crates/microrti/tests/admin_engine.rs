//! End-to-end: the resources of the engine through the administration API, on a real federation
//! execution: federations, FOM, modules, time, synchronization points, objects, federates, declarations,
//! regions, known objects and lost federates.

use crate::common;

use common::Connect;
use common::admin::{self, Lunch};
use microrti::TransportKind;
use serde_json::Value;

fn find<'a>(items: &'a Value, key: &str, value: &str) -> &'a Value {
    items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item[key] == value)
        .unwrap_or_else(|| panic!("no {key} = {value} in {items}"))
}

/// The handle of a joined federate, by name.
fn handle_of(api: &admin::Api, name: &str) -> u64 {
    let federates = api.get("/v1/federations/Lunch/federates").data();
    find(&federates["items"], "name", name)["handle"].as_u64().unwrap()
}

#[test]
fn federations_and_their_fom() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let list = api.get("/v1/federations").data();
    assert_eq!(list["total"], 1);
    let summary = &list["items"][0];
    assert_eq!(
        (summary["name"].as_str(), summary["time_representation"].as_str()),
        (Some("Lunch"), Some("HLAinteger64Time"))
    );
    assert_eq!(summary["federates"], 2);
    assert!(summary["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(summary["created_by"]["host"], "127.0.0.1");
    assert_eq!(summary["created_by"]["session"].as_str().unwrap().len(), 16);

    let federation = api.get("/v1/federations/Lunch").data();
    assert_eq!(federation["hla_version"], "1516-2025");
    assert!(federation["modules"].as_u64().unwrap() >= 2, "the MIM and the Restaurant module");
    assert_eq!(federation.get("extended_merge"), None, "undefined: absent");
    assert_eq!(federation["sync_points"], 1);
    assert!(federation["objects"].as_u64().unwrap() >= 1);
    assert!(federation["switches"]["auto_provide"].is_boolean());
    let waiter = find(&federation["federates"], "name", "Waiter");
    assert_eq!((waiter["type"].as_str(), waiter["transport"].as_str()), (Some("Waiter"), Some("tcp")));
    assert_eq!(find(&federation["federates"], "name", "Cook")["transport"], "ws");
    assert_eq!(federation["created_by"], summary["created_by"]);

    let missing = api.get("/v1/federations/Nope");
    assert_eq!((missing.status, missing.error()), (404, "federation_not_found".to_owned()));
    let encoded = api.get("/v1/federations/Lu%6Ech");
    assert_eq!(encoded.data()["name"], "Lunch", "the name is percent-decoded");

    let fom = api.get("/v1/federations/Lunch/fom").data();
    assert_eq!(fom["object_classes"]["qualified_name"], "HLAobjectRoot");
    let text = fom.to_string();
    assert!(text.contains("\"qualified_name\":\"HLAobjectRoot.Food.Drink.Soda\""), "the tree holds the Soda");
    assert!(text.contains("\"name\":\"Flavor\"") && text.contains("\"data_type\":\"FlavorType\""));
    assert_eq!(fom["interaction_classes"]["qualified_name"], "HLAinteractionRoot");
    assert!(fom["dimensions"].is_array() && fom["data_types"].as_array().unwrap().len() > 10);
    let xml = api.get("/v1/federations/Lunch/fom?format=xml");
    assert_eq!(xml.header("content-type").as_deref(), Some("application/xml"));
    assert!(xml.text.contains("objectModel") && xml.text.contains("Soda"));
    let by_accept = api.send("GET", "/v1/federations/Lunch/fom", &[("accept", "application/xml")], None);
    assert!(by_accept.text.starts_with('<'), "{}", &by_accept.text[..40.min(by_accept.text.len())]);

    let modules = api.get("/v1/federations/Lunch/fom/modules").data();
    let items = modules["items"].as_array().unwrap();
    assert_eq!(items[0]["is_mim"], true);
    let restaurant =
        items.iter().find(|module| module["designator"].as_str().unwrap().contains("Restaurant")).unwrap();
    assert_eq!(restaurant["brought_by"]["service"], "create");
    let index = restaurant["index"].as_u64().unwrap();
    let content = api.get(&format!("/v1/federations/Lunch/fom/modules/{index}"));
    assert!(content.text.contains("Restaurant FOM Module Example"));
    assert_eq!(api.get("/v1/federations/Lunch/fom/modules/99").error(), "module_not_found");
    assert_eq!(api.get("/v1/federations/Lunch/fom/modules/x").status, 400);
    lunch.end();
    rti.shutdown();
}

#[test]
fn time_sync_points_objects_and_federates() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let cook = handle_of(&api, "Cook");

    let time = api.get("/v1/federations/Lunch/time").data();
    assert_eq!(time["total"], 2);
    let row = find(&time["items"], "name", "Waiter");
    // Times are the message LogicalTime: an HLAinteger64Time is an integer of 64 bits, a string.
    assert_eq!(
        (
            row["regulating"].as_bool(),
            row["logical_time"]["integer"].as_str(),
            row["lookahead"]["integer"].as_str()
        ),
        (Some(true), Some("5"), Some("1"))
    );
    assert_eq!(row["grants"], "1", "the server counts the grants");
    let row = find(&time["items"], "name", "Cook");
    assert_eq!((row["constrained"].as_bool(), row["grants"].as_str()), (Some(true), Some("0")));

    let points = api.get("/v1/federations/Lunch/sync-points").data();
    let ready = find(&points["items"], "label", "Ready");
    assert_eq!(ready["tag"], "676f", "the tag in hexadecimal");
    assert_eq!(ready["registered_by"], waiter);

    let food = api.get("/v1/federations/Lunch/objects?class=Food.Drink").data();
    assert_eq!(food["total"], 1, "the subclasses are included, the MOM objects are not");
    let soda = &food["items"][0];
    assert_eq!(
        (soda["name"].as_str(), soda["class"]["name"].as_str()),
        (Some("Soda1"), Some("HLAobjectRoot.Food.Drink.Soda"))
    );
    assert_eq!(soda["registered_by"]["federate"]["handle"], waiter);
    let by_handle =
        api.get(&format!("/v1/federations/Lunch/objects?class={}", soda["class"]["handle"])).data();
    assert_eq!(by_handle["total"], 1);
    let mom = api.get("/v1/federations/Lunch/objects?registered_by=rti").data();
    assert!(mom["total"].as_u64().unwrap() >= 1, "the MOM instances");
    assert!(
        mom["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|object| object["registered_by"] == serde_json::json!({ "rti": true }))
    );
    // Object handles are strings of decimal digits: those of the MOM, from 2^63 on, would not survive a
    // reader that holds numbers as doubles. The path takes the same digits.
    let mom_handle = mom["items"][0]["handle"].as_str().expect("a string").to_owned();
    assert!(mom_handle.parse::<u64>().unwrap() >= 1 << 63, "{mom_handle}");
    let mom_object = api.get(&format!("/v1/federations/Lunch/objects/{mom_handle}")).data();
    assert_eq!(mom_object["handle"], mom_handle.as_str());
    let all = api.get("/v1/federations/Lunch/objects").data()["total"].as_u64().unwrap();
    let mut seen = 0;
    let mut path = "/v1/federations/Lunch/objects?limit=1".to_owned();
    loop {
        let page = api.get(&path).data();
        seen += page["items"].as_array().unwrap().len() as u64;
        match page["next_cursor"].as_str() {
            Some(cursor) => path = format!("/v1/federations/Lunch/objects?limit=1&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(seen, all);
    assert_eq!(api.get("/v1/federations/Lunch/objects?class=Nothing").error(), "invalid_parameter");

    let soda_handle = soda["handle"].as_str().expect("a string of decimal digits");
    let object = api.get(&format!("/v1/federations/Lunch/objects/{soda_handle}")).data();
    let flavor = find(&object["attributes"], "name", "Flavor");
    assert_eq!((flavor["owner"].as_u64(), flavor["ownership"].as_str()), (Some(waiter), Some("owned")));
    assert!(flavor.get("last_value").is_some());
    let known = object["known_by"].as_array().unwrap();
    assert!(known.iter().any(|entry| entry["federate"] == cook), "{known:?}");
    assert_eq!(api.get("/v1/federations/Lunch/objects/999999").error(), "object_not_found");

    let federates = api.get("/v1/federations/Lunch/federates").data();
    let record = find(&federates["items"], "name", "Waiter");
    assert_eq!((record["type"].as_str(), record["regulating"].as_bool()), (Some("Waiter"), Some(true)));
    assert_eq!(record["session"].as_str().unwrap().len(), 16);
    assert!(record["joined_at"].as_str().unwrap().ends_with('Z'));
    let detail = api.get(&format!("/v1/federations/Lunch/federates/{waiter}")).data();
    assert_eq!(detail["transport"], "tcp");
    assert!(detail["peer"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert!(admin::uint64(&detail["counters"]["objects_registered"]).unwrap() >= 1);
    assert!(admin::uint64(&detail["counters"]["updates_sent"]).unwrap() >= 1);
    assert_eq!(detail["time"]["grants"], "1");
    assert_eq!(find(&detail["sync_points"], "label", "Ready")["label"], "Ready");
    assert!(detail["switches"]["convey_region_designator_sets"].is_boolean());
    assert_eq!(api.get("/v1/federations/Lunch/federates/99").error(), "federate_not_found");
    assert_eq!(api.get("/v1/federations/Nope/federates/1").error(), "federation_not_found");
    assert_eq!(api.get("/v1/federations/Lunch/federates/x").error(), "invalid_parameter");

    let declarations =
        api.get(&format!("/v1/federations/Lunch/federates/{waiter}/declarations?scope=user")).data();
    let published = declarations["object_classes"].as_array().unwrap();
    assert!(
        published.iter().any(|row| row["attribute"]["name"] == "Flavor" && row["published"] == true),
        "{published:?}"
    );
    let subscribed = api.get(&format!("/v1/federations/Lunch/federates/{cook}/declarations")).data();
    assert!(subscribed["object_classes"].as_array().unwrap().iter().any(|row| row["subscribed"] == "active"));
    assert_eq!(
        api.get(&format!("/v1/federations/Lunch/federates/{waiter}/declarations?scope=x")).error(),
        "invalid_parameter"
    );
    let ddm = api.get(&format!("/v1/federations/Lunch/federates/{waiter}/ddm")).data();
    assert!(ddm["regions"].is_array() && ddm["update_associations"].is_array());
    let known = api.get(&format!("/v1/federations/Lunch/federates/{cook}/known-objects")).data();
    let soda_known = find(&known["items"], "name", "Soda1");
    assert_eq!(soda_known["known_class"]["name"], "HLAobjectRoot.Food.Drink.Soda");
    lunch.end();
    rti.shutdown();
}

#[test]
fn lost_federates_are_kept_by_the_server() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    assert_eq!(api.get("/v1/federations/Lunch/lost-federates").data()["total"], 0);
    let guest = Connect::to(&rti.address(TransportKind::Tcp)).connect().unwrap();
    guest.rti.join_federation_execution_with_name("Guest", "Diner", "Lunch").unwrap();
    // The connection ends without Disconnect: the federate is lost (4.1.6).
    guest.rti.close();
    admin::wait_for_event(&api, "kind=federate_lost", |_| true);
    let lost = api.get("/v1/federations/Lunch/lost-federates").data();
    assert_eq!(lost["total"], 1);
    let guest = &lost["items"][0];
    assert_eq!(
        (guest["name"].as_str(), guest["type"].as_str(), guest["host"].as_str()),
        (Some("Guest"), Some("Diner"), Some("127.0.0.1"))
    );
    assert!(guest["handle"].is_u64() && guest["lost_at"].as_str().unwrap().ends_with('Z'));
    assert!(!guest["cause"].as_str().unwrap().is_empty());
    assert_eq!(api.get("/v1/federations/Nope/lost-federates").error(), "federation_not_found");
    lunch.end();
    rti.shutdown();
}

#[test]
fn a_server_without_federations_lists_none() {
    let (rti, api) = admin::start(|_| {});
    let list = api.get("/v1/federations").data();
    assert_eq!((list["total"].as_u64(), list["items"].as_array().map(Vec::len)), (Some(0), Some(0)));
    rti.shutdown();
}

#[test]
fn performance_and_exceptions_of_a_federate() {
    use microrti_client::{AttributeHandleValueMap, Bytes, ExceptionKind};
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let cook = handle_of(&api, "Cook");

    // The sampler reads the session statistics once a second: calls made while it samples show as a rate.
    let deadline = std::time::Instant::now() + common::WAIT;
    let performance = loop {
        lunch.waiter.rti.query_galt().unwrap();
        let performance = api.get(&format!("/v1/federations/Lunch/federates/{waiter}/performance")).data();
        if performance["windows"][1]["calls_per_second"].as_f64().unwrap() > 0.0 {
            break performance;
        }
        assert!(std::time::Instant::now() < deadline, "no rate measured: {performance}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // The windows of 1, 10 and 60 seconds, in that order.
    let windows = performance["windows"].as_array().unwrap();
    let lengths: Vec<_> = windows.iter().map(|window| window["seconds"].as_u64()).collect();
    assert_eq!(lengths, [Some(1), Some(10), Some(60)]);
    for values in windows {
        let window = &values["seconds"];
        assert!(values["callbacks_per_second"].is_number(), "{window}: {values}");
        assert!(values["calls_per_second"].is_number(), "{window}: {values}");
        // The averages and maxima are numbers when the window measured something, absent otherwise.
        for optional in
            ["queue_ms_avg", "queue_ms_max", "callback_response_ms_avg", "callback_response_ms_max"]
        {
            assert!(values.get(optional).is_none_or(Value::is_number), "{window}: {values}");
        }
    }
    assert!(admin::uint64(&performance["totals"]["calls"]).unwrap() >= 5);
    assert_eq!(performance["totals"]["exceptions"], "0");
    // No reason: absent.
    assert_eq!(performance["status"], serde_json::json!({ "connection": "ok", "performance": "ok" }));
    assert!(admin::uint64(&performance["queue"]["callbacks_waiting"]).is_some());

    // The cook updates an attribute it does not own, three times.
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    for _ in 0..3 {
        let refused = lunch.cook.rti.update_attribute_values(&lunch.soda, &values, b"").unwrap_err();
        assert_eq!(refused.kind, ExceptionKind::AttributeNotOwned);
    }
    let exceptions = api.get(&format!("/v1/federations/Lunch/federates/{cook}/exceptions")).data();
    assert_eq!(exceptions["total"], 3);
    let last = &exceptions["items"][0];
    assert_eq!(
        (last["service"].as_str(), last["exception"].as_str()),
        (Some("UpdateAttributeValues"), Some("AttributeNotOwned"))
    );
    assert!(last["hint"].as_str().unwrap().contains("owns"));
    assert_eq!(last["command"], "microrti-cli federation object F O");
    let event = admin::wait_for_event(&api, "kind=service_exception", |event| {
        event["details"]["service_exception"]["exception"] == "AttributeNotOwned"
    });
    assert_eq!((&event["hint"], &event["command"]), (&last["hint"], &last["command"]));
    assert!(last["time"].as_str().unwrap().ends_with('Z') && !last["message"].as_str().unwrap().is_empty());
    let performance = api.get(&format!("/v1/federations/Lunch/federates/{cook}/performance")).data();
    assert_eq!(performance["totals"]["exceptions"], "3");
    // One event for the three: the event log is not flooded.
    let events = api.get("/v1/events?kind=service_exception").data();
    assert_eq!(events["total"], 1, "{events}");
    assert_eq!(events["items"][0]["details"]["service_exception"]["count"], "1");
    assert_eq!(events["items"][0]["federate"]["name"], "Cook");
    assert_eq!(api.get("/v1/federations/Lunch/federates/99/exceptions").error(), "federate_not_found");
    assert_eq!(api.get(&format!("/v1/federations/Lunch/federates/{waiter}/exceptions")).data()["total"], 0);
    lunch.end();
    rti.shutdown();
}

/// One answer tells what an operator looks at first, and it is what the resources it gathers tell.
#[test]
fn the_overview_shows_who_waits_for_whom_and_since_when() {
    use microrti_client::{Callback, LogicalTime};

    let (rti, api) = admin::start(|_| {});
    let nothing = serde_json::json!({
        "counts": { "sessions": 0, "connected": 0, "federates": 0, "federations": 0 }, "federations": []
    });
    assert_eq!(api.get("/v1/overview").data(), nothing);

    let lunch = Lunch::start(&rti);
    let (waiter, cook) = (handle_of(&api, "Waiter"), handle_of(&api, "Cook"));
    let overview = || api.get("/v1/overview").data();
    let first = overview();
    assert_eq!(
        first["counts"],
        serde_json::json!({ "sessions": 2, "connected": 2, "federates": 2, "federations": 1 })
    );
    let shown = first["federations"][0].clone();
    assert_eq!(shown["federation"], api.get("/v1/federations").data()["items"][0]);
    assert_eq!(shown["time"], api.get("/v1/federations/Lunch/time").data()["items"]);
    assert_eq!(shown["sync_points"], api.get("/v1/federations/Lunch/sync-points").data()["items"]);
    assert_eq!(shown["sync_points"][0]["pending"], serde_json::json!([waiter, cook]));
    assert_eq!((shown.get("save"), shown.get("restore"), &shown["lost_federates"]), (None, None, &0.into()));
    for (index, handle) in [waiter, cook].into_iter().enumerate() {
        let load = &shown["load"][index];
        assert_eq!(load["handle"], handle);
        assert!(load["calls_per_second"].is_number() && load["callbacks_per_second"].is_number(), "{load}");
        assert_eq!(load["callbacks_waiting"], "0");
        assert_eq!(load["status"], serde_json::json!({ "connection": "ok", "performance": "ok" }));
    }

    // The waiter, at 5 with a lookahead of 1, keeps the cook from 100 (8.1.6).
    let row = |overview: &serde_json::Value, handle: u64| {
        let rows = overview["federations"][0]["time"].as_array().unwrap();
        rows.iter().find(|row| row["handle"] == handle).unwrap().clone()
    };
    let before = row(&first, cook);
    assert_eq!((&before["state"], &before["held_by"]), (&"granted".into(), &serde_json::json!([])));
    lunch.cook.rti.time_advance_request(LogicalTime::Integer64(100)).unwrap();
    let held = row(&overview(), cook);
    assert_eq!((&held["state"], &held["held_by"]), (&"advancing".into(), &serde_json::json!([waiter])));
    // RFC 3339 in UTC with the same number of digits: the order of the texts is that of the times.
    let since = |row: &serde_json::Value| row["state_since"].as_str().unwrap().to_owned();
    assert!(since(&held) > since(&before), "{held} {before}");
    assert_eq!(since(&row(&overview(), cook)), since(&held), "it has not changed since");
    let detail = api.get(&format!("/v1/federations/Lunch/federates/{cook}")).data();
    assert_eq!(detail["time"], held);

    // A federation save waits for those that have not reported its end (4.22).
    lunch.waiter.rti.request_federation_save("Soup").unwrap();
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.wait_for("the instruction to save", |callback| {
            matches!(callback, Callback::InitiateFederateSave { .. })
        });
    }
    let save = overview()["federations"][0]["save"].clone();
    assert_eq!((&save["label"], &save["state"]), (&"Soup".into(), &"in_progress".into()));
    assert_eq!(save["unfinished"], serde_json::json!([waiter, cook]));
    assert!(save["since"].as_str().unwrap() > since(&held).as_str(), "{save}");
    assert_eq!(api.get("/v1/federations/Lunch").data()["save"]["in_progress"], save);
    lunch.cook.rti.federate_save_begun().unwrap();
    lunch.cook.rti.federate_save_complete().unwrap();
    let save = overview()["federations"][0]["save"].clone();
    assert_eq!(save["unfinished"], serde_json::json!([waiter]));
    lunch.waiter.rti.federate_save_begun().unwrap();
    lunch.waiter.rti.federate_save_complete().unwrap();
    assert_eq!(overview()["federations"][0].get("save"), None);

    // So does a restore (4.31), after which the cook waits as it did at the save, since now.
    lunch.waiter.rti.request_federation_restore("Soup").unwrap();
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.wait_for("the instruction to restore", |callback| {
            matches!(callback, Callback::InitiateFederateRestore { .. })
        });
    }
    let restore = overview()["federations"][0]["restore"].clone();
    assert_eq!(restore["unfinished"], serde_json::json!([waiter, cook]));
    assert!(restore["since"].as_str().is_some(), "{restore}");
    lunch.waiter.rti.federate_restore_complete().unwrap();
    assert_eq!(overview()["federations"][0]["restore"]["unfinished"], serde_json::json!([cook]));
    lunch.cook.rti.federate_restore_complete().unwrap();
    let restored = overview();
    assert_eq!(restored["federations"][0].get("restore"), None);
    let again = row(&restored, cook);
    assert_eq!(again["held_by"], serde_json::json!([waiter]));
    assert!(since(&again) > since(&held));

    // The grant ends the wait.
    lunch.waiter.rti.time_advance_request(LogicalTime::Integer64(200)).unwrap();
    lunch.cook.wait_for("the grant", |callback| matches!(callback, Callback::TimeAdvanceGrant { .. }));
    let granted = row(&overview(), cook);
    assert_eq!((&granted["state"], &granted["held_by"]), (&"granted".into(), &serde_json::json!([])));
    assert!(since(&granted) > since(&again));

    // A point that every federate has reached is not waited for any more; a federate that is lost counts.
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.rti.synchronization_point_achieved("Ready", true).unwrap();
    }
    assert_eq!(overview()["federations"][0]["sync_points"], serde_json::json!([]));
    let session = api.get(&format!("/v1/federations/Lunch/federates/{cook}")).data()["session"].clone();
    let path = format!("/v1/sessions/{}", session.as_str().unwrap());
    assert_eq!(api.send("DELETE", &path, &[], None).status, 200);
    let last = overview();
    let shown = &last["federations"][0];
    assert_eq!((&shown["lost_federates"], &shown["federation"]["federates"]), (&1.into(), &1.into()));
    assert_eq!((shown["time"].as_array().unwrap().len(), shown["load"].as_array().unwrap().len()), (1, 1));
    rti.shutdown();
}

/// A FOM module with `attributes` attributes on the class `Bag`, alternately of `Wides` (empty records
/// with a field name of 4 096 octets) and of `Tokens` (arrays of `HLAtoken`).
fn bag_module(attributes: usize) -> String {
    let long = "N".repeat(4096);
    let mut text = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">\
         <objects><objectClass><name>HLAobjectRoot</name><objectClass><name>Bag</name><sharing>PublishSubscribe</sharing>",
    );
    for n in 0..attributes {
        let data_type = if n % 2 == 0 { "Wides" } else { "Tokens" };
        text.push_str(&format!(
            "<attribute><name>a{n}</name><dataType>{data_type}</dataType><updateType>Conditional</updateType>\
             <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>\
             <transportation>HLAreliable</transportation><order>Receive</order></attribute>"
        ));
    }
    text.push_str(&format!(
        "</objectClass></objectClass></objects><dataTypes><arrayDataTypes>\
         <arrayData><name>Wides</name><dataType>Wide</dataType><cardinality>Dynamic</cardinality><encoding>HLAvariableArray</encoding></arrayData>\
         <arrayData><name>Tokens</name><dataType>HLAtoken</dataType><cardinality>Dynamic</cardinality><encoding>HLAvariableArray</encoding></arrayData>\
         </arrayDataTypes><fixedRecordDataTypes>\
         <fixedRecordData><name>Wide</name><encoding>HLAfixedRecord</encoding><field><name>{long}</name><dataType>HLAtoken</dataType></field></fixedRecordData>\
         </fixedRecordDataTypes></dataTypes></objectModel>"
    ));
    text
}

/// The octets of the response to a GET, status line and headers included, read to its end.
fn response_size(base: &str, path: &str) -> usize {
    use std::io::{Read, Write};
    let address = base.strip_prefix("http://").expect("plain HTTP");
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        admin::TOKEN
    );
    stream.write_all(request.as_bytes()).unwrap();
    let (mut total, mut buffer) = (0, vec![0u8; 1 << 16]);
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return total,
            Ok(read) => total += read,
        }
    }
}

/// An object whose 64 attributes hold 4 octets each, which the FOM makes decode into a megabyte or two
/// each (the second review: 306 MB for 320 attributes): the decoded values of one response share one
/// budget of 4 MiB of memory, so that the response stays of a few megabytes; the values past it are not
/// decoded, say so, and keep their octets.
#[test]
fn one_response_decodes_its_values_within_one_budget() {
    use microrti_client::{AttributeHandleSet, AttributeHandleValueMap, Bytes, FomModule, ResignAction};
    let attributes = 64;
    let (rti, api) = admin::start(|_| {});
    let base = rti.server().admin_endpoint().unwrap();
    let federate = common::Federate::connect(&rti.address(TransportKind::Tcp));
    let module = FomModule::content("Bag.xml", Bytes::from(bag_module(attributes)));
    federate.rti.create_federation_execution_with_modules("Bags", &[module]).unwrap();
    federate.rti.join_federation_execution_with_name("Filler", "Filler", "Bags").unwrap();
    let class = federate.rti.get_object_class_handle("HLAobjectRoot.Bag").unwrap();
    let handles: Vec<_> = (0..attributes)
        .map(|n| federate.rti.get_attribute_handle(&class, &format!("a{n}")).unwrap())
        .collect();
    let set: AttributeHandleSet = handles.iter().cloned().collect();
    federate.rti.publish_object_class_attributes(&class, &set).unwrap();
    let instance = federate.rti.register_object_instance(&class).unwrap();
    // Wides: 256 records (1 MiB of names); Tokens: 65 536 tokens. 4 octets each.
    let values: AttributeHandleValueMap = handles
        .iter()
        .enumerate()
        .map(|(n, handle)| {
            let count: u32 = if n % 2 == 0 { 256 } else { 65_536 };
            (handle.clone(), Bytes::copy_from_slice(&count.to_be_bytes()))
        })
        .collect();
    federate.rti.update_attribute_values(&instance, &values, b"").unwrap();
    let listed = api.get("/v1/federations/Bags/objects?class=Bag").data();
    let handle = listed["items"][0]["handle"].as_str().unwrap().to_owned();
    let path = format!("/v1/federations/Bags/objects/{handle}");
    let size = response_size(&base, &path);
    assert!(size < 16 << 20, "a response of {size} octets");
    let object = api.get(&path).data();
    let shown: Vec<&Value> = object["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|attribute| attribute.get("last_value"))
        .map(|last| &last["value"])
        .collect();
    assert_eq!(shown.len(), attributes);
    let decoded = shown.iter().filter(|value| value.get("decoded").is_some()).count();
    let refused = shown
        .iter()
        .filter(|value| {
            value["error"]
                .as_str()
                .is_some_and(|error| error.starts_with("not decoded: the decoded values of one"))
        })
        .count();
    assert!(decoded >= 2 && decoded + refused == attributes, "{decoded} decoded, {refused} not");
    assert!(shown.iter().all(|value| value["raw"].as_str().is_some_and(|raw| raw.len() == 8)));
    federate.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    federate.rti.destroy_federation_execution("Bags").unwrap();
    federate.disconnect();
    rti.shutdown();
}

/// `GET /v1/server/dump` shows every object of every federation execution with its last values: all of
/// them share the one budget of the response, not one budget per object (the third review: 40 objects of
/// 4 such attributes made 128 MB). The values past it are not decoded, say so, and keep their octets.
#[test]
fn a_dump_decodes_the_values_of_all_its_objects_within_one_budget() {
    use microrti_client::{AttributeHandleSet, AttributeHandleValueMap, Bytes, FomModule, ResignAction};
    let (objects, attributes) = (40, 4);
    let (rti, api) = admin::start(|_| {});
    let base = rti.server().admin_endpoint().unwrap();
    let federate = common::Federate::connect(&rti.address(TransportKind::Tcp));
    let module = FomModule::content("Bag.xml", Bytes::from(bag_module(attributes)));
    federate.rti.create_federation_execution_with_modules("Bags", &[module]).unwrap();
    federate.rti.join_federation_execution_with_name("Filler", "Filler", "Bags").unwrap();
    let class = federate.rti.get_object_class_handle("HLAobjectRoot.Bag").unwrap();
    let handles: Vec<_> = (0..attributes)
        .map(|n| federate.rti.get_attribute_handle(&class, &format!("a{n}")).unwrap())
        .collect();
    let set: AttributeHandleSet = handles.iter().cloned().collect();
    federate.rti.publish_object_class_attributes(&class, &set).unwrap();
    // Wides: 256 records (1 MiB of names); Tokens: 65 536 tokens. 4 octets each.
    let values: AttributeHandleValueMap = handles
        .iter()
        .enumerate()
        .map(|(n, handle)| {
            let count: u32 = if n % 2 == 0 { 256 } else { 65_536 };
            (handle.clone(), Bytes::copy_from_slice(&count.to_be_bytes()))
        })
        .collect();
    for _ in 0..objects {
        let instance = federate.rti.register_object_instance(&class).unwrap();
        federate.rti.update_attribute_values(&instance, &values, b"").unwrap();
    }
    // The last values are cached as the updates are seen: wait for those of the last object.
    let listed = api.get("/v1/federations/Bags/objects?class=Bag&limit=1000").data();
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), objects);
    let last = format!("/v1/federations/Bags/objects/{}", items[objects - 1]["handle"].as_str().unwrap());
    common::wait_until("the last values of the last object", || {
        let object = api.get(&last).data();
        object["attributes"].as_array().unwrap().iter().filter(|a| a.get("last_value").is_some()).count()
            == attributes
    });

    let size = response_size(&base, "/v1/server/dump");
    assert!(size < 16 << 20, "a dump of {size} octets");
    let dump = api.get("/v1/server/dump").data();
    let bags = dump["federations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|federation| federation["federation"]["name"] == "Bags")
        .expect("the federation execution");
    let shown: Vec<&Value> = bags["objects"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|object| object["attributes"].as_array().unwrap())
        .filter_map(|attribute| attribute.get("last_value"))
        .map(|last| &last["value"])
        .collect();
    assert_eq!(shown.len(), objects * attributes);
    let decoded = shown.iter().filter(|value| value.get("decoded").is_some()).count();
    let refused = shown
        .iter()
        .filter(|value| {
            value["error"]
                .as_str()
                .is_some_and(|error| error.starts_with("not decoded: the decoded values of one"))
        })
        .count();
    assert!(
        decoded >= 2 && decoded <= 8 && decoded + refused == shown.len(),
        "{decoded} decoded, {refused} not"
    );
    assert!(shown.iter().all(|value| value["raw"].as_str().is_some_and(|raw| raw.len() == 8)));
    federate.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    federate.rti.destroy_federation_execution("Bags").unwrap();
    federate.disconnect();
    rti.shutdown();
}
