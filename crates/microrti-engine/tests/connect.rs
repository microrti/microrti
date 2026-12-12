//! Connect (4.2), Disconnect (4.3), Connection Lost (4.4) and the connection table.

use crate::common;

use common::*;
use proto::AdditionalSettingsResultCode::SettingsIgnored;

fn configuration(name: &str, address: &str, settings: &str) -> proto::RtiConfiguration {
    proto::RtiConfiguration {
        configuration_name: name.into(),
        rti_address: address.into(),
        additional_settings: settings.into(),
    }
}

/// A service that needs a connection and nothing else, and that queues no callback.
fn probe() -> proto::DestroyFederationExecutionRequest {
    proto::DestroyFederationExecutionRequest { federation_name: "no such federation execution".into() }
}

#[track_caller]
fn assert_connected(conn: &TestConn) {
    conn.expect_exception(probe(), ExceptionKind::FederationExecutionDoesNotExist);
}

#[track_caller]
fn assert_not_connected(conn: &TestConn) {
    conn.expect_exception(probe(), ExceptionKind::NotConnected);
}

#[test]
fn connect_without_arguments() {
    let rti = TestRti::new();
    let conn = rti.open();
    assert_not_connected(&conn);
    let result = conn.call_ok(proto::ConnectRequest {}).configuration_result.expect("configuration result");
    assert!(!result.configuration_used);
    assert!(!result.address_used);
    assert_eq!(result.additional_settings_result_code, SettingsIgnored as i32);
    assert_eq!(result.message, "");
    assert_connected(&conn);
    conn.expect_no_callbacks();
}

#[test]
fn connect_with_configuration_reports_what_was_used() {
    let rti = TestRti::new();

    // Nothing of the configuration can be used by the engine, and the result says so.
    let conn = rti.open();
    let request = proto::ConnectWithConfigurationRequest {
        rti_configuration: Some(configuration("Lab", "rti.example:15164", "crcHost=10.0.0.1")),
    };
    let result = conn.call_ok(request).configuration_result.expect("configuration result");
    assert!(!result.configuration_used, "there is no configuration named Lab");
    assert!(!result.address_used);
    assert_eq!(result.additional_settings_result_code, SettingsIgnored as i32);
    assert_eq!(
        result.message,
        "no configuration named 'Lab': the default configuration is used; \
         additional settings ignored by the RTI: crcHost"
    );
    // The value of a setting is never repeated, and the RTI address is the federate side's business: it
    // reached the RTI with it (4.2), and the client library tells whether it did.
    assert!(
        !result.message.contains("10.0.0.1") && !result.message.contains("address"),
        "{}",
        result.message
    );
    assert_connected(&conn);

    // An empty configuration is the default configuration: nothing to report.
    let conn = rti.open();
    let request =
        proto::ConnectWithConfigurationRequest { rti_configuration: Some(configuration("", "", "")) };
    let result = conn.call_ok(request).configuration_result.expect("configuration result");
    assert_eq!((result.configuration_used, result.address_used, result.message.as_str()), (false, false, ""));

    // Only the part that was given is mentioned.
    let conn = rti.open();
    let request =
        proto::ConnectWithConfigurationRequest { rti_configuration: Some(configuration("", "", "x=1")) };
    let result = conn.call_ok(request).configuration_result.expect("configuration result");
    assert_eq!(result.message, "additional settings ignored by the RTI: x");

    // The settings of the federate side (Table 32, and TLS) are not the RTI's to report: an address and
    // only such settings leave nothing to say. Lines without key are named by their number.
    for (settings, message) in [
        ("FED_INT_HEART=5\n# comment\n\ntls_server_name = rti\n", ""),
        ("FED_INT_HEART=5\r\ncolor=blue\nplain words\n=3\nFed_Timeout_Heart=9\n", "color, line 3, line 4"),
    ] {
        let conn = rti.open();
        let request = proto::ConnectWithConfigurationRequest {
            rti_configuration: Some(configuration("", "tcp://rti.example", settings)),
        };
        let result = conn.call_ok(request).configuration_result.expect("configuration result");
        let expected = if message.is_empty() {
            String::new()
        } else {
            format!("additional settings ignored by the RTI: {message}")
        };
        assert_eq!(result.message, expected, "{settings:?}");
        assert!(!result.configuration_used && !result.address_used);
        assert_eq!(result.additional_settings_result_code, SettingsIgnored as i32, "nothing is applied");
        assert_connected(&conn);
    }

    // A request without the configuration field connects with the default configuration.
    let conn = rti.open();
    let result = conn.call_ok(proto::ConnectWithConfigurationRequest { rti_configuration: None });
    assert_eq!(result.configuration_result.expect("configuration result").message, "");
    assert_connected(&conn);
}

#[test]
fn connect_with_credentials_alternatives() {
    let rti = TestRti::new();
    let conn = rti.open();
    let request = proto::ConnectWithCredentialsRequest { credentials: Some(auth::no_credentials()) };
    let result = conn.call_ok(request).configuration_result.expect("configuration result");
    assert_eq!(result.additional_settings_result_code, SettingsIgnored as i32);
    assert_connected(&conn);

    let conn = rti.open();
    let request = proto::ConnectWithConfigurationAndCredentialsRequest {
        rti_configuration: Some(configuration("Lab", "", "")),
        credentials: Some(auth::no_credentials()),
    };
    let result = conn.call_ok(request).configuration_result.expect("configuration result");
    assert!(!result.configuration_used);
    assert!(result.message.contains("'Lab'"));
    assert_connected(&conn);
}

#[test]
fn connect_twice_is_already_connected() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::AlreadyConnected);
    conn.expect_exception(
        proto::ConnectWithConfigurationRequest { rti_configuration: Some(configuration("", "", "")) },
        ExceptionKind::AlreadyConnected,
    );
    conn.expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: Some(auth::no_credentials()) },
        ExceptionKind::AlreadyConnected,
    );
    conn.expect_exception(
        proto::ConnectWithConfigurationAndCredentialsRequest {
            rti_configuration: Some(configuration("", "", "")),
            credentials: Some(auth::no_credentials()),
        },
        ExceptionKind::AlreadyConnected,
    );
    // Already connected has precedence over unauthorized and invalid credentials (4.2).
    conn.expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: Some(password("not wanted here")) },
        ExceptionKind::AlreadyConnected,
    );
    conn.expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: Some(credentials("HLAnoCredentials", "junk")) },
        ExceptionKind::AlreadyConnected,
    );
    conn.expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: None },
        ExceptionKind::AlreadyConnected,
    );
    // The failed attempts changed nothing.
    assert_connected(&conn);
}

#[test]
fn disconnect_and_connect_again() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&conn);
    conn.expect_no_callbacks();

    conn.call_ok(proto::ConnectRequest {});
    assert_connected(&conn);
    conn.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&conn);
}

#[test]
fn disconnect_without_connection_has_no_effect() {
    // 4.3 has no "not connected" exception: the call succeeds and the state stays Not Connected.
    let rti = TestRti::new();
    let conn = rti.open();
    conn.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&conn);
    conn.call_ok(proto::ConnectRequest {});
    conn.call_ok(proto::DisconnectRequest {});
    conn.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&conn);
    assert!(!meta::DISCONNECT_REQUEST.raises(ExceptionKind::NotConnected));
    assert!(meta::DISCONNECT_REQUEST.raises(ExceptionKind::FederateIsExecutionMember));
}

#[test]
fn connections_are_independent() {
    let rti = TestRti::new();
    let a = rti.connect();
    let b = rti.open();
    let c = rti.connect();
    assert_eq!((a.id(), b.id(), c.id()), (1, 2, 3));
    assert_connected(&a);
    assert_not_connected(&b);
    a.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&a);
    assert_connected(&c);
    b.call_ok(proto::ConnectRequest {});
    assert_connected(&b);
    // A clone is the same connection.
    let c2 = c.clone();
    c2.call_ok(proto::DisconnectRequest {});
    assert_not_connected(&c);
}

#[test]
fn connection_identifiers_are_not_reused() {
    let rti = TestRti::new();
    let a = rti.open();
    let b = rti.open();
    b.close();
    a.close();
    let c = rti.open();
    assert!(c.id() > b.id() && b.id() > a.id());
}

#[test]
fn lost_connection_is_told_and_becomes_not_connected() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let other = rti.connect();
    assert!(rti.ready().is_empty());

    conn.lose("heartbeat timeout");
    assert_eq!(rti.ready(), [conn.id()]);
    assert!(rti.ready().is_empty(), "take_ready clears the set");
    match conn.expect_callback() {
        Callback::ConnectionLost(lost) => assert_eq!(lost.fault_description, "heartbeat timeout"),
        other => panic!("unexpected callback {other:?}"),
    }
    conn.expect_no_callbacks();
    other.expect_no_callbacks();
    assert_not_connected(&conn);
    assert_connected(&other);

    // Losing it again changes nothing: it is not connected any more.
    conn.lose("again");
    conn.expect_no_callbacks();
    assert!(rti.ready().is_empty());

    // The federate may connect again (4.1.6).
    conn.call_ok(proto::ConnectRequest {});
    assert_connected(&conn);
}

#[test]
fn connect_after_a_lost_connection_drops_the_stale_notification() {
    // Delivered after the new Connect, the old Connection Lost would end the new connection for the
    // federate while the RTI considers it connected.
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.lose("heartbeat timeout");
    conn.expect_exception(probe(), ExceptionKind::NotConnected);
    conn.call_ok(proto::ConnectRequest {});
    conn.expect_no_callbacks();
    assert!(rti.ready().is_empty());
    assert_connected(&conn);
}

#[test]
fn losing_a_connection_that_never_connected_is_silent() {
    let rti = TestRti::new();
    let conn = rti.open();
    conn.lose("tcp reset");
    conn.expect_no_callbacks();
    assert!(rti.ready().is_empty());
    conn.call_ok(proto::ConnectRequest {});
    assert_connected(&conn);
}

#[test]
fn taking_the_callbacks_clears_the_ready_mark() {
    // The callback waits in the outbox until it is taken; taking it also clears the ready mark.
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.lose("cable");
    assert_eq!(conn.callbacks().len(), 1);
    assert!(rti.ready().is_empty());
}

#[test]
fn closed_connection_is_unknown() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let other = rti.connect();
    conn.lose("cable"); // leaves a callback behind
    conn.close();
    assert!(rti.ready().is_empty(), "a closed connection is not ready");
    conn.expect_no_callbacks();
    let e = conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::RTIinternalError);
    assert!(e.message.contains("unknown connection"), "{}", e.message);
    conn.expect_exception(probe(), ExceptionKind::RTIinternalError);
    // Closing or losing an unknown connection is harmless.
    conn.close();
    conn.lose("late");
    assert_connected(&other);
}

#[test]
fn request_without_alternative_is_an_internal_error() {
    let rti = TestRti::new();
    for conn in [rti.open(), rti.connect()] {
        let response = conn.call_message(proto::CallRequest { call_request: None });
        let e = assert_exception(
            &response.call_response.expect("a response alternative"),
            ExceptionKind::RTIinternalError,
        );
        assert!(e.message.contains("CallRequest"), "{}", e.message);
    }
    // Also on a connection the engine does not know.
    let response = rti.with_rti(|rti| rti.call(4711, proto::CallRequest { call_request: None }));
    assert_exception(
        &response.call_response.expect("a response alternative"),
        ExceptionKind::RTIinternalError,
    );
    let request = proto::CallRequest { call_request: Some(Req::ConnectRequest(proto::ConnectRequest {})) };
    let response = rti.with_rti(|rti| rti.call(4711, request));
    assert_exception(
        &response.call_response.expect("a response alternative"),
        ExceptionKind::RTIinternalError,
    );
    assert!(rti.with_rti(|rti| rti.take_callbacks(4711)).is_empty());
}

#[test]
fn messages_survive_the_wire_encoding() {
    // The engine consumes and produces exactly the Federate Protocol messages.
    use proto::Message;
    let rti = TestRti::new();
    let conn = rti.open();
    let request = proto::CallRequest { call_request: Some(Req::ConnectRequest(proto::ConnectRequest {})) };
    let decoded = proto::CallRequest::decode(request.encode_to_vec().as_slice()).expect("decodes");
    let response = conn.call_message(decoded);
    let decoded = proto::CallResponse::decode(response.encode_to_vec().as_slice()).expect("decodes");
    assert!(matches!(decoded.call_response, Some(Resp::ConnectResponse(_))));

    // A CallRequest with a field number this RTI does not know arrives without alternative.
    let unknown = [0xFA, 0x3E, 0x00]; // field 1007, length-delimited, empty
    let decoded = proto::CallRequest::decode(unknown.as_slice()).expect("unknown fields are skipped");
    let response = conn.call_message(decoded);
    assert_exception(
        &response.call_response.expect("a response alternative"),
        ExceptionKind::RTIinternalError,
    );
}

#[test]
fn tick_does_not_disturb_connections() {
    let rti = TestRti::new();
    let conn = rti.connect();
    rti.tick();
    rti.tick();
    assert_connected(&conn);
    conn.expect_no_callbacks();
    assert!(rti.ready().is_empty());
}

#[test]
#[should_panic(expected = "succeeded, expected an exception")]
fn harness_call_err_rejects_success() {
    TestRti::new().open().call_err(proto::ConnectRequest {});
}

#[test]
#[should_panic(expected = "Connect (4.2) failed")]
fn harness_call_ok_rejects_exceptions() {
    TestRti::new().connect().call_ok(proto::ConnectRequest {});
}

#[test]
#[should_panic(expected = "wrong exception")]
fn harness_expect_exception_checks_the_kind() {
    TestRti::new().connect().expect_exception(proto::ConnectRequest {}, ExceptionKind::NotConnected);
}

#[test]
#[should_panic(expected = "unexpected callbacks")]
fn harness_expect_no_callbacks_sees_callbacks() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.lose("cable");
    conn.expect_no_callbacks();
}
