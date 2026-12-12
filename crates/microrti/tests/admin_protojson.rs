//! End-to-end: every JSON document of the administration API is the canonical ProtoJSON of the message
//! the schema declares for it (`crates/microrti-admin-proto/proto/microrti/admin/v1/`), on the answers of
//! a real server with a federation execution running: each body is read as that message (which refuses
//! unknown fields), written again with the options of the API (the names of the schema, every field
//! without presence), and must come out identical. A `null`, a missing field without presence, an integer
//! of 64 bits written as a number or an unknown field all break the equality.

use crate::common;

use std::io::BufRead;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use common::admin::{self, Api, Lunch, Reply, wait_for_event};
use common::{Connect, WAIT};
use microrti::{LogControl, TransportKind};
use microrti_admin_proto::v1;
use microrti_admin_proto::v1::traffic_record::Kind as TrafficKind;
use microrti_client::{
    AttributeHandleValueMap, AttributeSetRegionSetPair, Bytes, Callback, ExceptionKind, LogicalTime,
    ObjectInstanceHandle, ParameterHandleValueMap, RangeBounds,
};
use serde_json::Value;

/// Reads `text` as the ProtoJSON of `T` and checks that it is the canonical form: what `T` writes again,
/// value for value. Returns the message.
fn conforms<T: serde::de::DeserializeOwned + serde::Serialize>(text: &str) -> T {
    let name = std::any::type_name::<T>();
    let message: T =
        serde_json::from_str(text).unwrap_or_else(|error| panic!("not a {name} ({error}): {text}"));
    let written =
        serde_json::to_value(&message).unwrap_or_else(|error| panic!("{name} not written: {error}"));
    let read: Value = serde_json::from_str(text).unwrap_or_else(|error| panic!("not JSON ({error}): {text}"));
    assert_eq!(read, written, "the body is not the canonical ProtoJSON of {name}");
    message
}

/// A request, sent again while the rate limit of the API refuses it (429).
fn call(api: &Api, method: &str, path: &str, body: Option<&str>) -> Reply {
    let deadline = Instant::now() + WAIT;
    loop {
        let reply = api.send(method, path, &[], body);
        if reply.status != 429 {
            return reply;
        }
        assert!(Instant::now() < deadline, "{method} {path}: still rate-limited");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// An envelope with status `status`: its message `T`, after checking that it is canonical and has `data`.
fn answer<T: serde::de::DeserializeOwned + serde::Serialize>(
    api: &Api,
    method: &str,
    path: &str,
    body: Option<&str>,
    status: u16,
) -> T {
    let reply = call(api, method, path, body);
    assert_eq!(reply.status, status, "{method} {path}: {}", reply.text);
    let json = reply.json();
    assert!(json["data"].is_object(), "{method} {path}: no data: {}", reply.text);
    conforms(&reply.text)
}

fn get<T: serde::de::DeserializeOwned + serde::Serialize>(api: &Api, path: &str) -> T {
    answer(api, "GET", path, None, 200)
}

/// The lines of a JSON-lines stream, until it ends.
fn lines(reader: &mut impl BufRead) -> Vec<String> {
    reader.lines().map(|line| line.expect("read the stream")).filter(|line| !line.is_empty()).collect()
}

/// Opens a JSON-lines stream, again while the rate limit of the API refuses it.
fn ndjson(api: &Api, path: &str) -> std::io::BufReader<ureq::BodyReader<'static>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, content_type, reader) = api.stream(path, &[("accept", "application/x-ndjson")]);
        if status == 429 && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        assert_eq!((status, content_type.as_str()), (200, "application/x-ndjson"), "{path}");
        return reader;
    }
}

/// A log control that takes every filter.
struct AnyFilter(Mutex<String>);

impl LogControl for AnyFilter {
    fn filter(&self) -> String {
        self.0.lock().unwrap().clone()
    }

    fn set_filter(&self, filter: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = filter.to_owned();
        Ok(())
    }
}

#[test]
fn every_json_answer_is_the_canonical_protojson_of_its_message() {
    let (rti, api) = admin::start(|_| {});
    rti.server().set_log_control(Arc::new(AnyFilter(Mutex::new("info".to_owned()))));
    let (asked, stops) = mpsc::channel();
    let asked = Mutex::new(asked);
    rti.server().on_stop_request(move |grace| {
        let _ = asked.lock().unwrap().send(grace);
    });
    let lunch = Lunch::start(&rti);
    let waiter = &lunch.waiter.rti;
    let cook = &lunch.cook.rti;

    // Exceptions: a join refused (the diagnosis lists it) and an update of an attribute not owned.
    let twice = waiter.join_federation_execution_with_name("Again", "Waiter", "Lunch").unwrap_err();
    assert_eq!(twice.kind, ExceptionKind::FederateAlreadyExecutionMember);
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    let refused = cook.update_attribute_values(&lunch.soda, &values, b"").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::AttributeNotOwned);

    // Regions: a committed one associated for updates, a template with bounds not committed, and a
    // subscription with a region.
    let flavor_dimension = waiter.get_dimension_handle("SodaFlavor").unwrap();
    let dimensions = [flavor_dimension.clone()].into_iter().collect();
    let region = waiter.create_region(&dimensions).unwrap();
    waiter.set_range_bounds(&region, &flavor_dimension, RangeBounds::new(0, 2)).unwrap();
    waiter.commit_region_modifications(&[region.clone()].into_iter().collect()).unwrap();
    let flavor_with = |region: &microrti_client::RegionHandle| {
        [AttributeSetRegionSetPair::new(
            [lunch.flavor.clone()].into_iter().collect(),
            [region.clone()].into_iter().collect(),
        )]
    };
    waiter.associate_regions_for_updates(&lunch.soda, &flavor_with(&region)).unwrap();
    let template = waiter.create_region(&dimensions).unwrap();
    waiter.set_range_bounds(&template, &flavor_dimension, RangeBounds::new(1, 3)).unwrap();
    let wanted = cook.create_region(&dimensions).unwrap();
    cook.set_range_bounds(&wanted, &flavor_dimension, RangeBounds::new(0, 4)).unwrap();
    cook.commit_region_modifications(&[wanted.clone()].into_iter().collect()).unwrap();
    cook.subscribe_object_class_attributes_with_regions(&lunch.soda_class, &flavor_with(&wanted), true)
        .unwrap();

    // A third federate, whose session the administrator closes: a lost federate.
    let guest = Connect::to(&rti.address(TransportKind::Tcp)).connect().unwrap();
    guest.rti.join_federation_execution_with_name("Guest", "Diner", "Lunch").unwrap();
    let sessions: v1::SessionPageResponse = get(&api, "/v1/sessions");
    let guest_session = sessions
        .data
        .unwrap()
        .items
        .into_iter()
        .find(|session| session.federate.as_ref().is_some_and(|federate| federate.name == "Guest"))
        .expect("the session of the guest")
        .id;
    let closed: v1::ClosedResponse =
        answer(&api, "DELETE", &format!("/v1/sessions/{guest_session}"), None, 200);
    assert!(closed.data.unwrap().closed);
    wait_for_event(&api, "kind=federate_lost", |_| true);

    // The actions on the server.
    let filter: v1::LogFilterResponse =
        answer(&api, "PUT", "/v1/server/log", Some(r#"{"filter": "debug"}"#), 200);
    assert_eq!(filter.data.unwrap().filter, "debug");
    let stopping: v1::ShuttingDownResponse =
        answer(&api, "POST", "/v1/server/shutdown", Some(r#"{"grace_seconds": 0.5}"#), 202);
    assert!(stopping.data.unwrap().shutting_down);
    assert_eq!(stops.recv_timeout(WAIT).unwrap(), std::time::Duration::from_millis(500), "asked of the host");

    // Traces of both federates, then traffic: a registration, an update, an interaction, a deletion.
    let federates: v1::FederateSummaryPageResponse = get(&api, "/v1/federations/Lunch/federates");
    let handle = |name: &str| {
        federates.data.as_ref().unwrap().items.iter().find(|federate| federate.name == name).unwrap().handle
    };
    let (waiter_handle, cook_handle) = (handle("Waiter"), handle("Cook"));
    let federate_path = |handle: u32| format!("/v1/federations/Lunch/federates/{handle}");
    for handle in [waiter_handle, cook_handle] {
        let trace: v1::TraceConfigResponse = answer(
            &api,
            "PUT",
            &format!("{}/trace", federate_path(handle)),
            Some(r#"{"enabled": true}"#),
            200,
        );
        assert!(trace.data.unwrap().enabled);
    }
    let mut traffic = ndjson(&api, "/v1/federations/Lunch/traffic/stream?max_records=4");
    let reading = std::thread::spawn(move || lines(&mut traffic));
    let soda2 = waiter.register_object_instance(&lunch.soda_class).unwrap();
    let values = AttributeHandleValueMap::from([
        (lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 103])),
        (lunch.cups.clone(), Bytes::from_static(&[0, 3])),
    ]);
    waiter.update_attribute_values(&soda2, &values, b"refill").unwrap();
    let served = waiter
        .get_interaction_class_handle("HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed")
        .unwrap();
    let parameter = |name: &str| waiter.get_parameter_handle(&served, name).unwrap();
    waiter.publish_interaction_class(&served).unwrap();
    let parameters = ParameterHandleValueMap::from([
        // A fixed record of three HLAboolean, one that does not decode (two octets), an HLAboolean.
        (parameter("TemperatureOk"), Bytes::from_static(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1])),
        (parameter("AccuracyOk"), Bytes::from_static(&[0, 1])),
        (parameter("TimelinessOk"), Bytes::from_static(&[0, 0, 0, 1])),
    ]);
    waiter.send_interaction(&served, &parameters, b"served").unwrap();
    let unknown = ObjectInstanceHandle::from_encoded(Bytes::from_static(&[0, 0, 0, 0, 0, 0, 0x7f, 0xff]));
    assert_eq!(
        waiter.delete_object_instance(&unknown, b"").unwrap_err().kind,
        ExceptionKind::ObjectInstanceNotKnown
    );
    waiter.delete_object_instance(&soda2, b"gone").unwrap();
    cook.time_advance_request(LogicalTime::Integer64(3)).unwrap();
    lunch.cook.wait_for("the grant", |callback| matches!(callback, Callback::TimeAdvanceGrant { .. }));
    let traffic = reading.join().unwrap();
    let mut kinds: Vec<i32> = traffic.iter().map(|line| conforms::<v1::TrafficRecord>(line).kind).collect();
    kinds.sort_unstable();
    let expected =
        [TrafficKind::Update, TrafficKind::Interaction, TrafficKind::Register, TrafficKind::Delete];
    assert_eq!(kinds, expected.map(|kind| kind as i32));

    for handle in [waiter_handle, cook_handle] {
        let mut stream =
            ndjson(&api, &format!("{}/trace/stream?since=0&max_seconds=0.5", federate_path(handle)));
        let records: Vec<v1::TraceRecord> = lines(&mut stream).iter().map(|line| conforms(line)).collect();
        assert!(records.len() >= 3, "{records:?}");
        assert!(records.iter().all(|record| record.federate == handle));
    }

    // The events, from the first, as JSON lines.
    let events: v1::EventPageResponse = get(&api, "/v1/events?limit=1000");
    let total = events.data.as_ref().unwrap().total;
    assert!(total >= 10, "{total}");
    let mut stream = ndjson(&api, &format!("/v1/events/stream?since=0&max_records={total}"));
    let streamed: Vec<v1::Event> = lines(&mut stream).iter().map(|line| conforms(line)).collect();
    assert_eq!(streamed.len(), total as usize);
    let seq = events.data.unwrap().items[0].seq;
    let event: v1::EventResponse = get(&api, &format!("/v1/events/{seq}"));
    assert_eq!(event.data.unwrap().seq, seq);

    // Every other envelope.
    let _: v1::ServerResponse = get(&api, "/v1/server");
    let rule: v1::TraceRuleResponse =
        answer(&api, "POST", "/v1/trace-rules", Some(r#"{"federate_name": "Nobody"}"#), 200);
    let rules: v1::TraceRulePageResponse = get(&api, "/v1/trace-rules");
    assert_eq!(rules.data.unwrap().items, [rule.data.clone().unwrap()]);
    let path = format!("/v1/trace-rules/{}", rule.data.unwrap().id);
    let removed: v1::TraceRuleRemovedResponse = answer(&api, "DELETE", &path, None, 200);
    assert!(removed.data.unwrap().removed);
    let caller: v1::CallerResponse = get(&api, "/v1/caller");
    assert_eq!(caller.data.unwrap().role(), v1::caller::Role::Admin);
    let ticket: v1::PageTicketResponse = answer(&api, "POST", "/v1/page/ticket", None, 200);
    let body = serde_json::json!({ "ticket": ticket.data.unwrap().ticket }).to_string();
    let token: v1::PageTokenResponse = answer(&api, "POST", "/v1/page/token", Some(&body), 200);
    assert_eq!(token.data.unwrap().role(), v1::caller::Role::Admin);
    let ended: v1::PageTokenEndedResponse = answer(&api, "DELETE", "/v1/page/token", None, 200);
    assert!(!ended.data.unwrap().ended, "not a token of the page");
    let _: v1::SettingsResponse = get(&api, "/v1/server/settings");
    let _: v1::EnvironmentResponse = get(&api, "/v1/server/environment");
    let _: v1::AuthorizationResponse = get(&api, "/v1/server/authorization");
    let dump: v1::DumpResponse = get(&api, "/v1/server/dump");
    assert_eq!(dump.data.unwrap().federations.len(), 1);
    let sessions: v1::SessionPageResponse = get(&api, "/v1/sessions");
    let sessions = sessions.data.unwrap().items;
    assert_eq!(sessions.len(), 2, "the waiter and the cook");
    for session in &sessions {
        let detail: v1::SessionDetailResponse = get(&api, &format!("/v1/sessions/{}", session.id));
        assert!(detail.data.unwrap().configuration.is_some());
    }
    let federations: v1::FederationSummaryPageResponse = get(&api, "/v1/federations");
    assert_eq!(federations.data.unwrap().items.len(), 1);
    let _: v1::FederationResponse = get(&api, "/v1/federations/Lunch");
    let overview: v1::OverviewResponse = get(&api, "/v1/overview");
    assert_eq!(overview.data.unwrap().federations[0].load.len(), 2);
    let fom: v1::FomResponse = get(&api, "/v1/federations/Lunch/fom");
    assert!(fom.data.unwrap().object_classes.is_some());
    let not_empty = |count: usize, what: &str| assert!(count > 0, "{what}: an empty list proves little");
    let modules: v1::ModulePageResponse = get(&api, "/v1/federations/Lunch/fom/modules");
    not_empty(modules.data.unwrap().items.len(), "modules");
    let time: v1::TimeRowPageResponse = get(&api, "/v1/federations/Lunch/time");
    not_empty(time.data.unwrap().items.len(), "time");
    let points: v1::SyncPointPageResponse = get(&api, "/v1/federations/Lunch/sync-points");
    not_empty(points.data.unwrap().items.len(), "sync points");
    let objects: v1::ObjectSummaryPageResponse = get(&api, "/v1/federations/Lunch/objects?limit=1000");
    let objects = objects.data.unwrap().items;
    not_empty(objects.len(), "objects");
    for object in &objects {
        let _: v1::ObjectDetailResponse =
            get(&api, &format!("/v1/federations/Lunch/objects/{}", object.handle));
    }
    let lost: v1::LostFederatePageResponse = get(&api, "/v1/federations/Lunch/lost-federates");
    not_empty(lost.data.unwrap().items.len(), "lost federates");
    for handle in [waiter_handle, cook_handle] {
        let path = federate_path(handle);
        let _: v1::FederateDetailResponse = get(&api, &path);
        let _: v1::DeclarationsResponse = get(&api, &format!("{path}/declarations"));
        let ddm: v1::DdmResponse = get(&api, &format!("{path}/ddm"));
        not_empty(ddm.data.unwrap().regions.len(), "regions");
        let known: v1::KnownObjectPageResponse = get(&api, &format!("{path}/known-objects"));
        not_empty(known.data.unwrap().items.len(), "known objects");
        let _: v1::PerformanceResponse = get(&api, &format!("{path}/performance"));
        let _: v1::RaisedExceptionPageResponse = get(&api, &format!("{path}/exceptions"));
        let _: v1::TraceConfigResponse = get(&api, &format!("{path}/trace"));
    }
    let raised: v1::RaisedExceptionPageResponse =
        get(&api, &format!("{}/exceptions", federate_path(cook_handle)));
    not_empty(raised.data.unwrap().items.len(), "exceptions");
    for federation in ["Lunch", "Nope"] {
        let diagnosis: v1::DiagnoseJoinResponse =
            answer(&api, "POST", &format!("/v1/federations/{federation}/diagnose-join"), None, 200);
        assert!(diagnosis.data.unwrap().report.is_some());
    }

    // The bodies without envelope.
    let health = call(&api, "GET", "/healthz", None);
    assert_eq!(conforms::<v1::Health>(&health.text).status, "ok");
    for (path, status) in [("/v1/nothing", 404), ("/v1/federations/Nope", 404), ("/v1/events?limit=0", 400)] {
        let reply = call(&api, "GET", path, None);
        assert_eq!(reply.status, status, "{path}");
        assert!(conforms::<v1::ErrorBody>(&reply.text).error.is_some(), "{path}");
    }

    // On real data: an integer of 64 bits is a string of decimal digits, one of 32 bits a number. The
    // first instance of the MOM, the federation, has the handle 2^63.
    let reply = call(&api, "GET", "/v1/federations/Lunch/objects?registered_by=rti&limit=1000", None);
    let page = reply.data();
    assert!(admin::uint64(&reply.json()["revision"]).is_some(), "{}", reply.text);
    let handles: Vec<&Value> =
        page["items"].as_array().unwrap().iter().map(|object| &object["handle"]).collect();
    assert!(handles.contains(&&Value::from("9223372036854775808")), "{handles:?}");
    assert!(handles.iter().all(|handle| admin::uint64(handle).is_some_and(|handle| handle >= 1 << 63)));
    let federates = call(&api, "GET", "/v1/federations/Lunch/federates", None).data();
    assert!(
        federates["items"].as_array().unwrap().iter().all(|federate| federate["handle"].is_u64()),
        "{federates}"
    );
    assert!(federates["total"].is_u64());

    // The actions on the federation execution.
    let resigned: v1::ResignedResponse = answer(
        &api,
        "POST",
        &format!("{}/resign", federate_path(cook_handle)),
        Some(r#"{"resign_action": "no_action"}"#),
        200,
    );
    assert!(resigned.data.unwrap().resigned);
    let destroyed: v1::DestroyedResponse =
        answer(&api, "DELETE", "/v1/federations/Lunch?force=true&resign_action=delete_objects", None, 200);
    let destroyed = destroyed.data.unwrap();
    assert!(destroyed.destroyed);
    assert_eq!(destroyed.resigned, [waiter_handle]);

    drop(guest);
    lunch.cook.disconnect();
    lunch.waiter.disconnect();
    rti.shutdown();
}

#[test]
fn a_stream_reports_what_it_lost_as_the_message_dropped() {
    let (rti, api) = admin::start(|settings| settings.admin.event_log_capacity = 1);
    let federate = common::Federate::connect(&rti.address(TransportKind::Tcp));
    wait_for_event(&api, "kind=session_opened", |_| true);
    // server_started is no longer kept: the stream says so first.
    let mut stream = ndjson(&api, "/v1/events/stream?since=0&max_records=1");
    let lines = lines(&mut stream);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let dropped: v1::Dropped = conforms(&lines[0]);
    assert_eq!((dropped.kind.as_str(), dropped.count), ("dropped", 1));
    assert_eq!(serde_json::from_str::<Value>(&lines[0]).unwrap()["count"], "1", "64 bits: a string");
    let event: v1::Event = conforms(&lines[1]);
    assert_eq!(event.seq, 2);
    federate.disconnect();
    rti.shutdown();
}

/// The check above fails on what is not canonical ProtoJSON: without this, a passing run would prove
/// nothing.
#[test]
fn the_check_refuses_what_is_not_canonical() {
    let canonical = serde_json::to_string(&v1::LogFilterResponse {
        as_of: "2026-12-09T10:00:00.000Z".to_owned(),
        revision: 7,
        data: Some(v1::LogFilter { filter: "info".to_owned() }),
    })
    .unwrap();
    assert_eq!(canonical, r#"{"as_of":"2026-12-09T10:00:00.000Z","revision":"7","data":{"filter":"info"}}"#);
    conforms::<v1::LogFilterResponse>(&canonical);
    let health = r#"{"status":"ok"}"#;
    conforms::<v1::Health>(health);
    for wrong in [
        // An integer of 64 bits as a number.
        r#"{"as_of":"2026-12-09T10:00:00.000Z","revision":7,"data":{"filter":"info"}}"#,
        // A field without presence left out.
        r#"{"revision":"7","data":{"filter":"info"}}"#,
        // A field with presence written null.
        r#"{"as_of":"2026-12-09T10:00:00.000Z","revision":"7","data":null}"#,
        // A field the schema does not have.
        r#"{"as_of":"2026-12-09T10:00:00.000Z","revision":"7","data":{"filter":"info"},"extra":1}"#,
        // lowerCamelCase rather than the names of the schema.
        r#"{"asOf":"2026-12-09T10:00:00.000Z","revision":"7","data":{"filter":"info"}}"#,
    ] {
        let outcome = std::panic::catch_unwind(|| conforms::<v1::LogFilterResponse>(wrong));
        assert!(outcome.is_err(), "accepted: {wrong}");
    }
}
