//! Dispatch of one `CallRequest`: common pre-checks, the handler of the service, the MOM hooks.
//!
//! The function `route` between the `@generated` markers is written by `tools/gen_engine_meta.py`.
//! Everything else in this file is hand-written and survives a new run of the generator.

use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;

use crate::conn::{ConnId, Connection, Membership};
use crate::federation::Federation;
use crate::handles::FederateHandle;
use crate::meta::{ServiceMeta, meta_of};
use crate::rti::Rti;
use crate::{mom, services};

/// What a handler works with: the whole RTI and the connection that invoked the service.
///
/// The accessors for the federation execution and the federate answer `FederateNotExecutionMember` when
/// the connection is not joined, so a handler can simply use `?`.
pub(crate) struct Ctx<'a> {
    /// The RTI: connection table, federation directory, authorization.
    pub(crate) rti: &'a mut Rti,
    conn: ConnId,
}

// The federation related accessors are the frame for the service groups that are not implemented yet.
#[allow(dead_code)]
impl<'a> Ctx<'a> {
    /// Context of a service invoked on `conn`.
    pub(crate) fn new(rti: &'a mut Rti, conn: ConnId) -> Self {
        Self { rti, conn }
    }

    /// Identifier of the calling connection.
    pub(crate) fn conn_id(&self) -> ConnId {
        self.conn
    }

    /// The calling connection.
    pub(crate) fn connection(&self) -> RtiResult<&Connection> {
        self.rti.connection(self.conn).ok_or_else(|| unknown_connection(self.conn))
    }

    /// The calling connection, mutable.
    pub(crate) fn connection_mut(&mut self) -> RtiResult<&mut Connection> {
        let conn = self.conn;
        self.rti.connection_mut(conn).ok_or_else(|| unknown_connection(conn))
    }

    /// Federation execution and federate handle of the caller; `FederateNotExecutionMember` if not joined.
    pub(crate) fn membership(&self) -> RtiResult<&Membership> {
        self.connection()?.membership().ok_or_else(|| {
            RtiError::new(
                ExceptionKind::FederateNotExecutionMember,
                "the federate is not joined to a federation execution",
            )
        })
    }

    /// Handle of the calling federate; `FederateNotExecutionMember` if not joined.
    pub(crate) fn federate_handle(&self) -> RtiResult<FederateHandle> {
        Ok(self.membership()?.federate)
    }

    /// Federation execution of the calling federate; `FederateNotExecutionMember` if not joined.
    pub(crate) fn federation(&self) -> RtiResult<&Federation> {
        let name = &self.membership()?.federation;
        self.rti.federation(name).ok_or_else(|| missing_federation(name))
    }

    /// Federation execution of the calling federate, mutable; `FederateNotExecutionMember` if not joined.
    pub(crate) fn federation_mut(&mut self) -> RtiResult<&mut Federation> {
        let name = self.membership()?.federation.clone();
        self.rti.federation_mut(&name).ok_or_else(|| missing_federation(&name))
    }

    /// Queues a callback for any connection. Only for the callbacks that do not belong to a federation
    /// execution (for example Report Federation Executions, 4.8): callbacks of a federation execution go
    /// through its delivery seam. A connection that is not connected never receives callbacks.
    pub(crate) fn emit(&mut self, conn: ConnId, callback: Callback) {
        self.rti.push_callback(conn, callback);
    }

    /// Queues a callback for the calling connection (see [`Ctx::emit`]).
    pub(crate) fn emit_to_caller(&mut self, callback: Callback) {
        self.rti.push_callback(self.conn, callback);
    }

    /// Authorization of Create / Destroy Federation Execution with the credentials given to Connect
    /// (4.1.7): `Unauthorized` when the authorization service refuses.
    pub(crate) fn authorize_federation_operation(&self, federation_name: &str) -> RtiResult<()> {
        self.rti.authorize_federation_operation(self.connection()?.credentials(), federation_name)
    }

    /// Authorization of Join Federation Execution with the credentials given to Connect (4.1.7):
    /// `Unauthorized` when the authorization service refuses.
    pub(crate) fn authorize_federate_operation(
        &self,
        federation_name: &str,
        federate_name: Option<&str>,
        federate_type: &str,
    ) -> RtiResult<()> {
        let credentials = self.connection()?.credentials();
        self.rti.authorize_federate_operation(credentials, federation_name, federate_name, federate_type)
    }
}

fn unknown_connection(conn: ConnId) -> RtiError {
    RtiError::internal(format!("unknown connection {conn}"))
}

fn missing_federation(name: &str) -> RtiError {
    RtiError::internal(format!("federation execution '{name}' of the joined federate does not exist"))
}

/// The facts about the caller that the common pre-checks need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CallerState {
    /// The Connect service has completed on the connection.
    pub(crate) connected: bool,
    /// The connection is joined to a federation execution.
    pub(crate) joined: bool,
    /// A federation save is in progress for the joined federate.
    pub(crate) save_in_progress: bool,
    /// A federation restore is in progress for the joined federate.
    pub(crate) restore_in_progress: bool,
}

impl CallerState {
    /// State of a connection; `None` for an unknown connection.
    pub(crate) fn of(rti: &Rti, conn: ConnId) -> Option<Self> {
        let connection = rti.connection(conn)?;
        let mut state = CallerState { connected: connection.is_connected(), ..CallerState::default() };
        if let Some(membership) = connection.membership() {
            state.joined = true;
            if let Some(federation) = rti.federation(&membership.federation) {
                state.save_in_progress = federation.save_in_progress(membership.federate);
                state.restore_in_progress = federation.restore_in_progress(membership.federate);
            }
        }
        Some(state)
    }
}

/// The checks that are the same for every service, driven by the service table.
///
/// The exception lists of the standard are in order of increasing precedence (1.6) and every list ends
/// with save in progress, restore in progress, not an execution member, not connected (when the service
/// has them). The checks therefore run in the opposite order, before any service specific check.
///
/// Save and restore are only checked for services that also require membership: for those the save or
/// restore concerns the federation execution of the caller. Join Federation Execution lists both without
/// requiring membership (they concern the federation execution to join), so its handler checks them.
pub(crate) fn precheck(meta: &ServiceMeta, state: CallerState) -> RtiResult<()> {
    let fail = |kind: ExceptionKind, why: &str| {
        Err(RtiError::new(kind, format!("{} ({}): {why}", meta.name, meta.clause)))
    };
    if meta.requires_connection && !state.connected {
        return fail(ExceptionKind::NotConnected, "the federate is not connected to the RTI");
    }
    if meta.requires_membership {
        if !state.joined {
            return fail(
                ExceptionKind::FederateNotExecutionMember,
                "the federate is not joined to a federation execution",
            );
        }
        if meta.fails_during_restore && state.restore_in_progress {
            return fail(ExceptionKind::RestoreInProgress, "a federation restore is in progress");
        }
        if meta.fails_during_save && state.save_in_progress {
            return fail(ExceptionKind::SaveInProgress, "a federation save is in progress");
        }
    }
    Ok(())
}

/// Executes one `CallRequest` message for `conn` and always produces a `CallResponse` message.
pub(crate) fn dispatch(
    rti: &mut Rti,
    conn: ConnId,
    request: microrti_proto::CallRequest,
) -> microrti_proto::CallResponse {
    let response = match request.call_request {
        Some(request) => dispatch_service(rti, conn, request),
        // An alternative this RTI does not know is dropped by the protobuf decoder and arrives empty too.
        None => {
            exception(RtiError::internal("empty or unknown CallRequest: no known service alternative is set"))
        }
    };
    microrti_proto::CallResponse { call_response: Some(response) }
}

pub(crate) fn dispatch_service(rti: &mut Rti, conn: ConnId, request: Req) -> Resp {
    let meta = meta_of(&request);
    let Some(state) = CallerState::of(rti, conn) else {
        return exception(unknown_connection(conn));
    };
    // MOM: three service interactions may be sent during a save or a restore (11.4.2).
    let state = mom::service::relax_precheck(rti, conn, &request, state);
    // The federation executions whose delivery seam the service can have used: the one the caller is
    // joined to before the service and the one it is joined to afterwards (they differ for Join and
    // Resign Federation Execution).
    let before = joined_federation(rti, conn);
    let mut ctx = Ctx::new(rti, conn);
    // The handler consumes the request: keep a copy only when MOM wants to report its arguments.
    let invoker = mom::before_service(&ctx);
    let reported = invoker.as_ref().is_some_and(mom::Invoker::wants_request).then(|| request.clone());
    let response = match precheck(meta, state) {
        Ok(()) => route(&mut ctx, request),
        Err(e) => exception(e),
    };
    let after = joined_federation(ctx.rti, conn).filter(|name| Some(name) != before.as_ref());
    let touched: Vec<String> = before.into_iter().chain(after).collect();
    // An unsuccessful Confirm Divestiture may resume the search and issue new offers (7.6).
    // No other exceptional result commits callbacks staged by its handler.
    let commit = match &response {
        Resp::ExceptionData(data) => {
            meta.clause == "7.6" && RtiError::from(data.clone()).kind == ExceptionKind::NoAcquisitionPending
        }
        _ => true,
    };
    for federation in &touched {
        if commit {
            ctx.rti.commit_deliveries(federation);
        } else {
            ctx.rti.discard_deliveries(federation);
        }
    }
    mom::service_invoked(&mut ctx, meta, invoker.as_ref(), reported.as_ref(), &response);
    // What MOM delivered while reporting the invocation, also the report of an exception.
    for federation in &touched {
        ctx.rti.commit_deliveries(federation);
    }
    response
}

/// Name of the federation execution a connection is joined to.
fn joined_federation(rti: &Rti, conn: ConnId) -> Option<String> {
    Some(rti.connection(conn)?.membership()?.federation.clone())
}

fn exception(error: RtiError) -> Resp {
    Resp::ExceptionData(error.into())
}

fn wrap<T>(result: RtiResult<T>, alternative: fn(T) -> Resp) -> Resp {
    match result {
        Ok(value) => alternative(value),
        Err(error) => exception(error),
    }
}

// @generated:begin route (tools/gen_engine_meta.py): do not edit by hand up to the end marker
/// Calls the handler of the request and wraps its result into the matching `CallResponse` alternative.
fn route(ctx: &mut Ctx<'_>, request: Req) -> Resp {
    match request {
        Req::ConnectRequest(r) => wrap(services::federation::connect(ctx, r), Resp::ConnectResponse),
        Req::ConnectWithCredentialsRequest(r) => {
            wrap(services::federation::connect_with_credentials(ctx, r), Resp::ConnectWithCredentialsResponse)
        }
        Req::ConnectWithConfigurationRequest(r) => wrap(
            services::federation::connect_with_configuration(ctx, r),
            Resp::ConnectWithConfigurationResponse,
        ),
        Req::ConnectWithConfigurationAndCredentialsRequest(r) => wrap(
            services::federation::connect_with_configuration_and_credentials(ctx, r),
            Resp::ConnectWithConfigurationAndCredentialsResponse,
        ),
        Req::DisconnectRequest(r) => wrap(services::federation::disconnect(ctx, r), Resp::DisconnectResponse),
        Req::CreateFederationExecutionRequest(r) => wrap(
            services::federation::create_federation_execution(ctx, r),
            Resp::CreateFederationExecutionResponse,
        ),
        Req::CreateFederationExecutionWithTimeRequest(r) => wrap(
            services::federation::create_federation_execution_with_time(ctx, r),
            Resp::CreateFederationExecutionWithTimeResponse,
        ),
        Req::CreateFederationExecutionWithModulesRequest(r) => wrap(
            services::federation::create_federation_execution_with_modules(ctx, r),
            Resp::CreateFederationExecutionWithModulesResponse,
        ),
        Req::CreateFederationExecutionWithModulesAndTimeRequest(r) => wrap(
            services::federation::create_federation_execution_with_modules_and_time(ctx, r),
            Resp::CreateFederationExecutionWithModulesAndTimeResponse,
        ),
        Req::CreateFederationExecutionWithMimRequest(r) => wrap(
            services::federation::create_federation_execution_with_mim(ctx, r),
            Resp::CreateFederationExecutionWithMimResponse,
        ),
        Req::CreateFederationExecutionWithMimAndTimeRequest(r) => wrap(
            services::federation::create_federation_execution_with_mim_and_time(ctx, r),
            Resp::CreateFederationExecutionWithMimAndTimeResponse,
        ),
        Req::DestroyFederationExecutionRequest(r) => wrap(
            services::federation::destroy_federation_execution(ctx, r),
            Resp::DestroyFederationExecutionResponse,
        ),
        Req::ListFederationExecutionsRequest(r) => wrap(
            services::federation::list_federation_executions(ctx, r),
            Resp::ListFederationExecutionsResponse,
        ),
        Req::ListFederationExecutionMembersRequest(r) => wrap(
            services::federation::list_federation_execution_members(ctx, r),
            Resp::ListFederationExecutionMembersResponse,
        ),
        Req::JoinFederationExecutionRequest(r) => wrap(
            services::federation::join_federation_execution(ctx, r),
            Resp::JoinFederationExecutionResponse,
        ),
        Req::JoinFederationExecutionWithModulesRequest(r) => wrap(
            services::federation::join_federation_execution_with_modules(ctx, r),
            Resp::JoinFederationExecutionWithModulesResponse,
        ),
        Req::JoinFederationExecutionWithNameRequest(r) => wrap(
            services::federation::join_federation_execution_with_name(ctx, r),
            Resp::JoinFederationExecutionWithNameResponse,
        ),
        Req::JoinFederationExecutionWithNameAndModulesRequest(r) => wrap(
            services::federation::join_federation_execution_with_name_and_modules(ctx, r),
            Resp::JoinFederationExecutionWithNameAndModulesResponse,
        ),
        Req::ResignFederationExecutionRequest(r) => wrap(
            services::federation::resign_federation_execution(ctx, r),
            Resp::ResignFederationExecutionResponse,
        ),
        Req::RegisterFederationSynchronizationPointRequest(r) => wrap(
            services::federation::register_federation_synchronization_point(ctx, r),
            Resp::RegisterFederationSynchronizationPointResponse,
        ),
        Req::RegisterFederationSynchronizationPointWithSetRequest(r) => wrap(
            services::federation::register_federation_synchronization_point_with_set(ctx, r),
            Resp::RegisterFederationSynchronizationPointWithSetResponse,
        ),
        Req::SynchronizationPointAchievedRequest(r) => wrap(
            services::federation::synchronization_point_achieved(ctx, r),
            Resp::SynchronizationPointAchievedResponse,
        ),
        Req::RequestFederationSaveRequest(r) => {
            wrap(services::federation::request_federation_save(ctx, r), Resp::RequestFederationSaveResponse)
        }
        Req::RequestFederationSaveWithTimeRequest(r) => wrap(
            services::federation::request_federation_save_with_time(ctx, r),
            Resp::RequestFederationSaveWithTimeResponse,
        ),
        Req::FederateSaveBegunRequest(r) => {
            wrap(services::federation::federate_save_begun(ctx, r), Resp::FederateSaveBegunResponse)
        }
        Req::FederateSaveCompleteRequest(r) => {
            wrap(services::federation::federate_save_complete(ctx, r), Resp::FederateSaveCompleteResponse)
        }
        Req::FederateSaveNotCompleteRequest(r) => wrap(
            services::federation::federate_save_not_complete(ctx, r),
            Resp::FederateSaveNotCompleteResponse,
        ),
        Req::AbortFederationSaveRequest(r) => {
            wrap(services::federation::abort_federation_save(ctx, r), Resp::AbortFederationSaveResponse)
        }
        Req::QueryFederationSaveStatusRequest(r) => wrap(
            services::federation::query_federation_save_status(ctx, r),
            Resp::QueryFederationSaveStatusResponse,
        ),
        Req::RequestFederationRestoreRequest(r) => wrap(
            services::federation::request_federation_restore(ctx, r),
            Resp::RequestFederationRestoreResponse,
        ),
        Req::FederateRestoreCompleteRequest(r) => wrap(
            services::federation::federate_restore_complete(ctx, r),
            Resp::FederateRestoreCompleteResponse,
        ),
        Req::FederateRestoreNotCompleteRequest(r) => wrap(
            services::federation::federate_restore_not_complete(ctx, r),
            Resp::FederateRestoreNotCompleteResponse,
        ),
        Req::AbortFederationRestoreRequest(r) => {
            wrap(services::federation::abort_federation_restore(ctx, r), Resp::AbortFederationRestoreResponse)
        }
        Req::QueryFederationRestoreStatusRequest(r) => wrap(
            services::federation::query_federation_restore_status(ctx, r),
            Resp::QueryFederationRestoreStatusResponse,
        ),
        Req::PublishObjectClassAttributesRequest(r) => wrap(
            services::declaration::publish_object_class_attributes(ctx, r),
            Resp::PublishObjectClassAttributesResponse,
        ),
        Req::UnpublishObjectClassRequest(r) => {
            wrap(services::declaration::unpublish_object_class(ctx, r), Resp::UnpublishObjectClassResponse)
        }
        Req::UnpublishObjectClassAttributesRequest(r) => wrap(
            services::declaration::unpublish_object_class_attributes(ctx, r),
            Resp::UnpublishObjectClassAttributesResponse,
        ),
        Req::PublishInteractionClassRequest(r) => wrap(
            services::declaration::publish_interaction_class(ctx, r),
            Resp::PublishInteractionClassResponse,
        ),
        Req::UnpublishInteractionClassRequest(r) => wrap(
            services::declaration::unpublish_interaction_class(ctx, r),
            Resp::UnpublishInteractionClassResponse,
        ),
        Req::PublishObjectClassDirectedInteractionsRequest(r) => wrap(
            services::declaration::publish_object_class_directed_interactions(ctx, r),
            Resp::PublishObjectClassDirectedInteractionsResponse,
        ),
        Req::UnpublishObjectClassDirectedInteractionsRequest(r) => wrap(
            services::declaration::unpublish_object_class_directed_interactions(ctx, r),
            Resp::UnpublishObjectClassDirectedInteractionsResponse,
        ),
        Req::UnpublishObjectClassDirectedInteractionsWithSetRequest(r) => wrap(
            services::declaration::unpublish_object_class_directed_interactions_with_set(ctx, r),
            Resp::UnpublishObjectClassDirectedInteractionsWithSetResponse,
        ),
        Req::SubscribeObjectClassAttributesRequest(r) => wrap(
            services::declaration::subscribe_object_class_attributes(ctx, r),
            Resp::SubscribeObjectClassAttributesResponse,
        ),
        Req::SubscribeObjectClassAttributesWithRateRequest(r) => wrap(
            services::declaration::subscribe_object_class_attributes_with_rate(ctx, r),
            Resp::SubscribeObjectClassAttributesWithRateResponse,
        ),
        Req::SubscribeObjectClassAttributesPassivelyRequest(r) => wrap(
            services::declaration::subscribe_object_class_attributes_passively(ctx, r),
            Resp::SubscribeObjectClassAttributesPassivelyResponse,
        ),
        Req::SubscribeObjectClassAttributesPassivelyWithRateRequest(r) => wrap(
            services::declaration::subscribe_object_class_attributes_passively_with_rate(ctx, r),
            Resp::SubscribeObjectClassAttributesPassivelyWithRateResponse,
        ),
        Req::UnsubscribeObjectClassRequest(r) => wrap(
            services::declaration::unsubscribe_object_class(ctx, r),
            Resp::UnsubscribeObjectClassResponse,
        ),
        Req::UnsubscribeObjectClassAttributesRequest(r) => wrap(
            services::declaration::unsubscribe_object_class_attributes(ctx, r),
            Resp::UnsubscribeObjectClassAttributesResponse,
        ),
        Req::SubscribeInteractionClassRequest(r) => wrap(
            services::declaration::subscribe_interaction_class(ctx, r),
            Resp::SubscribeInteractionClassResponse,
        ),
        Req::SubscribeInteractionClassPassivelyRequest(r) => wrap(
            services::declaration::subscribe_interaction_class_passively(ctx, r),
            Resp::SubscribeInteractionClassPassivelyResponse,
        ),
        Req::UnsubscribeInteractionClassRequest(r) => wrap(
            services::declaration::unsubscribe_interaction_class(ctx, r),
            Resp::UnsubscribeInteractionClassResponse,
        ),
        Req::SubscribeObjectClassDirectedInteractionsRequest(r) => wrap(
            services::declaration::subscribe_object_class_directed_interactions(ctx, r),
            Resp::SubscribeObjectClassDirectedInteractionsResponse,
        ),
        Req::SubscribeObjectClassDirectedInteractionsUniversallyRequest(r) => wrap(
            services::declaration::subscribe_object_class_directed_interactions_universally(ctx, r),
            Resp::SubscribeObjectClassDirectedInteractionsUniversallyResponse,
        ),
        Req::UnsubscribeObjectClassDirectedInteractionsRequest(r) => wrap(
            services::declaration::unsubscribe_object_class_directed_interactions(ctx, r),
            Resp::UnsubscribeObjectClassDirectedInteractionsResponse,
        ),
        Req::UnsubscribeObjectClassDirectedInteractionsWithSetRequest(r) => wrap(
            services::declaration::unsubscribe_object_class_directed_interactions_with_set(ctx, r),
            Resp::UnsubscribeObjectClassDirectedInteractionsWithSetResponse,
        ),
        Req::ReserveObjectInstanceNameRequest(r) => wrap(
            services::object::reserve_object_instance_name(ctx, r),
            Resp::ReserveObjectInstanceNameResponse,
        ),
        Req::ReleaseObjectInstanceNameRequest(r) => wrap(
            services::object::release_object_instance_name(ctx, r),
            Resp::ReleaseObjectInstanceNameResponse,
        ),
        Req::ReserveMultipleObjectInstanceNamesRequest(r) => wrap(
            services::object::reserve_multiple_object_instance_names(ctx, r),
            Resp::ReserveMultipleObjectInstanceNamesResponse,
        ),
        Req::ReleaseMultipleObjectInstanceNamesRequest(r) => wrap(
            services::object::release_multiple_object_instance_names(ctx, r),
            Resp::ReleaseMultipleObjectInstanceNamesResponse,
        ),
        Req::RegisterObjectInstanceRequest(r) => {
            wrap(services::object::register_object_instance(ctx, r), Resp::RegisterObjectInstanceResponse)
        }
        Req::RegisterObjectInstanceWithNameRequest(r) => wrap(
            services::object::register_object_instance_with_name(ctx, r),
            Resp::RegisterObjectInstanceWithNameResponse,
        ),
        Req::UpdateAttributeValuesRequest(r) => {
            wrap(services::object::update_attribute_values(ctx, r), Resp::UpdateAttributeValuesResponse)
        }
        Req::UpdateAttributeValuesWithTimeRequest(r) => wrap(
            services::object::update_attribute_values_with_time(ctx, r),
            Resp::UpdateAttributeValuesWithTimeResponse,
        ),
        Req::SendInteractionRequest(r) => {
            wrap(services::object::send_interaction(ctx, r), Resp::SendInteractionResponse)
        }
        Req::SendInteractionWithTimeRequest(r) => {
            wrap(services::object::send_interaction_with_time(ctx, r), Resp::SendInteractionWithTimeResponse)
        }
        Req::SendDirectedInteractionRequest(r) => {
            wrap(services::object::send_directed_interaction(ctx, r), Resp::SendDirectedInteractionResponse)
        }
        Req::SendDirectedInteractionWithTimeRequest(r) => wrap(
            services::object::send_directed_interaction_with_time(ctx, r),
            Resp::SendDirectedInteractionWithTimeResponse,
        ),
        Req::DeleteObjectInstanceRequest(r) => {
            wrap(services::object::delete_object_instance(ctx, r), Resp::DeleteObjectInstanceResponse)
        }
        Req::DeleteObjectInstanceWithTimeRequest(r) => wrap(
            services::object::delete_object_instance_with_time(ctx, r),
            Resp::DeleteObjectInstanceWithTimeResponse,
        ),
        Req::LocalDeleteObjectInstanceRequest(r) => wrap(
            services::object::local_delete_object_instance(ctx, r),
            Resp::LocalDeleteObjectInstanceResponse,
        ),
        Req::RequestInstanceAttributeValueUpdateRequest(r) => wrap(
            services::object::request_instance_attribute_value_update(ctx, r),
            Resp::RequestInstanceAttributeValueUpdateResponse,
        ),
        Req::RequestClassAttributeValueUpdateRequest(r) => wrap(
            services::object::request_class_attribute_value_update(ctx, r),
            Resp::RequestClassAttributeValueUpdateResponse,
        ),
        Req::RequestAttributeTransportationTypeChangeRequest(r) => wrap(
            services::object::request_attribute_transportation_type_change(ctx, r),
            Resp::RequestAttributeTransportationTypeChangeResponse,
        ),
        Req::ChangeDefaultAttributeTransportationTypeRequest(r) => wrap(
            services::object::change_default_attribute_transportation_type(ctx, r),
            Resp::ChangeDefaultAttributeTransportationTypeResponse,
        ),
        Req::QueryAttributeTransportationTypeRequest(r) => wrap(
            services::object::query_attribute_transportation_type(ctx, r),
            Resp::QueryAttributeTransportationTypeResponse,
        ),
        Req::RequestInteractionTransportationTypeChangeRequest(r) => wrap(
            services::object::request_interaction_transportation_type_change(ctx, r),
            Resp::RequestInteractionTransportationTypeChangeResponse,
        ),
        Req::QueryInteractionTransportationTypeRequest(r) => wrap(
            services::object::query_interaction_transportation_type(ctx, r),
            Resp::QueryInteractionTransportationTypeResponse,
        ),
        Req::UnconditionalAttributeOwnershipDivestitureRequest(r) => wrap(
            services::ownership::unconditional_attribute_ownership_divestiture(ctx, r),
            Resp::UnconditionalAttributeOwnershipDivestitureResponse,
        ),
        Req::NegotiatedAttributeOwnershipDivestitureRequest(r) => wrap(
            services::ownership::negotiated_attribute_ownership_divestiture(ctx, r),
            Resp::NegotiatedAttributeOwnershipDivestitureResponse,
        ),
        Req::ConfirmDivestitureRequest(r) => {
            wrap(services::ownership::confirm_divestiture(ctx, r), Resp::ConfirmDivestitureResponse)
        }
        Req::AttributeOwnershipAcquisitionRequest(r) => wrap(
            services::ownership::attribute_ownership_acquisition(ctx, r),
            Resp::AttributeOwnershipAcquisitionResponse,
        ),
        Req::AttributeOwnershipAcquisitionIfAvailableRequest(r) => wrap(
            services::ownership::attribute_ownership_acquisition_if_available(ctx, r),
            Resp::AttributeOwnershipAcquisitionIfAvailableResponse,
        ),
        Req::AttributeOwnershipReleaseDeniedRequest(r) => wrap(
            services::ownership::attribute_ownership_release_denied(ctx, r),
            Resp::AttributeOwnershipReleaseDeniedResponse,
        ),
        Req::AttributeOwnershipDivestitureIfWantedRequest(r) => wrap(
            services::ownership::attribute_ownership_divestiture_if_wanted(ctx, r),
            Resp::AttributeOwnershipDivestitureIfWantedResponse,
        ),
        Req::CancelNegotiatedAttributeOwnershipDivestitureRequest(r) => wrap(
            services::ownership::cancel_negotiated_attribute_ownership_divestiture(ctx, r),
            Resp::CancelNegotiatedAttributeOwnershipDivestitureResponse,
        ),
        Req::CancelAttributeOwnershipAcquisitionRequest(r) => wrap(
            services::ownership::cancel_attribute_ownership_acquisition(ctx, r),
            Resp::CancelAttributeOwnershipAcquisitionResponse,
        ),
        Req::QueryAttributeOwnershipRequest(r) => wrap(
            services::ownership::query_attribute_ownership(ctx, r),
            Resp::QueryAttributeOwnershipResponse,
        ),
        Req::IsAttributeOwnedByFederateRequest(r) => wrap(
            services::ownership::is_attribute_owned_by_federate(ctx, r),
            Resp::IsAttributeOwnedByFederateResponse,
        ),
        Req::EnableTimeRegulationRequest(r) => {
            wrap(services::time::enable_time_regulation(ctx, r), Resp::EnableTimeRegulationResponse)
        }
        Req::DisableTimeRegulationRequest(r) => {
            wrap(services::time::disable_time_regulation(ctx, r), Resp::DisableTimeRegulationResponse)
        }
        Req::EnableTimeConstrainedRequest(r) => {
            wrap(services::time::enable_time_constrained(ctx, r), Resp::EnableTimeConstrainedResponse)
        }
        Req::DisableTimeConstrainedRequest(r) => {
            wrap(services::time::disable_time_constrained(ctx, r), Resp::DisableTimeConstrainedResponse)
        }
        Req::TimeAdvanceRequestRequest(r) => {
            wrap(services::time::time_advance_request(ctx, r), Resp::TimeAdvanceRequestResponse)
        }
        Req::TimeAdvanceRequestAvailableRequest(r) => wrap(
            services::time::time_advance_request_available(ctx, r),
            Resp::TimeAdvanceRequestAvailableResponse,
        ),
        Req::NextMessageRequestRequest(r) => {
            wrap(services::time::next_message_request(ctx, r), Resp::NextMessageRequestResponse)
        }
        Req::NextMessageRequestAvailableRequest(r) => wrap(
            services::time::next_message_request_available(ctx, r),
            Resp::NextMessageRequestAvailableResponse,
        ),
        Req::FlushQueueRequestRequest(r) => {
            wrap(services::time::flush_queue_request(ctx, r), Resp::FlushQueueRequestResponse)
        }
        Req::EnableAsynchronousDeliveryRequest(r) => wrap(
            services::time::enable_asynchronous_delivery(ctx, r),
            Resp::EnableAsynchronousDeliveryResponse,
        ),
        Req::DisableAsynchronousDeliveryRequest(r) => wrap(
            services::time::disable_asynchronous_delivery(ctx, r),
            Resp::DisableAsynchronousDeliveryResponse,
        ),
        Req::QueryGaltRequest(r) => wrap(services::time::query_galt(ctx, r), Resp::QueryGaltResponse),
        Req::QueryLogicalTimeRequest(r) => {
            wrap(services::time::query_logical_time(ctx, r), Resp::QueryLogicalTimeResponse)
        }
        Req::QueryLitsRequest(r) => wrap(services::time::query_lits(ctx, r), Resp::QueryLitsResponse),
        Req::ModifyLookaheadRequest(r) => {
            wrap(services::time::modify_lookahead(ctx, r), Resp::ModifyLookaheadResponse)
        }
        Req::QueryLookaheadRequest(r) => {
            wrap(services::time::query_lookahead(ctx, r), Resp::QueryLookaheadResponse)
        }
        Req::RetractRequest(r) => wrap(services::time::retract(ctx, r), Resp::RetractResponse),
        Req::ChangeAttributeOrderTypeRequest(r) => {
            wrap(services::time::change_attribute_order_type(ctx, r), Resp::ChangeAttributeOrderTypeResponse)
        }
        Req::ChangeDefaultAttributeOrderTypeRequest(r) => wrap(
            services::time::change_default_attribute_order_type(ctx, r),
            Resp::ChangeDefaultAttributeOrderTypeResponse,
        ),
        Req::ChangeInteractionOrderTypeRequest(r) => wrap(
            services::time::change_interaction_order_type(ctx, r),
            Resp::ChangeInteractionOrderTypeResponse,
        ),
        Req::CreateRegionRequest(r) => wrap(services::ddm::create_region(ctx, r), Resp::CreateRegionResponse),
        Req::CommitRegionModificationsRequest(r) => {
            wrap(services::ddm::commit_region_modifications(ctx, r), Resp::CommitRegionModificationsResponse)
        }
        Req::DeleteRegionRequest(r) => wrap(services::ddm::delete_region(ctx, r), Resp::DeleteRegionResponse),
        Req::RegisterObjectInstanceWithRegionsRequest(r) => wrap(
            services::ddm::register_object_instance_with_regions(ctx, r),
            Resp::RegisterObjectInstanceWithRegionsResponse,
        ),
        Req::RegisterObjectInstanceWithNameAndRegionsRequest(r) => wrap(
            services::ddm::register_object_instance_with_name_and_regions(ctx, r),
            Resp::RegisterObjectInstanceWithNameAndRegionsResponse,
        ),
        Req::AssociateRegionsForUpdatesRequest(r) => wrap(
            services::ddm::associate_regions_for_updates(ctx, r),
            Resp::AssociateRegionsForUpdatesResponse,
        ),
        Req::UnassociateRegionsForUpdatesRequest(r) => wrap(
            services::ddm::unassociate_regions_for_updates(ctx, r),
            Resp::UnassociateRegionsForUpdatesResponse,
        ),
        Req::SubscribeObjectClassAttributesWithRegionsRequest(r) => wrap(
            services::ddm::subscribe_object_class_attributes_with_regions(ctx, r),
            Resp::SubscribeObjectClassAttributesWithRegionsResponse,
        ),
        Req::SubscribeObjectClassAttributesWithRegionsAndRateRequest(r) => wrap(
            services::ddm::subscribe_object_class_attributes_with_regions_and_rate(ctx, r),
            Resp::SubscribeObjectClassAttributesWithRegionsAndRateResponse,
        ),
        Req::UnsubscribeObjectClassAttributesWithRegionsRequest(r) => wrap(
            services::ddm::unsubscribe_object_class_attributes_with_regions(ctx, r),
            Resp::UnsubscribeObjectClassAttributesWithRegionsResponse,
        ),
        Req::SubscribeInteractionClassWithRegionsRequest(r) => wrap(
            services::ddm::subscribe_interaction_class_with_regions(ctx, r),
            Resp::SubscribeInteractionClassWithRegionsResponse,
        ),
        Req::UnsubscribeInteractionClassWithRegionsRequest(r) => wrap(
            services::ddm::unsubscribe_interaction_class_with_regions(ctx, r),
            Resp::UnsubscribeInteractionClassWithRegionsResponse,
        ),
        Req::SendInteractionWithRegionsRequest(r) => wrap(
            services::ddm::send_interaction_with_regions(ctx, r),
            Resp::SendInteractionWithRegionsResponse,
        ),
        Req::SendInteractionWithRegionsAndTimeRequest(r) => wrap(
            services::ddm::send_interaction_with_regions_and_time(ctx, r),
            Resp::SendInteractionWithRegionsAndTimeResponse,
        ),
        Req::RequestAttributeValueUpdateWithRegionsRequest(r) => wrap(
            services::ddm::request_attribute_value_update_with_regions(ctx, r),
            Resp::RequestAttributeValueUpdateWithRegionsResponse,
        ),
        Req::GetFederateHandleRequest(r) => {
            wrap(services::support::get_federate_handle(ctx, r), Resp::GetFederateHandleResponse)
        }
        Req::GetFederateNameRequest(r) => {
            wrap(services::support::get_federate_name(ctx, r), Resp::GetFederateNameResponse)
        }
        Req::GetObjectClassHandleRequest(r) => {
            wrap(services::support::get_object_class_handle(ctx, r), Resp::GetObjectClassHandleResponse)
        }
        Req::GetObjectClassNameRequest(r) => {
            wrap(services::support::get_object_class_name(ctx, r), Resp::GetObjectClassNameResponse)
        }
        Req::GetKnownObjectClassHandleRequest(r) => wrap(
            services::support::get_known_object_class_handle(ctx, r),
            Resp::GetKnownObjectClassHandleResponse,
        ),
        Req::GetObjectInstanceHandleRequest(r) => {
            wrap(services::support::get_object_instance_handle(ctx, r), Resp::GetObjectInstanceHandleResponse)
        }
        Req::GetObjectInstanceNameRequest(r) => {
            wrap(services::support::get_object_instance_name(ctx, r), Resp::GetObjectInstanceNameResponse)
        }
        Req::GetAttributeHandleRequest(r) => {
            wrap(services::support::get_attribute_handle(ctx, r), Resp::GetAttributeHandleResponse)
        }
        Req::GetAttributeNameRequest(r) => {
            wrap(services::support::get_attribute_name(ctx, r), Resp::GetAttributeNameResponse)
        }
        Req::GetUpdateRateValueRequest(r) => {
            wrap(services::support::get_update_rate_value(ctx, r), Resp::GetUpdateRateValueResponse)
        }
        Req::GetUpdateRateValueForAttributeRequest(r) => wrap(
            services::support::get_update_rate_value_for_attribute(ctx, r),
            Resp::GetUpdateRateValueForAttributeResponse,
        ),
        Req::GetInteractionClassHandleRequest(r) => wrap(
            services::support::get_interaction_class_handle(ctx, r),
            Resp::GetInteractionClassHandleResponse,
        ),
        Req::GetInteractionClassNameRequest(r) => {
            wrap(services::support::get_interaction_class_name(ctx, r), Resp::GetInteractionClassNameResponse)
        }
        Req::GetParameterHandleRequest(r) => {
            wrap(services::support::get_parameter_handle(ctx, r), Resp::GetParameterHandleResponse)
        }
        Req::GetParameterNameRequest(r) => {
            wrap(services::support::get_parameter_name(ctx, r), Resp::GetParameterNameResponse)
        }
        Req::GetOrderTypeRequest(r) => {
            wrap(services::support::get_order_type(ctx, r), Resp::GetOrderTypeResponse)
        }
        Req::GetOrderNameRequest(r) => {
            wrap(services::support::get_order_name(ctx, r), Resp::GetOrderNameResponse)
        }
        Req::GetTransportationTypeHandleRequest(r) => wrap(
            services::support::get_transportation_type_handle(ctx, r),
            Resp::GetTransportationTypeHandleResponse,
        ),
        Req::GetTransportationTypeNameRequest(r) => wrap(
            services::support::get_transportation_type_name(ctx, r),
            Resp::GetTransportationTypeNameResponse,
        ),
        Req::GetAvailableDimensionsForObjectClassRequest(r) => wrap(
            services::support::get_available_dimensions_for_object_class(ctx, r),
            Resp::GetAvailableDimensionsForObjectClassResponse,
        ),
        Req::GetAvailableDimensionsForInteractionClassRequest(r) => wrap(
            services::support::get_available_dimensions_for_interaction_class(ctx, r),
            Resp::GetAvailableDimensionsForInteractionClassResponse,
        ),
        Req::GetDimensionHandleRequest(r) => {
            wrap(services::support::get_dimension_handle(ctx, r), Resp::GetDimensionHandleResponse)
        }
        Req::GetDimensionNameRequest(r) => {
            wrap(services::support::get_dimension_name(ctx, r), Resp::GetDimensionNameResponse)
        }
        Req::GetDimensionUpperBoundRequest(r) => {
            wrap(services::support::get_dimension_upper_bound(ctx, r), Resp::GetDimensionUpperBoundResponse)
        }
        Req::GetDimensionHandleSetRequest(r) => {
            wrap(services::support::get_dimension_handle_set(ctx, r), Resp::GetDimensionHandleSetResponse)
        }
        Req::GetRangeBoundsRequest(r) => {
            wrap(services::support::get_range_bounds(ctx, r), Resp::GetRangeBoundsResponse)
        }
        Req::SetRangeBoundsRequest(r) => {
            wrap(services::support::set_range_bounds(ctx, r), Resp::SetRangeBoundsResponse)
        }
        Req::NormalizeServiceGroupRequest(r) => {
            wrap(services::support::normalize_service_group(ctx, r), Resp::NormalizeServiceGroupResponse)
        }
        Req::NormalizeFederateHandleRequest(r) => {
            wrap(services::support::normalize_federate_handle(ctx, r), Resp::NormalizeFederateHandleResponse)
        }
        Req::NormalizeObjectClassHandleRequest(r) => wrap(
            services::support::normalize_object_class_handle(ctx, r),
            Resp::NormalizeObjectClassHandleResponse,
        ),
        Req::NormalizeInteractionClassHandleRequest(r) => wrap(
            services::support::normalize_interaction_class_handle(ctx, r),
            Resp::NormalizeInteractionClassHandleResponse,
        ),
        Req::NormalizeObjectInstanceHandleRequest(r) => wrap(
            services::support::normalize_object_instance_handle(ctx, r),
            Resp::NormalizeObjectInstanceHandleResponse,
        ),
        Req::GetObjectClassRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::get_object_class_relevance_advisory_switch(ctx, r),
            Resp::GetObjectClassRelevanceAdvisorySwitchResponse,
        ),
        Req::SetObjectClassRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::set_object_class_relevance_advisory_switch(ctx, r),
            Resp::SetObjectClassRelevanceAdvisorySwitchResponse,
        ),
        Req::GetAttributeRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::get_attribute_relevance_advisory_switch(ctx, r),
            Resp::GetAttributeRelevanceAdvisorySwitchResponse,
        ),
        Req::SetAttributeRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::set_attribute_relevance_advisory_switch(ctx, r),
            Resp::SetAttributeRelevanceAdvisorySwitchResponse,
        ),
        Req::GetAttributeScopeAdvisorySwitchRequest(r) => wrap(
            services::support::get_attribute_scope_advisory_switch(ctx, r),
            Resp::GetAttributeScopeAdvisorySwitchResponse,
        ),
        Req::SetAttributeScopeAdvisorySwitchRequest(r) => wrap(
            services::support::set_attribute_scope_advisory_switch(ctx, r),
            Resp::SetAttributeScopeAdvisorySwitchResponse,
        ),
        Req::GetInteractionRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::get_interaction_relevance_advisory_switch(ctx, r),
            Resp::GetInteractionRelevanceAdvisorySwitchResponse,
        ),
        Req::SetInteractionRelevanceAdvisorySwitchRequest(r) => wrap(
            services::support::set_interaction_relevance_advisory_switch(ctx, r),
            Resp::SetInteractionRelevanceAdvisorySwitchResponse,
        ),
        Req::GetConveyRegionDesignatorSetsSwitchRequest(r) => wrap(
            services::support::get_convey_region_designator_sets_switch(ctx, r),
            Resp::GetConveyRegionDesignatorSetsSwitchResponse,
        ),
        Req::SetConveyRegionDesignatorSetsSwitchRequest(r) => wrap(
            services::support::set_convey_region_designator_sets_switch(ctx, r),
            Resp::SetConveyRegionDesignatorSetsSwitchResponse,
        ),
        Req::GetAutomaticResignDirectiveRequest(r) => wrap(
            services::support::get_automatic_resign_directive(ctx, r),
            Resp::GetAutomaticResignDirectiveResponse,
        ),
        Req::SetAutomaticResignDirectiveRequest(r) => wrap(
            services::support::set_automatic_resign_directive(ctx, r),
            Resp::SetAutomaticResignDirectiveResponse,
        ),
        Req::GetServiceReportingSwitchRequest(r) => wrap(
            services::support::get_service_reporting_switch(ctx, r),
            Resp::GetServiceReportingSwitchResponse,
        ),
        Req::SetServiceReportingSwitchRequest(r) => wrap(
            services::support::set_service_reporting_switch(ctx, r),
            Resp::SetServiceReportingSwitchResponse,
        ),
        Req::GetExceptionReportingSwitchRequest(r) => wrap(
            services::support::get_exception_reporting_switch(ctx, r),
            Resp::GetExceptionReportingSwitchResponse,
        ),
        Req::SetExceptionReportingSwitchRequest(r) => wrap(
            services::support::set_exception_reporting_switch(ctx, r),
            Resp::SetExceptionReportingSwitchResponse,
        ),
        Req::GetSendServiceReportsToFileSwitchRequest(r) => wrap(
            services::support::get_send_service_reports_to_file_switch(ctx, r),
            Resp::GetSendServiceReportsToFileSwitchResponse,
        ),
        Req::SetSendServiceReportsToFileSwitchRequest(r) => wrap(
            services::support::set_send_service_reports_to_file_switch(ctx, r),
            Resp::SetSendServiceReportsToFileSwitchResponse,
        ),
        Req::GetAutoProvideSwitchRequest(r) => {
            wrap(services::support::get_auto_provide_switch(ctx, r), Resp::GetAutoProvideSwitchResponse)
        }
        Req::GetDelaySubscriptionEvaluationSwitchRequest(r) => wrap(
            services::support::get_delay_subscription_evaluation_switch(ctx, r),
            Resp::GetDelaySubscriptionEvaluationSwitchResponse,
        ),
        Req::GetAdvisoriesUseKnownClassSwitchRequest(r) => wrap(
            services::support::get_advisories_use_known_class_switch(ctx, r),
            Resp::GetAdvisoriesUseKnownClassSwitchResponse,
        ),
        Req::GetAllowRelaxedDdmSwitchRequest(r) => wrap(
            services::support::get_allow_relaxed_ddm_switch(ctx, r),
            Resp::GetAllowRelaxedDdmSwitchResponse,
        ),
        Req::GetNonRegulatedGrantSwitchRequest(r) => wrap(
            services::support::get_non_regulated_grant_switch(ctx, r),
            Resp::GetNonRegulatedGrantSwitchResponse,
        ),
    }
}
// @generated:end route

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta;

    fn kind(meta: &ServiceMeta, state: CallerState) -> Option<ExceptionKind> {
        precheck(meta, state).err().map(|e| e.kind)
    }

    #[test]
    fn precedence_of_the_general_exceptions() {
        // Update Attribute Values raises all four general exceptions.
        let m = &meta::UPDATE_ATTRIBUTE_VALUES_REQUEST;
        assert!(
            m.requires_connection && m.requires_membership && m.fails_during_save && m.fails_during_restore
        );
        let all = CallerState {
            connected: false,
            joined: false,
            save_in_progress: true,
            restore_in_progress: true,
        };
        assert_eq!(kind(m, all), Some(ExceptionKind::NotConnected));
        assert_eq!(
            kind(m, CallerState { connected: true, ..all }),
            Some(ExceptionKind::FederateNotExecutionMember)
        );
        let joined = CallerState { connected: true, joined: true, ..all };
        assert_eq!(kind(m, joined), Some(ExceptionKind::RestoreInProgress));
        assert_eq!(
            kind(m, CallerState { restore_in_progress: false, ..joined }),
            Some(ExceptionKind::SaveInProgress)
        );
        assert_eq!(
            kind(m, CallerState { save_in_progress: false, restore_in_progress: false, ..joined }),
            None
        );
        // Not connected wins even for a (theoretical) joined state.
        assert_eq!(kind(m, CallerState { connected: false, ..joined }), Some(ExceptionKind::NotConnected));
    }

    #[test]
    fn precheck_follows_the_flags_of_every_row() {
        for m in meta::ALL {
            let none = CallerState::default();
            let expected = if m.requires_connection {
                Some(ExceptionKind::NotConnected)
            } else if m.requires_membership {
                Some(ExceptionKind::FederateNotExecutionMember)
            } else {
                None
            };
            assert_eq!(kind(m, none), expected, "{}", m.request);

            let connected = CallerState { connected: true, ..none };
            let expected = m.requires_membership.then_some(ExceptionKind::FederateNotExecutionMember);
            assert_eq!(kind(m, connected), expected, "{}", m.request);

            let saving = CallerState {
                connected: true,
                joined: true,
                save_in_progress: true,
                restore_in_progress: false,
            };
            let expected =
                (m.requires_membership && m.fails_during_save).then_some(ExceptionKind::SaveInProgress);
            assert_eq!(kind(m, saving), expected, "{}", m.request);

            let restoring = CallerState { save_in_progress: false, restore_in_progress: true, ..saving };
            let expected =
                (m.requires_membership && m.fails_during_restore).then_some(ExceptionKind::RestoreInProgress);
            assert_eq!(kind(m, restoring), expected, "{}", m.request);
        }
    }

    #[test]
    fn save_and_restore_are_checked_independently() {
        let joined = CallerState { connected: true, joined: true, ..CallerState::default() };
        let saving = CallerState { save_in_progress: true, ..joined };
        let restoring = CallerState { restore_in_progress: true, ..joined };
        // The services of a save are refused during a restore only, and the other way round.
        let m = &meta::QUERY_FEDERATION_SAVE_STATUS_REQUEST;
        assert_eq!(kind(m, saving), None);
        assert_eq!(kind(m, restoring), Some(ExceptionKind::RestoreInProgress));
        let m = &meta::FEDERATE_RESTORE_COMPLETE_REQUEST;
        assert_eq!(kind(m, saving), Some(ExceptionKind::SaveInProgress));
        assert_eq!(kind(m, restoring), None);
        // Abort Federation Save lists neither.
        let m = &meta::ABORT_FEDERATION_SAVE_REQUEST;
        assert!(!m.fails_during_save && !m.fails_during_restore);
        assert_eq!(kind(m, CallerState { save_in_progress: true, ..restoring }), None);
    }

    #[test]
    fn join_leaves_save_and_restore_to_its_handler() {
        let m = &meta::JOIN_FEDERATION_EXECUTION_REQUEST;
        assert!(m.fails_during_save && m.fails_during_restore && !m.requires_membership);
        let busy =
            CallerState { connected: true, joined: true, save_in_progress: true, restore_in_progress: true };
        assert_eq!(kind(m, busy), None);
    }
}
