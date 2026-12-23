//! End-to-end: real federates (`RtiAmbassador`) against a real server over the four transports, with
//! authorization, concurrently, with TLS validation, and against the embedded RTI.

use crate::common;

use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use common::{
    ALL_TRANSPORTS, Connect, Federate, SCENARIO_CALLS, TcpProxy, TestCertificate, TestRti, WAIT,
    basic_scenario, round_trip,
};
use microrti::{Rti, RtiConfig, RtiServer, ServerSettings, TlsSettings, TransportKind};
use microrti_client::embedded::EmbeddedRti;
use microrti_client::fedpro::{FedProConnector, FedProOptions};
use microrti_client::{
    Callback, CallbackModel, Credentials, ExceptionKind, FomModule, LogicalTime, LogicalTimeInterval,
    NullFederateAmbassador, OrderType, ResignAction, RtiAmbassador, RtiError, ServiceGroup,
};
use microrti_engine::meta;
use microrti_fedpro::{ClientConfig, Endpoint, blocking};
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::{CallRequest, ConnectRequest, DisconnectRequest};

/// Connect, services, Disconnect over one transport, and what the server sees of it.
fn full_session_over(transport: TransportKind) {
    let rti = TestRti::start();
    let address = rti.address(transport);
    assert!(address.starts_with(&format!("{}://127.0.0.1:", transport.scheme())), "{address}");

    let federate = Federate::connect(&address);
    let during = rti.snapshot();
    assert_eq!((during.sessions, during.connected, during.federates), (1, 1, 0), "{during:?}");
    basic_scenario(&federate);
    federate.disconnect();

    // Disconnect terminates the session: the server forgets it without calling it lost.
    let after = rti.wait_until("the session is gone", |status| status.sessions == 0);
    assert_eq!((after.connected, after.sessions_opened, after.sessions_lost), (0, 1, 0), "{after:?}");
    // Connect, the calls of the scenario, Disconnect: each went through the engine once.
    assert_eq!(after.calls, 1 + SCENARIO_CALLS + 1, "{after:?}");
    rti.shutdown();
}

#[test]
fn a_federate_connects_calls_services_and_disconnects_over_tcp() {
    full_session_over(TransportKind::Tcp);
}

#[test]
fn a_federate_connects_calls_services_and_disconnects_over_tls() {
    full_session_over(TransportKind::Tls);
}

#[test]
fn a_federate_connects_calls_services_and_disconnects_over_websocket() {
    full_session_over(TransportKind::WebSocket);
}

#[test]
fn a_federate_connects_calls_services_and_disconnects_over_secure_websocket() {
    full_session_over(TransportKind::WebSocketSecure);
}

#[test]
fn ownership_handoff_reaches_rust_clients_over_tcp_and_websocket() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "Ownership";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    a.rti.create_federation_execution(name, &fom).unwrap();
    a.rti.join_federation_execution_with_name("A", "Owner", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "Acquirer", name).unwrap();
    let class = a.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = a.rti.get_attribute_handle(&class, "NumberCups").unwrap();
    let flavor = a.rti.get_attribute_handle(&class, "Flavor").unwrap();
    let attributes = [cups.clone(), flavor.clone()].into_iter().collect();
    a.rti.publish_object_class_attributes(&class, &attributes).unwrap();
    b.rti.publish_object_class_attributes(&class, &attributes).unwrap();
    b.rti.subscribe_object_class_attributes(&class, &attributes).unwrap();
    let instance = a.rti.register_object_instance(&class).unwrap();
    b.wait_for("discovery", |callback| {
        matches!(callback,
            Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance
        )
    });
    let requests = [&cups, &flavor].map(|attribute| [attribute.clone()].into_iter().collect());
    for requested in &requests {
        b.rti.attribute_ownership_acquisition(&instance, requested, b"take").unwrap();
        a.wait_for("ownership release request", |callback| matches!(callback,
            Callback::RequestAttributeOwnershipRelease { object_instance, candidate_attributes, user_supplied_tag }
            if object_instance == &instance && candidate_attributes == requested && user_supplied_tag.as_ref() == b"take"
        ));
    }
    a.rti.negotiated_attribute_ownership_divestiture(&instance, &attributes, b"offer").unwrap();
    for requested in &requests {
        a.wait_for("divestiture confirmation", |callback| matches!(callback,
            Callback::RequestDivestitureConfirmation { object_instance, released_attributes, user_supplied_tag }
            if object_instance == &instance && released_attributes == requested && user_supplied_tag.as_ref() == b"take"
        ));
    }
    for attribute in [&cups, &flavor] {
        assert!(a.rti.is_attribute_owned_by_federate(&instance, attribute).unwrap());
        assert!(!b.rti.is_attribute_owned_by_federate(&instance, attribute).unwrap());
    }
    a.rti.confirm_divestiture(&instance, &attributes, b"release").unwrap();
    b.wait_for("ownership acquisition", |callback| matches!(callback,
        Callback::AttributeOwnershipAcquisitionNotification { object_instance, secured_attributes, user_supplied_tag }
        if object_instance == &instance && secured_attributes == &attributes && user_supplied_tag.as_ref() == b"release"
    ));
    for attribute in [&cups, &flavor] {
        assert!(!a.rti.is_attribute_owned_by_federate(&instance, attribute).unwrap());
        assert!(b.rti.is_attribute_owned_by_federate(&instance, attribute).unwrap());
    }
    a.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    a.disconnect();
    b.disconnect();
    server.shutdown();
}

#[test]
fn next_message_grant_ignores_an_unsubscribed_timestamp_over_fedpro() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "DelayedSubscriptions";
    let fom = FomModule::content(
        "DelayedSubscriptions.xml",
        r#"
        <objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
          <interactions><interactionClass><name>HLAinteractionRoot</name>
            <interactionClass><name>Miss</name><sharing>PublishSubscribe</sharing>
              <transportation>HLAreliable</transportation><order>TimeStamp</order>
            </interactionClass>
            <interactionClass><name>Match</name><sharing>PublishSubscribe</sharing>
              <transportation>HLAreliable</transportation><order>TimeStamp</order>
            </interactionClass>
          </interactionClass></interactions>
          <switches><delaySubscriptionEvaluation isEnabled="true"/></switches>
        </objectModel>"#,
    );
    let t = LogicalTime::Integer64;
    a.rti.create_federation_execution_with_time(name, &fom, "HLAinteger64Time").unwrap();
    a.rti.join_federation_execution_with_name("A", "Sender", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "Receiver", name).unwrap();
    let miss = a.rti.get_interaction_class_handle("Miss").unwrap();
    let hit = a.rti.get_interaction_class_handle("Match").unwrap();
    a.rti.publish_interaction_class(&miss).unwrap();
    a.rti.publish_interaction_class(&hit).unwrap();
    a.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
    a.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
    b.rti.enable_time_constrained().unwrap();
    b.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));

    a.rti.send_interaction_with_time(&miss, &Default::default(), b"miss", t(5)).unwrap();
    a.rti.send_interaction_with_time(&hit, &Default::default(), b"hit", t(6)).unwrap();
    b.rti.subscribe_interaction_class(&hit).unwrap();
    b.rti.next_message_request(t(8)).unwrap();
    a.rti.time_advance_request(t(9)).unwrap();
    let grant = b.wait_for("next-message grant", |c| matches!(c, Callback::TimeAdvanceGrant { .. }));
    assert!(matches!(grant, Callback::TimeAdvanceGrant { time } if time == t(6)), "{grant:?}");
    let callbacks = b.callbacks();
    let relevant: Vec<_> = callbacks
        .iter()
        .filter(|c| {
            matches!(c, Callback::ReceiveInteractionWithTime { .. } | Callback::TimeAdvanceGrant { .. })
        })
        .collect();
    assert!(
        matches!(relevant.as_slice(),
            [Callback::ReceiveInteractionWithTime {
                interaction_class, user_supplied_tag, time, received_order_type: OrderType::Timestamp, ..
            }, Callback::TimeAdvanceGrant { .. }]
            if interaction_class == &hit && user_supplied_tag.as_ref() == b"hit" && *time == t(6)
        ),
        "{relevant:?}"
    );

    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    b.disconnect();
    a.disconnect();
    server.shutdown();
}

#[test]
fn a_too_late_timed_save_does_not_replace_a_fedpro_save_request() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "TimedSave";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    let t = LogicalTime::Integer64;
    a.rti.create_federation_execution_with_time(name, &fom, "HLAinteger64Time").unwrap();
    a.rti.join_federation_execution_with_name("A", "Regulating", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "Constrained", name).unwrap();
    a.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
    a.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
    b.rti.enable_time_constrained().unwrap();
    b.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));
    a.rti.time_advance_request(t(4)).unwrap();
    b.rti.time_advance_request_available(t(5)).unwrap();
    b.wait_for("grant at 5", |c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(5)));

    a.rti.request_federation_save_with_time("future", t(6)).unwrap();
    let rejected = a.rti.request_federation_save_with_time("tooLate", t(5)).unwrap_err();
    assert_eq!(rejected.kind, ExceptionKind::LogicalTimeAlreadyPassed);
    a.rti.time_advance_request(t(6)).unwrap();
    b.rti.time_advance_request(t(6)).unwrap();
    for member in [&a, &b] {
        let initiate =
            member.wait_for("timed save", |c| matches!(c, Callback::InitiateFederateSaveWithTime { .. }));
        assert!(matches!(initiate, Callback::InitiateFederateSaveWithTime { label, time }
            if label == "future" && time == t(6)));
        member.rti.federate_save_begun().unwrap();
        member.rti.federate_save_complete().unwrap();
    }
    b.wait_for("saved", |c| matches!(c, Callback::FederationSaved));
    b.wait_for("grant after save", |c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(6)));
    let callbacks = b.callbacks();
    let saved = callbacks.iter().position(|c| matches!(c, Callback::FederationSaved)).unwrap();
    let grant = callbacks
        .iter()
        .position(|c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(6)))
        .unwrap();
    assert!(saved < grant, "{callbacks:?}");

    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    b.disconnect();
    a.disconnect();
    server.shutdown();
}

#[test]
fn mom_synchronization_report_reaches_websocket_observer_from_tcp_request() {
    let server = TestRti::start();
    let manager = Federate::connect(&server.address(TransportKind::Tcp));
    let observer = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "MomReports";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    manager.rti.create_federation_execution(name, &fom).unwrap();
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", name).unwrap();
    observer.rti.join_federation_execution_with_name("Observer", "Monitor", name).unwrap();
    let request = manager
        .rti
        .get_interaction_class_handle("HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPoints")
        .unwrap();
    let report = observer
        .rti
        .get_interaction_class_handle("HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPoints")
        .unwrap();
    let points = observer.rti.get_parameter_handle(&report, "HLAsyncPoints").unwrap();
    manager.rti.publish_interaction_class(&request).unwrap();
    observer.rti.subscribe_interaction_class(&report).unwrap();
    manager.rti.register_federation_synchronization_point("A", b"").unwrap();
    manager.rti.send_interaction(&request, &Default::default(), b"query").unwrap();
    let callback = observer.wait_for("MOM report", |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, .. } if interaction_class == &report)
    });
    let Callback::ReceiveInteraction {
        parameter_values,
        user_supplied_tag,
        producing_federate,
        sent_regions,
        ..
    } = callback
    else {
        unreachable!("matched a ReceiveInteraction callback");
    };
    assert_eq!(parameter_values[&points].as_ref(), &[0, 0, 0, 1, 0, 0, 0, 1, 0, b'A']);
    assert_eq!(producing_federate.as_bytes(), &[0; 4]); // The RTI, not the manager.
    assert!(user_supplied_tag.is_empty());
    assert!(sent_regions.is_none());
    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    observer.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    observer.disconnect();
    server.shutdown();
}

/// A request about one federate (clause 11, Table 18) end to end: a manager asks over `asking` how many
/// interactions a worker connected over `working` has sent, and gets one report per transportation
/// type, each about the worker and sent by the RTI.
fn mom_federate_report_over(asking: TransportKind, working: TransportKind) {
    let server = TestRti::start();
    let manager = Federate::connect(&server.address(asking));
    let worker = Federate::connect(&server.address(working));
    let name = "MomFederateReports";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    manager.rti.create_federation_execution(name, &fom).unwrap();
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", name).unwrap();
    let joined = worker.rti.join_federation_execution_with_name("Worker", "Monitor", name).unwrap();
    let handle = |octets: &[u8]| {
        let mut encoded = u32::try_from(octets.len()).unwrap().to_be_bytes().to_vec();
        encoded.extend_from_slice(octets);
        encoded
    };

    let seated = worker.rti.get_interaction_class_handle("CustomerTransactions.CustomerSeated").unwrap();
    worker.rti.publish_interaction_class(&seated).unwrap();
    for _ in 0..3 {
        worker.rti.send_interaction(&seated, &Default::default(), b"").unwrap();
    }

    let class = |leaf: &str| {
        manager.rti.get_interaction_class_handle(&format!("HLAmanager.HLAfederate.{leaf}")).unwrap()
    };
    let request = class("HLArequest.HLArequestInteractionsSent");
    let report = class("HLAreport.HLAreportInteractionsSent");
    let parameter = |name: &str| manager.rti.get_parameter_handle(&report, name).unwrap();
    let (federate, transportation, counts) =
        (parameter("HLAfederate"), parameter("HLAtransportation"), parameter("HLAinteractionCounts"));
    manager.rti.publish_interaction_class(&request).unwrap();
    manager.rti.subscribe_interaction_class(&report).unwrap();
    let subject = manager.rti.get_parameter_handle(&request, "HLAfederate").unwrap();
    let values = [(subject, handle(joined.federate_handle.as_bytes()).into())].into_iter().collect();
    manager.rti.send_interaction(&request, &values, b"query").unwrap();

    let reliable = manager.rti.get_transportation_type_handle("HLAreliable").unwrap();
    let callback = manager.wait_for("the report for HLAreliable", |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
            if interaction_class == &report
                && parameter_values[&transportation].as_ref() == handle(reliable.as_bytes()))
    });
    let Callback::ReceiveInteraction { parameter_values, user_supplied_tag, producing_federate, .. } =
        callback
    else {
        unreachable!("matched a ReceiveInteraction callback");
    };
    assert_eq!(parameter_values[&federate].as_ref(), handle(joined.federate_handle.as_bytes()));
    // HLAinteractionCounts: one HLAinteractionCount record, the class handle and the HLAcount 3.
    let mut expected = 1_u32.to_be_bytes().to_vec();
    expected.extend(handle(seated.as_bytes()));
    expected.extend(3_u32.to_be_bytes());
    assert_eq!(parameter_values[&counts].as_ref(), expected);
    assert_eq!(producing_federate.as_bytes(), &[0; 4]); // The RTI, not the manager.
    assert!(user_supplied_tag.is_empty());

    worker.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    worker.disconnect();
    server.shutdown();
}

#[test]
fn mom_federate_report_reaches_tcp_manager_about_websocket_federate() {
    mom_federate_report_over(TransportKind::Tcp, TransportKind::WebSocket);
}

#[test]
fn mom_federate_report_reaches_websocket_manager_about_tcp_federate() {
    mom_federate_report_over(TransportKind::WebSocket, TransportKind::Tcp);
}

#[test]
fn both_callback_models_and_reconnecting_ambassadors_work() {
    let rti = TestRti::start();
    let address = rti.address(TransportKind::Tcp);
    let federate = Connect::to(&address).model(CallbackModel::Evoked).connect().unwrap();
    basic_scenario(&federate);
    assert_eq!(federate.rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(20)), Ok(false));
    assert!(federate.callbacks().is_empty());

    // The same ambassador disconnects and connects again: a new session each time.
    let ambassador = federate.rti.clone();
    federate.disconnect();
    let stale = ambassador.normalize_service_group(ServiceGroup::TimeManagement).unwrap_err();
    assert_eq!(stale.kind, ExceptionKind::NotConnected);
    let again = Connect::to(&rti.address(TransportKind::WebSocket)).connect_with(ambassador).unwrap();
    basic_scenario(&again);
    again.disconnect();
    let after = rti.wait_until("both sessions are gone", |status| status.sessions == 0);
    assert_eq!(after.sessions_opened, 2);
}

#[test]
fn a_bare_host_and_port_is_a_tcp_address() {
    let rti = TestRti::start();
    let port = rti.socket_addr(TransportKind::Tcp).port();
    for address in
        [format!("127.0.0.1:{port}"), format!("localhost:{port}"), format!("TCP://127.0.0.1:{port}/")]
    {
        let federate = Federate::connect(&address);
        basic_scenario(&federate);
        federate.disconnect();
    }
    rti.wait_until("the sessions are gone", |status| status.sessions == 0 && status.sessions_opened == 3);
}

#[test]
fn the_rti_decides_about_authorization() {
    let rti = TestRti::with(|settings| settings.engine = RtiConfig::with_password("s3cret pässwörd"));
    for transport in [TransportKind::Tcp, TransportKind::WebSocketSecure] {
        let address = rti.address(transport);
        let refused = |connect: Connect, expected: ExceptionKind| {
            let error = match connect.connect() {
                Ok(_) => panic!("{connect:?} was accepted"),
                Err(error) => error,
            };
            assert_eq!(error.kind, expected, "{connect:?}: {error}");
        };
        // No credentials at all, the predefined empty credentials, a wrong password.
        refused(Connect::to(&address), ExceptionKind::Unauthorized);
        refused(
            Connect::to(&address).credentials(Credentials::no_credentials()),
            ExceptionKind::Unauthorized,
        );
        refused(Connect::to(&address).password("s3cret"), ExceptionKind::Unauthorized);
        refused(
            Connect::to(&address).credentials(Credentials::new(Credentials::PLAIN_TEXT_PASSWORD, vec![1u8])),
            ExceptionKind::InvalidCredentials,
        );
        // A refused Connect leaves nothing behind.
        let idle = rti.wait_until("the refused sessions are gone", |status| status.sessions == 0);
        assert_eq!(idle.connected, 0);

        // The right password.
        let federate = Connect::to(&address).password("s3cret pässwörd").connect().unwrap();
        assert_eq!(rti.status().connected_count(), 1);
        basic_scenario(&federate);
        federate.disconnect();
        rti.wait_until("the session is gone", |status| status.sessions == 0);
    }

    // An ambassador that was refused can try again.
    let ambassador = RtiAmbassador::new();
    let address = rti.address(TransportKind::Tls);
    let refused = Connect::to(&address).password("wrong").connect_with(ambassador.clone());
    assert_eq!(refused.err().map(|error| error.kind), Some(ExceptionKind::Unauthorized));
    assert!(!ambassador.is_connected());
    let federate = Connect::to(&address).password("s3cret pässwörd").connect_with(ambassador).unwrap();
    basic_scenario(&federate);
    federate.disconnect();
    rti.shutdown();
}

#[test]
fn federates_work_concurrently_from_several_threads() {
    const FEDERATES: usize = 12;
    const ROUNDS: usize = 20;
    let rti = TestRti::start();
    let (connected, all_connected) = mpsc::channel();
    let mut releases = Vec::new();
    let mut threads = Vec::new();
    for index in 0..FEDERATES {
        let address = rti.address(ALL_TRANSPORTS[index % ALL_TRANSPORTS.len()]);
        let connected = connected.clone();
        let (release, released) = mpsc::channel::<()>();
        releases.push(release);
        threads.push(std::thread::spawn(move || {
            let federate = Federate::connect(&address);
            connected.send(index).unwrap();
            released.recv_timeout(WAIT).expect("released by the test");
            // Two threads of the same federate invoke services at once (12.8).
            let twin = federate.rti.clone();
            let helper = std::thread::spawn(move || {
                for round in 0..ROUNDS {
                    round_trip(&twin, ServiceGroup::ALL[round % ServiceGroup::ALL.len()]);
                }
            });
            for _ in 0..ROUNDS / 4 {
                basic_scenario(&federate);
            }
            helper.join().expect("helper thread");
            federate.disconnect();
        }));
    }
    for _ in 0..FEDERATES {
        all_connected.recv_timeout(WAIT).expect("every federate connects");
    }
    let during = rti.snapshot();
    assert_eq!((during.sessions, during.connected), (FEDERATES, FEDERATES), "{during:?}");
    assert_eq!(during.session_ids.len(), FEDERATES);
    for release in releases {
        release.send(()).unwrap();
    }
    for thread in threads {
        thread.join().expect("federate thread");
    }
    let after = rti.wait_until("every session is gone", |status| status.sessions == 0);
    assert_eq!((after.sessions_opened, after.sessions_lost), (FEDERATES as u64, 0), "{after:?}");
    let expected = FEDERATES as u64 * (2 + ROUNDS as u64 + (ROUNDS as u64 / 4) * SCENARIO_CALLS);
    assert_eq!(after.calls, expected, "every call went through the engine exactly once");
    rti.shutdown();
}

/// The value of a service the engine implements; `None` for one it does not implement yet (it then
/// answers RTIinternalError "not implemented: ..."). Any other exception fails the test. Drop the
/// tolerance once clause 4 is implemented in the engine.
fn implemented<T>(outcome: Result<T, RtiError>) -> Option<T> {
    match outcome {
        Ok(value) => Some(value),
        Err(error)
            if error.kind == ExceptionKind::RTIinternalError
                && error.message.starts_with("not implemented") =>
        {
            None
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_federation_execution_lives_through_the_server_as_far_as_the_engine_implements_it() {
    let rti = TestRti::start();
    let chef = Federate::connect(&rti.address(TransportKind::Tcp));
    let guest = Federate::connect(&rti.address(TransportKind::WebSocketSecure));
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    // The scenario stops at the first service the engine does not implement yet; everything before it
    // is checked, at the federates and in the books of the server.
    let life_cycle = || -> Option<()> {
        implemented(chef.rti.create_federation_execution("Lunch", &fom))?;
        assert_eq!(rti.snapshot().federations, ["Lunch"]);
        let exists = guest.rti.create_federation_execution("Lunch", &fom).unwrap_err();
        assert_eq!(exists.kind, ExceptionKind::FederationExecutionAlreadyExists);

        let joined = implemented(chef.rti.join_federation_execution_with_name("Chef", "Cook", "Lunch"))?;
        let other = implemented(guest.rti.join_federation_execution("Guest", "Lunch"))?;
        assert_ne!(joined.federate_handle, other.federate_handle);
        assert_eq!(chef.rti.time_kind(), Ok(joined.time_kind));
        let status = rti.snapshot();
        assert_eq!((status.connected, status.federates), (2, 2), "{status:?}");
        let occupied = chef.rti.destroy_federation_execution("Lunch").unwrap_err();
        assert_eq!(occupied.kind, ExceptionKind::FederatesCurrentlyJoined);

        implemented(guest.rti.resign_federation_execution(ResignAction::NoAction))?;
        implemented(chef.rti.resign_federation_execution(ResignAction::NoAction))?;
        assert_eq!(rti.snapshot().federates, 0);
        implemented(chef.rti.destroy_federation_execution("Lunch"))?;
        assert!(rti.snapshot().federations.is_empty());
        Some(())
    };
    match life_cycle() {
        Some(()) => println!("federation life cycle through the server: complete"),
        None => {
            println!("federation life cycle through the server: stopped at a service that is not implemented")
        }
    }
    // Whatever state the federates are in, ending their sessions cleans up after them.
    drop(chef);
    drop(guest);
    let after = rti.wait_until("the sessions are gone", |status| status.sessions == 0);
    assert_eq!((after.connected, after.federates, after.sessions_lost), (0, 0, 0), "{after:?}");
    rti.shutdown();
}

/// Sends one request over a raw Federate Protocol session.
fn raw_call(session: &blocking::ClientSession, request: Option<Request>) -> Option<Response> {
    session.call(CallRequest { call_request: request }).expect("a response").call_response
}

/// The name of the exception a response carries, if it carries one.
fn exception_name(response: &Option<Response>) -> Option<&str> {
    match response {
        Some(Response::ExceptionData(exception)) => Some(exception.exception_name.as_str()),
        _ => None,
    }
}

fn raw_session(rti: &TestRti, transport: TransportKind) -> blocking::ClientSession {
    let endpoint: Endpoint = rti.address(transport).parse().unwrap();
    blocking::ClientSession::connect(ClientConfig::new(endpoint)).expect("a session")
}

#[test]
fn every_service_is_answered_through_the_stack_exactly_as_the_engine_answers_it() {
    let rti = TestRti::start();
    // The oracle: an engine of the same version in this process, in the same state (connected, not
    // joined). Whatever it answers, implemented service or not, must arrive unchanged.
    let mut oracle = Rti::new(RtiConfig::default());
    let oracle_conn = oracle.open_connection();
    let connect = || CallRequest { call_request: Some(Request::ConnectRequest(ConnectRequest {})) };
    let session = raw_session(&rti, TransportKind::Tcp);
    assert_eq!(session.call(connect()).unwrap(), oracle.call(oracle_conn, connect()));

    let mut not_implemented = Vec::new();
    for request in meta::default_requests() {
        let service = meta::meta_of(&request);
        // Leave out what would change the state of the two engines or of the session.
        if service.request.starts_with("Connect") || service.request == "DisconnectRequest" {
            continue;
        }
        let expected = oracle.call(oracle_conn, CallRequest { call_request: Some(request.clone()) });
        let answer = raw_call(&session, Some(request));
        assert_eq!(answer, expected.call_response, "{}", service.name);
        if let Some(Response::ExceptionData(exception)) = &answer
            && exception.details.starts_with("not implemented")
        {
            assert_eq!(exception.exception_name, "RTIinternalError", "{}", service.name);
            not_implemented.push(service.request);
        }
    }

    // A request without any service is an RTI internal error, whatever the engine implements.
    let empty = raw_call(&session, None);
    assert_eq!(exception_name(&empty), Some("RTIinternalError"), "{empty:?}");
    assert_eq!(empty, oracle.call(oracle_conn, CallRequest { call_request: None }).call_response);
    session.terminate().unwrap();

    // The same through the RTI ambassador, for a service without arguments: the exception of the engine
    // becomes the error of the method, an RTIinternalError as long as the service is not implemented.
    let federate = Federate::connect(&rti.address(TransportKind::WebSocket));
    let list =
        CallRequest { call_request: Some(Request::ListFederationExecutionsRequest(Default::default())) };
    let outcome = federate.rti.list_federation_executions();
    match oracle.call(oracle_conn, list).call_response {
        Some(Response::ExceptionData(exception)) => {
            let error = outcome.unwrap_err();
            assert_eq!(error, RtiError::from_exception_data(&exception));
            assert_eq!(
                error.kind == ExceptionKind::RTIinternalError,
                not_implemented.contains(&"ListFederationExecutionsRequest")
            );
        }
        _ => assert_eq!(outcome, Ok(())),
    }
    assert!(federate.rti.is_connected(), "an exception does not end the connection");
    federate.disconnect();
    rti.shutdown();
}

#[test]
fn a_federate_that_disconnects_and_keeps_its_session_can_connect_again() {
    let rti = TestRti::start();
    let session = raw_session(&rti, TransportKind::WebSocketSecure);
    let connect = Some(Request::ConnectRequest(ConnectRequest {}));
    let disconnect = Some(Request::DisconnectRequest(DisconnectRequest {}));
    let state = |rti: &TestRti| {
        let status = rti.snapshot();
        (status.sessions, status.connected)
    };

    // The session layer confirms a new session before the service has counted it: wait for the count
    // instead of reading it at once. Every call is answered after the session was opened, so the
    // readings behind a call need no wait.
    let opened = rti.wait_until("the session is counted", |status| status.sessions == 1);
    assert_eq!((opened.sessions, opened.connected), (1, 0), "a session is not yet a connected federate");
    assert!(matches!(raw_call(&session, connect.clone()), Some(Response::ConnectResponse(_))));
    assert_eq!(state(&rti), (1, 1));
    let twice = raw_call(&session, connect.clone());
    assert_eq!(exception_name(&twice), Some("AlreadyConnected"), "{twice:?}");
    assert!(matches!(raw_call(&session, disconnect.clone()), Some(Response::DisconnectResponse(_))));
    assert_eq!(state(&rti), (1, 0), "Disconnect keeps the session");
    assert!(matches!(raw_call(&session, connect), Some(Response::ConnectResponse(_))));
    assert_eq!(state(&rti), (1, 1));
    assert!(matches!(raw_call(&session, disconnect), Some(Response::DisconnectResponse(_))));
    assert_eq!(session.next_callback(Duration::ZERO).map(|callback| callback.is_some()), Ok(false));
    session.terminate().unwrap();
    let after = rti.wait_until("the session is gone", |status| status.sessions == 0);
    assert_eq!((after.calls, after.sessions_lost), (5, 0));
}

#[test]
fn the_rti_certificate_is_validated_against_the_trust_anchors_of_the_federate() {
    let rti = TestRti::start();
    let trusted = rti.certificate.trust_anchor_file();
    let stranger = TestCertificate::generate();
    let other = stranger.trust_anchor_file();
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let address = rti.address(transport);
        let failed = |outcome: Result<Federate, RtiError>, what: &str| {
            let error = outcome.err().unwrap_or_else(|| panic!("{what}: connected over {transport}"));
            assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{what}: {error}");
        };

        // Trust anchors named in the additional settings of the RTI configuration.
        let federate =
            Connect::to(&address).setting("TLS_TRUST_ANCHORS", trusted.path_text()).connect().unwrap();
        basic_scenario(&federate);
        federate.disconnect();
        failed(
            Connect::to(&address).setting("TLS_TRUST_ANCHORS", other.path_text()).connect(),
            "certificate of another authority",
        );
        failed(
            Connect::to(&address).setting("TLS_TRUST_ANCHORS", "/nonexistent/anchors.pem").connect(),
            "missing trust anchors",
        );
        // The certificate is for localhost and 127.0.0.1, not for any other name.
        let named = Connect::to(&address).setting("TLS_TRUST_ANCHORS", trusted.path_text());
        failed(named.clone().setting("TLS_SERVER_NAME", "rti.example").connect(), "another server name");
        let federate = named.setting("TLS_SERVER_NAME", "localhost").connect().unwrap();
        basic_scenario(&federate);
        federate.disconnect();

        // Trust anchors given in code, on a connector of the ambassador.
        let options = FedProOptions::new().with_trust_anchors_pem(rti.certificate.certificate_pem.clone());
        let ambassador = RtiAmbassador::with_connector(FedProConnector::new(options));
        let federate = Connect::to(&address).connect_with(ambassador).unwrap();
        basic_scenario(&federate);
        federate.disconnect();
        let options = FedProOptions::new().with_trust_anchors_pem(stranger.certificate_pem.clone());
        let ambassador = RtiAmbassador::with_connectors(FedProConnector::new(options).connectors());
        failed(Connect::to(&address).connect_with(ambassador), "untrusted certificate, typed options");
    }
    let after = rti.wait_until("the sessions are gone", |status| status.sessions == 0);
    assert_eq!(after.sessions_opened, 6, "a failed validation never becomes a session");
    rti.shutdown();
}

#[test]
fn a_self_signed_rti_serves_federates_in_the_encryption_only_mode() {
    let mut settings = ServerSettings::loopback(&[TransportKind::Tls, TransportKind::WebSocketSecure]);
    assert_eq!(settings.tls, TlsSettings::SelfSigned);
    settings.tick_period = Duration::from_millis(5);
    let server = RtiServer::start(settings).unwrap();
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let address = server.local_endpoint(transport).unwrap();
        let federate = Federate::connect(&address);
        basic_scenario(&federate);
        federate.disconnect();
        // Nobody can vouch for a certificate made up at start.
        let anchors = TestCertificate::generate().trust_anchor_file();
        let validated = Connect::to(&address).setting("TLS_TRUST_ANCHORS", anchors.path_text()).connect();
        assert_eq!(validated.err().map(|error| error.kind), Some(ExceptionKind::ConnectionFailed));
    }
    assert_eq!(server.local_endpoint(TransportKind::Tcp), None);
    assert_eq!(server.local_addrs().len(), 2);
    server.shutdown();
}

#[test]
fn an_rti_that_cannot_be_reached_is_a_failed_connection() {
    let rti = TestRti::start();
    let good = rti.address(TransportKind::Tcp);
    // An endpoint that closes every connection at once, and one that accepts and never answers.
    let closing = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    closing.block();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    let cases = [
        Connect::to(&closing.address()),
        Connect::to(&format!("tcp://127.0.0.1:{silent_port}")).setting("FED_TIMEOUT_CONNECT", 0.2),
        Connect::to(&format!("ws://127.0.0.1:{silent_port}/fedpro")).setting("FED_TIMEOUT_CONNECT", 0.2),
        Connect::to("carrier-pigeon://rti.example"),
        Connect::to("tcp://127.0.0.1:notaport"),
        // Settings that cannot be parsed do not stop the connection (4.2): see `connect.rs`.
        // A listener of another transport: the session cannot be established.
        Connect::to(&rti.address(TransportKind::Tls).replace("tls://", "tcp://"))
            .setting("FED_TIMEOUT_CONNECT", 0.5),
    ];
    for case in cases {
        let ambassador = RtiAmbassador::new();
        let error = match case.connect_with(ambassador.clone()) {
            Ok(_) => panic!("{case:?} connected"),
            Err(error) => error,
        };
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{case:?}: {error}");
        assert!(!ambassador.is_connected());
        let unconnected = ambassador.normalize_service_group(ServiceGroup::ObjectManagement).unwrap_err();
        assert_eq!(unconnected.kind, ExceptionKind::NotConnected);
    }
    // Settings that are not the link's are left to the RTI and do not disturb the connection.
    let federate =
        Connect::to(&good).setting("vendorOption", "x").setting("FED_INT_HEART", 0.05).connect().unwrap();
    basic_scenario(&federate);
    // Heartbeats flow every 50 ms now; the session stays healthy while idle.
    std::thread::sleep(Duration::from_millis(200));
    basic_scenario(&federate);
    federate.disconnect();
    rti.shutdown();
}

#[test]
fn a_server_shutdown_is_a_lost_connection_for_its_federates() {
    let rti = TestRti::start();
    // FED_TIMEOUT_RECONNECT bounds how long a federate keeps trying to get its session back.
    let patient = |address: String| {
        Connect::to(&address).setting("FED_INT_RECONNECT", 0.02).setting("FED_TIMEOUT_RECONNECT", 0.3)
    };
    let federate = patient(rti.address(TransportKind::Tcp)).connect().unwrap();
    let evoked = patient(rti.address(TransportKind::Tls)).model(CallbackModel::Evoked).connect().unwrap();
    basic_scenario(&federate);
    let status = rti.status();
    rti.shutdown();
    assert_eq!(status.snapshot().sessions_lost, 2);

    // 4.4: the federate ambassador is told, services raise NotConnected.
    let lost =
        federate.wait_for("Connection Lost", |callback| matches!(callback, Callback::ConnectionLost { .. }));
    assert!(matches!(lost, Callback::ConnectionLost { fault_description } if !fault_description.is_empty()));
    let error = federate.rti.normalize_service_group(ServiceGroup::FederationManagement).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    assert!(!federate.rti.is_connected());
    // The loss is known before the callback is evoked: it is delivered all the same.
    let error = evoked.rti.normalize_service_group(ServiceGroup::FederationManagement).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    evoked.wait_for("Connection Lost", |callback| matches!(callback, Callback::ConnectionLost { .. }));
    assert!(!evoked.rti.is_connected());
    // Disconnect after the loss has nothing left to do and succeeds.
    assert_eq!(federate.rti.disconnect(), Ok(()));
}

#[test]
fn the_embedded_rti_passes_the_same_scenario() {
    let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(5));
    let first = Connect::to("").connect_with(embedded.ambassador()).unwrap();
    let second =
        Connect::to("anything").model(CallbackModel::Evoked).connect_with(embedded.ambassador()).unwrap();
    basic_scenario(&first);
    basic_scenario(&second);

    // Several ambassadors on several threads share the one RTI.
    let threads: Vec<_> = (0..6)
        .map(|_| {
            let embedded = embedded.clone();
            std::thread::spawn(move || {
                let federate = Connect::to("").connect_with(embedded.ambassador()).unwrap();
                for _ in 0..10 {
                    basic_scenario(&federate);
                }
                federate.disconnect();
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("embedded federate");
    }

    // Disconnect and connect again on the same ambassador.
    let ambassador = first.rti.clone();
    first.disconnect();
    let again = Connect::to("").connect_with(ambassador).unwrap();
    basic_scenario(&again);
    again.disconnect();
    second.disconnect();

    // As a process-wide connector, selected by the scheme of the RTI address.
    embedded.register("microrti-e2e-embedded");
    let federate = Federate::connect("microrti-e2e-embedded:");
    basic_scenario(&federate);
    federate.disconnect();
}

#[test]
fn the_embedded_rti_applies_its_authorization_settings() {
    let embedded = EmbeddedRti::new(RtiConfig::with_password("embedded secret"));
    let refused = Connect::to("").connect_with(embedded.ambassador());
    assert_eq!(refused.err().map(|error| error.kind), Some(ExceptionKind::Unauthorized));
    let refused = Connect::to("").password("wrong").connect_with(embedded.ambassador());
    assert_eq!(refused.err().map(|error| error.kind), Some(ExceptionKind::Unauthorized));
    let federate = Connect::to("").password("embedded secret").connect_with(embedded.ambassador()).unwrap();
    basic_scenario(&federate);
    federate.disconnect();
    // The link type does not change what a not connected federate gets.
    let ambassador = embedded.ambassador();
    assert_eq!(
        ambassador.normalize_service_group(ServiceGroup::FederationManagement).unwrap_err().kind,
        ExceptionKind::NotConnected
    );
    assert_eq!(
        ambassador.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err().kind,
        ExceptionKind::Unauthorized
    );
}
