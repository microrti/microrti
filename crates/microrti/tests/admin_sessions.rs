//! End-to-end: sessions as the administration API shows them. The session identifier of the Federate
//! Protocol never leaves the session layer: the API, the event log, its files and the log of the server
//! name a session by its public id.

mod common;

use common::TempFile;
use common::admin::{self, raw_session, wait_for_event};
use microrti::TransportKind;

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
