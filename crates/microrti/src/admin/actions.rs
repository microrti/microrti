//! The actions of the administrator on federation executions (docs/ADMIN-API.md, 3.4 and 3.5): resign a
//! federate (Resign Federation Execution, 4.12, on its behalf) and destroy a federation execution (Destroy
//! Federation Execution, 4.6, after resigning every federate with `force`). Each is recorded as an
//! `admin_action` event; the resignations as `federate_resigned` with `by_admin`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use microrti_engine::AdminError;
use microrti_engine::admin::{ResignAction, resign_action_from_name};
use serde::Deserialize;
use serde_json::json;

use super::access::Role;
use super::api::{self, ApiError, Params, envelope};
use super::engine::{Args, read};
use super::events::{EventDraft, EventKind};
use super::{ActionSubject, AdminState};

const RESIGN_ACTIONS: &str = "unconditionally_divest_attributes, delete_objects, cancel_pending_ownership_acquisitions, \
                              delete_objects_then_divest, cancel_then_delete_then_divest, no_action";

fn resign_action(name: &str) -> Result<ResignAction, ApiError> {
    resign_action_from_name(name).ok_or_else(|| {
        ApiError::invalid_parameter(
            "resign_action",
            format!("`{}` is not a resign action ({RESIGN_ACTIONS})", api::printable(name)),
        )
    })
}

/// The error of an action, by the code the engine gives it.
fn admin_error(error: &AdminError) -> ApiError {
    let message = error.to_string();
    let code = error.code();
    let status = match code {
        "federation_not_found" | "federate_not_found" => StatusCode::NOT_FOUND,
        "internal" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    };
    let error = ApiError::new(status, code, message);
    match code {
        "federates_currently_joined" => error.with_hint(
            "resign them first, or destroy with force=true&resign_action=<action> (microrti-cli federation destroy F \
             --force --resign-action A)",
        ),
        "conflict" => error.with_hint("choose a resign action that settles what the federate owns or acquires"),
        _ => error,
    }
}

pub(crate) async fn resign(
    State(state): State<Arc<AdminState>>,
    Extension(role): Extension<Role>,
    args: Args,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        resign_action: String,
    }
    Params::parse(query.as_deref())?.allow(&[])?;
    let request: Body = serde_json::from_slice(&body).map_err(|error| {
        ApiError::bad_request(format!("the body must be {{\"resign_action\": \"...\"}}: {error}"))
    })?;
    let action = resign_action(&request.resign_action)?;
    let federation = args.federation();
    let federate = args.federate()?.0;
    // Who the federate is, read before it goes, for the event.
    let lookup = federation.clone();
    let (book, _) = read(&state, move |_, books| books.of_federate(&lookup, federate)).await?;
    let subject =
        book.as_ref().map_or_else(|| ActionSubject::federation(&federation), ActionSubject::session);
    let service = Arc::clone(&state.service);
    let target = federation.clone();
    tokio::task::spawn_blocking(move || service.admin_resign(&target, federate, action))
        .await
        .map_err(|_| ApiError::internal("the federate could not be resigned"))?
        .map_err(|error| admin_error(&error))?;
    let extra = json!({ "resign_action": request.resign_action });
    state.record_action("resign", &format!("{federation}/{federate}"), role, subject, Some(extra));
    Ok(envelope(state.stamp(), json!({ "resigned": true })))
}

pub(crate) async fn destroy(
    State(state): State<Arc<AdminState>>,
    Extension(role): Extension<Role>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["force", "resign_action"])?;
    let force = match params.get("force")? {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => {
            return Err(ApiError::invalid_parameter(
                "force",
                format!("`{}`: true or false", api::printable(other)),
            ));
        }
    };
    let action = match (force, params.get("resign_action")?) {
        (true, Some(name)) => Some(resign_action(name)?),
        (true, None) => {
            return Err(ApiError::invalid_parameter(
                "resign_action",
                format!("mandatory with force=true ({RESIGN_ACTIONS})"),
            ));
        }
        (false, Some(_)) => return Err(ApiError::invalid_parameter("resign_action", "only with force=true")),
        (false, None) => None,
    };
    let federation = args.federation();
    let service = Arc::clone(&state.service);
    let target = federation.clone();
    let resigned = tokio::task::spawn_blocking(move || service.admin_destroy(&target, action))
        .await
        .map_err(|_| ApiError::internal("the federation execution could not be destroyed"))?
        .map_err(|error| admin_error(&error))?;
    let mut destroyed = EventDraft::new(
        EventKind::FederationDestroyed,
        format!("federation execution {federation} destroyed by the administrator"),
    )
    .detail("by_admin", true);
    destroyed.federation = Some(federation.clone());
    state.events.record(destroyed);
    let extra =
        json!({ "force": force, "resign_action": params.get("resign_action")?, "resigned": resigned });
    let subject = ActionSubject::federation(&federation);
    state.record_action("destroy_federation", &federation, role, subject, Some(extra));
    Ok(envelope(state.stamp(), json!({ "destroyed": true, "resigned": resigned })))
}
