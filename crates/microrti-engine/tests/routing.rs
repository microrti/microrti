//! Every `CallRequest` alternative reaches its handler, after the common pre-checks of its row of the
//! service table.

use crate::common;

use common::*;

/// The exception a request with default arguments gets, by connection state.
fn outcome(conn: &TestConn, request: Req) -> Option<RtiError> {
    exception_of(&conn.call_raw(request))
}

#[test]
fn table_and_requests_cover_the_same_alternatives() {
    let requests = meta::default_requests();
    assert_eq!(requests.len(), 178, "CallRequest alternatives of RTIambassador.proto");
    assert_eq!(meta::ALL.len(), requests.len());
    for (request, row) in requests.iter().zip(meta::ALL) {
        assert!(std::ptr::eq(meta::meta_of(request), *row), "{}", row.request);
    }
}

#[test]
fn not_connected() {
    let rti = TestRti::new();
    for request in meta::default_requests() {
        let m = meta::meta_of(&request);
        let conn = rti.open();
        let e = outcome(&conn, request);
        if m.requires_connection {
            let e = e.unwrap_or_else(|| panic!("{}: expected NotConnected", m.request));
            assert_eq!(e.kind, ExceptionKind::NotConnected, "{}: {e}", m.request);
            assert!(e.message.contains(m.name) && e.message.contains(m.clause), "{}", e.message);
        } else {
            // Only Connect and Disconnect are possible without a connection; both are implemented.
            assert!(matches!(m.name, "Connect" | "Disconnect"), "{}", m.request);
            match (m.request, e) {
                // The alternatives with a mandatory credentials argument miss it in a default request.
                (
                    "ConnectWithCredentialsRequest" | "ConnectWithConfigurationAndCredentialsRequest",
                    Some(e),
                ) => {
                    assert_eq!(e.kind, ExceptionKind::InvalidCredentials, "{}", m.request)
                }
                (_, None) => {}
                (_, Some(e)) => panic!("{}: unexpected {e}", m.request),
            }
        }
        conn.expect_no_callbacks();
    }
}

#[test]
fn connected_but_not_joined() {
    let rti = TestRti::new();
    let mut without_membership = 0;
    for request in meta::default_requests() {
        let m = meta::meta_of(&request);
        let conn = rti.connect();
        let e = outcome(&conn, request);
        if m.requires_membership {
            let e = e.unwrap_or_else(|| panic!("{}: expected FederateNotExecutionMember", m.request));
            assert_eq!(e.kind, ExceptionKind::FederateNotExecutionMember, "{}: {e}", m.request);
            assert!(e.message.contains(m.name) && e.message.contains(m.clause), "{}", e.message);
        } else if m.name == "Connect" {
            assert_eq!(e.map(|e| e.kind), Some(ExceptionKind::AlreadyConnected), "{}", m.request);
        } else if m.name == "Disconnect" {
            assert_eq!(e, None);
        } else {
            // Create, destroy, list, join with default arguments: no module, no such federation.
            let expected = match m.request {
                "CreateFederationExecutionWithMIMRequest"
                | "CreateFederationExecutionWithMIMAndTimeRequest" => Some(ExceptionKind::CouldNotOpenMIM),
                _ if m.name == "Create Federation Execution" => Some(ExceptionKind::CouldNotOpenFOM),
                _ if m.name.starts_with("List Federation Execution") => None,
                _ => Some(ExceptionKind::FederationExecutionDoesNotExist),
            };
            assert_eq!(e.map(|e| e.kind), expected, "{}", m.request);
            without_membership += 1;
            if expected.is_none() {
                assert_eq!(conn.callbacks().len(), 1, "{}: the report", m.request);
            }
        }
        conn.expect_no_callbacks();
    }
    // 4.5 (six alternatives), 4.6, 4.7, 4.9, 4.11 (four alternatives).
    assert_eq!(without_membership, 13);
}

#[test]
fn a_refused_service_has_no_effect_on_the_connection() {
    let rti = TestRti::new();
    let conn = rti.connect();
    for request in meta::default_requests() {
        let m = meta::meta_of(&request);
        // Connect and Disconnect change the connection; the list services answer with a callback.
        if matches!(m.name, "Connect" | "Disconnect") || m.name.starts_with("List Federation Execution") {
            continue;
        }
        assert!(outcome(&conn, request).is_some(), "{}", m.request);
    }
    // Still connected, nothing queued, and Disconnect works as the first time.
    conn.expect_no_callbacks();
    assert!(rti.ready().is_empty());
    conn.call_ok(proto::DisconnectRequest {});
    conn.expect_exception(proto::ListFederationExecutionsRequest {}, ExceptionKind::NotConnected);
}

#[test]
fn typed_and_untyped_calls_agree() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let typed = conn.call_err(proto::QueryGaltRequest {});
    let untyped = outcome(&conn, Req::QueryGaltRequest(proto::QueryGaltRequest {})).expect("an exception");
    assert_eq!(typed, untyped);
    assert_eq!(typed.kind, ExceptionKind::FederateNotExecutionMember);
    assert_eq!(typed.name(), "FederateNotExecutionMember");
}
