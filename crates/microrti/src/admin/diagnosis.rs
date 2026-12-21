//! `GET /v1/server/authorization` and `POST /v1/federations/{f}/diagnose-join` (docs/ADMIN-API.md, 3.1 and
//! 3.4): what decides whether a federate can join, and what may hold a join back.

use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use microrti_admin_proto::v1;
use serde_json::Value;

use super::AdminState;
use super::api::{ApiError, Params, envelope};
use super::convert;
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
    Ok(envelope(stamp, convert::authorization(&view)))
}

pub(crate) async fn diagnose_join(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let federation = args.federation();
    let lookup = federation.clone();
    let ((view, book, authorization, readings), stamp) = read(&state, move |rti, books| {
        let (view, book) = (rti.inspect_federation(&lookup), books.federation(&lookup));
        (view, book, rti.inspect_authorization(), books.readings())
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
    let reading: Vec<v1::FomUrlReading> = readings
        .iter()
        .filter(|(_, book)| book.federation.as_deref() == Some(federation.as_str()))
        .map(|(session, book)| v1::FomUrlReading {
            session: session.to_string(),
            service: crate::service::api_service_name(book.service).to_owned(),
            urls: book.urls.clone(),
            elapsed_seconds: super::performance::rounded(book.started.elapsed().as_secs_f64(), 3),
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
    let recent: Vec<v1::Event> = state
        .events
        .kept()
        .iter()
        .rev()
        .filter(|record| {
            record.draft.kind == EventKind::ServiceException
                && record.draft.federation.as_deref() == Some(crate::text::clipped_name(&federation).as_str())
                && record.draft.details.get("service").and_then(Value::as_str)
                    == Some("JoinFederationExecution")
        })
        .take(RECENT_JOIN_EXCEPTIONS)
        .map(|record| record.message())
        .collect();
    if let Some(last) = recent.first() {
        let exception = match last.details.as_ref().and_then(|details| details.details.as_ref()) {
            Some(v1::event_details::Details::ServiceException(exception)) => exception.exception.clone(),
            _ => String::new(),
        };
        findings.push(format!(
            "the last join refused raised {exception}: {}",
            last.hint.as_deref().unwrap_or("see its message")
        ));
    }
    let report = v1::JoinReport {
        federation: federation.clone(),
        federation_exists: exists,
        joined_federates: view.as_ref().map(|view| convert::count(view.federates.len())),
        save_in_progress: save.as_ref().map(|save| convert::save_in_progress(save, book.as_ref())),
        restore_in_progress: restore
            .as_ref()
            .map(|restore| convert::restore_in_progress(restore, book.as_ref())),
        authorization: Some(v1::JoinAuthorization {
            enabled: authorization.enabled,
            authorizer: authorization.authorizer.clone(),
            federation_has_own_password: own_password,
        }),
        reading_fom_urls: reading,
        calls_reading_fom_urls_elsewhere: convert::count(readers_elsewhere),
        recent_join_exceptions: recent,
        findings,
    };
    let mut event = EventDraft::new(EventKind::DiagnosticReport, format!("join diagnosis of {federation}"))
        .detail("report", serde_json::to_value(&report).unwrap_or_default());
    event.federation = Some(federation);
    state.events.record(event);
    Ok(envelope(stamp, v1::DiagnoseJoin { report: Some(report) }))
}
