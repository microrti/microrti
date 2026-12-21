//! End-to-end: the event log of the administration API: what a federate does is recorded with its session,
//! host, federation and federate; the filters, the pagination, one event; the streams (Server-Sent Events
//! and JSON lines, from a sequence number or `Last-Event-ID`, ended by count, time or the server); the
//! records no longer kept reported as dropped; the event files.

use crate::common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::admin::{self, Api, Lunch, read_records, wait_for_event};
use common::{Federate, TempFile, WAIT};
use microrti::{LogControl, TransportKind};
use microrti_client::{Callback, ExceptionKind, FomModule, LogicalTime, ResignAction};
use serde_json::Value;

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

/// Every event kept, newest first, following the cursors with pages of `limit`.
fn all_events(api: &Api, query: &str, limit: usize) -> (Vec<Value>, usize) {
    let mut events = Vec::new();
    let mut cursor: Option<String> = None;
    let mut total = None;
    loop {
        let mut path = format!("/v1/events?limit={limit}&{query}");
        if let Some(cursor) = &cursor {
            path.push_str(&format!("&cursor={cursor}"));
        }
        let page = api.get(&path).data();
        let items = page["items"].as_array().unwrap();
        assert!(items.len() <= limit);
        events.extend(items.iter().cloned());
        let page_total = page["total"].as_u64().unwrap() as usize;
        assert_eq!(*total.get_or_insert(page_total), page_total, "the total does not depend on the page");
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return (events, page_total),
        }
    }
}

#[test]
fn the_life_of_a_federate_is_in_the_event_log() {
    let (rti, api) = admin::start(|_| {});
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    federate.rti.create_federation_execution("Lunch", &restaurant()).unwrap();
    federate.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
    let twice = federate.rti.join_federation_execution_with_name("Waiter2", "Waiter", "Lunch").unwrap_err();
    assert_eq!(twice.kind, ExceptionKind::FederateAlreadyExecutionMember);
    federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    federate.rti.destroy_federation_execution("Lunch").unwrap();
    federate.disconnect();
    let closed = wait_for_event(&api, "kind=session_closed", |_| true);

    let (events, total) = all_events(&api, "", 3);
    assert_eq!(events.len(), total);
    let seqs: Vec<u64> = events.iter().map(|event| admin::uint64(&event["seq"]).unwrap()).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] > pair[1]), "newest first: {seqs:?}");
    let kinds: Vec<&str> = events.iter().rev().map(|event| event["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "server_started",
            "session_opened",
            "federation_created",
            "federate_joined",
            "service_exception",
            "federate_resigned",
            "federation_destroyed",
            "session_closed"
        ]
    );
    let of = |kind: &str| events.iter().find(|event| event["kind"] == kind).unwrap().clone();
    let started = of("server_started");
    assert_eq!(started["seq"], "1");
    assert_eq!(started["details"]["server_started"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(started["details"]["server_started"]["listeners"].as_array().unwrap().len(), 5);

    let opened = of("session_opened");
    let session = opened["session"].as_str().unwrap().to_owned();
    assert_eq!(session.len(), 16, "16 hexadecimal digits: {session}");
    assert!(session.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    assert_eq!(opened["host"], "127.0.0.1");
    assert!(opened["details"]["session_opened"]["peer"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert_eq!(closed["session"], session.as_str());
    assert_eq!(closed["details"]["session_closed"]["reason"], "terminated by the federate");

    let created = of("federation_created");
    assert_eq!(created["federation"], "Lunch");
    assert_eq!(created["details"]["federation_created"]["time_representation"], "HLAfloat64Time");
    let modules = created["details"]["federation_created"]["modules"].as_array().unwrap();
    assert!(modules.len() == 1 && modules[0].as_str().unwrap().contains("Restaurant"), "{modules:?}");

    let joined = of("federate_joined");
    assert_eq!(joined["level"], "info");
    assert_eq!(joined["federation"], "Lunch");
    assert_eq!(joined["session"], session.as_str());
    assert_eq!(joined["host"], "127.0.0.1");
    assert_eq!(joined["federate"]["name"], "Waiter");
    let handle = joined["federate"]["handle"].as_u64().expect("the handle of the federate");
    assert_eq!(joined["details"]["federate_joined"]["federate_type"], "Waiter");
    assert!(admin::uint64(&joined["details"]["federate_joined"]["join_milliseconds"]).is_some(), "{joined}");
    assert_eq!(joined["message"], "federate Waiter (type Waiter) joined Lunch");

    let exception = of("service_exception");
    assert_eq!(exception["level"], "warn");
    let details = &exception["details"]["service_exception"];
    assert_eq!(details["service"], "JoinFederationExecution");
    assert_eq!(details["exception"], "FederateAlreadyExecutionMember");
    assert!(!details["message"].as_str().unwrap().is_empty());
    assert!(exception["hint"].as_str().unwrap().contains("resign"), "{exception}");
    assert_eq!(
        (exception["federation"].as_str(), exception["federate"]["handle"].as_u64()),
        (Some("Lunch"), Some(handle))
    );

    let resigned = of("federate_resigned");
    assert_eq!(resigned["federate"]["handle"], handle);
    assert_eq!(
        resigned["details"],
        serde_json::json!({
            "federate_resigned": { "resign_action": "no_action", "by_rti": false, "by_admin": false }
        })
    );
    assert_eq!(of("federation_destroyed")["federation"], "Lunch");

    // One event, by its number.
    let seq = admin::uint64(&joined["seq"]).unwrap();
    assert_eq!(api.get(&format!("/v1/events/{seq}")).data(), joined);

    // The filters.
    let kinds_of = |query: &str| -> Vec<String> {
        let (events, total) = all_events(&api, query, 100);
        assert_eq!(events.len(), total);
        events.iter().rev().map(|event| event["kind"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(kinds_of("kind=federate_joined,federate_resigned"), ["federate_joined", "federate_resigned"]);
    assert_eq!(kinds_of("kind=federate_joined&kind=session_closed"), ["federate_joined", "session_closed"]);
    assert_eq!(kinds_of("level=warn"), ["service_exception"]);
    assert_eq!(
        kinds_of(&format!("federate={handle}")),
        ["federate_joined", "service_exception", "federate_resigned"]
    );
    assert_eq!(kinds_of(&format!("session={session}")).len(), 7, "all but server_started");
    assert_eq!(kinds_of(&format!("session={}", session.to_ascii_uppercase())).len(), 7, "the same id");
    assert_eq!(kinds_of("host=127.0.0.1").len(), 7);
    assert_eq!(kinds_of("federation=Lunch").len(), 5);
    assert_eq!(
        kinds_of(&format!("since={seq}&federation=Lunch")),
        ["service_exception", "federate_resigned", "federation_destroyed"]
    );
    assert!(kinds_of("session=0123456789abcdef").is_empty());
    rti.shutdown();
}

/// A log control that accepts every filter: each change records two events.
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

/// The registration of a synchronization point (4.14) and the moment every federate has reached it (4.18)
/// are one event each, whatever the number of federates that are told.
#[test]
fn synchronization_points_are_in_the_event_log() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let events = |kind: &str| -> Vec<Value> {
        let page = api.get(&format!("/v1/events?kind={kind}")).data();
        page["items"].as_array().unwrap().iter().rev().cloned().collect()
    };
    let nth = |kind: &str, count: usize| -> Value {
        wait_for_event(&api, &format!("kind={kind}"), |_| events(kind).len() >= count);
        let found = events(kind);
        assert_eq!(found.len(), count, "{found:?}");
        found[count - 1].clone()
    };
    let achieve = |label: &str, cook: bool| {
        lunch.waiter.rti.synchronization_point_achieved(label, true).unwrap();
        lunch.cook.rti.synchronization_point_achieved(label, cook).unwrap();
    };
    let registered = nth("sync_point_registered", 1);
    assert_eq!(registered["details"], serde_json::json!({ "sync_point_registered": { "label": "Ready" } }));
    assert_eq!(
        (&registered["federation"], &registered["federate"]["name"]),
        (&"Lunch".into(), &"Waiter".into())
    );
    assert_eq!(events("sync_point_synchronized").len(), 0);
    achieve("Ready", false);
    let synchronized = nth("sync_point_synchronized", 1);
    let cook = api.get("/v1/federations/Lunch/federates").data()["items"][1].clone();
    assert_eq!(cook["name"], "Cook");
    assert_eq!(
        synchronized["details"]["sync_point_synchronized"],
        serde_json::json!({ "label": "Ready", "unsuccessful": [cook["handle"]] })
    );
    assert_eq!((synchronized["federation"].as_str(), synchronized.get("federate")), (Some("Lunch"), None));

    // A save takes the points that are pending, and a restore brings them back.
    lunch.waiter.rti.register_federation_synchronization_point("Again", b"").unwrap();
    nth("sync_point_registered", 2);
    lunch.cook.rti.time_advance_request(LogicalTime::Integer64(100)).unwrap();
    lunch.waiter.rti.request_federation_save("S").unwrap();
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.wait_for("the instruction", |c| matches!(c, Callback::InitiateFederateSave { .. }));
        federate.rti.federate_save_begun().unwrap();
        federate.rti.federate_save_complete().unwrap();
    }
    lunch.waiter.wait_for("the save", |c| matches!(c, Callback::FederationSaved));
    achieve("Again", true);
    assert_eq!(
        nth("sync_point_synchronized", 2)["details"]["sync_point_synchronized"],
        serde_json::json!({ "label": "Again", "unsuccessful": [] })
    );
    lunch.waiter.rti.request_federation_restore("S").unwrap();
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.wait_for("the instruction", |c| matches!(c, Callback::InitiateFederateRestore { .. }));
        federate.rti.federate_restore_complete().unwrap();
    }
    lunch.waiter.wait_for("the restore", |c| matches!(c, Callback::FederationRestored));
    achieve("Again", true);
    nth("sync_point_synchronized", 3);
    assert_eq!(events("sync_point_registered").len(), 2);
    rti.shutdown();
}

#[test]
fn streams_start_from_now_or_from_a_number_and_end_when_told() {
    let (rti, api) = admin::start(|_| {});
    // From the start, as JSON lines, ended after one record.
    let (status, content_type, mut reader) =
        api.stream("/v1/events/stream?since=0&max_records=1", &[("accept", "application/x-ndjson")]);
    assert_eq!((status, content_type.as_str()), (200, "application/x-ndjson"));
    let records = read_records(&mut reader, false);
    assert_eq!(records.len(), 1);
    assert_eq!(
        (records[0]["seq"].as_str(), records[0]["kind"].as_str()),
        (Some("1"), Some("server_started"))
    );

    // Live, as Server-Sent Events: the stream is subscribed once its headers are received.
    let (status, content_type, mut live) =
        api.stream("/v1/events/stream?kind=session_opened&max_records=1", &[]);
    assert_eq!((status, content_type.as_str()), (200, "text/event-stream"));
    let reading = std::thread::spawn(move || read_records(&mut live, true));
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    let records = reading.join().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["kind"], "session_opened");
    let opened = admin::uint64(&records[0]["seq"]).unwrap();

    // A reconnecting client gives the last number it saw.
    let (_, _, mut reader) = api.stream("/v1/events/stream?max_records=1", &[("last-event-id", "1")]);
    let records = read_records(&mut reader, true);
    assert_eq!(records[0]["seq"], "2");
    // `since` wins over Last-Event-ID.
    let (_, _, mut reader) = api
        .stream(&format!("/v1/events/stream?since={}&max_records=1", opened - 1), &[("last-event-id", "0")]);
    assert_eq!(read_records(&mut reader, true)[0]["seq"], opened.to_string());

    // Ended by its time limit, with nothing to say.
    let started = Instant::now();
    let (_, _, mut reader) = api.stream("/v1/events/stream?kind=federation_destroyed&max_seconds=0.3", &[]);
    assert!(read_records(&mut reader, true).is_empty());
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(300) && elapsed < WAIT, "{elapsed:?}");

    // Ended by the end of the server.
    let (_, _, mut endless) = api.stream("/v1/events/stream?kind=federation_destroyed", &[]);
    let reading = std::thread::spawn(move || read_records(&mut endless, true));
    federate.disconnect();
    rti.shutdown();
    assert!(reading.join().unwrap().is_empty(), "the stream ends with the server");
}

#[test]
fn records_no_longer_kept_are_reported_as_dropped() {
    let (rti, api) = admin::start(|settings| settings.admin.event_log_capacity = 3);
    rti.server().set_log_control(Arc::new(AnyFilter(Mutex::new("info".to_owned()))));
    for filter in ["debug", "info", "warn"] {
        let reply = api.send("PUT", "/v1/server/log", &[], Some(&format!("{{\"filter\": \"{filter}\"}}")));
        assert_eq!(reply.status, 200);
    }
    // server_started, then two events per change: 7 events, the last 3 kept.
    let kept = api.get("/v1/events").data();
    assert_eq!(kept["total"], 3);
    let (_, _, mut reader) =
        api.stream("/v1/events/stream?since=0&max_records=3", &[("accept", "application/x-ndjson")]);
    let records = read_records(&mut reader, false);
    assert_eq!(records[0], serde_json::json!({ "kind": "dropped", "count": "4" }));
    let seqs: Vec<u64> = records[1..].iter().map(|record| admin::uint64(&record["seq"]).unwrap()).collect();
    assert_eq!(seqs, [5, 6, 7], "every event is either delivered or counted as dropped");
    // The same as Server-Sent Events: the drop has no id.
    let (_, _, mut reader) = api.stream("/v1/events/stream?since=2&max_records=1", &[]);
    let records = read_records(&mut reader, true);
    assert_eq!(records[0], serde_json::json!({ "kind": "dropped", "count": "2" }));
    assert_eq!(records[1]["seq"], "5");
    let gone = api.get("/v1/events/1");
    assert_eq!((gone.status, gone.error()), (404, "event_not_found".to_owned()));
    rti.shutdown();
}

#[test]
fn events_are_written_to_files() {
    let base = TempFile::new("event-files", "");
    std::fs::remove_file(&base.path).unwrap();
    let directory = base.path.join("events");
    let target = directory.clone();
    let (rti, api) = admin::start(move |settings| settings.admin.event_log_directory = Some(target));
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    wait_for_event(&api, "kind=session_opened", |_| true);
    federate.disconnect();
    // The end of the session is recorded when the session layer reports it.
    wait_for_event(&api, "kind=session_closed", |_| true);
    rti.shutdown();
    let files: Vec<_> = std::fs::read_dir(&directory).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("events-") && name.ends_with("-1.jsonl"), "{name}");
    let text = std::fs::read_to_string(&files[0]).unwrap();
    let events: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let kinds: Vec<&str> = events.iter().map(|event| event["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"server_started"));
    assert_eq!(kinds.last(), Some(&"server_stopping"), "written until the server stops");
    assert!(kinds.contains(&"session_opened") && kinds.contains(&"session_closed"), "{kinds:?}");
    let seqs: BTreeSet<u64> = events.iter().map(|event| admin::uint64(&event["seq"]).unwrap()).collect();
    assert_eq!(seqs.len(), events.len());
    let _ = std::fs::remove_dir_all(&base.path);
}

/// The standard sets no limit to the names, labels and tags that federates choose: the texts of the event
/// log have one, so that the events kept take a bounded memory, and an event is still found by such a name.
#[test]
fn the_texts_of_an_event_are_bounded() {
    const LONGEST: usize = 1024;
    let (rti, api) = admin::start(|_| {});
    let long = |name: &str| format!("{name}{}", "é".repeat(50_000));
    let (federation, federate, label) = (long("Lunch"), long("Waiter"), long("Ready"));
    let waiter = Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    waiter.rti.create_federation_execution(&federation, &fom).unwrap();
    waiter.rti.join_federation_execution_with_name(&federate, &long("Type"), &federation).unwrap();
    waiter.rti.register_federation_synchronization_point(&label, b"").unwrap();
    // An exception that quotes the name.
    assert!(waiter.rti.create_federation_execution(&federation, &fom).is_err());
    let many: Vec<FomModule> =
        (0..100).map(|n| FomModule::url(format!("http://127.0.0.1:1/{n}.xml"))).collect();
    assert!(waiter.rti.create_federation_execution_with_modules(&long("Dinner"), &many).is_err());
    waiter.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    waiter.rti.destroy_federation_execution(&federation).unwrap();
    waiter.disconnect();
    admin::wait_for_event(&api, "kind=session_closed", |_| true);

    fn texts<'a>(value: &'a Value, into: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => into.push(text),
            Value::Array(items) => items.iter().for_each(|item| texts(item, into)),
            Value::Object(fields) => fields.values().for_each(|field| texts(field, into)),
            _ => {}
        }
    }
    let events = api.get("/v1/events?limit=1000").data();
    let mut all = Vec::new();
    texts(&events, &mut all);
    assert!(all.iter().all(|text| text.len() <= LONGEST), "a longer text");
    // A name cut ends with `…`, then `#` and 32 hexadecimal digits that tell it from names that begin alike.
    let cut_name = |text: &&str| {
        text.starts_with("Lunchéé")
            && text.rsplit_once("…#").is_some_and(|(_, fingerprint)| {
                fingerprint.len() == 32 && fingerprint.bytes().all(|octet| octet.is_ascii_hexdigit())
            })
    };
    assert!(all.iter().any(cut_name), "{events}");
    assert!(all.iter().any(|text| text.starts_with("federation execution Lunchéé") && text.ends_with('…')));
    let kinds: Vec<&str> =
        events["items"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    for kind in ["federation_created", "federate_joined", "sync_point_registered", "service_exception"] {
        assert!(kinds.contains(&kind), "{kind}: {kinds:?}");
    }
    // The events of a federation execution are found by the name they show (by the whole name too, see the
    // next test: this one is too long for an address); another name as long, which begins with the same
    // kibibyte, finds none of them.
    let found = |name: &str| {
        let page = api.get(&format!("/v1/events?federation={}", utf8_percent(name))).data();
        page["total"].as_u64().unwrap()
    };
    let shown = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|event| event["federation"].as_str().filter(|name| name.starts_with("Lunchéé")))
        .unwrap();
    let total = found(shown);
    assert!(total >= 3, "{total}");
    let other: String = federation.chars().take(2_000).collect();
    assert_eq!(found(&other), 0);
    rti.shutdown();
}

/// Two federation executions whose names have the same first kibibyte, more than an event keeps of a name:
/// their events name them apart, and a filter on the name of one finds its events only.
#[test]
fn federations_whose_names_begin_alike_are_told_apart_in_the_event_log() {
    let (rti, api) = admin::start(|_| {});
    let common = "Lunch".to_owned() + &"é".repeat(600);
    let names = [format!("{common} at noon"), format!("{common} at night")];
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    for name in &names {
        federate.rti.create_federation_execution(name, &restaurant()).unwrap();
        federate.rti.join_federation_execution_with_name("Waiter", "Waiter", name).unwrap();
        federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        federate.rti.destroy_federation_execution(name).unwrap();
    }
    federate.disconnect();
    wait_for_event(&api, "kind=session_closed", |_| true);

    let mut shown = Vec::new();
    for name in &names {
        let (events, total) = all_events(&api, &format!("federation={}", utf8_percent(name)), 50);
        let kinds: BTreeSet<&str> = events.iter().map(|event| event["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            BTreeSet::from([
                "federate_joined",
                "federate_resigned",
                "federation_created",
                "federation_destroyed"
            ]),
            "{name:.20}: {events:?}"
        );
        assert_eq!(total, 4, "{name:.20}: {events:?}");
        let named: BTreeSet<&str> =
            events.iter().map(|event| event["federation"].as_str().unwrap()).collect();
        assert_eq!(named.len(), 1, "{named:?}");
        let name_shown = named.first().unwrap().to_string();
        assert!(name_shown.len() <= 1024 && name_shown.starts_with("Lunchéé"), "{name_shown}");
        shown.push(name_shown);
    }
    assert_ne!(shown[0], shown[1], "two federation executions shown under one name");
    rti.shutdown();
}

/// A federation execution named exactly as the events show another one, whose name is longer than they keep:
/// the events show them apart, and the whole name of each finds its own events. The name shown for the
/// longer one, which is the whole name of the other, finds both: that text is the name of both.
#[test]
fn a_federation_named_as_another_is_shown_is_told_apart_from_it() {
    let (rti, api) = admin::start(|_| {});
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    let life = |name: &str| {
        federate.rti.create_federation_execution(name, &restaurant()).unwrap();
        federate.rti.join_federation_execution_with_name("Waiter", "Waiter", name).unwrap();
        federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        federate.rti.destroy_federation_execution(name).unwrap();
    };
    let shown_names = || {
        let (events, _) = all_events(&api, "kind=federation_created", 50);
        events.iter().map(|event| event["federation"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let long = "Lunch".to_owned() + &"é".repeat(600);
    life(&long);
    let [shown_for_long] = shown_names().try_into().unwrap();
    // The other federation execution takes that name.
    let named_so = shown_for_long.clone();
    life(&named_so);
    federate.disconnect();
    wait_for_event(&api, "kind=session_closed", |_| true);

    let shown = shown_names();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_ne!(shown[0], shown[1], "two federation executions shown under one name");
    let shown_for_other = shown.iter().find(|name| **name != shown_for_long).unwrap();
    let total = |name: &str| all_events(&api, &format!("federation={}", utf8_percent(name)), 50).1;
    assert_eq!(total(&long), 4);
    assert_eq!(total(shown_for_other), 4);
    assert_eq!(total(&named_so), 8);
    rti.shutdown();
}

/// Percent-encodes every octet but the unreserved characters.
fn utf8_percent(text: &str) -> String {
    text.bytes()
        .map(|octet| match octet {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(octet).to_string()
            }
            octet => format!("%{octet:02X}"),
        })
        .collect()
}
