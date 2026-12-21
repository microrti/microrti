//! The call timeout of `RtiAmbassador::with_call_timeout`: what a service given up returns and leaves
//! behind, Connect, Join and Disconnect given up, and, over a real Federate Protocol session under load,
//! that a response arriving after its call was given up is never taken for the response of another call.

use crate::common;

use std::collections::BTreeSet;
use std::sync::Condvar;
use std::thread;

use common::*;
use microrti_client::fedpro::FedProConnector;
use microrti_client::testing::default_reply;

const SHORT: Duration = Duration::from_millis(30);

#[test]
fn a_handle_with_a_call_timeout_is_the_same_ambassador() {
    let (rti, link) = unconnected();
    assert_eq!(rti.call_timeout(), None);
    let bounded = rti.with_call_timeout(Some(SHORT));
    assert_eq!(bounded.call_timeout(), Some(SHORT));
    assert_eq!(bounded.with_call_timeout(None).call_timeout(), None);
    assert_eq!(rti.call_timeout(), None, "the handle it was made from keeps its own");
    assert_eq!(bounded.downgrade().upgrade().map(|handle| handle.call_timeout()), Some(Some(SHORT)));
    assert!(format!("{bounded:?}").contains("call_timeout: Some(30ms)"), "{bounded:?}");

    // Connected through one handle, connected through all; the last one dropped releases the link.
    bounded.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    assert!(rti.is_connected());
    link.push_reply(join_reply("HLAinteger64Time"));
    rti.join_federation_execution("Chef", "Lunch").unwrap();
    assert_eq!(bounded.time_kind(), Ok(TimeKind::Integer64));
    drop(rti);
    assert!(!link.is_closed());
    drop(bounded);
    assert!(link.is_closed());
}

#[test]
fn a_service_given_up_fails_with_the_call_timeout_error_and_the_connection_stays() {
    let h = Harness::joined();
    let bounded = h.rti.with_call_timeout(Some(SHORT));
    h.link.push_no_reply();
    let error = bounded.query_lookahead().unwrap_err();
    assert!(is_call_timeout(&error), "{error}");
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert_eq!(
        error.message,
        "no response from the RTI within the call timeout of 30ms to QueryLookaheadRequest; the RTI may still \
         carry it out, its response will be ignored"
    );
    // The request was sent; the ambassador is still connected and joined, and the next call is answered.
    assert_eq!(h.link.requests().iter().map(request_name).last(), Some("QueryLookaheadRequest"));
    assert!(h.rti.is_connected());
    assert_eq!(h.rti.time_kind(), Ok(TimeKind::Float64));
    assert!(bounded.query_lookahead().is_ok());
    // A response in time is the response, with or without a time limit.
    h.link.push_reply(Reply::GetObjectClassHandleResponse(proto::GetObjectClassHandleResponse {
        result: p_object_class_handle(4),
    }));
    assert_eq!(bounded.get_object_class_handle("Food"), Ok(t_object_class_handle(4)));

    // Only that error is a call timeout.
    assert!(!is_call_timeout(&h.exception("RTIinternalError", |rti| rti.query_lookahead())));
    assert!(!is_call_timeout(&RtiError::new(ExceptionKind::NotConnected, error.message.clone())));

    // The services the library carries out itself send nothing and have no time limit.
    let sent = h.link.requests().len();
    assert_eq!(bounded.evoke_callback(Duration::from_millis(60)), Ok(false));
    assert_eq!(bounded.disable_callbacks(), Ok(()));
    assert_eq!(bounded.enable_callbacks(), Ok(()));
    assert_eq!(h.link.requests().len(), sent);
}

#[test]
fn without_a_call_timeout_a_service_waits_until_the_link_ends() {
    let h = Harness::joined();
    h.link.push_no_reply();
    let waiting = {
        let rti = h.rti.clone();
        thread::spawn(move || rti.query_lookahead())
    };
    // Connect and Join were sent before: the request is the third, whether or not the thread sent it before
    // the first look.
    let sent = || h.link.requests().iter().map(request_name).collect::<Vec<_>>();
    assert!(
        wait_until(Duration::from_secs(5), || sent().last() == Some(&"QueryLookaheadRequest")),
        "the request was not sent: {:?}",
        sent()
    );
    assert_eq!(sent().len(), 3, "{:?}", sent());
    assert!(!waiting.is_finished(), "the service did not wait for a response");
    h.rti.close();
    let error = waiting.join().unwrap().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NotConnected, "{error}");
    // Ended by the end of the link while it waited, not refused for want of a connection.
    assert_eq!(error.message, "the link to the RTI is closed");
}

#[test]
fn connect_given_up_closes_its_link_and_fails() {
    let (rti, link) = unconnected();
    link.push_no_reply();
    let error = rti.with_call_timeout(Some(SHORT)).connect(NullFederateAmbassador, CallbackModel::Evoked);
    let error = error.unwrap_err();
    assert_eq!(error.kind, ExceptionKind::ConnectionFailed);
    assert_eq!(error.message, "no response from the RTI within the call timeout of 30ms to ConnectRequest");
    assert!(link.is_closed());
    assert!(!rti.is_connected());
}

#[test]
fn join_resign_and_disconnect_given_up_leave_the_state_known_to_the_ambassador() {
    let h = Harness::connected();
    let bounded = h.rti.with_call_timeout(Some(SHORT));
    // Join given up: not joined as far as the ambassador knows; Resign settles it.
    h.link.push_no_reply();
    assert!(is_call_timeout(&bounded.join_federation_execution("Chef", "Lunch").unwrap_err()));
    assert_eq!(h.rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
    h.rti.resign_federation_execution(ResignAction::NoAction).unwrap();

    // Resign given up: still joined as far as the ambassador knows.
    h.link.push_reply(join_reply("HLAfloat64Time"));
    bounded.join_federation_execution("Chef", "Lunch").unwrap();
    h.link.push_no_reply();
    assert!(is_call_timeout(&bounded.resign_federation_execution(ResignAction::NoAction).unwrap_err()));
    assert_eq!(h.rti.time_kind(), Ok(TimeKind::Float64));
    h.rti.resign_federation_execution(ResignAction::NoAction).unwrap();

    // Disconnect given up: still connected; Close ends the connection whatever the RTI did.
    h.link.push_no_reply();
    let error = bounded.disconnect().unwrap_err();
    assert!(is_call_timeout(&error), "{error}");
    assert!(error.message.contains("to DisconnectRequest"), "{error}");
    assert!(h.rti.is_connected());
    assert!(!h.link.is_closed());
    bounded.close();
    assert!(h.link.is_closed());
}

/// An RTI service that names its answers after the requests: Get Object Class Handle answers the handle
/// made of the bytes of the class name. A name starting with `slow` is held until the federate that sent
/// it has given it up ([`Echo::release`]); every other request gets the default reply of the mock link.
#[derive(Default)]
struct Echo {
    released: Mutex<BTreeSet<String>>,
    changed: Condvar,
    late: Mutex<Vec<String>>,
}

impl Echo {
    fn release(&self, name: &str) {
        self.released.lock().unwrap().insert(name.to_owned());
        self.changed.notify_all();
    }
}

impl microrti_fedpro::RtiService for Echo {
    fn session_opened(&self, _: microrti_fedpro::SessionId, _: microrti_fedpro::CallbackSender) {}

    fn call(&self, _: microrti_fedpro::SessionId, request: proto::CallRequest) -> proto::CallResponse {
        let Some(request) = request.call_request else { return proto::CallResponse::default() };
        let reply = match &request {
            Call::GetObjectClassHandleRequest(request) => {
                let name = &request.object_class_name;
                if name.starts_with("slow") {
                    let released = self.released.lock().unwrap();
                    let wait =
                        self.changed.wait_timeout_while(released, Duration::from_secs(20), |released| {
                            !released.contains(name)
                        });
                    drop(wait.unwrap());
                    self.late.lock().unwrap().push(name.clone());
                }
                Reply::GetObjectClassHandleResponse(proto::GetObjectClassHandleResponse {
                    result: Some(proto::ObjectClassHandle { data: Bytes::from(name.clone().into_bytes()) }),
                })
            }
            other => default_reply(other),
        };
        proto::CallResponse { call_response: Some(reply) }
    }

    fn session_closed(&self, _: microrti_fedpro::SessionId, _: microrti_fedpro::CloseReason) {}
}

/// Under load, over Federate Protocol sessions: several federates, each with threads that invoke at once
/// services given up while the RTI holds them (their late responses reach the session among the
/// responses of the other calls in flight), services without a time limit, and services with a zero
/// limit, which may or may not be given up. Every response that a service returns is its own.
#[test]
fn late_responses_never_answer_another_call_under_load() {
    const FEDERATES: usize = 3;
    const THREADS: usize = 4;
    const ROUNDS: usize = 12;
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let service = Arc::new(Echo::default());
    let listener = microrti_fedpro::ListenerConfig::tcp("127.0.0.1:0".parse().unwrap());
    let server =
        runtime.block_on(microrti_fedpro::Server::bind(microrti_fedpro::ServerConfig::new(vec![listener])));
    let server = server.expect("bind");
    let address = format!("tcp://{}", server.local_addrs()[0]);
    let handle = server.handle();
    let serving = runtime.spawn(server.serve(service.clone()));

    let configuration = RtiConfiguration::new().with_rti_address(address);
    let federates: Vec<RtiAmbassador> = (0..FEDERATES)
        .map(|_| {
            let rti = RtiAmbassador::with_connector(FedProConnector::default());
            rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)
                .expect("connect");
            rti
        })
        .collect();
    let given_up = Mutex::new(0usize);
    thread::scope(|scope| {
        for (federate, rti) in federates.iter().enumerate() {
            for thread in 0..THREADS {
                let (rti, service, given_up) = (rti.clone(), &service, &given_up);
                scope.spawn(move || {
                    let bounded = rti.with_call_timeout(Some(SHORT));
                    let zero = rti.with_call_timeout(Some(Duration::ZERO));
                    let own = |name: &str| ObjectClassHandle::from_encoded(name.as_bytes().to_vec());
                    for round in 0..ROUNDS {
                        let name = format!("{federate}-{thread}-{round}");
                        match round % 3 {
                            0 => {
                                let slow = format!("slow-{name}");
                                let error = bounded.get_object_class_handle(&slow).unwrap_err();
                                assert!(is_call_timeout(&error), "{slow}: {error}");
                                *given_up.lock().unwrap() += 1;
                                service.release(&slow);
                            }
                            1 => {
                                let fast = format!("fast-{name}");
                                assert_eq!(rti.get_object_class_handle(&fast), Ok(own(&fast)), "{fast}");
                            }
                            _ => {
                                let quick = format!("zero-{name}");
                                match zero.get_object_class_handle(&quick) {
                                    Ok(handle) => assert_eq!(handle, own(&quick), "{quick}"),
                                    Err(error) => assert!(is_call_timeout(&error), "{quick}: {error}"),
                                }
                            }
                        }
                    }
                });
            }
        }
    });
    // Every call given up was answered by the RTI afterwards, and each session still works.
    let given_up = *given_up.lock().unwrap();
    assert_eq!(given_up, FEDERATES * THREADS * ROUNDS.div_ceil(3));
    assert!(wait_until(Duration::from_secs(20), || service.late.lock().unwrap().len() == given_up));
    for rti in &federates {
        assert_eq!(
            rti.get_object_class_handle("last"),
            Ok(ObjectClassHandle::from_encoded(b"last".to_vec()))
        );
        rti.disconnect().unwrap();
    }
    handle.shutdown();
    runtime.block_on(serving).expect("serve task").expect("serve");
}
