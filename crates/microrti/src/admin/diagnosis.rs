//! `GET /v1/server/authorization` and `POST /v1/federations/{f}/diagnose-join` (docs/ADMIN-API.md, 3.1 and
//! 3.4): what decides whether a federate can join, and what may hold a join back.

use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use serde_json::{Value, json};

use super::AdminState;
use super::api::{ApiError, Params, envelope};
use super::engine::{Args, read};
use super::events::{EventDraft, EventKind};

/// Exceptions of Join Federation Execution shown by the diagnosis.
const RECENT_JOIN_EXCEPTIONS: usize = 10;

pub(crate) async fn authorization(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (view, stamp) = read(&state, |rti, _| rti.inspect_authorization()).await?;
    Ok(envelope(stamp, view))
}

pub(crate) async fn diagnose_join(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let federation = args.federation();
    let lookup = federation.clone();
    let ((view, authorization, readings), stamp) = read(&state, move |rti, books| {
        (rti.inspect_federation(&lookup), rti.inspect_authorization(), books.readings())
    })
    .await?;
    let mut findings: Vec<String> = Vec::new();
    let exists = view.is_some();
    if !exists {
        findings.push(format!(
            "the federation execution {federation} does not exist: a join raises FederationExecutionDoesNotExist"
        ));
    }
    let save = view.as_ref().and_then(|view| view.save.in_progress.clone());
    if let Some(save) = &save {
        findings
            .push(format!("the federation save {} is in progress: a join raises SaveInProgress", save.label));
    }
    let restore = view.as_ref().and_then(|view| view.restore.in_progress.clone());
    if let Some(restore) = &restore {
        findings.push(format!(
            "the federation restore {} is in progress: a join raises RestoreInProgress",
            restore.label
        ));
    }
    let own_password = authorization.federations_with_own_password.contains(&federation);
    if authorization.enabled {
        findings.push(if own_password {
            format!("authorization is required: {federation} has a password of its own")
        } else {
            "authorization is required: the global password applies".to_owned()
        });
    }
    let reading: Vec<Value> = readings
        .iter()
        .filter(|(_, book)| book.federation.as_deref() == Some(federation.as_str()))
        .map(|(session, book)| {
            json!({
                "session": session.to_string(),
                "service": crate::service::api_service_name(book.service),
                "urls": book.urls,
                "elapsed_seconds": super::performance::rounded(book.started.elapsed().as_secs_f64(), 3),
            })
        })
        .collect();
    if !reading.is_empty() {
        findings.push(format!(
            "{} call(s) are reading FOM modules named by URL for {federation}; they hold no lock, but each waits for \
             its downloads (fom_url_timeout)",
            reading.len()
        ));
    }
    let readers_elsewhere = readings.len() - reading.len();
    let recent: Vec<Value> = state
        .events
        .kept()
        .iter()
        .rev()
        .filter(|record| {
            record.draft.kind == EventKind::ServiceException
                && record.draft.federation.as_deref() == Some(federation.as_str())
                && record.draft.details.get("service").and_then(Value::as_str)
                    == Some("JoinFederationExecution")
        })
        .take(RECENT_JOIN_EXCEPTIONS)
        .filter_map(|record| serde_json::to_value(&**record).ok())
        .collect();
    if let Some(last) = recent.first() {
        findings.push(format!(
            "the last join refused raised {}: {}",
            last["details"]["exception"].as_str().unwrap_or_default(),
            last["hint"].as_str().unwrap_or("see its message")
        ));
    }
    let report = json!({
        "federation": federation,
        "federation_exists": exists,
        "joined_federates": view.as_ref().map(|view| view.federates.len()),
        "save_in_progress": save,
        "restore_in_progress": restore,
        "authorization": {
            "enabled": authorization.enabled,
            "authorizer": authorization.authorizer,
            "federation_has_own_password": own_password,
        },
        "reading_fom_urls": reading,
        "calls_reading_fom_urls_elsewhere": readers_elsewhere,
        "recent_join_exceptions": recent,
        "findings": findings,
    });
    let mut event = EventDraft::new(EventKind::DiagnosticReport, format!("join diagnosis of {federation}"))
        .detail("report", report.clone());
    event.federation = Some(federation);
    state.events.record(event);
    Ok(envelope(stamp, json!({ "report": report })))
}
