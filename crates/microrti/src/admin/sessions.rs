//! The sessions of the Federate Protocol (docs/ADMIN-API.md, 3.3), named by their public ids; the events of
//! the session layer relayed into the event log; and `GET /v1/server/dump`.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, RawQuery, State};
use axum::response::Response;
use microrti_fedpro::{InactiveCause, SessionEvent, SessionEventKind, SessionInfo};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tracing::warn;

use super::access::Role;
use super::api::{self, ApiError, Page, Params, cursor_after, envelope, page_of, parse_cursor, rfc3339};
use super::engine::{Args, federate_detail, read};
use super::events::{EventDraft, EventKind, EventLog};
use super::{ActionSubject, AdminState};
use crate::service::{EngineService, SessionBook};
use crate::session_ids::PublicSession;

/// How long `DELETE /v1/sessions/{id}` waits for the session to be gone.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// The record of a session in a list.
fn record(book: &SessionBook, info: Option<&SessionInfo>) -> Value {
    json!({
        "id": book.public.to_string(),
        "transport": info.map(|info| info.transport.scheme()),
        "peer": info.and_then(|info| info.peer).or(book.peer).map(|peer| peer.to_string()),
        "local": info.and_then(|info| info.local).map(|local| local.to_string()),
        "state": info.map(|info| info.phase.name()),
        "opened_at": info.map(|info| rfc3339(info.opened_at)),
        "last_activity_at": info.map(|info| rfc3339(info.last_activity_at)),
        "connected": book.connected,
        "federate": book.federate.as_ref().map(|(federation, handle, name)| {
            json!({ "federation": federation, "handle": handle, "name": name })
        }),
    })
}

/// The detail of a session: the record with its counters, queue and configuration. The data of the
/// credentials is never shown, only their type.
fn detail(book: &SessionBook, info: Option<&SessionInfo>) -> Value {
    let mut value = record(book, info);
    if let (Value::Object(map), Some(info)) = (&mut value, info) {
        let counters = &info.counters;
        let queue = &info.queue;
        map.insert(
            "counters".to_owned(),
            json!({
                "messages_in": counters.messages_received,
                "messages_out": counters.messages_sent,
                "bytes_in": counters.bytes_received,
                "bytes_out": counters.bytes_sent,
                "calls": counters.calls,
                "callbacks": counters.callbacks,
                "callback_responses": counters.callback_responses,
                "heartbeats_in": counters.heartbeats_received,
                "heartbeat_responses_out": counters.heartbeat_responses_sent,
                "resumes": counters.resumes,
            }),
        );
        map.insert(
            "queue".to_owned(),
            json!({
                "callbacks_waiting": queue.callbacks_waiting,
                "bytes_waiting": queue.bytes_unwritten,
                "messages_waiting": queue.messages_unwritten,
                "callbacks_awaiting_response": queue.callbacks_awaiting_response,
            }),
        );
        map.insert(
            "configuration".to_owned(),
            info.configuration.as_ref().map_or(Value::Null, |configuration| {
                json!({
                    "configuration_name": configuration.configuration_name,
                    "rti_address": configuration.rti_address,
                    "additional_settings": configuration.additional_settings,
                    "credentials_type": configuration.credentials_type,
                })
            }),
        );
    } else if let Value::Object(map) = &mut value {
        for key in ["counters", "queue", "configuration"] {
            map.insert(key.to_owned(), Value::Null);
        }
    }
    value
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
    let items = page.iter().map(|(book, info)| record(book, info.as_ref())).collect();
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
    Extension(role): Extension<Role>,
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
    state.record_action("close_session", &id.to_string(), role, ActionSubject::session(&book), None);
    Ok(envelope(state.stamp(), json!({ "closed": true })))
}

/// `GET /v1/server/dump`: the server, every session and the whole inspection view of the engine.
pub(crate) async fn dump(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let ((engine, books, federates), stamp) = read(&state, |rti, books| {
        let engine = rti.inspect_all();
        let federates: Vec<Vec<Option<SessionBook>>> = engine
            .federations
            .iter()
            .map(|federation| {
                federation
                    .federates
                    .iter()
                    .map(|federate| books.of_conn(federate.federate.identity.connection))
                    .collect()
            })
            .collect();
        (engine, books.sessions(), federates)
    })
    .await?;
    let sessions: Vec<Value> =
        all_sessions(&state, books).iter().map(|(book, info)| detail(book, info.as_ref())).collect();
    let federations: Vec<Value> = engine
        .federations
        .iter()
        .zip(&federates)
        .map(|(federation, books)| {
            let mut value = serde_json::to_value(federation).unwrap_or(Value::Null);
            let detailed: Vec<Value> = federation
                .federates
                .iter()
                .zip(books)
                .map(|(federate, book)| {
                    let mut value = serde_json::to_value(federate).unwrap_or(Value::Null);
                    if let Value::Object(map) = &mut value {
                        map.insert(
                            "federate".to_owned(),
                            federate_detail(&state, &federate.federate, book.as_ref()),
                        );
                    }
                    value
                })
                .collect();
            if let Value::Object(map) = &mut value {
                map.insert("federates".to_owned(), Value::from(detailed));
            }
            value
        })
        .collect();
    let (status, _) = state.status();
    let data = json!({
        "server": {
            "name": state.settings.name,
            "version": env!("CARGO_PKG_VERSION"),
            "started_at": rfc3339(state.started_at),
            "listeners": state.listeners,
            "counts": {
                "sessions": status.sessions,
                "connected": status.connected,
                "federates": status.federates,
                "federations": status.federations.len(),
            },
        },
        "authorization": engine.authorization,
        "sessions": sessions,
        "federations": federations,
    });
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
    draft.session = session;
    draft.host = event.peer.map(|peer| peer.ip().to_string());
    Some(draft)
}
