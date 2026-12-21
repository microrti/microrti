//! Logical time implementations of the federate's own (4.1.5): `RtiAmbassador::join_raw` joins a
//! federation execution whose implementation this library does not provide, for a raw federate ambassador.
//! Its logical times travel as the bytes the federates encode (12.13.3.3 f) through `call_raw` and the raw
//! callback messages, the typed services refuse them, the typed joins refuse the federation execution as
//! before, and `callback_time_implementation_name` tells which implementation the times of a callback are
//! in, during a join and after a resignation as well.

use crate::common;

use std::sync::mpsc;
use std::thread;

use common::*;
use microrti_client::fedpro::FedProConnector;
use microrti_client::testing::default_reply;
use microrti_fedpro::{CallbackSender, CloseReason, SessionId};

/// The logical time implementation of the test RTI: no library provides it, the federates of these tests
/// take its times as bytes.
const TIME: &str = "TestDecimal96Time";

/// A time of `TIME`: twelve bytes, a length no time of the two standardized implementations has.
fn time(n: u8) -> proto::LogicalTime {
    proto::LogicalTime { data: Bytes::from(vec![0xD9, n, 0, 0, 0, 0, 0, 0, 0, 0, 0, n]) }
}

fn raw(request: Call) -> proto::CallRequest {
    proto::CallRequest { call_request: Some(request) }
}

fn message(callback: WireCallback) -> proto::CallbackRequest {
    proto::CallbackRequest { callback_request: Some(callback) }
}

/// What a raw federate ambassador received: each message, with the logical time implementation the
/// ambassador named from within that callback.
type Received = Arc<Mutex<Vec<(proto::CallbackRequest, Option<String>)>>>;

/// A raw federate ambassador of `rti` that records what it receives.
fn recorder(rti: &RtiAmbassador) -> (Received, impl RawFederateAmbassador + Send + 'static) {
    let received = Received::default();
    let sink = received.clone();
    let weak = rti.downgrade();
    let federate = move |request: proto::CallbackRequest| -> CallbackResult {
        let time = weak.upgrade().and_then(|rti| rti.callback_time_implementation_name());
        sink.lock().unwrap().push((request, time));
        Ok(())
    };
    (received, federate)
}

/// The response to any alternative of Join Federation Execution, naming `time`.
fn join_response(request: &Call, handle: u8, time: &str) -> Reply {
    let result = Some(proto::JoinResult {
        federate_handle: p_federate_handle(handle),
        logical_time_implementation_name: time.to_owned(),
    });
    match request {
        Call::JoinFederationExecutionWithModulesRequest(_) => {
            Reply::JoinFederationExecutionWithModulesResponse(
                proto::JoinFederationExecutionWithModulesResponse { result },
            )
        }
        Call::JoinFederationExecutionWithNameRequest(_) => {
            Reply::JoinFederationExecutionWithNameResponse(proto::JoinFederationExecutionWithNameResponse {
                result,
            })
        }
        Call::JoinFederationExecutionWithNameAndModulesRequest(_) => {
            Reply::JoinFederationExecutionWithNameAndModulesResponse(
                proto::JoinFederationExecutionWithNameAndModulesResponse { result },
            )
        }
        _ => Reply::JoinFederationExecutionResponse(proto::JoinFederationExecutionResponse { result }),
    }
}

fn is_join(request: &Call) -> bool {
    matches!(
        request,
        Call::JoinFederationExecutionRequest(_)
            | Call::JoinFederationExecutionWithModulesRequest(_)
            | Call::JoinFederationExecutionWithNameRequest(_)
            | Call::JoinFederationExecutionWithNameAndModulesRequest(_)
    )
}

fn undo() -> Call {
    Call::ResignFederationExecutionRequest(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    })
}

// ---- Another RTI, over the Federate Protocol ----

/// An RTI of the tests behind a real Federate Protocol server: every federation execution uses the logical
/// time implementation `TIME`, which the RTI does not read. It records the requests of each session, grants
/// a Time Advance Request at the time requested, and reflects an update with time to every other session,
/// the time unchanged. A time or a lookahead without bytes is no time of `TIME`: it raises
/// `InvalidLogicalTime` or `InvalidLookahead`.
#[derive(Default)]
struct ForeignTimeRti {
    sessions: Mutex<BTreeMap<SessionId, CallbackSender>>,
    requests: Mutex<Vec<(SessionId, Call)>>,
}

impl ForeignTimeRti {
    /// The requests of the session that sent the first Join named `federate_name`, in order.
    fn requests_of(&self, federate_name: &str) -> Vec<Call> {
        let requests = self.requests.lock().unwrap();
        let session = requests.iter().find_map(|(session, request)| match request {
            Call::JoinFederationExecutionWithNameRequest(join) if join.federate_name == federate_name => {
                Some(*session)
            }
            _ => None,
        });
        requests
            .iter()
            .filter(|(from, _)| Some(*from) == session)
            .map(|(_, request)| request.clone())
            .collect()
    }

    /// Sends a callback to the session of the federate named `federate_name`.
    fn push(&self, federate_name: &str, callback: WireCallback) {
        let requests = self.requests.lock().unwrap();
        let session = requests
            .iter()
            .find_map(|(session, request)| match request {
                Call::JoinFederationExecutionWithNameRequest(join) if join.federate_name == federate_name => {
                    Some(*session)
                }
                _ => None,
            })
            .expect("a federate of that name");
        self.sessions.lock().unwrap()[&session].send(message(callback)).unwrap();
    }
}

impl microrti_fedpro::RtiService for ForeignTimeRti {
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        self.sessions.lock().unwrap().insert(session, callbacks);
    }

    fn call(&self, session: SessionId, request: proto::CallRequest) -> proto::CallResponse {
        let Some(request) = request.call_request else { return proto::CallResponse::default() };
        self.requests.lock().unwrap().push((session, request.clone()));
        let sessions = self.sessions.lock().unwrap();
        let reply = match &request {
            join if is_join(join) => join_response(join, 1, TIME),
            Call::TimeAdvanceRequestRequest(advance)
                if advance.time.as_ref().is_some_and(|t| t.data.is_empty()) =>
            {
                Reply::ExceptionData(proto::ExceptionData {
                    exception_name: "InvalidLogicalTime".to_owned(),
                    details: "no time of TestDecimal96Time".to_owned(),
                })
            }
            Call::EnableTimeRegulationRequest(regulation)
                if regulation.lookahead.as_ref().is_some_and(|step| step.data.is_empty()) =>
            {
                Reply::ExceptionData(proto::ExceptionData {
                    exception_name: "InvalidLookahead".to_owned(),
                    details: "no lookahead of TestDecimal96Time".to_owned(),
                })
            }
            Call::TimeAdvanceRequestRequest(advance) => {
                let grant = proto::TimeAdvanceGrant { time: advance.time.clone() };
                sessions[&session].send(message(WireCallback::TimeAdvanceGrant(grant))).unwrap();
                Reply::TimeAdvanceRequestResponse(proto::TimeAdvanceRequestResponse {})
            }
            Call::UpdateAttributeValuesWithTimeRequest(update) => {
                let reflect = proto::ReflectAttributeValuesWithTime {
                    object_instance: update.object_instance.clone(),
                    attribute_values: update.attribute_values.clone(),
                    user_supplied_tag: update.user_supplied_tag.clone(),
                    time: update.time.clone(),
                    sent_order_type: proto::OrderType::Timestamp as i32,
                    received_order_type: proto::OrderType::Timestamp as i32,
                    ..Default::default()
                };
                for (other, callbacks) in sessions.iter() {
                    if *other != session {
                        let callback = WireCallback::ReflectAttributeValuesWithTime(reflect.clone());
                        callbacks.send(message(callback)).unwrap();
                    }
                }
                Reply::UpdateAttributeValuesWithTimeResponse(proto::UpdateAttributeValuesWithTimeResponse {
                    result: Some(proto::MessageRetractionReturn::default()),
                })
            }
            Call::QueryLogicalTimeRequest(_) => {
                Reply::QueryLogicalTimeResponse(proto::QueryLogicalTimeResponse { result: Some(time(0)) })
            }
            other => default_reply(other),
        };
        proto::CallResponse { call_response: Some(reply) }
    }

    fn session_closed(&self, session: SessionId, _: CloseReason) {
        self.sessions.lock().unwrap().remove(&session);
    }
}

/// `ForeignTimeRti` served over TCP on a port of the system's choosing.
struct Served {
    rti: Arc<ForeignTimeRti>,
    configuration: RtiConfiguration,
    runtime: tokio::runtime::Runtime,
    handle: microrti_fedpro::ServerHandle,
    serving: tokio::task::JoinHandle<Result<(), microrti_fedpro::FedProError>>,
}

impl Served {
    fn start() -> Self {
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let rti = Arc::new(ForeignTimeRti::default());
        let listener = microrti_fedpro::ListenerConfig::tcp("127.0.0.1:0".parse().unwrap());
        let server = runtime
            .block_on(microrti_fedpro::Server::bind(microrti_fedpro::ServerConfig::new(vec![listener])))
            .expect("bind");
        let address = format!("tcp://{}", server.local_addrs()[0]);
        let handle = server.handle();
        let serving = runtime.spawn(server.serve(rti.clone()));
        Served {
            rti,
            configuration: RtiConfiguration::new().with_rti_address(address),
            runtime,
            handle,
            serving,
        }
    }

    /// A raw federate ambassador connected (EVOKED) over the Federate Protocol.
    fn raw_federate(&self) -> (RtiAmbassador, Received) {
        let rti = RtiAmbassador::with_connector(FedProConnector::default());
        let (received, federate) = recorder(&rti);
        rti.connect_raw(federate, CallbackModel::Evoked, Some(&self.configuration), None).expect("connect");
        (rti, received)
    }

    /// A typed federate ambassador that ignores everything, connected (EVOKED).
    fn typed_federate(&self) -> RtiAmbassador {
        let rti = RtiAmbassador::with_connector(FedProConnector::default());
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &self.configuration)
            .expect("connect");
        rti
    }

    fn stop(self) {
        self.handle.shutdown();
        self.runtime.block_on(self.serving).expect("serve task").expect("serve");
    }
}

/// Evokes until `received` holds `count` messages; false if they do not come within ten seconds.
fn evoke_until(rti: &RtiAmbassador, received: &Received, count: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while received.lock().unwrap().len() < count {
        if Instant::now() >= deadline {
            return false;
        }
        rti.evoke_callback(Duration::from_millis(50)).unwrap();
    }
    true
}

#[test]
fn a_raw_federate_joins_another_rti_with_its_own_time_implementation_and_its_times_travel_as_bytes() {
    let served = Served::start();
    let (alpha, alpha_received) = served.raw_federate();
    let (bravo, bravo_received) = served.raw_federate();
    assert_eq!(alpha.callback_time_implementation_name(), None);

    let joined = alpha.join_raw(Some("alpha"), "Clock", "Calendar", None).unwrap();
    assert_eq!(joined.logical_time_implementation_name, TIME);
    assert_eq!(joined.time_kind, None);
    assert_eq!(joined.federate_handle, t_federate_handle(1));
    bravo.join_raw(Some("bravo"), "Clock", "Calendar", None).unwrap();
    assert!(alpha.is_joined());
    let error = alpha.time_kind().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    assert!(error.message.contains(TIME), "{error}");
    assert_eq!(alpha.callback_time_implementation_name().as_deref(), Some(TIME));

    // A timed service the federate encodes itself: the RTI receives its bytes, and the callback they lead
    // to brings them back as they were sent.
    let advance = Call::TimeAdvanceRequestRequest(proto::TimeAdvanceRequestRequest { time: Some(time(7)) });
    let response = alpha.call_raw(raw(advance.clone())).unwrap();
    assert!(matches!(response.call_response, Some(Reply::TimeAdvanceRequestResponse(_))), "{response:?}");
    assert_eq!(served.rti.requests_of("alpha").last(), Some(&advance));
    assert!(evoke_until(&alpha, &alpha_received, 1));
    let grant = message(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(7)) }));
    assert_eq!(alpha_received.lock().unwrap()[0], (grant, Some(TIME.to_owned())));

    // From one federate to the other.
    let values = vec![proto::AttributeHandleValue {
        attribute_handle: p_attribute_handle(1),
        value: Bytes::from_static(b"noon"),
    }];
    let update = proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: p_object_instance_handle(1),
        attribute_values: Some(proto::AttributeHandleValueMap { attribute_handle_value: values.clone() }),
        user_supplied_tag: Bytes::from_static(b"tick"),
        time: Some(time(8)),
    };
    alpha.call_raw(raw(Call::UpdateAttributeValuesWithTimeRequest(update))).unwrap();
    assert!(evoke_until(&bravo, &bravo_received, 1));
    let (reflected, implementation) = bravo_received.lock().unwrap()[0].clone();
    let Some(WireCallback::ReflectAttributeValuesWithTime(reflected)) = reflected.callback_request else {
        panic!("not a reflection: {reflected:?}");
    };
    assert_eq!(reflected.time, Some(time(8)));
    assert_eq!(reflected.user_supplied_tag, Bytes::from_static(b"tick"));
    assert_eq!(reflected.attribute_values.map(|map| map.attribute_handle_value), Some(values));
    assert_eq!(implementation.as_deref(), Some(TIME));

    // The typed services: those without a time work; a typed time is sent without bytes, for the RTI to
    // refuse; a time the RTI returns cannot be decoded.
    assert_eq!(
        alpha.get_object_class_handle("HLAobjectRoot"),
        Ok(ObjectClassHandle::from_encoded(vec![0, 0, 0, 1]))
    );
    let refused = alpha.time_advance_request(LogicalTime::Integer64(7)).unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::InvalidLogicalTime);
    let no_time = proto::LogicalTime { data: Bytes::new() };
    let advance = Call::TimeAdvanceRequestRequest(proto::TimeAdvanceRequestRequest { time: Some(no_time) });
    assert_eq!(served.rti.requests_of("alpha").last(), Some(&advance));
    let refused = alpha.enable_time_regulation(LogicalTimeInterval::Float64(1.0)).unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::InvalidLookahead);
    let no_step = proto::LogicalTimeInterval { data: Bytes::new() };
    let regulation =
        Call::EnableTimeRegulationRequest(proto::EnableTimeRegulationRequest { lookahead: Some(no_step) });
    assert_eq!(served.rti.requests_of("alpha").last(), Some(&regulation));
    let undecoded = alpha.query_logical_time().unwrap_err();
    assert_eq!(undecoded.kind, ExceptionKind::RTIinternalError);
    assert!(undecoded.message.contains(TIME), "{undecoded}");
    assert_eq!(request_name(served.rti.requests_of("alpha").last().unwrap()), "QueryLogicalTimeRequest");

    // After the resignation, a callback the RTI sent before it is still in the time of that federation
    // execution.
    alpha.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert!(!alpha.is_joined());
    assert_eq!(alpha.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
    assert_eq!(alpha.callback_time_implementation_name().as_deref(), Some(TIME));
    served.rti.push("alpha", WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(9)) }));
    assert!(evoke_until(&alpha, &alpha_received, 2));
    let late = message(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(9)) }));
    assert_eq!(alpha_received.lock().unwrap()[1], (late, Some(TIME.to_owned())));

    alpha.disconnect().unwrap();
    assert_eq!(alpha.callback_time_implementation_name(), None);
    bravo.disconnect().unwrap();
    served.stop();
}

#[test]
fn without_join_raw_the_federation_execution_of_another_rti_is_refused_as_before() {
    let served = Served::start();

    // The typed joins, whatever the federate ambassador: refused and resigned at once.
    let typed = served.typed_federate();
    let error = typed.join_federation_execution_with_name("typed", "Clock", "Calendar").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    assert!(error.message.contains(TIME) && error.message.contains("join_raw"), "{error}");
    let (raw_federate, _) = served.raw_federate();
    let error = raw_federate.join_federation_execution_with_name("raw", "Clock", "Calendar").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    for (rti, name) in [(&typed, "typed"), (&raw_federate, "raw")] {
        let sent: Vec<&str> = served.rti.requests_of(name).iter().map(request_name).collect();
        let expected = [
            "ConnectWithConfigurationRequest",
            "JoinFederationExecutionWithNameRequest",
            "ResignFederationExecutionRequest",
        ];
        assert_eq!(sent, expected, "{name}");
        assert_eq!(served.rti.requests_of(name).last(), Some(&undo()), "{name}");
        assert!(!rti.is_joined() && rti.is_connected(), "{name}");
        assert_eq!(rti.callback_time_implementation_name(), None, "{name}");
    }

    // `join_raw` with a typed federate ambassador, which could not receive its times: refused alike.
    let error = typed.join_raw(Some("typed-again"), "Clock", "Calendar", None).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    assert!(error.message.contains("connect_raw"), "{error}");
    assert_eq!(served.rti.requests_of("typed-again").last(), Some(&undo()));
    assert!(!typed.is_joined());

    // The raw federate ambassador joins with it.
    let joined = raw_federate.join_raw(Some("raw-again"), "Clock", "Calendar", None).unwrap();
    assert_eq!(joined.logical_time_implementation_name, TIME);
    assert!(raw_federate.is_joined());

    typed.disconnect().unwrap();
    raw_federate.disconnect().unwrap();
    served.stop();
}

// ---- On the scripted link ----

/// Connected with a recording raw federate ambassador in `model`.
fn raw_connected(model: CallbackModel) -> (RtiAmbassador, Arc<MockLink>, Received) {
    let (rti, link) = unconnected();
    let (received, federate) = recorder(&rti);
    rti.connect_raw(federate, model, None, None).unwrap();
    (rti, link, received)
}

/// Joined with `join_raw` to a federation execution using `time`.
fn raw_joined(time: &str) -> (RtiAmbassador, Arc<MockLink>, Received) {
    let (rti, link, received) = raw_connected(CallbackModel::Evoked);
    link.push_reply(join_reply(time));
    rti.join_raw(None, "Clock", "Calendar", None).unwrap();
    (rti, link, received)
}

/// The federate name and the modules given to `join_raw`, and the request they make.
type JoinCase<'a> = (Option<&'a str>, Option<&'a [FomModule]>, Call);

#[test]
fn join_raw_sends_the_alternative_its_arguments_ask_for() {
    let modules = [t_fom_module(1)];
    let cases: [JoinCase; 4] = [
        (
            None,
            None,
            Call::JoinFederationExecutionRequest(proto::JoinFederationExecutionRequest {
                federate_type: "Clock".to_owned(),
                federation_name: "Calendar".to_owned(),
            }),
        ),
        (
            None,
            Some(&modules),
            Call::JoinFederationExecutionWithModulesRequest(
                proto::JoinFederationExecutionWithModulesRequest {
                    federate_type: "Clock".to_owned(),
                    federation_name: "Calendar".to_owned(),
                    additional_fom_modules: Some(proto::FomModuleSet { fom_module: vec![raw_fom_module(1)] }),
                },
            ),
        ),
        (
            Some("clock-1"),
            None,
            Call::JoinFederationExecutionWithNameRequest(proto::JoinFederationExecutionWithNameRequest {
                federate_name: "clock-1".to_owned(),
                federate_type: "Clock".to_owned(),
                federation_name: "Calendar".to_owned(),
            }),
        ),
        (
            Some("clock-1"),
            Some(&modules),
            Call::JoinFederationExecutionWithNameAndModulesRequest(
                proto::JoinFederationExecutionWithNameAndModulesRequest {
                    federate_name: "clock-1".to_owned(),
                    federate_type: "Clock".to_owned(),
                    federation_name: "Calendar".to_owned(),
                    additional_fom_modules: Some(proto::FomModuleSet { fom_module: vec![raw_fom_module(1)] }),
                },
            ),
        ),
    ];
    for (federate_name, modules, expected) in cases {
        let (rti, link, _) = raw_connected(CallbackModel::Evoked);
        link.push_reply(join_response(&expected, 3, TIME));
        let joined = rti.join_raw(federate_name, "Clock", "Calendar", modules).unwrap();
        let name = request_name(&expected);
        assert_eq!(link.requests().last(), Some(&expected), "{name}");
        assert_eq!(joined.federate_handle, t_federate_handle(3), "{name}");
        assert_eq!(joined.logical_time_implementation_name, TIME, "{name}");
        assert_eq!(joined.time_kind, None, "{name}");
        assert!(rti.is_joined(), "{name}");
    }
}

#[test]
fn join_raw_follows_the_rules_of_join() {
    let unreadable = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/no-such-module.xml"));
    let modules = [unreadable];

    // Not Connected before a module file that cannot be read (1.6, 4.11.5); connected, the file is refused
    // before anything is sent.
    let (rti, link) = unconnected();
    let error = rti.join_raw(None, "Clock", "Calendar", Some(&modules)).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected);
    let (received, federate) = recorder(&rti);
    rti.connect_raw(federate, CallbackModel::Evoked, None, None).unwrap();
    let error = rti.join_raw(Some("clock-1"), "Clock", "Calendar", Some(&modules)).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM);
    assert_eq!(link.requests().iter().map(request_name).collect::<Vec<_>>(), ["ConnectRequest"]);

    // An exception of the RTI leaves the federate out.
    link.push_exception("FederationExecutionDoesNotExist", "no such federation");
    let error = rti.join_raw(None, "Clock", "Calendar", None).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederationExecutionDoesNotExist);
    assert!(!rti.is_joined());
    assert_eq!(rti.callback_time_implementation_name(), None);
    drop(received);

    // Refused from within a callback (12.8), before anything is sent.
    let (rti, link) = unconnected();
    let weak = rti.downgrade();
    let (report, reports) = mpsc::channel();
    let federate = move |_: proto::CallbackRequest| -> CallbackResult {
        let rti = weak.upgrade().expect("the ambassador");
        report.send(rti.join_raw(None, "Clock", "Calendar", None).map(|_| ()).err().map(|e| e.kind)).unwrap();
        Ok(())
    };
    rti.connect_raw(federate, CallbackModel::Evoked, None, None).unwrap();
    link.push_callback(WireCallback::FederationRestoreBegun(proto::FederationRestoreBegun {}));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert_eq!(reports.try_recv(), Ok(Some(ExceptionKind::CallNotAllowedFromWithinCallback)));
    assert_eq!(link.requests().iter().map(request_name).collect::<Vec<_>>(), ["ConnectRequest"]);

    // A standard implementation: the typed services work as after a typed join.
    let (rti, link, _) = raw_joined("HLAinteger64Time");
    assert_eq!(rti.time_kind(), Ok(TimeKind::Integer64));
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("HLAinteger64Time"));
    rti.time_advance_request(LogicalTime::Integer64(42)).unwrap();
    let expected = Call::TimeAdvanceRequestRequest(proto::TimeAdvanceRequestRequest {
        time: Some(proto::LogicalTime { data: Bytes::copy_from_slice(&42i64.to_be_bytes()) }),
    });
    assert_eq!(link.last_request(), Some(expected));

    // A typed federate ambassador joins a standard implementation with it as well.
    let h = Harness::connected();
    h.link.push_reply(join_reply("HLAfloat64Time"));
    let joined = h.rti.join_raw(None, "Clock", "Calendar", None).unwrap();
    assert_eq!(joined.time_kind, Some(TimeKind::Float64));
    assert_eq!(h.rti.time_kind(), Ok(TimeKind::Float64));
}

/// The logical time or the lookahead a request carries, as bytes.
fn time_sent(call: &Call) -> Option<Bytes> {
    let time = |time: &Option<proto::LogicalTime>| time.as_ref().map(|time| time.data.clone());
    match call {
        Call::RequestFederationSaveWithTimeRequest(request) => time(&request.time),
        Call::UpdateAttributeValuesWithTimeRequest(request) => time(&request.time),
        Call::SendInteractionWithTimeRequest(request) => time(&request.time),
        Call::SendDirectedInteractionWithTimeRequest(request) => time(&request.time),
        Call::DeleteObjectInstanceWithTimeRequest(request) => time(&request.time),
        Call::SendInteractionWithRegionsAndTimeRequest(request) => time(&request.time),
        Call::TimeAdvanceRequestRequest(request) => time(&request.time),
        Call::TimeAdvanceRequestAvailableRequest(request) => time(&request.time),
        Call::NextMessageRequestRequest(request) => time(&request.time),
        Call::NextMessageRequestAvailableRequest(request) => time(&request.time),
        Call::FlushQueueRequestRequest(request) => time(&request.time),
        Call::EnableTimeRegulationRequest(request) => {
            request.lookahead.as_ref().map(|step| step.data.clone())
        }
        Call::ModifyLookaheadRequest(request) => request.lookahead.as_ref().map(|step| step.data.clone()),
        _ => None,
    }
}

/// Every typed service that takes a logical time or a lookahead, invoked with `at` or `step`, each after
/// the RTI is scripted to raise the exception it raises for a time it cannot read: the exceptions returned,
/// and the time each request carried.
fn typed_timed_services(
    rti: &RtiAmbassador,
    link: &MockLink,
    at: LogicalTime,
    step: LogicalTimeInterval,
) -> Vec<(&'static str, ExceptionKind, Option<Bytes>)> {
    let object = t_object_instance_handle(1);
    let interaction = t_interaction_class_handle(1);
    let values = t_attribute_handle_value_map(1);
    let parameters = t_parameter_handle_value_map(1);
    let regions = t_region_handle_set(1);
    type Service<'a> = Box<dyn Fn(&RtiAmbassador) -> RtiResult<()> + 'a>;
    let services: Vec<(&str, &str, Service)> = vec![
        ("save", "InvalidLogicalTime", Box::new(|rti| rti.request_federation_save_with_time("noon", at))),
        (
            "update",
            "InvalidLogicalTime",
            Box::new(|rti| rti.update_attribute_values_with_time(&object, &values, b"", at).map(|_| ())),
        ),
        (
            "interaction",
            "InvalidLogicalTime",
            Box::new(|rti| rti.send_interaction_with_time(&interaction, &parameters, b"", at).map(|_| ())),
        ),
        (
            "directed",
            "InvalidLogicalTime",
            Box::new(|rti| {
                rti.send_directed_interaction_with_time(&interaction, &object, &parameters, b"", at)
                    .map(|_| ())
            }),
        ),
        (
            "delete",
            "InvalidLogicalTime",
            Box::new(|rti| rti.delete_object_instance_with_time(&object, b"", at).map(|_| ())),
        ),
        (
            "regions",
            "InvalidLogicalTime",
            Box::new(|rti| {
                rti.send_interaction_with_regions_and_time(&interaction, &parameters, &regions, b"", at)
                    .map(|_| ())
            }),
        ),
        ("advance", "InvalidLogicalTime", Box::new(|rti| rti.time_advance_request(at))),
        ("advance available", "InvalidLogicalTime", Box::new(|rti| rti.time_advance_request_available(at))),
        ("next message", "InvalidLogicalTime", Box::new(|rti| rti.next_message_request(at))),
        ("next available", "InvalidLogicalTime", Box::new(|rti| rti.next_message_request_available(at))),
        ("flush", "InvalidLogicalTime", Box::new(|rti| rti.flush_queue_request(at))),
        ("regulation", "InvalidLookahead", Box::new(|rti| rti.enable_time_regulation(step))),
        ("lookahead", "InvalidLookahead", Box::new(|rti| rti.modify_lookahead(step))),
    ];
    services
        .into_iter()
        .map(|(service, raised, invoke)| {
            let before = link.requests().len();
            link.push_exception(raised, "the RTI cannot read that time");
            let kind = invoke(rti).map_or_else(|error| error.kind, |()| panic!("{service} succeeded"));
            let requests = link.requests();
            assert_eq!(requests.len(), before + 1, "{service} sends one request");
            (service, kind, time_sent(&requests[before]))
        })
        .collect()
}

/// A typed time in a federation execution of an implementation of the federate's own is sent without bytes,
/// which no implementation reads as a time: the RTI raises the exception, with the precedence of 1.6, as the
/// Java client does for any time it cannot send.
#[test]
fn the_typed_services_send_no_time_in_a_federation_execution_of_the_federate_s_own_time() {
    let (rti, link, _) = raw_joined(TIME);
    let sent =
        typed_timed_services(&rti, &link, LogicalTime::Integer64(1), LogicalTimeInterval::Integer64(1));
    assert_eq!(sent.len(), 13);
    for (service, kind, time) in sent {
        let expected = if service == "regulation" || service == "lookahead" {
            ExceptionKind::InvalidLookahead
        } else {
            ExceptionKind::InvalidLogicalTime
        };
        assert_eq!(kind, expected, "{service}");
        assert_eq!(time, Some(Bytes::new()), "{service}: the time sent");
    }

    // During a save the RTI ranks Save In Progress above Invalid Logical Time (8.8.5, 1.6): the library does
    // not decide for it.
    link.push_callback(WireCallback::InitiateFederateSave(proto::InitiateFederateSave {
        label: "noon".to_owned(),
    }));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    link.push_exception("SaveInProgress", "a save is in progress");
    let error = rti.time_advance_request(LogicalTime::Integer64(1)).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SaveInProgress);
    assert_eq!(link.last_request().as_ref().and_then(time_sent), Some(Bytes::new()));
}

#[test]
fn the_typed_queries_cannot_decode_the_times_of_an_implementation_of_the_federate() {
    let (rti, link, _) = raw_joined(TIME);
    let sent = link.requests().len();
    let at = LogicalTime::Integer64(1);
    // The queries are answered, but their time cannot be decoded.
    let foreign = Some(time(3));
    let valid = |time: Option<proto::LogicalTime>| {
        Some(proto::TimeQueryReturn { logical_time_is_valid: true, logical_time: time })
    };
    link.push_reply(Reply::QueryGaltResponse(proto::QueryGaltResponse { result: valid(foreign.clone()) }));
    link.push_reply(Reply::QueryLitsResponse(proto::QueryLitsResponse { result: valid(foreign.clone()) }));
    link.push_reply(Reply::QueryLogicalTimeResponse(proto::QueryLogicalTimeResponse {
        result: foreign.clone(),
    }));
    link.push_reply(Reply::QueryLookaheadResponse(proto::QueryLookaheadResponse {
        result: Some(proto::LogicalTimeInterval { data: time(4).data }),
    }));
    let undecoded = [
        rti.query_galt().map(|_| ()),
        rti.query_lits().map(|_| ()),
        rti.query_logical_time().map(|_| ()),
        rti.query_lookahead().map(|_| ()),
    ];
    for outcome in undecoded {
        let error = outcome.unwrap_err();
        assert_eq!(error.kind, ExceptionKind::RTIinternalError, "{error}");
        assert!(error.message.contains(TIME), "{error}");
    }
    assert_eq!(link.requests().len(), sent + 4);
    // Without a time to decode, a query answers.
    link.push_reply(Reply::QueryGaltResponse(proto::QueryGaltResponse {
        result: Some(proto::TimeQueryReturn { logical_time_is_valid: false, logical_time: None }),
    }));
    assert_eq!(rti.query_galt(), Ok(TimeQueryReturn { time: None }));

    // Out of the federation execution, a typed time is sent again, for the RTI to judge.
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    link.push_exception("FederateNotExecutionMember", "not joined");
    let error = rti.time_advance_request(at).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateNotExecutionMember);
    assert_eq!(link.last_request().as_ref().map(request_name), Some("TimeAdvanceRequestRequest"));
}

#[test]
fn the_time_implementation_of_callbacks_outlives_a_resignation_and_ends_with_the_connection() {
    let (rti, link, received) = raw_connected(CallbackModel::Evoked);
    assert_eq!(rti.callback_time_implementation_name(), None);
    link.push_callback(WireCallback::ReportFederationExecutions(Default::default()));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();

    link.push_reply(join_reply(TIME));
    rti.join_raw(None, "Clock", "Calendar", None).unwrap();
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some(TIME));
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert!(!rti.is_joined());
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some(TIME));
    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(5)) }));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();

    // A typed join of a standard implementation, ended by the RTI.
    link.push_reply(join_reply("HLAfloat64Time"));
    rti.join_federation_execution("Clock", "Calendar").unwrap();
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("HLAfloat64Time"));
    let resigned = proto::FederateResigned { reason_for_resign_description: "automatic".to_owned() };
    link.push_callback(WireCallback::FederateResigned(resigned));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert!(!rti.is_joined());
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("HLAfloat64Time"));

    // The connection ends with a fault: Connection Lost is in no federation execution.
    link.lose_connection("cable cut");
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert_eq!(rti.callback_time_implementation_name(), None);
    let seen: Vec<(&str, Option<String>)> = received
        .lock()
        .unwrap()
        .iter()
        .map(|(request, time)| (request.callback_request.as_ref().map_or("?", callback_name), time.clone()))
        .collect();
    let expected = [
        ("ReportFederationExecutions", None),
        ("TimeAdvanceGrant", Some(TIME.to_owned())),
        ("FederateResigned", Some("HLAfloat64Time".to_owned())),
        ("ConnectionLost", None),
    ];
    assert_eq!(seen, expected);
}

fn callback_name(callback: &WireCallback) -> &'static str {
    match callback {
        WireCallback::ReportFederationExecutions(_) => "ReportFederationExecutions",
        WireCallback::TimeAdvanceGrant(_) => "TimeAdvanceGrant",
        WireCallback::FederateResigned(_) => "FederateResigned",
        WireCallback::ConnectionLost(_) => "ConnectionLost",
        _ => "another callback",
    }
}

/// Another thread joins a second federation execution while a callback sent under the first one runs: that
/// callback still names the implementation of the first, the next one the second.
#[test]
fn within_a_callback_the_time_implementation_is_the_one_of_that_callback() {
    let (rti, link) = unconnected();
    let weak = rti.downgrade();
    let (entered, entered_rx) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let (report, reports) = mpsc::channel::<Option<String>>();
    let federate = move |_: proto::CallbackRequest| -> CallbackResult {
        let _ = entered.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
        let rti = weak.upgrade().expect("the ambassador");
        report.send(rti.callback_time_implementation_name()).unwrap();
        Ok(())
    };
    rti.connect_raw(federate, CallbackModel::Immediate, None, None).unwrap();
    link.push_reply(join_reply("FirstTime"));
    rti.join_raw(None, "Clock", "First", None).unwrap();
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    // Sent before the resignation, delivered after it.
    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(1)) }));
    entered_rx.recv_timeout(Duration::from_secs(10)).expect("the callback runs");
    link.push_reply(join_reply("SecondTime"));
    rti.join_raw(None, "Clock", "Second", None).unwrap();
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("SecondTime"));
    release.send(()).unwrap();
    assert_eq!(reports.recv_timeout(Duration::from_secs(10)), Ok(Some("FirstTime".to_owned())));

    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(2)) }));
    entered_rx.recv_timeout(Duration::from_secs(10)).expect("the second callback runs");
    release.send(()).unwrap();
    assert_eq!(reports.recv_timeout(Duration::from_secs(10)), Ok(Some("SecondTime".to_owned())));
    rti.close();
}

/// The RTI sends a timed callback right after its answer to Join Federation Execution, and that answer is
/// slow to come back: the callback, held until the join has its outcome, names the implementation of that
/// join (the window of a binding that learns the implementation only once Join has returned).
#[test]
fn a_callback_taken_while_a_join_is_in_flight_is_in_the_time_of_that_join() {
    let link = MockLink::new();
    let rti = RtiAmbassador::with_link(link.clone());
    let (seen, saw) = mpsc::channel::<()>();
    let saw = Mutex::new(saw);
    let pusher = Arc::downgrade(&link);
    link.set_responder(move |call: &Call| {
        if !is_join(call) {
            return None;
        }
        let grant = proto::TimeAdvanceGrant { time: Some(time(6)) };
        pusher.upgrade().expect("the link").push_callback(WireCallback::TimeAdvanceGrant(grant));
        // The answer leaves once the federate ambassador saw the callback, or after half a second.
        let _ = saw.lock().unwrap().recv_timeout(Duration::from_millis(500));
        Some(join_response(call, 1, TIME))
    });
    let weak = rti.downgrade();
    let (report, reports) = mpsc::channel();
    let federate = move |request: proto::CallbackRequest| -> CallbackResult {
        let rti = weak.upgrade().expect("the ambassador");
        let _ = seen.send(());
        report.send((request, rti.callback_time_implementation_name())).unwrap();
        Ok(())
    };
    rti.connect_raw(federate, CallbackModel::Immediate, None, None).unwrap();
    let joining = {
        let rti = rti.clone();
        thread::spawn(move || rti.join_raw(None, "Clock", "Calendar", None).map(|joined| joined.time_kind))
    };
    let (request, time_name) = reports.recv_timeout(Duration::from_secs(10)).expect("the callback");
    assert_eq!(joining.join().unwrap(), Ok(None));
    let grant = message(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(6)) }));
    assert_eq!((request, time_name), (grant, Some(TIME.to_owned())));
    rti.close();
}

// ---- The membership of a callback ----

/// A callback the RTI sent before the federate resigned, still waiting in the link (EVOKED, nobody evoking)
/// when the federate joins a federation execution of another implementation: it belongs to the first one,
/// and keeps its implementation, raw or typed.
#[test]
fn a_callback_waiting_when_the_federate_joins_again_keeps_the_time_of_its_membership() {
    let (rti, link, received) = raw_connected(CallbackModel::Evoked);
    link.push_reply(join_reply("FirstTime"));
    rti.join_raw(None, "Clock", "First", None).unwrap();
    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(1)) }));
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    link.push_reply(join_reply("SecondTime"));
    rti.join_raw(None, "Clock", "Second", None).unwrap();
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    let grant = message(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(1)) }));
    assert_eq!(*received.lock().unwrap(), [(grant, Some("FirstTime".to_owned()))]);
    // The next callback is in the second one.
    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(time(2)) }));
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert_eq!(received.lock().unwrap()[1].1.as_deref(), Some("SecondTime"));

    // Typed: a time of HLAinteger64Time is not read as one of HLAfloat64Time.
    let (seen, federate) = collector();
    let (rti, link) = unconnected();
    rti.connect(federate, CallbackModel::Evoked).unwrap();
    link.push_reply(join_reply("HLAinteger64Time"));
    rti.join_federation_execution("Clock", "First").unwrap();
    let forty_two = proto::LogicalTime { data: Bytes::copy_from_slice(&42i64.to_be_bytes()) };
    link.push_callback(WireCallback::TimeAdvanceGrant(proto::TimeAdvanceGrant { time: Some(forty_two) }));
    rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    link.push_reply(join_reply("HLAfloat64Time"));
    rti.join_federation_execution("Clock", "Second").unwrap();
    rti.evoke_callback(Duration::from_secs(10)).unwrap();
    assert_eq!(*seen.lock().unwrap(), [Callback::TimeAdvanceGrant { time: LogicalTime::Integer64(42) }]);
    assert_eq!(rti.time_kind(), Ok(TimeKind::Float64));
}

// ---- Names ----

/// An RTI that names no implementation at Join (a name the Federate Protocol does not allow, 12.13.3.3 b)
/// gets the default of 4.5.1 d, `HLAfloat64Time`, the one the standard Java API gives the empty name too.
/// Other names are compared as they are.
#[test]
fn an_empty_time_implementation_name_is_hla_float64_time() {
    let h = Harness::connected();
    h.link.push_reply(join_reply(""));
    let joined = h.rti.join_federation_execution("Clock", "Calendar").unwrap();
    assert_eq!(joined.time_kind, TimeKind::Float64);
    assert_eq!(joined.logical_time_implementation_name, "HLAfloat64Time");
    assert_eq!(h.rti.time_kind(), Ok(TimeKind::Float64));

    let (rti, link, _) = raw_connected(CallbackModel::Evoked);
    link.push_reply(join_reply(""));
    let joined = rti.join_raw(None, "Clock", "Calendar", None).unwrap();
    assert_eq!(
        (joined.logical_time_implementation_name.as_str(), joined.time_kind),
        ("HLAfloat64Time", Some(TimeKind::Float64))
    );
    assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("HLAfloat64Time"));
    assert_eq!(rti.time_kind(), Ok(TimeKind::Float64));

    for name in ["hlafloat64time", "HLAfloat64Time ", " "] {
        let (rti, link, _) = raw_connected(CallbackModel::Evoked);
        link.push_reply(join_reply(name));
        let joined = rti.join_raw(None, "Clock", "Calendar", None).unwrap();
        assert_eq!(
            (joined.logical_time_implementation_name.as_str(), joined.time_kind),
            (name, None),
            "{name:?}"
        );
        let h = Harness::connected();
        h.link.push_reply(join_reply(name));
        let error = h.rti.join_federation_execution("Clock", "Calendar").unwrap_err();
        assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory, "{name:?}");
    }
}

/// A Join answer naming an implementation this API does not provide, and no federate handle: refused for
/// the implementation, as in 0.7.1, and resigned once.
#[test]
fn a_join_answer_of_an_unknown_time_without_a_federate_handle_is_refused_for_its_time() {
    let h = Harness::connected();
    h.link.push_reply(Reply::JoinFederationExecutionResponse(proto::JoinFederationExecutionResponse {
        result: Some(proto::JoinResult {
            federate_handle: None,
            logical_time_implementation_name: TIME.to_owned(),
        }),
    }));
    let error = h.rti.join_federation_execution("Clock", "Calendar").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory, "{error}");
    let sent: Vec<&str> = h.link.requests().iter().map(request_name).collect();
    assert_eq!(
        sent,
        ["ConnectRequest", "JoinFederationExecutionRequest", "ResignFederationExecutionRequest"]
    );
}

/// The debug form names the time representation as in 0.7.1 (`time_kind`), and the implementation.
#[test]
fn the_debug_form_names_the_time_representation_and_the_implementation() {
    let h = Harness::joined_with(NullFederateAmbassador, CallbackModel::Evoked, TimeKind::Integer64);
    let debug = format!("{:?}", h.rti);
    assert!(debug.contains("time_kind: Some(Integer64)"), "{debug}");
    let (rti, _, _) = raw_joined(TIME);
    let debug = format!("{rti:?}");
    assert!(debug.contains("time_kind: None") && debug.contains(TIME), "{debug}");
}
