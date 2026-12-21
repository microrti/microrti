//! End-to-end: connection faults under live sessions (12.13.4.4, 4.1.6). A small TCP proxy between the
//! federate and the RTI breaks connections on demand.

use crate::common;

use std::time::Duration;

use common::{Connect, Federate, SCENARIO_CALLS, TcpProxy, TestRti, basic_scenario, round_trip, wait_until};
use microrti::TransportKind;
use microrti_client::fedpro::{FedProConnector, FedProOptions};
use microrti_client::{
    Callback, ExceptionKind, FomModule, LinkState, RtiAmbassador, RtiConfiguration, RtiLink, ServiceGroup,
};

fn connection_lost(callback: &Callback) -> bool {
    matches!(callback, Callback::ConnectionLost { .. })
}

#[test]
fn a_killed_tcp_connection_is_survived_transparently() {
    let rti = TestRti::start();
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let federate = Connect::to(&proxy.address()).setting("FED_INT_RECONNECT", 0.02).connect().unwrap();
    basic_scenario(&federate);
    assert_eq!(proxy.accepted(), 1);
    let before = rti.snapshot();
    assert_eq!((before.sessions, before.connected), (1, 1));

    const FAULTS: usize = 4;
    for fault in 1..=FAULTS {
        proxy.kill_connections();
        // Services invoked right after the fault wait for the session to be resumed on a new
        // connection; none fails and none is executed twice.
        basic_scenario(&federate);
        assert!(proxy.accepted() > fault, "the calls after fault {fault} needed a new connection");
    }

    let after = rti.snapshot();
    assert_eq!(after.session_ids, before.session_ids, "the same session all along");
    assert_eq!((after.sessions, after.connected, after.sessions_opened, after.sessions_lost), (1, 1, 1, 0));
    assert_eq!(after.calls, before.calls + FAULTS as u64 * SCENARIO_CALLS, "each call was executed once");
    assert!(federate.rti.is_connected());
    assert!(!federate.saw(connection_lost), "the federate was not told about anything");

    federate.disconnect();
    let end = rti.wait_until("the session is gone", |status| status.sessions == 0);
    assert_eq!(end.sessions_lost, 0);
    rti.shutdown();
}

#[test]
fn a_fault_while_services_are_invoked_from_several_threads_loses_nothing() {
    const THREADS: u64 = 4;
    const CALLS: u64 = 150;
    let rti = TestRti::start();
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let federate = Connect::to(&proxy.address()).setting("FED_INT_RECONNECT", 0.01).connect().unwrap();
    let before = rti.snapshot().calls;
    let callers: Vec<_> = (0..THREADS)
        .map(|_| {
            let ambassador = federate.rti.clone();
            std::thread::spawn(move || {
                for call in 0..CALLS {
                    // The answer of the engine arrives, connection fault or not.
                    round_trip(&ambassador, ServiceGroup::ALL[call as usize % ServiceGroup::ALL.len()]);
                }
            })
        })
        .collect();
    // Break the connection a few times while the calls are in flight.
    for fault in 0..5u64 {
        rti.wait_until("some more calls arrived", |status| status.calls >= before + fault * 20);
        proxy.kill_connections();
    }
    for caller in callers {
        caller.join().expect("caller thread");
    }
    let after = rti.snapshot();
    assert_eq!(after.calls, before + THREADS * CALLS, "no call lost, none executed twice");
    assert_eq!((after.sessions, after.sessions_opened, after.sessions_lost), (1, 1, 0));
    assert!(!federate.saw(connection_lost));
    federate.disconnect();
    rti.shutdown();
}

#[test]
fn a_federate_that_vanishes_is_purged_and_the_server_stays_healthy() {
    // Table 31: a session without connection for RTI_TIMEOUT_PURGE is purged.
    let rti = TestRti::with(|settings| settings.rti_timeout_purge = Duration::from_millis(300));
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let vanishing = Connect::to(&proxy.address())
        .setting("FED_INT_RECONNECT", 0.02)
        .setting("FED_TIMEOUT_RECONNECT", 120)
        .connect()
        .unwrap();
    let witness = Federate::connect(&rti.address(TransportKind::WebSocket));
    basic_scenario(&vanishing);
    assert_eq!(rti.snapshot().connected, 2);

    // The host of the federate drops off the network.
    proxy.block();
    let purged =
        rti.wait_until("the session of the vanished federate is purged", |status| status.sessions == 1);
    assert_eq!((purged.connected, purged.sessions_lost), (1, 1), "{purged:?}");

    // The server goes on: the other federate works, new federates are welcome.
    basic_scenario(&witness);
    let newcomer = Federate::connect(&rti.address(TransportKind::Tcp));
    basic_scenario(&newcomer);
    newcomer.disconnect();

    // The vanished federate comes back too late: its session no longer exists. 4.4: it is told that the
    // connection is lost, and its services raise NotConnected.
    proxy.unblock();
    let lost = vanishing.wait_for("Connection Lost", connection_lost);
    assert!(matches!(lost, Callback::ConnectionLost { fault_description } if !fault_description.is_empty()));
    let error = vanishing.rti.normalize_service_group(ServiceGroup::FederationManagement).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    assert!(!vanishing.rti.is_connected());

    // It may connect again, as a new session.
    let reborn = Connect::to(&proxy.address()).connect_with(vanishing.rti.clone()).unwrap();
    basic_scenario(&reborn);
    let status = rti.snapshot();
    assert_eq!((status.sessions, status.connected, status.sessions_lost), (2, 2, 1), "{status:?}");
    reborn.disconnect();
    witness.disconnect();
    let end = rti.wait_until("every session is gone", |status| status.sessions == 0);
    assert_eq!((end.sessions_opened, end.sessions_lost), (4, 1));
    rti.shutdown();
}

#[test]
fn a_federate_that_gives_up_reconnecting_reports_the_lost_connection() {
    let rti = TestRti::with(|settings| settings.rti_timeout_purge = Duration::from_millis(200));
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    // FED_TIMEOUT_RECONNECT (Table 32): the federate stops trying after 250 ms.
    let federate = Connect::to(&proxy.address())
        .setting("FED_INT_RECONNECT", 0.02)
        .setting("FED_TIMEOUT_RECONNECT", 0.25)
        .connect()
        .unwrap();
    proxy.block();
    // A service invoked while the RTI is out of reach waits, then fails with NotConnected.
    let error = federate.rti.normalize_service_group(ServiceGroup::TimeManagement).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected, "{error}");
    federate.wait_for("Connection Lost", connection_lost);
    assert!(!federate.rti.is_connected());
    assert_eq!(federate.rti.disconnect(), Ok(()));
    // The RTI side forgets the federate on its own schedule.
    let purged = rti.wait_until("the session is purged", |status| status.sessions == 0);
    assert_eq!(purged.sessions_lost, 1);
    rti.shutdown();
}

#[test]
fn a_silent_federate_is_declared_inactive_and_resumes_unnoticed() {
    // Table 31: after RTI_TIMEOUT_HEART without a message the RTI closes the connection; the session
    // stays and the federate resumes it.
    let rti = TestRti::with(|settings| settings.rti_timeout_heart = Duration::from_millis(150));
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    // With the default FED_INT_HEART of 60 s this federate is silent for the RTI.
    let federate = Connect::to(&proxy.address()).setting("FED_INT_RECONNECT", 0.02).connect().unwrap();
    wait_until("the RTI closed the idle connection twice and the federate came back", || {
        proxy.accepted() >= 3
    });
    basic_scenario(&federate);
    let status = rti.snapshot();
    assert_eq!(
        (status.sessions, status.connected, status.sessions_opened, status.sessions_lost),
        (1, 1, 1, 0)
    );
    assert_eq!(status.calls, 1 + SCENARIO_CALLS);
    federate.disconnect();
    rti.wait_until("the session is gone", |status| status.sessions == 0);
    rti.shutdown();
}

#[test]
fn the_link_of_a_connector_tells_when_its_session_is_being_resumed() {
    // What a tool watches to tell an RTI it cannot reach from one that is only slow: the link that
    // `FedProConnector::open_link` gives, as `LinkFactory::open` would, with the same report on the
    // configuration.
    let rti = TestRti::start();
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let configuration = RtiConfiguration::new()
        .with_rti_address(proxy.address())
        .with_additional_settings("FED_INT_RECONNECT=0.02\nFED_NOPE=1");
    let link = FedProConnector::new(FedProOptions::new()).open_link(&configuration).expect("open");
    let usage = link.configuration_usage();
    assert!(usage.address_used);
    assert_eq!(usage.applied_settings, ["FED_INT_RECONNECT"]);
    assert_eq!(usage.unparsed_settings.len(), 1, "{usage:?}");
    assert!(!link.is_reconnecting());
    proxy.block();
    wait_until("the session to be resumed", || link.is_reconnecting());
    assert_eq!(link.state(), LinkState::Open, "resuming is invisible to the ambassador");
    proxy.unblock();
    wait_until("the session to be back", || !link.is_reconnecting());
    assert_eq!(link.state(), LinkState::Open);
    assert_eq!(rti.snapshot().sessions_opened, 1, "the same session all along");
    link.close();
    assert_eq!(link.state(), LinkState::Closed);
    rti.wait_until("the session is gone", |status| status.sessions == 0);
    rti.shutdown();
}

#[test]
fn a_call_larger_than_max_message_size_is_refused_alone() {
    // The standard sets no message size limit (12.13.4.5); the RTI answers every call request
    // (12.13.4.6 b) 3), so a Create whose FOM modules exceed `max_message_size` fails with
    // RTIinternalError and the federate stays connected.
    const MAX: usize = 64 * 1024;
    let rti = TestRti::with(|settings| settings.max_message_size = MAX);
    let restaurant = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fom/RestaurantFOMmodule-2025.xml"
    ))
    .expect("the Restaurant FOM module");
    let padded = format!("{restaurant}<!-- {} -->", "x".repeat(MAX));
    for transport in [TransportKind::Tcp, TransportKind::WebSocket] {
        let federate = Federate::connect(&rti.address(transport));
        let before = rti.snapshot();
        let error = federate
            .rti
            .create_federation_execution("Oversized", &FomModule::content("Padded.xml", padded.clone()))
            .unwrap_err();
        assert_eq!(error.kind, ExceptionKind::RTIinternalError, "{transport}: {error}");
        assert!(error.message.contains("max_message_size"), "{transport}: {error}");
        assert!(error.message.contains(&format!("{MAX} bytes")), "{transport}: {error}");
        // The session goes on: the same module without the padding creates the federation execution.
        let module = FomModule::content("Restaurant.xml", restaurant.clone());
        federate.rti.create_federation_execution("Oversized", &module).expect("create");
        let after = rti.snapshot();
        assert_eq!(after.session_ids, before.session_ids, "{transport}: the same session");
        assert_eq!(after.sessions_lost, 0, "{transport}");
        assert_eq!(after.calls, before.calls + 1, "{transport}: the refused call never reached the engine");
        assert_eq!(after.federations, vec!["Oversized".to_owned()], "{transport}");
        assert!(federate.rti.is_connected());
        assert!(!federate.saw(connection_lost), "{transport}");
        federate.rti.destroy_federation_execution("Oversized").expect("destroy");
        federate.disconnect();
        rti.wait_until("the session is gone", |status| status.sessions == 0);
    }
    rti.shutdown();
}

#[test]
fn over_websocket_a_call_far_larger_than_max_message_size_ends_the_session() {
    // The WebSocket layer holds a whole message in memory and refuses, before reading it, one larger than
    // `max_message_size` plus 1 MiB: the RTI cannot read past it to refuse the call alone, as it does
    // below that size (see `a_call_larger_than_max_message_size_is_refused_alone`). It deletes the
    // session at once, so the federate cannot resume it: the federate is lost (4.1.6), gets Connection
    // Lost (4.4), and its later calls fail with NotConnected.
    const MAX: usize = 64 * 1024;
    let rti = TestRti::with(|settings| settings.max_message_size = MAX);
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    let restaurant = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fom/RestaurantFOMmodule-2025.xml"
    ))
    .expect("the Restaurant FOM module");
    let huge = format!("{restaurant}<!-- {} -->", "x".repeat(MAX + 1024 * 1024));
    for transport in [TransportKind::WebSocket, TransportKind::WebSocketSecure] {
        let federate =
            Connect::to(&rti.address(transport)).setting("FED_INT_RECONNECT", 0.02).connect().unwrap();
        federate.rti.create_federation_execution("Kept", &fom).expect("create");
        federate.rti.join_federation_execution_with_name("Caller", "Caller", "Kept").expect("join");
        let before = rti.snapshot();
        assert_eq!((before.sessions, before.federates), (1, 1), "{transport}");

        let error = federate
            .rti
            .create_federation_execution("Oversized", &FomModule::content("Huge.xml", huge.clone()))
            .unwrap_err();
        assert_eq!(error.kind, ExceptionKind::NotConnected, "{transport}: {error}");
        let lost = federate.wait_for("Connection Lost", connection_lost);
        let Callback::ConnectionLost { fault_description } = lost else { unreachable!() };
        assert!(fault_description.contains("could not be resumed"), "{transport}: {fault_description}");
        assert!(!federate.rti.is_connected(), "{transport}");
        let refused = federate.rti.get_object_class_handle("HLAobjectRoot").unwrap_err();
        assert_eq!(refused.kind, ExceptionKind::NotConnected, "{transport}: {refused}");

        // The RTI ended the session at once and resigned the federate; the call never reached the engine.
        let after = rti.wait_until("the session is gone", |status| status.sessions == 0);
        assert_eq!(after.sessions_lost, before.sessions_lost + 1, "{transport}");
        assert_eq!(after.sessions_opened, before.sessions_opened, "{transport}: no new session");
        assert_eq!((after.connected, after.federates), (0, 0), "{transport}");
        assert_eq!(after.calls, before.calls, "{transport}");
        assert_eq!(after.federations, vec!["Kept".to_owned()], "{transport}");

        let cleaner = Federate::connect(&rti.address(TransportKind::Tcp));
        cleaner.rti.destroy_federation_execution("Kept").expect("destroy: nobody is joined any more");
        cleaner.disconnect();
        rti.wait_until("the cleaner is gone", |status| status.sessions == 0);
    }
    rti.shutdown();
}

#[test]
fn a_response_larger_than_the_federate_accepts_fails_the_call_alone() {
    // A federate that accepts messages of 4 KiB: an exception that repeats an 8 KB class name does not
    // fit. The call fails with RTIinternalError, the federate stays connected and joined.
    let rti = TestRti::start();
    let mut options = FedProOptions::new();
    options.max_message_size = 4096;
    let ambassador = RtiAmbassador::with_connector(FedProConnector::new(options));
    let federate = Connect::to(&rti.address(TransportKind::Tcp)).connect_with(ambassador).unwrap();
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    federate.rti.create_federation_execution("Narrow", &fom).expect("create");
    federate.rti.join_federation_execution_with_name("Narrow", "Narrow", "Narrow").expect("join");
    let before = rti.snapshot();
    let long_name = format!("HLAobjectRoot.{}", "x".repeat(8000));
    let error = federate.rti.get_object_class_handle(&long_name).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError, "{error}");
    assert!(error.message.contains("HLA_CALL_RESPONSE"), "{error}");
    assert!(error.message.contains("maximum message size of 4096 bytes"), "{error}");
    assert!(federate.rti.is_connected());
    assert!(!federate.saw(connection_lost));
    let after = rti.snapshot();
    assert_eq!(after.calls, before.calls + 1, "the call was executed");
    assert_eq!((after.sessions_lost, after.session_ids.len(), after.federates), (0, 1, 1));
    // The next call is answered normally.
    assert!(federate.rti.get_object_class_handle("HLAobjectRoot.Food").is_ok());
    federate.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).expect("resign");
    federate.rti.destroy_federation_execution("Narrow").expect("destroy");
    federate.disconnect();
    rti.wait_until("the session is gone", |status| status.sessions == 0);
    rti.shutdown();
}

#[test]
fn a_joined_federate_whose_session_is_purged_is_resigned_by_the_rti() {
    // 12.13.4.4: the purge of an inactive session resigns its federate with the Automatic Resign
    // Directive; with the default one (CancelThenDeleteThenDivest, 4.10) its object instances go away.
    let rti = TestRti::with(|settings| settings.rti_timeout_purge = Duration::from_millis(300));
    let proxy = TcpProxy::start(rti.socket_addr(TransportKind::Tcp));
    let vanishing = Connect::to(&proxy.address())
        .setting("FED_INT_RECONNECT", 0.02)
        .setting("FED_TIMEOUT_RECONNECT", 120)
        .connect()
        .unwrap();
    let witness = Federate::connect(&rti.address(TransportKind::Tcp));
    let name = "Purged";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    witness.rti.create_federation_execution(name, &fom).unwrap();
    vanishing.rti.join_federation_execution_with_name("Vanishing", "Owner", name).unwrap();
    witness.rti.join_federation_execution_with_name("Witness", "Observer", name).unwrap();
    let class = witness.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = witness.rti.get_attribute_handle(&class, "NumberCups").unwrap();
    let attributes = [cups].into_iter().collect();
    vanishing.rti.publish_object_class_attributes(&class, &attributes).unwrap();
    witness.rti.subscribe_object_class_attributes(&class, &attributes).unwrap();
    let instance = vanishing.rti.register_object_instance(&class).unwrap();
    witness.wait_for("the discovery", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance)
    });
    assert_eq!(rti.snapshot().federates, 2);

    // The host of the federate drops off the network: the session is purged, the federate resigned.
    proxy.block();
    let purged = rti.wait_until("the purge", |status| status.sessions_lost == 1);
    assert_eq!((purged.sessions, purged.federates), (1, 1), "{purged:?}");
    witness.wait_for("the removal of the instance of the purged federate", |callback| {
        matches!(callback, Callback::RemoveObjectInstance { object_instance, .. } if object_instance == &instance)
    });
    // The witness is the last member: the federation execution can be destroyed (FederatesCurrentlyJoined
    // otherwise).
    witness.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).unwrap();
    witness.rti.destroy_federation_execution(name).unwrap();

    // The purged federate comes back: its session no longer exists, it is told that the connection is lost.
    proxy.unblock();
    vanishing.wait_for("Connection Lost", connection_lost);
    assert!(!vanishing.rti.is_connected());
    witness.disconnect();
    rti.wait_until("every session is gone", |status| status.sessions == 0);
    rti.shutdown();
}

/// A process that has all the threads the system gives it: the call of a federate waits for one of those
/// that are there, rather than losing its session.
///
/// Not part of the suite, and it cannot be made a deterministic part of it: the number of threads is a
/// limit of the system, not of the process. macOS has one per process (4096 by default), which the other
/// tests of this executable, running at the same time, would hit as well; Linux counts the threads of all
/// the processes of a user against one limit, so the test would deprive the rest of the machine (and a
/// CI runner may allow more than the 30 000 threads the test tries); Windows has none but memory.
/// What keeps the session alive here, a thread of the runtime that stays through a quiet moment, is
/// checked in the suite by `microrti-fedpro/tests/threads.rs`. Run this one alone, on macOS:
/// `cargo test -p microrti --test integration resilience::a_federate_is_served -- --ignored`.
#[test]
#[ignore = "takes every thread the system gives a process, to be run alone (see its documentation)"]
fn a_federate_is_served_when_the_system_has_no_thread_to_give() {
    let rti = TestRti::start();
    let federate = Federate::connect(&rti.address(TransportKind::Tcp));
    // The threads that served it are let go meanwhile.
    std::thread::sleep(Duration::from_secs(15));
    let over = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let mut threads = Vec::new();
    let full = loop {
        let over = std::sync::Arc::clone(&over);
        let wait = move || drop(over.1.wait_while(over.0.lock().unwrap(), |over| !*over).unwrap());
        match std::thread::Builder::new().stack_size(16 * 1024).spawn(wait) {
            Ok(thread) => threads.push(thread),
            Err(_) => break true,
        }
        if threads.len() == 30_000 {
            break false;
        }
    };
    let calling = federate.rti.list_federation_executions();
    *over.0.lock().unwrap() = true;
    over.1.notify_all();
    threads.into_iter().for_each(|thread| thread.join().unwrap());
    assert!(full, "this system has no limit to reach");
    calling.unwrap();
    federate.disconnect();
    rti.shutdown();
}
