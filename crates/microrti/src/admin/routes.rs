//! Every operation of the administration API, in one table from which both the router and the OpenAPI
//! document are built, and the handlers of the operations this version serves.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, RawPathParams, RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, MethodRouter, on};
use microrti_admin_proto::v1;
use serde_json::json;

use super::access::{Caller, Kind, Role, asked_host, require};
use super::api::{self, ApiError, Page, Params, cursor_after, envelope, enveloped, parse_cursor, plain_json};
use super::events::{EventDraft, EventFilter, EventKind, Level};
use super::refusals::{Refusal, TICKET_REUSED};
use super::sign_in::Exchange;
use super::stream::{self, Format, Limits};
use super::{
    ActionSubject, AdminState, actions, diagnosis, engine, environment, openapi, overview, page, sessions,
    trace, trace_rules,
};
use crate::session_ids::PublicSession;

/// Longest grace period `POST /v1/server/shutdown` accepts.
const MAX_GRACE_SECONDS: f64 = 3600.0;

/// Longest log filter accepted.
const MAX_FILTER_LENGTH: usize = 4096;

/// Largest request body: every body of this API is a small JSON object.
const MAX_BODY: usize = 64 * 1024;

/// What an operation does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Health,
    Server,
    Settings,
    Environment,
    SetLog,
    Shutdown,
    Events,
    Event,
    EventStream,
    OpenApi,
    Caller,
    Overview,
    PageTicket,
    PageToken,
    EndPageToken,
    Federations,
    Federation,
    Fom,
    FomModules,
    FomModule,
    Time,
    SyncPoints,
    Objects,
    Object,
    LostFederates,
    Federates,
    Federate,
    Declarations,
    Ddm,
    KnownObjects,
    Sessions,
    Session,
    CloseSession,
    Dump,
    Performance,
    Exceptions,
    GetTrace,
    PutTrace,
    TraceStream,
    TraceRules,
    AddTraceRule,
    RemoveTraceRule,
    TrafficStream,
    Resign,
    Destroy,
    Authorization,
    DiagnoseJoin,
}

/// Where a parameter goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum In {
    Query,
    Header,
}

/// A parameter of an operation, for the OpenAPI document.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Param {
    pub(crate) name: &'static str,
    pub(crate) location: In,
    /// `integer`, `number`, `string` or `boolean`.
    pub(crate) kind: &'static str,
    pub(crate) description: &'static str,
}

const fn query(name: &'static str, kind: &'static str, description: &'static str) -> Param {
    Param { name, location: In::Query, kind, description }
}

/// What an operation answers on success, for the OpenAPI document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// `200` with the envelope; `data` has this schema.
    Data(&'static str),
    /// `200`, `data` is a page of items of this schema.
    List(&'static str),
    /// `202` with the envelope; `data` has this schema.
    Accepted(&'static str),
    /// A JSON document without envelope, of this schema.
    Plain(&'static str),
    /// A stream of records of this schema.
    Stream(&'static str),
    /// JSON with the envelope, or XML when asked.
    DataOrXml(&'static str),
    /// XML.
    Xml,
}

/// One operation.
#[derive(Clone, Debug)]
pub(crate) struct Route {
    pub(crate) method: Method,
    pub(crate) path: &'static str,
    /// `None`: no token needed.
    pub(crate) role: Option<Role>,
    pub(crate) op: Op,
    pub(crate) id: &'static str,
    pub(crate) tag: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) params: &'static [Param],
    /// The schema of the JSON body, when the operation takes one.
    pub(crate) body: Option<&'static str>,
    pub(crate) answer: Answer,
}

const PAGE: [Param; 2] = [
    query("limit", "integer", "Items per page, 1 to 1000 (default 100)."),
    query("cursor", "string", "The next_cursor of the previous page."),
];

const EVENT_FILTERS: [Param; 7] = [
    query("since", "integer", "Only the events after this sequence number."),
    query("level", "string", "info, warn or error: that level and above."),
    query("kind", "string", "Event kinds, comma-separated or repeated."),
    query("federation", "string", "Events of this federation execution."),
    query("federate", "integer", "Events of the federate with this handle."),
    query("session", "string", "Events of this session (16 hexadecimal digits)."),
    query("host", "string", "Events of this client address."),
];

const STREAM_LIMITS: [Param; 4] = [
    query("max_seconds", "number", "End the stream after this many seconds."),
    query("max_records", "integer", "End the stream after this many records."),
    Param {
        name: "Last-Event-ID",
        location: In::Header,
        kind: "integer",
        description: "Start after this sequence number (a reconnecting Server-Sent Events client); since wins.",
    },
    Param {
        name: "Accept",
        location: In::Header,
        kind: "string",
        description: "application/x-ndjson for JSON lines; Server-Sent Events otherwise.",
    },
];

const EVENTS_PARAMS: [Param; 9] = concat_params::<7, 2, 9>(EVENT_FILTERS, PAGE);
const EVENT_STREAM_PARAMS: [Param; 11] = concat_params::<7, 4, 11>(EVENT_FILTERS, STREAM_LIMITS);

const fn concat_params<const A: usize, const B: usize, const C: usize>(
    a: [Param; A],
    b: [Param; B],
) -> [Param; C] {
    let mut out = [query("", "", ""); C];
    let mut index = 0;
    while index < A {
        out[index] = a[index];
        index += 1;
    }
    while index < C {
        out[index] = b[index - A];
        index += 1;
    }
    out
}

const TRAFFIC_PARAMS: [Param; 5] = [
    query("class", "string", "Qualified class name, repeatable; subclasses included."),
    query(
        "kind",
        "string",
        "update, interaction, directed_interaction, register or delete; comma-separated or repeated.",
    ),
    query(
        "values",
        "boolean",
        "false: the records without the values of their attributes or parameters (default true).",
    ),
    query("max_seconds", "number", "End the stream after this many seconds."),
    query("max_records", "integer", "End the stream after this many records."),
];

const STREAM_ONLY: [Param; 3] = [
    query("since", "integer", "Start after this sequence number when it is still kept."),
    query("max_seconds", "number", "End the stream after this many seconds."),
    query("max_records", "integer", "End the stream after this many records."),
];

macro_rules! route {
    ($method:ident $path:literal, $role:expr, $op:expr, $id:literal, $tag:literal, $summary:literal,
     $params:expr, $body:expr, $answer:expr) => {
        Route {
            method: Method::$method,
            path: $path,
            role: $role,
            op: $op,
            id: $id,
            tag: $tag,
            summary: $summary,
            params: $params,
            body: $body,
            answer: $answer,
        }
    };
}

const R: Option<Role> = Some(Role::Reader);
const A: Option<Role> = Some(Role::Admin);

/// Every operation of the API, in the order of the contract.
pub(crate) const ROUTES: &[Route] = &[
    route!(GET "/healthz", None, Op::Health, "health", "server", "Health probe; no token needed.", &[], None, Answer::Plain("Health")),
    route!(GET "/v1/caller", R, Op::Caller, "getCaller", "server", "What the token of the request may do.", &[], None, Answer::Data("Caller")),
    route!(GET "/v1/overview", R, Op::Overview, "getOverview", "server", "The federation executions with the time, the load and what holds back each federate, in one answer.", &[], None, Answer::Data("Overview")),
    route!(POST "/v1/page/ticket", R, Op::PageTicket, "createPageTicket", "page", "A ticket to sign in to the administration page with the role of the caller: good once, for a minute.", &[], None, Answer::Data("PageTicket")),
    route!(POST "/v1/page/token", None, Op::PageToken, "createPageToken", "page", "Exchange a ticket for a token of the administration page.", &[], Some("PageTokenRequest"), Answer::Data("PageToken")),
    route!(DELETE "/v1/page/token", R, Op::EndPageToken, "endPageToken", "page", "Sign out: end the token of the administration page that the request presents.", &[], None, Answer::Data("PageTokenEnded")),
    route!(GET "/v1/server", R, Op::Server, "getServer", "server", "The server: name, version, listeners, counts and totals.", &[], None, Answer::Data("Server")),
    route!(GET "/v1/server/settings", R, Op::Settings, "getSettings", "server", "Every effective setting with its source; secrets redacted.", &[], None, Answer::Data("Settings")),
    route!(GET "/v1/server/environment", R, Op::Environment, "getEnvironment", "server", "Host, process and build; never the environment variables.", &[], None, Answer::Data("Environment")),
    route!(PUT "/v1/server/log", A, Op::SetLog, "setLogFilter", "server", "Change the log filter of the process (RUST_LOG syntax) until it ends.", &[], Some("LogFilter"), Answer::Data("LogFilter")),
    route!(GET "/v1/server/authorization", R, Op::Authorization, "getAuthorization", "server", "Authorization state and the federations with a password of their own.", &[], None, Answer::Data("Authorization")),
    route!(GET "/v1/server/dump", A, Op::Dump, "getDump", "server", "The whole inspection view in one document, for diagnosis.", &[], None, Answer::Data("Dump")),
    route!(POST "/v1/server/shutdown", A, Op::Shutdown, "shutdown", "server", "Stop the server the way SIGTERM does, after an optional grace period.", &[], Some("ShutdownRequest"), Answer::Accepted("ShuttingDown")),
    route!(GET "/v1/events", R, Op::Events, "listEvents", "events", "The events kept in memory, newest first.", &EVENTS_PARAMS, None, Answer::List("Event")),
    route!(GET "/v1/events/stream", R, Op::EventStream, "streamEvents", "events", "The events, live.", &EVENT_STREAM_PARAMS, None, Answer::Stream("Event")),
    route!(GET "/v1/events/{seq}", R, Op::Event, "getEvent", "events", "One event, while it is kept.", &[], None, Answer::Data("Event")),
    route!(GET "/v1/sessions", R, Op::Sessions, "listSessions", "sessions", "The Federate Protocol sessions.", &[query("host", "string", "Sessions of this client address."), query("federation", "string", "Sessions joined to this federation execution."), PAGE[0], PAGE[1]], None, Answer::List("Session")),
    route!(GET "/v1/sessions/{id}", R, Op::Session, "getSession", "sessions", "One session, with its counters, queue and configuration.", &[], None, Answer::Data("SessionDetail")),
    route!(DELETE "/v1/sessions/{id}", A, Op::CloseSession, "closeSession", "sessions", "End a session as RTI_TIMEOUT_PURGE would; a joined federate is lost.", &[], None, Answer::Data("Closed")),
    route!(GET "/v1/federations", R, Op::Federations, "listFederations", "federations", "The federation executions.", &PAGE, None, Answer::List("FederationSummary")),
    route!(GET "/v1/federations/{federation}", R, Op::Federation, "getFederation", "federations", "One federation execution.", &[], None, Answer::Data("Federation")),
    route!(DELETE "/v1/federations/{federation}", A, Op::Destroy, "destroyFederation", "federations", "Destroy Federation Execution (4.6); with force, resign every federate first.", &[query("force", "boolean", "Resign the joined federates first."), query("resign_action", "string", "The resign action, mandatory with force."), query("created_at", "string", "The created_at of the federation execution that is meant: 409 when another one has its name by now.")], None, Answer::Data("Destroyed")),
    route!(GET "/v1/federations/{federation}/fom", R, Op::Fom, "getFom", "federations", "The merged FDD, as JSON or as the XML of HLAcurrentFDD.", &[query("format", "string", "xml for the FDD document.")], None, Answer::DataOrXml("Fom")),
    route!(GET "/v1/federations/{federation}/fom/modules", R, Op::FomModules, "listFomModules", "federations", "The FOM modules in merge order.", &PAGE, None, Answer::List("Module")),
    route!(GET "/v1/federations/{federation}/fom/modules/{index}", R, Op::FomModule, "getFomModule", "federations", "One FOM module as received.", &[], None, Answer::Xml),
    route!(GET "/v1/federations/{federation}/time", R, Op::Time, "getTime", "federations", "One time row per joined federate, in handle order.", &PAGE, None, Answer::List("TimeRow")),
    route!(GET "/v1/federations/{federation}/sync-points", R, Op::SyncPoints, "listSyncPoints", "federations", "The synchronization points.", &PAGE, None, Answer::List("SyncPoint")),
    route!(GET "/v1/federations/{federation}/objects", R, Op::Objects, "listObjects", "federations", "The object instances.", &[query("class", "string", "Class handle or qualified name; subclasses included."), query("registered_by", "string", "A federate handle, or rti for the instances of the MOM."), PAGE[0], PAGE[1]], None, Answer::List("ObjectSummary")),
    route!(GET "/v1/federations/{federation}/objects/{object}", R, Op::Object, "getObject", "federations", "One object instance, with attributes, owners and last values.", &[], None, Answer::Data("ObjectDetail")),
    route!(GET "/v1/federations/{federation}/lost-federates", R, Op::LostFederates, "listLostFederates", "federations", "The federates lost, at most 1000 per federation execution.", &PAGE, None, Answer::List("LostFederate")),
    route!(POST "/v1/federations/{federation}/diagnose-join", R, Op::DiagnoseJoin, "diagnoseJoin", "federations", "Why joins may be refused or slow.", &[], None, Answer::Data("DiagnoseJoin")),
    route!(GET "/v1/federations/{federation}/traffic/stream", R, Op::TrafficStream, "streamTraffic", "federations", "Updates, interactions, registrations and deletions, live.", &TRAFFIC_PARAMS, None, Answer::Stream("TrafficRecord")),
    route!(GET "/v1/federations/{federation}/federates", R, Op::Federates, "listFederates", "federates", "The joined federates.", &PAGE, None, Answer::List("FederateSummary")),
    route!(GET "/v1/federations/{federation}/federates/{federate}", R, Op::Federate, "getFederate", "federates", "One federate: counters, time, switches, save and sync states.", &[], None, Answer::Data("FederateDetail")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/declarations", R, Op::Declarations, "getDeclarations", "federates", "Publications and subscriptions.", &[query("scope", "string", "user, mom or all (default all).")], None, Answer::Data("Declarations")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/ddm", R, Op::Ddm, "getDdm", "federates", "Regions, subscriptions with regions and update associations.", &[], None, Answer::Data("Ddm")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/known-objects", R, Op::KnownObjects, "listKnownObjects", "federates", "The object instances the federate knows.", &PAGE, None, Answer::List("KnownObject")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/performance", R, Op::Performance, "getPerformance", "federates", "Rates, response times and queues over 1, 10 and 60 seconds.", &[], None, Answer::Data("Performance")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/exceptions", R, Op::Exceptions, "listExceptions", "federates", "The last 100 exceptions raised to the calls of the federate.", &PAGE, None, Answer::List("RaisedException")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/trace", R, Op::GetTrace, "getTrace", "federates", "The trace configuration of the federate.", &[], None, Answer::Data("TraceConfig")),
    route!(PUT "/v1/federations/{federation}/federates/{federate}/trace", A, Op::PutTrace, "setTrace", "federates", "Change the trace configuration of the federate.", &[], Some("TraceConfigRequest"), Answer::Data("TraceConfig")),
    route!(GET "/v1/federations/{federation}/federates/{federate}/trace/stream", R, Op::TraceStream, "streamTrace", "federates", "The calls and callbacks of the federate, live.", &STREAM_ONLY, None, Answer::Stream("TraceRecord")),
    route!(POST "/v1/federations/{federation}/federates/{federate}/resign", A, Op::Resign, "resignFederate", "federates", "Resign Federation Execution (4.12) on behalf of the federate.", &[], Some("ResignRequest"), Answer::Data("Resigned")),
    route!(GET "/v1/trace-rules", R, Op::TraceRules, "listTraceRules", "federates", "The federates that are traced from their join on.", &PAGE, None, Answer::List("TraceRule")),
    route!(POST "/v1/trace-rules", A, Op::AddTraceRule, "addTraceRule", "federates", "Trace federates from their join on, now and each time they join again.", &[], Some("TraceRuleRequest"), Answer::Data("TraceRule")),
    route!(DELETE "/v1/trace-rules/{rule}", A, Op::RemoveTraceRule, "removeTraceRule", "federates", "Remove a trace rule; the federates it traces go on being traced.", &[], None, Answer::Data("TraceRuleRemoved")),
    route!(GET "/v1/openapi.json", R, Op::OpenApi, "getOpenApi", "server", "This document.", &[], None, Answer::Plain("OpenApi")),
];

/// The router of the API: every operation of [`ROUTES`] behind the checks of [`guard`] and of its role,
/// and the page, when the settings have it.
pub(crate) fn router(state: Arc<AdminState>) -> Router {
    let mut paths: BTreeMap<&'static str, MethodRouter<Arc<AdminState>>> = BTreeMap::new();
    for route in ROUTES {
        let filter = MethodFilter::try_from(route.method.clone()).unwrap_or(MethodFilter::GET);
        let handler = method_router(route, filter);
        let handler = match route.role {
            Some(role) => {
                let state = Arc::clone(&state);
                handler.route_layer(middleware::from_fn(move |request: Request, next: Next| {
                    needs(Arc::clone(&state), role, request, next)
                }))
            }
            None => handler,
        };
        let entry = paths.remove(route.path).map_or(handler.clone(), |existing| existing.merge(handler));
        paths.insert(route.path, entry);
    }
    let mut router = Router::new();
    for (path, handler) in paths {
        router = router.route(path, handler);
    }
    if state.settings.admin.page {
        router = page::serve(router);
    }
    router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(Arc::clone(&state), guard))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .with_state(state)
}

fn method_router(route: &Route, filter: MethodFilter) -> MethodRouter<Arc<AdminState>> {
    match route.op {
        Op::Health => on(filter, health),
        Op::Server => on(filter, server),
        Op::Settings => on(filter, settings),
        Op::Environment => on(filter, environment),
        Op::SetLog => on(filter, set_log),
        Op::Shutdown => on(filter, shutdown),
        Op::Events => on(filter, events),
        Op::Event => on(filter, event),
        Op::EventStream => on(filter, event_stream),
        Op::OpenApi => on(filter, openapi),
        Op::Caller => on(filter, caller),
        Op::Overview => on(filter, overview::overview),
        Op::PageTicket => on(filter, page_ticket),
        Op::PageToken => on(filter, page_token),
        Op::EndPageToken => on(filter, end_page_token),
        Op::Federations => on(filter, engine::federations),
        Op::Federation => on(filter, engine::federation),
        Op::Fom => on(filter, engine::fom),
        Op::FomModules => on(filter, engine::modules),
        Op::FomModule => on(filter, engine::module),
        Op::Time => on(filter, engine::time_rows),
        Op::SyncPoints => on(filter, engine::sync_points),
        Op::Objects => on(filter, engine::objects),
        Op::Object => on(filter, engine::object),
        Op::LostFederates => on(filter, engine::lost_federates),
        Op::Federates => on(filter, engine::federates),
        Op::Federate => on(filter, engine::federate),
        Op::Declarations => on(filter, engine::declarations),
        Op::Ddm => on(filter, engine::ddm),
        Op::KnownObjects => on(filter, engine::known_objects),
        Op::Sessions => on(filter, sessions::list),
        Op::Session => on(filter, sessions::show),
        Op::CloseSession => on(filter, sessions::close),
        Op::Dump => on(filter, sessions::dump),
        Op::Performance => on(filter, engine::performance),
        Op::Exceptions => on(filter, engine::exceptions),
        Op::GetTrace => on(filter, trace::get_trace),
        Op::PutTrace => on(filter, trace::put_trace),
        Op::TraceStream => on(filter, trace::trace_stream),
        Op::TraceRules => on(filter, trace_rules::list),
        Op::AddTraceRule => on(filter, trace_rules::add),
        Op::RemoveTraceRule => on(filter, trace_rules::remove),
        Op::TrafficStream => on(filter, trace::traffic_stream),
        Op::Resign => on(filter, actions::resign),
        Op::Destroy => on(filter, actions::destroy),
        Op::Authorization => on(filter, diagnosis::authorization),
        Op::DiagnoseJoin => on(filter, diagnosis::diagnose_join),
    }
}

/// The checks of every request, in this order: the rate limit of the client address, the host it asks
/// for, the browser origin (and the CORS preflight), the token. The [`Caller`] is then in the extensions
/// of the request.
async fn guard(
    State(state): State<Arc<AdminState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let kind = Kind::of(is_for_page(request.method(), request.uri().path()), request.headers());
    if let Err(error) = state.access.admit(peer.ip(), kind, Instant::now()) {
        return error.into_response();
    }
    let asked = asked_host(request.uri(), request.headers());
    let checked = state
        .access
        .check_host(asked.as_deref())
        .and_then(|()| state.access.origin(request.headers(), asked.as_deref()));
    let origin = match checked {
        Ok(origin) => origin,
        Err(error) => {
            state.refusals.note(peer.ip(), Refusal::new(&error, &request, asked.as_deref()));
            return error.into_response();
        }
    };
    if let Some(origin) = &origin
        && request.method() == Method::OPTIONS
        && request.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        return preflight(origin.clone());
    }
    let mut response = if is_open(request.method(), request.uri().path()) {
        next.run(request).await
    } else {
        match state.access.authenticate(request.headers(), peer.ip(), Instant::now()) {
            Ok(caller) => {
                request.extensions_mut().insert(caller);
                next.run(request).await
            }
            Err(error) => {
                state.refusals.note(peer.ip(), Refusal::new(&error, &request, asked.as_deref()));
                error.into_response()
            }
        }
    };
    response = coded(response).await;
    if let Some(origin) = origin {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

/// Whether a request is what the administration page is made of, or signs in to it.
fn is_for_page(method: &Method, path: &str) -> bool {
    page::is_part(path)
        || ROUTES
            .iter()
            .any(|route| route.op == Op::PageToken && route.method == *method && route.path == path)
}

/// Whether a request needs no token: it is for the path of an operation of [`ROUTES`] without role, and
/// not for another operation there; or for a file of the page (which is not found, for anybody, when the
/// settings do without the page).
fn is_open(method: &Method, path: &str) -> bool {
    let mut here = ROUTES.iter().filter(|route| route.path == path);
    let operation = here.clone().find(|route| route.method == *method);
    page::is_part(path)
        || operation.map_or_else(|| here.any(|route| route.role.is_none()), |route| route.role.is_none())
}

/// An error the framework answered by itself, in plain text (a body above [`MAX_BODY`], a path that is
/// not UTF-8), made an `ErrorBody` like every other error of the API.
async fn coded(response: Response) -> Response {
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let status = response.status();
    if json || !(status.is_client_error() || status.is_server_error()) {
        return response;
    }
    let text = axum::body::to_bytes(response.into_body(), 4096).await.unwrap_or_default();
    let text = api::printable(String::from_utf8_lossy(&text).trim());
    let error = match status {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(
            status,
            "payload_too_large",
            format!("the body is larger than the {} KiB the API takes", MAX_BODY / 1024),
        ),
        StatusCode::BAD_REQUEST => {
            ApiError::bad_request(if text.is_empty() { "the request is not valid".into() } else { text })
        }
        _ if status.is_client_error() => ApiError::new(status, "bad_request", text),
        _ => ApiError::internal(text),
    };
    error.into_response()
}

/// The answer to the CORS preflight of an allowed origin.
fn preflight(origin: HeaderValue) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, PUT, POST, DELETE"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, accept, last-event-id"),
    );
    headers.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    response
}

async fn needs(state: Arc<AdminState>, role: Role, request: Request, next: Next) -> Response {
    match request.extensions().get::<Caller>().copied() {
        Some(caller) => match require(caller.role, role) {
            Ok(()) => next.run(request).await,
            Err(error) => {
                state.refusals.note(caller.address, Refusal::new(&error, &request, None));
                error.into_response()
            }
        },
        None => ApiError::internal("the request was not authenticated").into_response(),
    }
}

async fn not_found() -> ApiError {
    ApiError::not_found("not_found", "no such path").with_hint("GET /v1/openapi.json lists every operation")
}

async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed()
}

async fn health() -> Response {
    plain_json(&serde_json::to_value(v1::Health { status: "ok".to_owned() }).unwrap_or_default())
}

/// A role as the schema names it.
fn role_message(role: Role) -> i32 {
    match role {
        Role::Reader => v1::caller::Role::Reader,
        Role::Admin => v1::caller::Role::Admin,
    }
    .into()
}

async fn caller(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    Ok(envelope(state.stamp(), v1::Caller { role: role_message(caller.role) }))
}

/// The error of a server whose settings do without the page.
fn no_page() -> ApiError {
    ApiError::not_found("not_found", "this server has no administration page")
        .with_hint("page = true in the [admin] table of the RID")
}

async fn page_ticket(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    if !state.settings.admin.page {
        return Err(no_page());
    }
    let ticket = state
        .access
        .sign_in
        .ticket(caller.role, caller.page, Instant::now())
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthenticated("the token is not valid any more"))?;
    let expires_at = api::rfc3339(SystemTime::now() + ticket.life);
    Ok(envelope(state.stamp(), v1::PageTicket { ticket: ticket.text, expires_at }))
}

async fn page_token(
    State(state): State<Arc<AdminState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    if !state.settings.admin.page {
        return Err(no_page());
    }
    let request: v1::PageTokenRequest =
        json_body(&body)?.ok_or_else(|| ApiError::bad_request("the body must be {\"ticket\": \"...\"}"))?;
    let exchange =
        state.access.sign_in.exchange(&request.ticket, Instant::now()).map_err(ApiError::internal)?;
    let (message, hint, reason) = match exchange {
        Exchange::Token(token) => {
            let expires_at = api::rfc3339(SystemTime::now() + token.life);
            let data = v1::PageToken { token: token.text, role: role_message(token.role), expires_at };
            return Ok(envelope(state.stamp(), data));
        }
        Exchange::Unknown => {
            ("the ticket is not valid: it is good once, for a minute", "ask for another ticket", None)
        }
        Exchange::Reused => (
            "the ticket has been used already: the access it gave is withdrawn",
            "sign in again; if you opened the page only once, someone else on this host may have taken the \
             ticket first",
            Some(TICKET_REUSED),
        ),
    };
    let error = ApiError::unauthenticated(message).with_hint(hint).with_command("microrti-cli page");
    state.refusals.note(peer.ip(), Refusal::of(reason.unwrap_or(error.code), "POST", "/v1/page/token"));
    Err(error)
}

async fn end_page_token(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    if let Some(page) = caller.page {
        state.access.sign_in.end(page);
    }
    Ok(envelope(state.stamp(), v1::PageTokenEnded { ended: caller.page.is_some() }))
}

async fn server(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (status, stamp) = state.status();
    let settings = &state.settings;
    let data = v1::Server {
        name: settings.name.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: option_env!("MICRORTI_COMMIT").map(str::to_owned),
        started_at: api::rfc3339(state.started_at),
        uptime_seconds: state.started.elapsed().as_secs_f64(),
        listeners: state.listeners.iter().map(super::Endpoint::message).collect(),
        authorization: Some(v1::ServerAuthorization {
            enabled: settings.engine.authorization.enabled,
            authorizer: settings.engine.authorization.authorizer.clone(),
        }),
        counts: Some(overview::counts(&status)),
        totals: Some(v1::ServerTotals {
            sessions_opened: status.sessions_opened,
            sessions_lost: status.sessions_lost,
            calls: status.calls,
            callbacks: status.callbacks,
        }),
        log_level: state.log_filter().0,
        license: env!("CARGO_PKG_LICENSE").to_owned(),
    };
    Ok(envelope(stamp, data))
}

async fn settings(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let stamp = state.stamp();
    let (filter, changed) = state.log_filter();
    let data = v1::Settings {
        rid_file: state.settings.provenance.rid_file().map(|file| file.display().to_string()),
        settings: super::settings_view::rows(&state.settings, &filter, changed),
    };
    Ok(envelope(stamp, data))
}

async fn environment(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let stamp = state.stamp();
    let addresses: Vec<_> = state.bound.iter().map(SocketAddr::ip).collect();
    // The host is asked outside the runtime threads: it reads files.
    let report = tokio::task::spawn_blocking(move || environment::report(&addresses))
        .await
        .map_err(|_| ApiError::internal("the environment could not be read"))?;
    Ok(envelope(stamp, report))
}

/// Reads a body as ProtoJSON of the message `T`; an empty body is `None`.
fn json_body<T: serde::de::DeserializeOwned + Default>(body: &Bytes) -> Result<Option<T>, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    api::read_body(body).map(Some)
}

async fn set_log(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let request: v1::LogFilter =
        json_body(&body)?.ok_or_else(|| ApiError::bad_request("the body must be {\"filter\": \"...\"}"))?;
    let filter = request.filter.trim();
    if filter.is_empty() || filter.len() > MAX_FILTER_LENGTH {
        return Err(ApiError::invalid_parameter(
            "filter",
            format!("give 1 to {MAX_FILTER_LENGTH} characters"),
        ));
    }
    let control = state.controls.log_control().ok_or_else(|| {
        ApiError::not_implemented("this server has no log filter that can be changed")
            .with_hint("the application that embeds the server gives none (RunningServer::set_log_control)")
    })?;
    control.set_filter(filter).map_err(|error| {
        ApiError::invalid_parameter("filter", error).with_hint(
            "the syntax of RUST_LOG: a level (info), or targets with levels (microrti_fedpro=debug,info)",
        )
    })?;
    let current = control.filter();
    state.mark_log_changed();
    state.events.record(
        EventDraft::new(EventKind::LogFilterChanged, format!("the log filter is now {current}"))
            .detail("filter", current.clone()),
    );
    state.record_action("set_log_filter", "server", caller, ActionSubject::default(), None);
    Ok(envelope(state.stamp(), v1::LogFilter { filter: current }))
}

async fn shutdown(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let request: Option<v1::ShutdownRequest> = json_body(&body)?;
    let grace = request.and_then(|body| body.grace_seconds).unwrap_or(0.0);
    if !grace.is_finite() || !(0.0..=MAX_GRACE_SECONDS).contains(&grace) {
        return Err(ApiError::invalid_parameter(
            "grace_seconds",
            format!("give a number of seconds from 0 to {MAX_GRACE_SECONDS}"),
        ));
    }
    let Some(stop) = state.controls.stop_handler() else {
        return Err(ApiError::not_implemented("this server cannot be stopped through the API").with_hint(
            "the application that embeds the server takes no stop request (RunningServer::on_stop_request)",
        ));
    };
    state.record_action(
        "shutdown",
        "server",
        caller,
        ActionSubject::default(),
        Some(json!({ "grace_seconds": grace })),
    );
    stop(Duration::from_secs_f64(grace));
    Ok(enveloped(StatusCode::ACCEPTED, state.stamp(), v1::ShuttingDown { shutting_down: true }))
}

const EVENT_FILTER_NAMES: [&str; 7] = ["since", "level", "kind", "federation", "federate", "session", "host"];

fn event_filter(params: &Params) -> Result<EventFilter, ApiError> {
    let level = params
        .get("level")?
        .map(|text| {
            Level::parse(text).ok_or_else(|| ApiError::invalid_parameter("level", "info, warn or error"))
        })
        .transpose()?;
    let kinds = params
        .all("kind")
        .into_iter()
        .map(|text| {
            EventKind::parse(text).ok_or_else(|| {
                let known: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
                ApiError::invalid_parameter(
                    "kind",
                    format!("`{}` is not a kind ({})", api::printable(text), known.join(", ")),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let federate = params
        .u64("federate")?
        .map(|handle| {
            u32::try_from(handle)
                .map_err(|_| ApiError::invalid_parameter("federate", "not a federate handle"))
        })
        .transpose()?;
    Ok(EventFilter {
        since: params.u64("since")?,
        level,
        kinds,
        federation: params.get("federation")?.map(crate::text::clipped_name),
        federation_shown: params
            .get("federation")?
            .filter(|name| name.len() <= crate::text::LONGEST && crate::text::is_marked(name))
            .map(str::to_owned),
        federate,
        session: params.get("session")?.map(session_id).transpose()?,
        host: params.get("host")?.map(str::to_owned),
    })
}

/// A session id as paths and filters give it: 1 to 16 hexadecimal digits, made the 16 lowercase digits of
/// the API.
pub(crate) fn session_id(text: &str) -> Result<String, ApiError> {
    PublicSession::parse(text).map(|session| session.to_string()).ok_or_else(|| {
        ApiError::invalid_parameter(
            "session",
            format!("`{}` is not a session id (16 hexadecimal digits)", api::printable(text)),
        )
    })
}

async fn events(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    let mut known = EVENT_FILTER_NAMES.to_vec();
    known.extend(["limit", "cursor"]);
    params.allow(&known)?;
    let filter = event_filter(&params)?;
    let limit = params.limit()?;
    let before = parse_cursor(&params)?;
    let stamp = state.stamp();
    let kept = state.events.kept();
    // Filtered outside the lock of the log.
    let matching: Vec<_> = kept.iter().rev().filter(|record| filter.matches(record)).collect();
    let total = matching.len();
    let mut page: Vec<_> = matching
        .into_iter()
        .filter(|record| before.is_none_or(|before| record.seq < before))
        .take(limit + 1)
        .collect();
    let next_cursor = if page.len() > limit {
        page.truncate(limit);
        page.last().map(|record| cursor_after(record.seq))
    } else {
        None
    };
    let items: Vec<v1::Event> = page.iter().map(|record| record.message()).collect();
    Ok(envelope(stamp, Page { items, next_cursor, total }))
}

async fn event(
    State(state): State<Arc<AdminState>>,
    path: RawPathParams,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let text = path.iter().find(|(name, _)| *name == "seq").map(|(_, value)| value).unwrap_or_default();
    let seq: u64 = text.parse().map_err(|_| {
        ApiError::invalid_parameter("seq", format!("`{}` is not a sequence number", api::printable(text)))
    })?;
    let stamp = state.stamp();
    match state.events.get(seq) {
        Some(record) => Ok(envelope(stamp, &*record)),
        None => Err(ApiError::not_found("event_not_found", format!("no event {seq} is kept")).with_hint(
            "the log keeps the last event_log_capacity events; with event_log_directory, older ones are in its files",
        )),
    }
}

async fn event_stream(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    let mut known = EVENT_FILTER_NAMES.to_vec();
    known.extend(["max_seconds", "max_records"]);
    params.allow(&known)?;
    let mut filter = event_filter(&params)?;
    let since = stream::since(&params, &headers)?;
    // The starting point is the subscription's; the filter keeps the rest.
    filter.since = None;
    let limits = Limits::from_params(&params)?;
    let subscription = state.events.subscribe(since);
    Ok(stream::respond(
        subscription,
        stream::serialized(move |record| filter.matches(record)),
        Format::of(&headers),
        limits,
        state.stream_end(caller),
    ))
}

async fn openapi(RawQuery(query): RawQuery) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    Ok(plain_json(&openapi::document()))
}
