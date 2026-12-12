//! End-to-end: sessions as the administration API shows them. The session identifier of the Federate
//! Protocol never leaves the session layer: the API, the event log, its files and the log of the server
//! name a session by its public id.

use crate::common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};

use common::admin::{self, Lunch, raw_session, wait_for_event};
use common::{TcpProxy, TempFile};
use microrti::TransportKind;
use microrti_client::{Callback, FomModule, ResignAction};

#[test]
fn the_protocol_session_identifier_is_never_shown() {
    let base = TempFile::new("session-ids", "");
    std::fs::remove_file(&base.path).unwrap();
    let directory = base.path.join("events");
    let target = directory.clone();
    let (rti, api) = admin::start(move |settings| settings.admin.event_log_directory = Some(target));
    let (session, protocol) = raw_session(rti.socket_addr(TransportKind::Tcp));
    let opened = wait_for_event(&api, "kind=session_opened", |_| true);
    let public = opened["session"].as_str().unwrap().to_owned();
    assert_eq!(public.len(), 16);
    assert_ne!(public, protocol, "the public id is not the protocol identifier");
    // Filters take the public id.
    let by_public = api.get(&format!("/v1/events?session={public}")).data();
    assert_eq!(by_public["total"], 1);
    assert_eq!(api.get(&format!("/v1/events?session={protocol}")).data()["total"], 0);
    // Nothing the API answers holds the protocol identifier.
    let snapshot = rti.snapshot();
    assert_eq!(
        snapshot.session_ids,
        [u64::from_str_radix(&public, 16).unwrap()],
        "the status shows public ids"
    );
    for path in ["/v1/server", "/v1/events", "/v1/events?level=info", "/v1/server/settings"] {
        let reply = api.get(path);
        assert_eq!(reply.status, 200, "{path}");
        assert!(!reply.text.contains(&protocol), "{path} shows the protocol identifier: {}", reply.text);
        assert!(!reply.text.contains(&protocol.to_ascii_uppercase()));
    }
    session.terminate().unwrap();
    wait_for_event(&api, "kind=session_closed", |event| event["session"] == public.as_str());
    rti.shutdown();
    let mut files = 0;
    for entry in std::fs::read_dir(&directory).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(text.contains(&public) && !text.contains(&protocol), "{text}");
        files += 1;
    }
    assert_eq!(files, 1);
    let _ = std::fs::remove_dir_all(&base.path);
}

#[test]
fn sessions_are_listed_shown_and_closed() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let sessions = api.get("/v1/sessions").data();
    assert_eq!(sessions["total"], 2);
    let items = sessions["items"].as_array().unwrap();
    let waiter = items.iter().find(|item| item["federate"]["name"] == "Waiter").unwrap().clone();
    let id = waiter["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 16);
    assert_eq!((waiter["transport"].as_str(), waiter["state"].as_str()), (Some("tcp"), Some("active")));
    assert!(waiter["peer"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert!(waiter["local"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert_eq!(waiter["connected"], true);
    assert_eq!(waiter["federate"]["federation"], "Lunch");
    assert!(waiter["opened_at"].as_str().unwrap().ends_with('Z') && waiter["last_activity_at"].is_string());
    let cook = items.iter().find(|item| item["federate"]["name"] == "Cook").unwrap();
    assert_eq!(cook["transport"], "ws");
    // Filters.
    assert_eq!(api.get("/v1/sessions?federation=Lunch").data()["total"], 2);
    assert_eq!(api.get("/v1/sessions?federation=Nope").data()["total"], 0);
    assert_eq!(api.get("/v1/sessions?host=127.0.0.1").data()["total"], 2);
    assert_eq!(api.get("/v1/sessions?host=192.0.2.1").data()["total"], 0);
    let page = api.get("/v1/sessions?limit=1").data();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let next = page["next_cursor"].as_str().unwrap();
    assert_eq!(
        api.get(&format!("/v1/sessions?limit=1&cursor={next}")).data()["items"].as_array().unwrap().len(),
        1
    );

    let detail = api.get(&format!("/v1/sessions/{id}")).data();
    let counters = &detail["counters"];
    // Counters are integers of 64 bits: strings of decimal digits.
    let counter = |name: &str| admin::uint64(&counters[name]).unwrap_or_else(|| panic!("{name}: {counters}"));
    assert!(counter("calls") >= 5 && counter("callbacks") >= 1);
    assert!(counter("bytes_in") > 0 && counter("messages_out") > 0);
    let _ = (counter("heartbeat_responses_out"), counter("heartbeats_in"));
    assert!(
        admin::uint64(&detail["queue"]["callbacks_waiting"]).is_some()
            && admin::uint64(&detail["queue"]["callbacks_awaiting_response"]).is_some()
    );
    // The federate gave a configuration at Connect, without credentials: no type is written.
    assert!(detail["configuration"].is_object(), "{detail}");
    assert_eq!(detail["configuration"].get("credentials_type"), None);
    assert_eq!(api.get("/v1/sessions/0123456789abcdef").error(), "session_not_found");
    assert_eq!(api.get("/v1/sessions/xyz").error(), "invalid_parameter");

    let opened = admin::wait_for_event(&api, &format!("kind=session_opened&session={id}"), |_| true);
    assert_eq!(opened["details"]["session_opened"]["transport"], "tcp", "the event tells the transport");

    // Closing the session of a joined federate makes it a lost federate (4.1.6).
    let closed = api.send("DELETE", &format!("/v1/sessions/{id}"), &[], None);
    assert_eq!(closed.data(), serde_json::json!({ "closed": true }));
    lunch
        .waiter
        .wait_for("the connection lost", |callback| matches!(callback, Callback::ConnectionLost { .. }));
    let lost = admin::wait_for_event(&api, &format!("kind=federate_lost&session={id}"), |_| true);
    assert_eq!(lost["federate"]["name"], "Waiter");
    let gone = admin::wait_for_event(&api, &format!("kind=session_lost&session={id}"), |_| true);
    assert_eq!((&gone["federation"], &gone["federate"]), (&lost["federation"], &lost["federate"]));
    let action = admin::wait_for_event(&api, &format!("kind=admin_action&session={id}"), |event| {
        event["details"]["admin_action"]["action"] == "close_session"
    });
    assert_eq!(action["details"]["admin_action"]["target"], id.as_str());
    assert_eq!(
        (action["federation"].as_str(), action["federate"]["name"].as_str()),
        (Some("Lunch"), Some("Waiter"))
    );
    assert_eq!(api.get("/v1/federations/Lunch/lost-federates").data()["items"][0]["name"], "Waiter");
    assert_eq!(api.get(&format!("/v1/sessions/{id}")).error(), "session_not_found");
    assert_eq!(api.send("DELETE", &format!("/v1/sessions/{id}"), &[], None).error(), "session_not_found");
    assert_eq!(api.get("/v1/sessions").data()["total"], 1);
    lunch.cook.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    lunch.cook.disconnect();
    rti.shutdown();
}

/// The status line a WebSocket handshake gets from `address`, with an `Origin` header when one is given.
fn websocket_status(address: SocketAddr, origin: Option<&str>) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let origin = origin.map(|origin| format!("Origin: {origin}\r\n")).unwrap_or_default();
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{origin}\r\n"
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    line.trim_end().to_owned()
}

/// A web page opened in the browser of a user cannot reach the RTI through a WebSocket listener unless
/// its origin is allowed; federates that are not browsers send no `Origin` and are not concerned.
#[test]
fn web_pages_of_an_origin_not_allowed_cannot_reach_the_rti() {
    let (rti, api) = admin::start(|settings| {
        settings.websocket_allowed_origins = vec!["https://console.example:8443".into()]
    });
    let ws = rti.socket_addr(TransportKind::WebSocket);
    assert!(websocket_status(ws, None).starts_with("HTTP/1.1 101 "), "not a browser: accepted");
    assert!(websocket_status(ws, Some("https://console.example:8443")).starts_with("HTTP/1.1 101 "));
    assert_eq!(websocket_status(ws, Some("https://evil.example")), "HTTP/1.1 403 Forbidden");

    let refused = wait_for_event(&api, "kind=origin_refused", |_| true);
    assert_eq!(refused["level"], "warn");
    let details = &refused["details"]["origin_refused"];
    assert_eq!(
        (details["origin"].as_str(), details["transport"].as_str()),
        (Some("https://evil.example"), Some("ws"))
    );
    assert!(details["peer"].as_str().unwrap().starts_with("127.0.0.1:"), "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("websocket_allowed_origins"), "{refused}");

    // The same origin from the same address again is refused but not reported again; another one is.
    assert_eq!(websocket_status(ws, Some("https://evil.example")), "HTTP/1.1 403 Forbidden");
    assert_eq!(websocket_status(ws, Some("null")), "HTTP/1.1 403 Forbidden");
    wait_for_event(&api, "kind=origin_refused", |event| {
        event["details"]["origin_refused"]["origin"] == "null"
    });
    assert_eq!(api.get("/v1/events?kind=origin_refused").data()["items"].as_array().unwrap().len(), 2);
    rti.shutdown();
}

#[test]
fn the_events_of_the_session_layer_reach_the_event_log() {
    let (rti, api) = admin::start(|_| {});
    // A connection that breaks the protocol before any session.
    let mut stream = TcpStream::connect(rti.socket_addr(TransportKind::Tcp)).unwrap();
    stream.write_all(&[0xff; 24]).unwrap();
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
    let error = admin::wait_for_event(&api, "kind=protocol_error", |_| true);
    assert_eq!(error["level"], "warn");
    assert_eq!(error["host"], "127.0.0.1");
    let details = &error["details"]["protocol_error"];
    assert!(details["peer"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert!(!details["error"].as_str().unwrap().is_empty());
    assert_eq!(details["transport"], "tcp");

    // A session whose connection breaks turns inactive, then resumes.
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let address: std::net::SocketAddr = proxy.address().trim_start_matches("tcp://").parse().unwrap();
    let (session, _) = raw_session(address);
    let opened = admin::wait_for_event(&api, "kind=session_opened", |_| true);
    let id = opened["session"].as_str().unwrap().to_owned();
    proxy.kill_connections();
    let inactive = admin::wait_for_event(&api, &format!("kind=session_inactive&session={id}"), |_| true);
    assert!(inactive["details"]["session_inactive"]["silent_seconds"].is_number());
    let cause = inactive["details"]["session_inactive"]["cause"].as_str().unwrap();
    assert!(cause.contains("connection closed"), "{inactive}");
    let resumed = admin::wait_for_event(&api, &format!("kind=session_resumed&session={id}"), |_| true);
    for event in [&inactive, &resumed] {
        assert_eq!((event.get("federation"), event.get("federate")), (None, None), "no federate is joined");
    }
    session.terminate().unwrap();

    // The session of a joined federate: the events name it.
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    let waiter = common::Federate::connect(&proxy.address());
    waiter.rti.create_federation_execution("Lunch", &fom).unwrap();
    waiter.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
    let joined = admin::wait_for_event(&api, "kind=federate_joined", |_| true);
    let id = joined["session"].as_str().unwrap().to_owned();
    proxy.kill_connections();
    for kind in ["session_inactive", "session_resumed"] {
        let event = admin::wait_for_event(&api, &format!("kind={kind}&session={id}"), |_| true);
        assert_eq!(event["federation"], "Lunch", "{event}");
        assert_eq!(event["federate"], joined["federate"], "{event}");
    }
    waiter.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    waiter.rti.destroy_federation_execution("Lunch").unwrap();
    waiter.disconnect();
    rti.shutdown();
}

#[test]
fn the_dump_holds_the_server_the_sessions_and_the_engine() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let dump = api.get("/v1/server/dump").data();
    assert_eq!(dump["server"]["counts"]["federates"], 2);
    assert_eq!(dump["sessions"].as_array().unwrap().len(), 2);
    assert!(admin::uint64(&dump["sessions"][0]["counters"]["calls"]).is_some());
    let federation = &dump["federations"][0];
    assert_eq!(federation["federation"]["name"], "Lunch");
    assert_eq!(federation["federates"].as_array().unwrap().len(), 2);
    assert!(federation["federates"][0]["federate"]["session"].as_str().unwrap().len() == 16);
    assert!(federation["objects"].as_array().unwrap().iter().any(|object| object["name"] == "Soda1"));
    assert_eq!(dump["authorization"]["enabled"], false);
    lunch.end();
    rti.shutdown();
}
