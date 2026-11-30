//! End-to-end: connection faults under live sessions (12.13.4.4, 4.1.6). A small TCP proxy between the
//! federate and the RTI breaks connections on demand.

mod common;

use std::time::Duration;

use common::{Connect, Federate, SCENARIO_CALLS, TcpProxy, TestRti, basic_scenario, round_trip, wait_until};
use microrti_client::{Callback, ExceptionKind, ServiceGroup};
use microrti_server::TransportKind;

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
