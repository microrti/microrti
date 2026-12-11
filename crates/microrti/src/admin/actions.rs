//! The actions of the administrator on federation executions (docs/ADMIN-API.md, 3.4 and 3.5): resign a
//! federate (Resign Federation Execution, 4.12, on its behalf) and destroy a federation execution (Destroy
//! Federation Execution, 4.6, after resigning every federate with `force`). Each is recorded as an
//! `admin_action` event; the resignations as `federate_resigned` with `by_admin`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use microrti_admin_proto::v1;
use microrti_engine::AdminError;
use microrti_engine::admin::{ResignAction, resign_action_from_name};
use serde_json::json;

use super::access::Caller;
use super::api::{self, ApiError, Params, envelope};
use super::engine::{Args, read};
use super::events::{EventDraft, EventKind};
use super::{ActionSubject, AdminState};
use crate::service::ActionError;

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

/// The error of an action, by the code the engine gives it; `another` when what it is about is not what
/// the caller meant.
fn action_error(error: &ActionError, another: impl FnOnce() -> ApiError) -> ApiError {
    match error {
        ActionError::Another => another(),
        ActionError::Refused(error) => admin_error(error),
    }
}

/// Another federate has the handle of the one that is meant.
pub(crate) fn another_federate(federate: u32, meant: &str) -> ApiError {
    let message = format!("federate {federate} is not `{}` any more: nothing is done", api::printable(meant));
    ApiError::new(StatusCode::CONFLICT, "conflict", message)
        .with_hint("the federate that is meant has left, and another one has its handle: look again")
}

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
        "federates_currently_joined" => error
            .with_hint("resign them first, or destroy with force=true&resign_action=<action>")
            .with_command("microrti-cli federation destroy F --yes --force --resign-action A"),
        "conflict" => {
            error.with_hint("choose a resign action that settles what the federate owns or acquires")
        }
        _ => error,
    }
}

pub(crate) async fn resign(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let request: v1::ResignRequest = api::read_body(&body).map_err(|error| {
        // An action the schema does not have is the likely mistake: name the ones it has.
        let named = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|body| {
            ["resign_action", "resignAction"]
                .iter()
                .find_map(|key| body.get(key).and_then(|value| value.as_str()).map(str::to_owned))
        });
        match named {
            Some(name) if resign_action_from_name(&name).is_none() => {
                resign_action(&name).err().unwrap_or(error)
            }
            _ => error,
        }
    })?;
    let name = v1::ResignAction::try_from(request.resign_action)
        .ok()
        .filter(|action| *action != v1::ResignAction::Unspecified)
        .map(|action| action.as_str_name())
        .ok_or_else(|| {
            ApiError::invalid_parameter("resign_action", format!("mandatory ({RESIGN_ACTIONS})"))
        })?;
    let action = resign_action(name)?;
    let federation = args.federation();
    let federate = args.federate()?.0;
    // Who the federate is, read before it goes, for the event.
    let lookup = federation.clone();
    let (book, _) = read(&state, move |_, books| books.of_federate(&lookup, federate)).await?;
    let subject =
        book.as_ref().map_or_else(|| ActionSubject::federation(&federation), ActionSubject::session);
    let service = Arc::clone(&state.service);
    let (target, meant) = (federation.clone(), request.federate_name.clone());
    tokio::task::spawn_blocking(move || service.admin_resign(&target, federate, meant.as_deref(), action))
        .await
        .map_err(|_| ApiError::internal("the federate could not be resigned"))?
        .map_err(|error| {
            let meant = request.federate_name.unwrap_or_default();
            action_error(&error, || another_federate(federate, &meant))
        })?;
    let extra = json!({ "resign_action": name });
    state.record_action("resign", &format!("{federation}/{federate}"), caller, subject, Some(extra));
    Ok(envelope(state.stamp(), v1::Resigned { resigned: true }))
}

pub(crate) async fn destroy(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["force", "resign_action", "created_at"])?;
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
    // As `GET /v1/federations/{federation}` gives it.
    let meant = params.get("created_at")?.map(str::to_owned);
    let is_meant = move |created_at| meant.as_ref().is_none_or(|meant| *meant == api::rfc3339(created_at));
    let resigned = tokio::task::spawn_blocking(move || service.admin_destroy(&target, is_meant, action))
        .await
        .map_err(|_| ApiError::internal("the federation execution could not be destroyed"))?
        .map_err(|error| {
            action_error(&error, || {
                let message = format!(
                    "`{}` is not the federation execution that is meant: nothing is done",
                    api::printable(&federation)
                );
                ApiError::new(StatusCode::CONFLICT, "conflict", message)
                    .with_hint("it was destroyed, and created again: look again")
            })
        })?;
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
    state.record_action("destroy_federation", &federation, caller, subject, Some(extra));
    Ok(envelope(state.stamp(), v1::Destroyed { destroyed: true, resigned }))
}
