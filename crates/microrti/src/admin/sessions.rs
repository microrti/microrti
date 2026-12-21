//! The sessions of the Federate Protocol (docs/ADMIN-API.md, 3.3), named by their public ids; the events of
//! the session layer relayed into the event log; and `GET /v1/server/dump`.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, RawQuery, State};
use axum::response::Response;
use microrti_admin_proto::v1;
use microrti_fedpro::{InactiveCause, SessionEvent, SessionEventKind, SessionInfo};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tracing::warn;

use super::access::Caller;
use super::api::{self, ApiError, Page, Params, cursor_after, envelope, page_of, parse_cursor, rfc3339};
use super::convert;
use super::digest::ResponseBudget;
use super::engine::{Args, federate_detail, federation_message, read};
use super::events::{EventDraft, EventKind, EventLog};
use super::{ActionSubject, AdminState};
use crate::service::{EngineService, SessionBook};
use crate::session_ids::PublicSession;

/// How long `DELETE /v1/sessions/{id}` waits for the session to be gone.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

fn state_of(info: &SessionInfo) -> i32 {
    v1::session::State::from_str_name(info.phase.name()).map_or(0, Into::into)
}

fn federate_of(book: &SessionBook) -> Option<v1::SessionFederate> {
    book.federate.as_ref().map(|(federation, handle, name)| v1::SessionFederate {
        federation: federation.clone(),
        handle: *handle,
        name: name.clone(),
    })
}

/// The record of a session in a list.
fn record(book: &SessionBook, info: Option<&SessionInfo>) -> v1::Session {
    v1::Session {
        id: book.public.to_string(),
        transport: info.map(|info| info.transport.scheme().to_owned()),
        peer: info.and_then(|info| info.peer).or(book.peer).map(|peer| peer.to_string()),
        local: info.and_then(|info| info.local).map(|local| local.to_string()),
        state: info.map(state_of),
        opened_at: info.map(|info| rfc3339(info.opened_at)),
        last_activity_at: info.map(|info| rfc3339(info.last_activity_at)),
        connected: book.connected,
        federate: federate_of(book),
    }
}

/// The detail of a session: the record with its counters, queue and configuration. The data of the
/// credentials is never shown, only their type.
fn detail(book: &SessionBook, info: Option<&SessionInfo>) -> v1::SessionDetail {
    let record = record(book, info);
    let counters = info.map(|info| {
        let counters = &info.counters;
        v1::SessionCounters {
            messages_in: counters.messages_received,
            messages_out: counters.messages_sent,
            bytes_in: counters.bytes_received,
            bytes_out: counters.bytes_sent,
            calls: counters.calls,
            callbacks: counters.callbacks,
            callback_responses: counters.callback_responses,
            heartbeats_in: counters.heartbeats_received,
            heartbeat_responses_out: counters.heartbeat_responses_sent,
            resumes: counters.resumes,
        }
    });
    let queue = info.map(|info| {
        let queue = &info.queue;
        v1::SessionQueue {
            callbacks_waiting: queue.callbacks_waiting,
            bytes_waiting: queue.bytes_unwritten,
            callbacks_awaiting_response: queue.callbacks_awaiting_response,
            messages_waiting: queue.messages_unwritten,
        }
    });
    let configuration =
        info.and_then(|info| info.configuration.as_ref()).map(|configuration| v1::SessionConfiguration {
            configuration_name: configuration.configuration_name.clone(),
            rti_address: configuration.rti_address.clone(),
            additional_settings: configuration.additional_settings.clone(),
            credentials_type: configuration.credentials_type.clone(),
        });
    v1::SessionDetail {
        id: record.id,
        transport: record.transport,
        peer: record.peer,
        local: record.local,
        state: record.state,
        opened_at: record.opened_at,
        last_activity_at: record.last_activity_at,
        connected: record.connected,
        federate: record.federate,
        counters,
        queue,
        configuration,
    }
}

pub(crate) fn session_not_found(text: &str) -> ApiError {
    ApiError::not_found("session_not_found", format!("there is no session `{}`", api::printable(text)))
        .with_hint("GET /v1/sessions lists them")
}

fn parse_id(args: &Args) -> Result<PublicSession, ApiError> {
    let text = args.get("id");
    PublicSession::parse(text).ok_or_else(|| {
        ApiError::invalid_parameter(
            "id",
            format!("`{}` is not a session id (16 hexadecimal digits)", api::printable(text)),
        )
    })
}

/// Every session, with what the session layer knows of each.
fn all_sessions(state: &AdminState, books: Vec<SessionBook>) -> Vec<(SessionBook, Option<SessionInfo>)> {
    books
        .into_iter()
        .map(|book| {
            let info = state.sessions.session_info(book.session);
            (book, info)
        })
        .collect()
}

pub(crate) async fn list(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["host", "federation", "limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_cursor(&params)?);
    let host = params.get("host")?.map(str::to_owned);
    let federation = params.get("federation")?.map(str::to_owned);
    let (books, stamp) = read(&state, |_, books| books.sessions()).await?;
    let sessions: Vec<_> = all_sessions(&state, books)
        .into_iter()
        .filter(|(book, info)| {
            let peer = info.as_ref().and_then(|info| info.peer).or(book.peer);
            host.as_ref().is_none_or(|host| peer.is_some_and(|peer| peer.ip().to_string() == *host))
                && federation
                    .as_ref()
                    .is_none_or(|wanted| book.federate.as_ref().is_some_and(|(name, ..)| name == wanted))
        })
        .collect();
    let (page, next, total) = page_of(
        sessions,
        |(book, _)| book.public.get(),
        after,
        limit,
        |(book, _)| cursor_after(book.public.get()),
    );
    let items: Vec<v1::Session> = page.iter().map(|(book, info)| record(book, info.as_ref())).collect();
    Ok(envelope(stamp, Page { items, next_cursor: next, total }))
}

pub(crate) async fn show(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let id = parse_id(&args)?;
    let (book, stamp) = read(&state, move |_, books| books.of_public(id)).await?;
    let book = book.ok_or_else(|| session_not_found(args.get("id")))?;
    let info = state.sessions.session_info(book.session);
    Ok(envelope(stamp, detail(&book, info.as_ref())))
}

pub(crate) async fn close(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let id = parse_id(&args)?;
    let (book, _) = read(&state, move |_, books| books.of_public(id)).await?;
    let book = book.ok_or_else(|| session_not_found(args.get("id")))?;
    // As RTI_TIMEOUT_PURGE would: the session is lost, a federate still joined is lost (4.1.6).
    let ended = state.sessions.terminate(book.session).ok_or_else(|| session_not_found(args.get("id")))?;
    if tokio::time::timeout(CLOSE_WAIT, ended).await.is_err() {
        return Err(ApiError::internal("the session did not end in time"));
    }
    state.record_action("close_session", &id.to_string(), caller, ActionSubject::session(&book), None);
    Ok(envelope(state.stamp(), v1::Closed { closed: true }))
}

/// What the books tell of one federation execution for the dump: its own book, the sessions of the
/// federates of its view, and those of the federates of its dump, in their orders.
type FederationBooks =
    (Option<crate::service::FederationBook>, Vec<Option<SessionBook>>, Vec<Option<SessionBook>>);

/// `GET /v1/server/dump`: the server, every session and the whole inspection view of the engine.
pub(crate) async fn dump(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let ((engine, books, federations), stamp) = read(&state, |rti, books| {
        let engine = rti.inspect_all();
        let federations: Vec<FederationBooks> = engine
            .federations
            .iter()
            .map(|federation| {
                let view = &federation.federation;
                (
                    books.federation(&view.name),
                    view.federates.iter().map(|identity| books.of_conn(identity.connection)).collect(),
                    federation
                        .federates
                        .iter()
                        .map(|federate| books.of_conn(federate.federate.identity.connection))
                        .collect(),
                )
            })
            .collect();
        (engine, books.sessions(), federations)
    })
    .await?;
    let sessions: Vec<v1::SessionDetail> =
        all_sessions(&state, books).iter().map(|(book, info)| detail(book, info.as_ref())).collect();
    // One response: the decoded values of every object of every federation execution share one budget.
    let mut budget = ResponseBudget::new();
    let federations: Vec<v1::FederationDump> = engine
        .federations
        .iter()
        .zip(&federations)
        .map(|(federation, (book, members, federate_books))| {
            let name = &federation.federation.name;
            let objects = federation
                .objects
                .iter()
                .map(|object| {
                    let mut last_values = state.last_values(name, object.summary.handle.0, &mut budget);
                    convert::object_detail(object, |attribute| last_values.remove(&attribute))
                })
                .collect();
            v1::FederationDump {
                federation: Some(federation_message(&state, &federation.federation, book.as_ref(), members)),
                modules: federation.federation.modules.iter().map(convert::module).collect(),
                time: federation
                    .time
                    .iter()
                    .map(|row| {
                        let book = members
                            .iter()
                            .zip(&federation.federation.federates)
                            .find(|(_, identity)| identity.handle == row.handle)
                            .and_then(|(book, _)| book.as_ref());
                        convert::time_row(row, book)
                    })
                    .collect(),
                sync_points: federation.sync_points.iter().map(convert::sync_point).collect(),
                objects,
                federates: federation
                    .federates
                    .iter()
                    .zip(federate_books)
                    .map(|(federate, book)| v1::FederateDump {
                        federate: Some(federate_detail(&state, &federate.federate, book.as_ref())),
                        declarations: Some(convert::declarations(&federate.declarations)),
                        ddm: Some(convert::ddm(&federate.ddm)),
                        known_objects: federate.known_objects.iter().map(convert::known_object).collect(),
                    })
                    .collect(),
            }
        })
        .collect();
    let (status, _) = state.status();
    let data = v1::Dump {
        server: Some(v1::DumpServer {
            name: state.settings.name.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            started_at: rfc3339(state.started_at),
            listeners: state.listeners.iter().map(super::Endpoint::message).collect(),
            counts: Some(super::overview::counts(&status)),
        }),
        authorization: Some(convert::authorization(&engine.authorization)),
        sessions,
        federations,
    };
    Ok(envelope(stamp, data))
}

/// Relays the events of the session layer into the event log until the server stops.
pub(crate) async fn relay(
    service: Arc<EngineService>,
    mut events: tokio::sync::broadcast::Receiver<SessionEvent>,
    log: Arc<EventLog>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let event = tokio::select! {
            _ = shutdown.changed() => return,
            event = events.recv() => event,
        };
        match event {
            Ok(event) => {
                if let Some(draft) = draft(&service, &event) {
                    log.record(draft);
                }
            }
            Err(RecvError::Lagged(lost)) => {
                warn!(lost, "events of the session layer were lost for the event log")
            }
            Err(RecvError::Closed) => return,
        }
    }
}

fn draft(service: &EngineService, event: &SessionEvent) -> Option<EventDraft> {
    let session = event.session.map(|session| service.public(session).to_string());
    let peer = event.peer.map(|peer| peer.to_string());
    let named = session.as_deref().map_or_else(String::new, |session| format!("session {session} "));
    let mut draft = match &event.kind {
        SessionEventKind::Inactive { silent, cause } => {
            let cause = match cause {
                InactiveCause::HeartbeatTimeout => "no message within RTI_TIMEOUT_HEART".to_owned(),
                InactiveCause::ConnectionClosed(text) => format!("connection closed: {text}"),
                InactiveCause::Replaced => {
                    "connection closed: the federate came back on a new connection before this one was seen \
                     to close"
                        .to_owned()
                }
                other => format!("{other:?}"),
            };
            EventDraft::new(EventKind::SessionInactive, format!("{named}inactive: {cause}"))
                .detail("silent_seconds", silent.as_secs_f64())
                .detail("cause", cause)
        }
        SessionEventKind::Resumed { resent } => {
            EventDraft::new(EventKind::SessionResumed, format!("{named}resumed"))
                .detail("resent", *resent as u64)
        }
        SessionEventKind::TlsHandshakeFailed { error } => {
            EventDraft::new(EventKind::TlsHandshakeFailed, format!("TLS handshake failed: {error}"))
                .detail("peer", peer.clone())
                .detail("error", error.clone())
        }
        SessionEventKind::OriginRefused { origin } => EventDraft::new(
            EventKind::OriginRefused,
            format!("WebSocket handshake refused: the origin {origin} is not in websocket_allowed_origins"),
        )
        .detail("peer", peer.clone())
        .detail("origin", origin.clone()),
        SessionEventKind::ProtocolError { error } => {
            EventDraft::new(EventKind::ProtocolError, format!("{named}protocol error: {error}"))
                .detail("peer", peer.clone())
                .detail("error", error.clone())
        }
        SessionEventKind::Refused(refusal) => {
            EventDraft::new(EventKind::ConnectRefused, format!("{named}refused: {refusal}"))
                .detail("reason", refusal.to_string())
        }
        _ => return None,
    };
    draft.details.insert("transport".to_owned(), Value::from(event.transport.scheme()));
    if let Some((federation, federate)) = event.session.and_then(|session| service.federate_on(session)) {
        draft.federation = Some(federation);
        draft.federate = Some(federate);
    }
    draft.session = session;
    draft.host = event.peer.map(|peer| peer.ip().to_string());
    Some(draft)
}
