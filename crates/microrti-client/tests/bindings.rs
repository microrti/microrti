//! The extensions of the library meant for bindings to other languages, which encode the Federate
//! Protocol messages themselves and keep the state of the connection in this library: the raw call, the
//! raw delivery of callbacks, whether a thread is within a callback, whether the federate is joined,
//! connectors that delegate, the removal of process-wide connectors.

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

// ---- call_raw ----

fn class_handle_request(name: &str) -> Call {
    Call::GetObjectClassHandleRequest(proto::GetObjectClassHandleRequest {
        object_class_name: name.to_owned(),
    })
}

fn raw(request: Call) -> proto::CallRequest {
    proto::CallRequest { call_request: Some(request) }
}

#[test]
fn a_raw_call_returns_the_response_as_it_came() {
    let h = Harness::joined();
    let found = Reply::GetObjectClassHandleResponse(proto::GetObjectClassHandleResponse {
        result: p_object_class_handle(4),
    });
    h.link.push_reply(found.clone());
    let response = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap();
    assert_eq!(response.call_response, Some(found));
    assert_eq!(h.link.last_request(), Some(class_handle_request("Food")));

    // An exception of the RTI is a response like any other.
    h.link.push_exception("NameNotFound", "no class Drink");
    let response = h.rti.call_raw(raw(class_handle_request("Drink"))).unwrap();
    let raised = proto::ExceptionData {
        exception_name: "NameNotFound".to_owned(),
        details: "no class Drink".to_owned(),
    };
    assert_eq!(response.call_response, Some(Reply::ExceptionData(raised)));

    // The alternative of the response is the caller's to check.
    let other = Reply::GetFederateNameResponse(proto::GetFederateNameResponse { result: "Chef".to_owned() });
    h.link.push_reply(other.clone());
    let response = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap();
    assert_eq!(response.call_response, Some(other));
    assert!(h.rti.is_joined());
}

#[test]
fn a_raw_call_refuses_the_services_whose_outcome_the_ambassador_must_know() {
    let h = Harness::joined();
    let refused: Vec<(Call, &str)> = vec![
        (Call::ConnectRequest(Default::default()), "connect"),
        (Call::ConnectWithCredentialsRequest(Default::default()), "connect_with_credentials"),
        (Call::ConnectWithConfigurationRequest(Default::default()), "connect_with_configuration"),
        (
            Call::ConnectWithConfigurationAndCredentialsRequest(Default::default()),
            "connect_with_configuration_and_credentials",
        ),
        (Call::DisconnectRequest(Default::default()), "disconnect"),
        (Call::JoinFederationExecutionRequest(Default::default()), "join_federation_execution"),
        (
            Call::JoinFederationExecutionWithModulesRequest(Default::default()),
            "join_federation_execution_with_modules",
        ),
        (
            Call::JoinFederationExecutionWithNameRequest(Default::default()),
            "join_federation_execution_with_name",
        ),
        (
            Call::JoinFederationExecutionWithNameAndModulesRequest(Default::default()),
            "join_federation_execution_with_name_and_modules",
        ),
        (Call::ResignFederationExecutionRequest(Default::default()), "resign_federation_execution"),
    ];
    let sent = h.link.requests().len();
    for (request, method) in refused {
        let name = request_name(&request);
        let error = h.rti.call_raw(raw(request)).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::RTIinternalError, "{name}");
        assert!(error.message.contains(&format!("RtiAmbassador::{method}")), "{name}: {error}");
    }
    let error = h.rti.call_raw(proto::CallRequest { call_request: None }).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    // Nothing reached the RTI, and the ambassador is as it was.
    assert_eq!(h.link.requests().len(), sent);
    assert!(h.rti.is_joined());
}

#[test]
fn a_raw_call_needs_a_connection() {
    let (rti, link) = unconnected();
    let error = rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    rti.disconnect().unwrap();
    let error = rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    // Connect and Disconnect only.
    assert_eq!(link.requests().len(), 2);
}

#[test]
fn a_link_lost_during_a_raw_call_ends_the_connection_and_is_reported_once() {
    let (seen, federate) = collector();
    let h = Harness::joined_with(federate, CallbackModel::Evoked, TimeKind::Float64);
    h.link.push_failure(LinkError::Lost("cable cut".to_owned()));
    let error = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    assert!(error.message.contains("cable cut"), "{error}");
    assert!(!h.rti.is_connected());
    assert!(h.link.is_closed(), "the ambassador let go of the link");
    let error = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    h.rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_secs(10)).unwrap();
    h.rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(50)).unwrap();
    let expected = vec![Callback::ConnectionLost { fault_description: "cable cut".to_owned() }];
    assert_eq!(*seen.lock().unwrap(), expected);
}

#[test]
fn a_raw_call_fails_like_a_service_on_the_other_faults() {
    let h = Harness::joined();
    // A closed link: not connected, as for a typed service.
    h.link.push_failure(LinkError::Closed);
    let error = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    // Another failure of the link.
    h.link.push_failure(LinkError::Failed("cannot encode".to_owned()));
    let error = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert!(error.message.contains("cannot encode"), "{error}");
    // A response without an alternative.
    h.link.push_raw_reply(proto::CallResponse { call_response: None });
    let error = h.rti.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    // The call timeout of the handle.
    h.link.push_no_reply();
    let bounded = h.rti.with_call_timeout(Some(Duration::from_millis(20)));
    let error = bounded.call_raw(raw(class_handle_request("Food"))).unwrap_err();
    assert!(is_call_timeout(&error), "{error}");
    assert!(error.message.contains("GetObjectClassHandleRequest"), "{error}");
    assert!(h.rti.is_joined(), "none of these ends the connection");
}

#[test]
fn a_raw_call_may_be_invoked_from_a_callback() {
    let (rti, link) = unconnected();
    let weak = rti.downgrade();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let sink = answers.clone();
    let federate = CallbackFn::new(move |_: Callback| {
        let rti = weak.upgrade().expect("the ambassador");
        let response = rti.call_raw(raw(class_handle_request("Food"))).map(|response| response.call_response);
        sink.lock().unwrap().push(response);
        Ok(())
    });
    rti.connect(federate, CallbackModel::Evoked).unwrap();
    link.push_callback(restore_begun());
    let found = Reply::GetObjectClassHandleResponse(proto::GetObjectClassHandleResponse {
        result: p_object_class_handle(4),
    });
    link.push_reply(found.clone());
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert_eq!(*answers.lock().unwrap(), vec![Ok(Some(found))]);
}

// ---- Connectors that delegate ----

/// A connector that hands the opening to a set of connectors.
struct Delegating {
    connectors: Connectors,
    /// Whether it passes on the flag of the set, or only the link.
    tells: bool,
}

impl LinkFactory for Delegating {
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        self.connectors.open(configuration)
    }

    fn open_selected(&self, configuration: &RtiConfiguration) -> Result<(Arc<dyn RtiLink>, bool), LinkError> {
        if self.tells {
            self.connectors.open_selected(configuration)
        } else {
            self.open(configuration).map(|link| (link, false))
        }
    }
}

fn lab_connectors() -> Connectors {
    let mut connectors = Connectors::new();
    connectors.register("lab", mock_connector).register_default(mock_connector);
    connectors
}

#[test]
fn a_set_of_connectors_tells_whether_the_scheme_chose_the_connector() {
    let connectors = lab_connectors();
    assert!(connectors.open_selected(&at("LAB://host")).unwrap().1);
    assert!(!connectors.open_selected(&at("host:15164")).unwrap().1, "the default connector");
    let error = Connectors::new().open_selected(&at("sea://host")).err().expect("no connector");
    assert!(matches!(error, LinkError::Unreachable(_)), "{error}");
}

/// Connects through `factory` to `address`; whether the result says the address was used.
fn address_used(factory: impl LinkFactory + 'static, address: &str) -> bool {
    let rti = RtiAmbassador::with_connector(factory);
    let result = rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &at(address));
    result.unwrap().address_used
}

#[test]
fn a_connector_that_delegates_reports_that_the_address_chose_the_link() {
    assert!(address_used(Delegating { connectors: lab_connectors(), tells: true }, "lab://host"));
    assert!(!address_used(Delegating { connectors: lab_connectors(), tells: true }, "host"));
    // Without the flag the ambassador cannot know: one connector serves every address.
    assert!(!address_used(Delegating { connectors: lab_connectors(), tells: false }, "lab://host"));
    assert!(!address_used(mock_connector, "lab://host"));
}

// ---- Raw delivery of callbacks ----

type Seen = Arc<Mutex<Vec<proto::CallbackRequest>>>;

/// A raw federate ambassador that records the messages it receives.
fn raw_collector() -> (Seen, impl RawFederateAmbassador + Send + 'static) {
    let seen = Seen::default();
    let sink = seen.clone();
    let federate = move |request: proto::CallbackRequest| -> CallbackResult {
        sink.lock().unwrap().push(request);
        Ok(())
    };
    (seen, federate)
}

fn message(callback: WireCallback) -> proto::CallbackRequest {
    proto::CallbackRequest { callback_request: Some(callback) }
}

/// Connected with a raw federate ambassador (EVOKED) and joined to a federation execution using `time`.
fn raw_joined(time: &str) -> (RtiAmbassador, Arc<MockLink>, Seen) {
    let (rti, link) = unconnected();
    let (seen, federate) = raw_collector();
    rti.connect_raw(federate, CallbackModel::Evoked, None, None).unwrap();
    link.push_reply(join_reply(time));
    rti.join_federation_execution("Federate", "Federation").unwrap();
    (rti, link, seen)
}

fn succeeded() -> CallbackReply {
    CallbackReply::CallbackSucceeded(proto::CallbackSucceeded {})
}

fn failed(details: &str) -> CallbackReply {
    CallbackReply::CallbackFailed(proto::ExceptionData {
        exception_name: "FederateInternalError".to_owned(),
        details: details.to_owned(),
    })
}

#[test]
fn a_raw_federate_ambassador_receives_the_messages_as_the_rti_sent_them() {
    let (rti, link, seen) = raw_joined("HLAinteger64Time");
    // A time of three bytes, which no HLAinteger64Time has, and a set out of order: a typed federate
    // ambassador could not take the first and would see the second sorted.
    let odd_time = proto::LogicalTime { data: Bytes::from_static(&[1, 2, 3]) };
    let execution = |name: &str| proto::FederationExecutionInformation {
        federation_execution_name: name.to_owned(),
        logical_time_implementation_name: "HLAinteger64Time".to_owned(),
    };
    let report = proto::FederationExecutionInformationSet {
        federation_execution_information: vec![execution("Zulu"), execution("Alpha")],
    };
    let messages = vec![
        message(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(odd_time) })),
        message(WireCallback::ReportFederationExecutions(proto::ReportFederationExecutions {
            report: Some(report),
        })),
    ];
    for request in &messages {
        link.push_raw_callback(request.clone());
    }
    let outcome = rti.evoke_multiple_callbacks_counted(Duration::ZERO, Duration::from_secs(10)).unwrap();
    assert_eq!(outcome.delivered, 2);
    assert_eq!(*seen.lock().unwrap(), messages);
    let responses: Vec<CallbackReply> =
        link.callback_responses().into_iter().map(|(_, reply)| reply).collect();
    assert_eq!(responses, [succeeded(), succeeded()]);

    // The same time cannot reach a typed federate ambassador.
    let h = Harness::joined_with(NullFederateAmbassador, CallbackModel::Evoked, TimeKind::Integer64);
    h.link.push_raw_callback(messages[0].clone());
    h.rti.evoke_callback(Duration::from_secs(10)).unwrap();
    let (_, reply) = h.link.callback_responses().pop().expect("a response");
    assert!(matches!(reply, CallbackReply::CallbackFailed(_)), "{reply:?}");
}

#[test]
fn the_ambassador_follows_save_restore_and_resignation_through_raw_messages() {
    let (rti, link, seen) = raw_joined("HLAfloat64Time");
    let deliver = |callback: WireCallback| {
        link.push_callback(callback);
        assert_eq!(rti.evoke_callback_counted(Duration::from_secs(10)).unwrap().delivered, 1);
    };
    let kind = |result: RtiResult<()>| result.err().map(|error| error.kind);
    let time = proto::LogicalTime { data: Bytes::from_static(&[0; 8]) };
    deliver(WireCallback::InitiateFederateSave(proto::InitiateFederateSave { label: "one".to_owned() }));
    assert_eq!(kind(rti.enable_callbacks()), Some(ExceptionKind::SaveInProgress));
    deliver(WireCallback::FederationSaved(proto::FederationSaved {}));
    assert_eq!(kind(rti.enable_callbacks()), None);
    deliver(WireCallback::InitiateFederateSaveWithTime(proto::InitiateFederateSaveWithTime {
        label: "two".to_owned(),
        time: Some(time),
    }));
    assert_eq!(kind(rti.disable_callbacks()), Some(ExceptionKind::SaveInProgress));
    deliver(WireCallback::FederationNotSaved(proto::FederationNotSaved { reason: 0 }));
    assert_eq!(kind(rti.disable_callbacks()), None);
    rti.enable_callbacks().unwrap();
    deliver(restore_begun());
    assert_eq!(kind(rti.enable_callbacks()), Some(ExceptionKind::RestoreInProgress));
    deliver(WireCallback::FederationRestored(proto::FederationRestored {}));
    assert_eq!(kind(rti.enable_callbacks()), None);
    deliver(restore_begun());
    assert_eq!(kind(rti.enable_callbacks()), Some(ExceptionKind::RestoreInProgress));
    deliver(WireCallback::FederationNotRestored(proto::FederationNotRestored { reason: 0 }));
    assert_eq!(kind(rti.enable_callbacks()), None);

    assert!(rti.is_joined());
    let resigned = proto::FederateResigned { reason_for_resign_description: "automatic".to_owned() };
    deliver(WireCallback::FederateResigned(resigned));
    assert!(!rti.is_joined());
    assert!(rti.is_connected());
    // The RTI ends the connection: the ambassador leaves it without a Connection Lost of its own.
    let lost = proto::ConnectionLost { fault_description: "the RTI shuts down".to_owned() };
    deliver(WireCallback::ConnectionLost(lost));
    assert!(!rti.is_connected());
    assert_eq!(rti.evoke_callback_counted(Duration::from_millis(50)).unwrap().delivered, 0);
    assert_eq!(seen.lock().unwrap().len(), 10);
    assert!(link.is_closed());
}

#[test]
fn a_fault_of_the_link_reaches_a_raw_federate_ambassador_as_a_connection_lost_message() {
    let (rti, link, seen) = raw_joined("HLAfloat64Time");
    link.lose_connection("cable cut");
    rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_secs(10)).unwrap();
    rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(50)).unwrap();
    let lost = proto::ConnectionLost { fault_description: "cable cut".to_owned() };
    assert_eq!(*seen.lock().unwrap(), [message(WireCallback::ConnectionLost(lost))]);
    assert!(!rti.is_connected());
}

#[test]
fn the_failure_of_a_raw_federate_ambassador_is_reported_to_the_rti() {
    let (rti, link) = unconnected();
    let calls = Arc::new(Mutex::new(0));
    let count = calls.clone();
    let federate = move |_: proto::CallbackRequest| -> CallbackResult {
        let mut calls = count.lock().unwrap();
        *calls += 1;
        match *calls {
            1 => Err(FederateInternalError::new("not ready")),
            2 => {
                drop(calls);
                panic!("the federate broke down")
            }
            _ => Ok(()),
        }
    };
    rti.connect_raw(federate, CallbackModel::Evoked, None, None).unwrap();
    link.push_callback(restore_begun());
    link.push_callback(restore_begun());
    link.push_raw_callback(proto::CallbackRequest { callback_request: None });
    link.push_callback(restore_begun());
    rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_secs(10)).unwrap();
    let responses: Vec<CallbackReply> =
        link.callback_responses().into_iter().map(|(_, reply)| reply).collect();
    let expected = [
        failed("not ready"),
        failed("the federate ambassador panicked"),
        failed("callback request without a known alternative"),
        succeeded(),
    ];
    assert_eq!(responses, expected);
    // The message without an alternative did not reach the federate ambassador.
    assert_eq!(*calls.lock().unwrap(), 3);
}

#[test]
fn a_raw_federate_ambassador_runs_under_the_rules_of_12_8_on_the_thread_of_the_immediate_model() {
    let (rti, link) = unconnected();
    let weak = rti.downgrade();
    let (report, reports) = std::sync::mpsc::channel();
    let federate = move |request: proto::CallbackRequest| -> CallbackResult {
        let rti = weak.upgrade().expect("the ambassador");
        let ignore = |_: proto::CallbackRequest| -> CallbackResult { Ok(()) };
        let connect = rti.connect_raw(ignore, CallbackModel::Evoked, None, None).map(|_| ());
        let evoke = rti.evoke_callback(Duration::ZERO).map(|_| ());
        let call = rti.call_raw(raw(class_handle_request("Food"))).map(|_| ());
        let kinds = [connect, evoke, call].map(|result| result.err().map(|error| error.kind));
        let within = rti.is_within_callback();
        report.send((request, within, kinds, std::thread::current().id())).unwrap();
        Ok(())
    };
    rti.connect_raw(federate, CallbackModel::Immediate, None, None).unwrap();
    link.push_callback(restore_begun());
    let (request, within, kinds, thread) = reports.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(request, message(restore_begun()));
    assert!(within);
    let refused = Some(ExceptionKind::CallNotAllowedFromWithinCallback);
    assert_eq!(kinds, [refused, refused, None]);
    assert_ne!(thread, std::thread::current().id());
    assert!(link.wait_for_callback_responses(1, Duration::from_secs(10)));
}

#[test]
fn connect_raw_sends_the_alternative_its_arguments_ask_for() {
    let configuration = at("lab://host");
    let credentials = Credentials::new("Badge", vec![1, 2, 3]);
    let cases = [
        (None, None, "ConnectRequest"),
        (None, Some(&credentials), "ConnectWithCredentialsRequest"),
        (Some(&configuration), None, "ConnectWithConfigurationRequest"),
        (Some(&configuration), Some(&credentials), "ConnectWithConfigurationAndCredentialsRequest"),
    ];
    for (configuration, credentials, expected) in cases {
        let (rti, link) = unconnected();
        let (_, federate) = raw_collector();
        rti.connect_raw(federate, CallbackModel::Evoked, configuration, credentials).unwrap();
        let requests = link.requests();
        assert_eq!(requests.iter().map(request_name).collect::<Vec<_>>(), [expected]);
        if let Call::ConnectWithConfigurationAndCredentialsRequest(request) = &requests[0] {
            let sent = request.rti_configuration.as_ref().expect("the configuration");
            assert_eq!(sent.rti_address, "lab://host");
            let sent = request.credentials.as_ref().expect("the credentials");
            assert_eq!((sent.r#type.as_str(), sent.data.as_ref()), ("Badge", &[1, 2, 3][..]));
        }
        let (_, again) = raw_collector();
        let refused = rti.connect_raw(again, CallbackModel::Evoked, configuration, credentials).unwrap_err();
        assert_eq!(refused.kind, ExceptionKind::AlreadyConnected);
    }
}

// ---- A Join in flight ----

/// The RTI sends Initiate Federate Save (4.20) right after its answer to Join Federation Execution, and
/// that answer is slow to come back: the delivery thread of the IMMEDIATE model holds the callback while the
/// join is still in flight. What Enable Callbacks then says (10.59).
fn save_begun_while_joining(raw: bool) -> Option<ExceptionKind> {
    let link = MockLink::new();
    let rti = RtiAmbassador::with_link(link.clone());
    let (seen, saw) = std::sync::mpsc::channel::<()>();
    let saw = Mutex::new(saw);
    let pusher = Arc::downgrade(&link);
    link.set_responder(move |call: &Call| match call {
        Call::JoinFederationExecutionRequest(_) => {
            let begun = proto::InitiateFederateSave { label: "noon".to_owned() };
            pusher.upgrade().expect("the link").push_callback(WireCallback::InitiateFederateSave(begun));
            // The answer leaves once the federate ambassador saw the callback, or after half a second.
            let _ = saw.lock().unwrap().recv_timeout(Duration::from_millis(500));
            Some(join_reply("HLAinteger64Time"))
        }
        _ => None,
    });
    let connected = if raw {
        let federate = move |_: proto::CallbackRequest| -> CallbackResult {
            let _ = seen.send(());
            Ok(())
        };
        rti.connect_raw(federate, CallbackModel::Immediate, None, None)
    } else {
        let federate = CallbackFn::new(move |_: Callback| {
            let _ = seen.send(());
            Ok(())
        });
        rti.connect(federate, CallbackModel::Immediate)
    };
    connected.unwrap();
    rti.join_federation_execution("Federate", "Federation").unwrap();
    assert!(link.wait_for_callback_responses(1, Duration::from_secs(10)));
    let refused = rti.enable_callbacks().err().map(|error| error.kind);
    rti.close();
    refused
}

#[test]
fn a_save_begun_while_the_join_is_in_flight_outlives_the_join() {
    for raw in [false, true] {
        assert_eq!(save_begun_while_joining(raw), Some(ExceptionKind::SaveInProgress), "raw: {raw}");
    }
}

// ---- Replacing a process-wide connector ----

/// A connector that looks at the process-wide connectors when it is released, and tells what it saw.
struct LooksWhenReleased(std::sync::mpsc::Sender<Vec<String>>);

impl LinkFactory for LooksWhenReleased {
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        mock_connector(configuration)
    }
}

impl Drop for LooksWhenReleased {
    fn drop(&mut self) {
        let _ = self.0.send(global_connectors().schemes());
    }
}

#[test]
fn a_replaced_process_wide_connector_is_released_without_the_lock() {
    let scheme = "bindings-replaced-test";
    let replace = |replacing: Box<dyn FnOnce() + Send>| {
        let (released, told) = std::sync::mpsc::channel();
        register_connector(scheme, LooksWhenReleased(released));
        // On another thread: released under the lock of the set, the connector would wait for it for ever.
        std::thread::spawn(replacing);
        let schemes =
            told.recv_timeout(Duration::from_secs(10)).expect("the replaced connector was released");
        assert!(schemes.contains(&scheme.to_owned()), "{schemes:?}");
    };
    replace(Box::new(move || register_connector(scheme, mock_connector)));
    #[cfg(feature = "embedded")]
    {
        use microrti_client::embedded::{EmbeddedRti, RtiConfig};
        let embedded = EmbeddedRti::new(RtiConfig::default());
        let registering = embedded.clone();
        replace(Box::new(move || registering.register(scheme)));
        assert_eq!(embedded.registered_schemes(), [scheme]);
    }
    assert!(unregister_connector(scheme));
}
