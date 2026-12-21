//! The extensions of the library meant for bindings to other languages, which encode the Federate
//! Protocol messages themselves and keep the state of the connection in this library: whether a thread
//! is within a callback, whether the federate is joined, the removal of process-wide connectors.

use crate::common;

use common::*;

fn restore_begun() -> WireCallback {
    WireCallback::FederationRestoreBegun(proto::FederationRestoreBegun {})
}

// ---- is_within_callback ----

#[test]
fn within_callback_is_true_on_the_thread_of_a_callback_only() {
    let (rti, link) = unconnected();
    assert!(!rti.is_within_callback());
    let weak = rti.downgrade();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let federate = CallbackFn::new(move |callback: Callback| {
        let rti = weak.upgrade().expect("the ambassador");
        let elsewhere = std::thread::scope(|scope| scope.spawn(|| rti.is_within_callback()).join().unwrap());
        sink.lock().unwrap().push((callback.name(), rti.is_within_callback(), elsewhere));
        Ok(())
    });
    rti.connect(federate, CallbackModel::Evoked).unwrap();
    assert!(!rti.is_within_callback());
    link.push_callback(restore_begun());
    link.lose_connection("cable cut");
    rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_secs(10)).unwrap();
    // The callback of the RTI and the Connection Lost of the library alike; never another thread.
    let expected = vec![("FederationRestoreBegun", true, false), ("ConnectionLost", true, false)];
    assert_eq!(*seen.lock().unwrap(), expected);
    assert!(!rti.is_within_callback());
}

#[test]
fn within_callback_is_true_on_the_delivery_thread_of_the_immediate_model() {
    let (rti, link) = unconnected();
    let weak = rti.downgrade();
    let (entered, entered_rx) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let federate = CallbackFn::new(move |_: Callback| {
        let rti = weak.upgrade().expect("the ambassador");
        entered.send(rti.is_within_callback()).unwrap();
        let _ = release_rx.recv();
        Ok(())
    });
    rti.connect(federate, CallbackModel::Immediate).unwrap();
    link.push_callback(restore_begun());
    assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(true));
    // The callback is running on the delivery thread: this thread is not within it.
    assert!(!rti.is_within_callback());
    release.send(()).unwrap();
    assert!(link.wait_for_callback_responses(1, Duration::from_secs(10)));
    assert!(!rti.is_within_callback());
}

// ---- is_joined ----

#[test]
fn joined_from_a_successful_join_until_a_successful_resign() {
    let (rti, link) = unconnected();
    assert!(!rti.is_joined());
    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    assert!(!rti.is_joined());
    link.push_reply(join_reply("HLAinteger64Time"));
    rti.join_federation_execution("Federate", "Federation").unwrap();
    assert!(rti.is_joined());
    // A resignation the RTI refuses leaves the federate joined.
    link.push_exception("FederateOwnsAttributes", "still owns attributes");
    let refused = rti.resign_federation_execution(ResignAction::NoAction).unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::FederateOwnsAttributes);
    assert!(rti.is_joined());
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert!(!rti.is_joined());

    // A join the RTI refuses, and one this library cannot serve (undone at once), leave it out.
    link.push_exception("FederationExecutionDoesNotExist", "no such federation");
    let refused = rti.join_federation_execution("Federate", "Federation").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::FederationExecutionDoesNotExist);
    assert!(!rti.is_joined());
    link.push_reply(join_reply("HLAsomeOtherTime"));
    let refused = rti.join_federation_execution("Federate", "Federation").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    assert!(!rti.is_joined());

    // Joined again, then the connection ends on purpose.
    link.push_reply(join_reply("HLAfloat64Time"));
    rti.join_federation_execution("Federate", "Federation").unwrap();
    assert!(rti.is_joined());
    rti.close();
    assert!(!rti.is_joined());
}

#[test]
fn a_resignation_given_up_at_the_call_timeout_keeps_the_federate_joined() {
    let h = Harness::joined();
    h.link.push_no_reply();
    let bounded = h.rti.with_call_timeout(Some(Duration::from_millis(20)));
    let given_up = bounded.resign_federation_execution(ResignAction::NoAction).unwrap_err();
    assert!(is_call_timeout(&given_up), "{given_up}");
    assert!(h.rti.is_joined());
}

#[test]
fn the_federate_resigned_callback_ends_the_membership_once_delivered() {
    let h = Harness::joined();
    let resigned = proto::FederateResigned { reason_for_resign_description: "automatic resign".to_owned() };
    h.link.push_callback(WireCallback::FederateResigned(resigned));
    assert!(h.rti.is_joined(), "the callback is not delivered yet");
    h.rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert!(!h.rti.is_joined());
    assert!(h.rti.is_connected());
}

#[test]
fn a_lost_connection_ends_the_membership_without_an_evoke() {
    let (seen, federate) = collector();
    let h = Harness::joined_with(federate, CallbackModel::Evoked, TimeKind::Float64);
    h.link.lose_connection("cable cut");
    assert!(!h.rti.is_joined());
    assert!(!h.rti.is_connected());
    // The federate is told once.
    h.rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_secs(10)).unwrap();
    h.rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(50)).unwrap();
    let expected = vec![Callback::ConnectionLost { fault_description: "cable cut".to_owned() }];
    assert_eq!(*seen.lock().unwrap(), expected);
}

// ---- Removing connectors ----

/// A connector that opens mock links.
fn mock_connector(configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
    let _ = configuration;
    let link: Arc<dyn RtiLink> = MockLink::new();
    Ok(link)
}

fn at(address: &str) -> RtiConfiguration {
    RtiConfiguration::new().with_rti_address(address)
}

#[test]
fn a_set_of_connectors_forgets_an_unregistered_scheme() {
    let mut connectors = Connectors::new();
    connectors.register("lab", mock_connector).register("field", mock_connector);
    assert!(connectors.unregister("LAB"), "schemes are case insensitive");
    assert!(!connectors.unregister("lab"), "already removed");
    assert!(!connectors.unregister("sea"), "never registered");
    assert_eq!(connectors.schemes(), ["field"]);
    let error = connectors.open(&at("lab://host")).err().expect("no connector");
    assert!(matches!(error, LinkError::Unreachable(_)), "{error}");
    // Without a default connector, the other forms of the address reach nothing either.
    assert!(connectors.resolve("lab:host").is_none());
    connectors.register_default(mock_connector);
    assert!(connectors.resolve("lab:host").is_some(), "the default connector serves it now");
    assert!(connectors.open(&at("field://host")).is_ok());
}

#[test]
fn the_process_wide_connector_of_a_scheme_can_be_removed() {
    let scheme = "bindings-unregister-test";
    register_connector(scheme, mock_connector);
    assert!(global_connectors().schemes().contains(&scheme.to_owned()));
    let rti = RtiAmbassador::new();
    let configuration = at("bindings-unregister-test://anywhere");
    let result = rti
        .connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
        .unwrap();
    assert!(result.address_used);
    rti.disconnect().unwrap();

    assert!(unregister_connector("BINDINGS-UNREGISTER-TEST"));
    assert!(!unregister_connector(scheme));
    assert!(!global_connectors().schemes().contains(&scheme.to_owned()));
    let refused =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    assert_eq!(refused.unwrap_err().kind, ExceptionKind::ConnectionFailed);
}

#[cfg(feature = "embedded")]
#[test]
fn an_embedded_rti_removes_only_the_schemes_that_still_lead_to_it() {
    use microrti_client::embedded::{EmbeddedRti, RtiConfig};

    let first = EmbeddedRti::new(RtiConfig::default());
    let second = EmbeddedRti::new(RtiConfig::default());
    assert!(first.registered_schemes().is_empty());
    first.register("Bindings-First");
    first.register("bindings-taken");
    assert_eq!(first.registered_schemes(), ["bindings-first", "bindings-taken"]);

    // A scheme registered since by another connector is no longer the first RTI's.
    second.register("bindings-taken");
    assert_eq!(first.registered_schemes(), ["bindings-first"]);
    assert_eq!(second.registered_schemes(), ["bindings-taken"]);
    assert!(!first.unregister("bindings-taken"));
    assert!(global_connectors().schemes().contains(&"bindings-taken".to_owned()));
    register_connector("bindings-taken", mock_connector);
    assert!(second.registered_schemes().is_empty());
    assert!(!second.unregister("bindings-taken"));
    assert!(unregister_connector("bindings-taken"));

    // The first RTI is reached by its scheme until it removes it.
    let rti = RtiAmbassador::new();
    let configuration = at("bindings-first://");
    rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration).unwrap();
    rti.disconnect().unwrap();
    assert!(first.unregister("BINDINGS-FIRST"));
    assert!(!first.unregister("bindings-first"));
    assert!(first.registered_schemes().is_empty());
    let refused =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    assert_eq!(refused.unwrap_err().kind, ExceptionKind::ConnectionFailed);
}
