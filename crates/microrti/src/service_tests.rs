//! Unit tests of the bookkeeping in `service.rs`. The behaviour over real sessions is covered by the
//! end-to-end tests in `tests/`.

use std::sync::mpsc;
use std::time::Duration;

use microrti_fedpro::{ClientConfig, Endpoint, ListenerConfig, Server, ServerConfig, blocking};
use microrti_proto::{
    ConnectRequest, ConnectionLost, CreateFederationExecutionRequest, DestroyFederationExecutionRequest,
    DisconnectRequest, FederateResigned, JoinFederationExecutionRequest,
    JoinFederationExecutionWithNameRequest, ListFederationExecutionsRequest,
    ResignFederationExecutionRequest,
};

use super::*;

/// Reports the first session a protocol server opens.
struct Capture(mpsc::Sender<(SessionId, CallbackSender)>);

impl RtiService for Capture {
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        let _ = self.0.send((session, callbacks));
    }

    fn call(&self, _: SessionId, _: CallRequest) -> CallResponse {
        internal_error("not served")
    }

    fn session_closed(&self, _: SessionId, _: CloseReason) {}
}

/// A session identifier and its callback sender, obtained the only way the types allow: from a protocol
/// server with one real session. The session is over when the function returns.
fn protocol_session() -> (SessionId, CallbackSender) {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = ListenerConfig::tcp(([127, 0, 0, 1], 0).into());
    let server = runtime.block_on(Server::bind(ServerConfig::new(vec![listener]))).unwrap();
    let port = server.local_addrs()[0].port();
    let handle = server.handle();
    let (sender, receiver) = mpsc::channel();
    let serving = runtime.spawn(server.serve(Arc::new(Capture(sender))));
    let client =
        blocking::ClientSession::connect(ClientConfig::new(Endpoint::tcp("127.0.0.1", port))).unwrap();
    let opened = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    client.terminate().unwrap();
    handle.shutdown();
    let _ = runtime.block_on(serving);
    opened
}

fn ids() -> SessionIds {
    SessionIds::new().expect("random bytes")
}

fn join(federate: &str, federation: &str) -> Observed {
    observe(&Request::JoinFederationExecutionWithNameRequest(JoinFederationExecutionWithNameRequest {
        federate_name: federate.to_owned(),
        federate_type: "Cook".to_owned(),
        federation_name: federation.to_owned(),
    }))
}

fn callback(alternative: Callback) -> CallbackRequest {
    CallbackRequest { callback_request: Some(alternative) }
}

/// A federate whose membership is the `join`th the server saw begin.
fn member(federate: &str, join: u64) -> Membership {
    Membership {
        federation: "Lunch".to_owned(),
        federate: federate.to_owned(),
        federate_type: "Cook".to_owned(),
        handle: None,
        join_milliseconds: None,
        join,
    }
}

#[test]
fn the_books_follow_what_passes_through() {
    let (session, callbacks) = protocol_session();
    let mut registry = Registry::default();
    registry.sessions.insert(session, SessionEntry::new(7, ids().public(session), callbacks));
    registry.by_conn.insert(7, session);
    let mut events = Vec::new();
    let connect = || observe(&Request::ConnectRequest(ConnectRequest {}));
    let disconnect = || observe(&Request::DisconnectRequest(DisconnectRequest {}));
    let resign =
        || observe(&Request::ResignFederationExecutionRequest(ResignFederationExecutionRequest::default()));
    let entry = |registry: &Registry| {
        let entry = &registry.sessions[&session];
        (entry.connected, entry.membership.as_ref().map(|membership| membership.federate.clone()))
    };

    registry.apply(session, connect(), &mut events);
    assert_eq!(entry(&registry), (true, None));
    registry.apply(session, join("Chef", "Lunch"), &mut events);
    assert_eq!(entry(&registry), (true, Some("Chef".to_owned())));
    registry.apply(session, resign(), &mut events);
    assert_eq!(entry(&registry), (true, None));

    // Resigned on the initiative of the RTI: the callback is what tells.
    registry.apply(session, join("Waiter", "Lunch"), &mut events);
    let resigned = callback(Callback::FederateResigned(FederateResigned::default()));
    registry.note_callbacks(session, &[resigned], &mut events);
    assert_eq!(entry(&registry), (true, None));

    // Connection Lost ends the membership and the connection.
    registry.apply(session, join("Guest", "Lunch"), &mut events);
    let lost = callback(Callback::ConnectionLost(ConnectionLost::default()));
    registry.note_callbacks(session, &[lost.clone(), lost], &mut events);
    assert_eq!(entry(&registry), (false, None));

    registry.apply(session, connect(), &mut events);
    registry.apply(session, disconnect(), &mut events);
    registry.apply(session, disconnect(), &mut events);
    assert_eq!(entry(&registry), (false, None));

    let expected = [
        Event::Connected,
        Event::Joined(member("Chef", 1)),
        Event::Resigned {
            member: member("Chef", 1),
            by_rti: false,
            by_admin: false,
            action: Some("unconditionally_divest_attributes"),
        },
        Event::Joined(member("Waiter", 2)),
        Event::Resigned { member: member("Waiter", 2), by_rti: true, by_admin: false, action: None },
        Event::Joined(member("Guest", 3)),
        Event::FederateLost { member: member("Guest", 3), cause: None },
        Event::ConnectionLost,
        Event::Connected,
        Event::Disconnected,
    ];
    let logged: Vec<Event> = events.into_iter().map(|(_, event)| event).collect();
    assert_eq!(logged, expected);
    assert_eq!(registry.callbacks, 3);
}

#[test]
fn federation_executions_are_tracked_by_name() {
    let (session, _) = protocol_session();
    let mut registry = Registry::default();
    let mut events = Vec::new();
    let create = |name: &str| {
        observe(&Request::CreateFederationExecutionRequest(CreateFederationExecutionRequest {
            federation_name: name.to_owned(),
            ..Default::default()
        }))
    };
    let destroy = |name: &str| {
        observe(&Request::DestroyFederationExecutionRequest(DestroyFederationExecutionRequest {
            federation_name: name.to_owned(),
        }))
    };
    registry.apply(session, create("Lunch"), &mut events);
    registry.apply(session, create("Dinner"), &mut events);
    assert_eq!(registry.federations.iter().collect::<Vec<_>>(), ["Dinner", "Lunch"]);
    registry.apply(session, destroy("Lunch"), &mut events);
    assert_eq!(registry.federations.iter().collect::<Vec<_>>(), ["Dinner"]);
    let last = events.last().map(|(origin, event)| (origin.session, event));
    assert_eq!(last, Some((session, &Event::FederationDestroyed("Lunch".to_owned()))));
    assert_eq!(events.len(), 3);
}

#[test]
fn unknown_sessions_and_other_services_leave_the_books_alone() {
    let (session, _) = protocol_session();
    let mut registry = Registry::default();
    let mut events = Vec::new();
    for request in [
        Request::ConnectRequest(ConnectRequest {}),
        Request::DisconnectRequest(DisconnectRequest {}),
        Request::ResignFederationExecutionRequest(ResignFederationExecutionRequest::default()),
        Request::ListFederationExecutionsRequest(ListFederationExecutionsRequest {}),
    ] {
        registry.apply(session, observe(&request), &mut events);
    }
    registry.apply(session, join("Chef", "Lunch"), &mut events);
    let resigned = callback(Callback::FederateResigned(FederateResigned::default()));
    registry.note_callbacks(session, &[resigned], &mut events);
    assert!(events.is_empty());
    assert!(registry.sessions.is_empty() && registry.federations.is_empty());
}

#[test]
fn a_join_is_observed_with_the_name_and_the_type_it_gives() {
    // Without a name the RTI chooses one (4.11): `EngineService::call` asks the engine for it.
    let unnamed = Request::JoinFederationExecutionRequest(JoinFederationExecutionRequest {
        federate_type: "Cook".to_owned(),
        federation_name: "Lunch".to_owned(),
    });
    assert!(matches!(
        observe(&unnamed),
        Observed::Join { federation, federate, federate_type, handle: None, join_milliseconds: None }
            if federation == "Lunch" && federate.is_empty() && federate_type == "Cook"
    ));
    assert!(matches!(
        join("Chef", "Lunch"),
        Observed::Join { federate, federate_type, .. } if federate == "Chef" && federate_type == "Cook"
    ));
}

/// A module of one class, by content or as what was read for a URL.
const TINY: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Tiny</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Size</name><dataType>HLAinteger32BE</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

fn create(federation: &str, module: microrti_proto::FomModule) -> CallRequest {
    CallRequest {
        call_request: Some(Request::CreateFederationExecutionRequest(CreateFederationExecutionRequest {
            federation_name: federation.to_owned(),
            fom_module: Some(module),
        })),
    }
}

/// A call abandoned before its execution began is not executed: `complete` reads the flag under the
/// engine lock and answers that the call was abandoned; the federation execution does not exist, so the
/// same Create by content succeeds afterwards. Without the flag, the call is executed.
#[test]
fn an_abandoned_call_is_not_executed() {
    use microrti_proto::fom_module::FomModule as Form;

    let (session, callbacks) = protocol_session();
    let service = EngineService::start(
        Rti::new(microrti_engine::RtiConfig::default()),
        FomUrlReader::default(),
        None,
        Arc::new(ids()),
        None,
        None,
    );
    service.session_opened(session, callbacks);
    let connected =
        service.call(session, CallRequest { call_request: Some(Request::ConnectRequest(ConnectRequest {})) });
    assert!(matches!(connected.call_response, Some(Response::ConnectResponse(_))), "{connected:?}");
    let url = "http://modules.invalid/Tiny.xml";
    let by_url = microrti_proto::FomModule { fom_module: Some(Form::Url(url.to_owned())) };
    let read = || -> FomUrlContents { [(url, Ok(TINY.as_bytes().to_vec()))].into_iter().collect() };
    let pending = |request: CallRequest| {
        let conn = service.lock_registry().sessions[&session].conn;
        let (observed, meta) = match &request.call_request {
            Some(alternative) => (observe(alternative), meta::meta_of(alternative)),
            None => unreachable!("a request"),
        };
        Call {
            session,
            conn,
            observed,
            service: meta.name,
            method: meta.java_method,
            request,
            started: Instant::now(),
            urls: Vec::new(),
        }
    };

    let response = service.complete(pending(create("Lunch", by_url.clone())), read(), &AtomicBool::new(true));
    let Some(Response::ExceptionData(exception)) = response.call_response else { panic!("{response:?}") };
    assert!(exception.details.contains("abandoned"), "{}", exception.details);
    assert!(service.snapshot().federations.is_empty(), "nothing was created");
    let by_content = microrti_proto::FomModule {
        fom_module: Some(Form::File(microrti_proto::FileFomModule {
            name: "Tiny.xml".to_owned(),
            content: TINY.as_bytes().to_vec().into(),
        })),
    };
    let created = service.call(session, create("Lunch", by_content));
    assert!(
        matches!(created.call_response, Some(Response::CreateFederationExecutionResponse(_))),
        "{created:?}"
    );

    let response = service.complete(pending(create("Dinner", by_url)), read(), &AtomicBool::new(false));
    assert!(
        matches!(response.call_response, Some(Response::CreateFederationExecutionResponse(_))),
        "{response:?}"
    );
    assert_eq!(service.snapshot().federations, ["Dinner", "Lunch"]);
}
