//! Clause 8 handlers: time management.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.
//!
//! The temporal state and its rules are in the `timemgmt` component (`TimeManager`), embedded in the
//! federation execution as `federation.time`; `federation/time.rs` has what goes beyond it. A handler
//! decodes its arguments and calls the operation, which checks the exceptions of its clause in the
//! precedence of the exception list and changes nothing when it refuses. The callbacks (Time Regulation
//! Enabled † 8.3, Time Constrained Enabled † 8.6, Flush Queue Grant † 8.13, Time Advance Grant † 8.14,
//! Request Retraction † 8.23 and the messages a request releases) are produced when `dispatch` commits
//! the service: `Federation::take_staged_deliveries`.
//!
//! An argument that cannot be decoded has the lowest precedence, like the exception it stands for: the
//! operation gets a value of the other time representation, which it refuses after the checks of the
//! temporal state.

use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiError, RtiResult, TimeKind};
use microrti_proto::{
    ChangeAttributeOrderTypeRequest, ChangeAttributeOrderTypeResponse,
    ChangeDefaultAttributeOrderTypeRequest, ChangeDefaultAttributeOrderTypeResponse,
    ChangeInteractionOrderTypeRequest, ChangeInteractionOrderTypeResponse,
    DisableAsynchronousDeliveryRequest, DisableAsynchronousDeliveryResponse, DisableTimeConstrainedRequest,
    DisableTimeConstrainedResponse, DisableTimeRegulationRequest, DisableTimeRegulationResponse,
    EnableAsynchronousDeliveryRequest, EnableAsynchronousDeliveryResponse, EnableTimeConstrainedRequest,
    EnableTimeConstrainedResponse, EnableTimeRegulationRequest, EnableTimeRegulationResponse,
    FlushQueueRequestRequest, FlushQueueRequestResponse, ModifyLookaheadRequest, ModifyLookaheadResponse,
    NextMessageRequestAvailableRequest, NextMessageRequestAvailableResponse, NextMessageRequestRequest,
    NextMessageRequestResponse, QueryGaltRequest, QueryGaltResponse, QueryLitsRequest, QueryLitsResponse,
    QueryLogicalTimeRequest, QueryLogicalTimeResponse, QueryLookaheadRequest, QueryLookaheadResponse,
    RetractRequest, RetractResponse, TimeAdvanceRequestAvailableRequest, TimeAdvanceRequestAvailableResponse,
    TimeAdvanceRequestRequest, TimeAdvanceRequestResponse,
};

use crate::convert;
use crate::dispatch::Ctx;
use crate::handles::MessageRetractionHandle;
use crate::timemgmt::AdvanceKind;

/// A lookahead argument (8.2, 8.20). One that is missing or malformed becomes an interval of the other
/// time representation: the operation answers `InvalidLookahead` for it after the checks that have
/// precedence.
fn lookahead_arg(kind: TimeKind, value: Option<&microrti_proto::LogicalTimeInterval>) -> LogicalTimeInterval {
    convert::decode_interval(kind, value).unwrap_or(match kind {
        TimeKind::Float64 => LogicalTimeInterval::Integer64(0),
        TimeKind::Integer64 => LogicalTimeInterval::Float64(0.0),
    })
}

/// A logical time argument (8.8 to 8.12). One that is missing or malformed becomes a time of the other
/// time representation: the operation answers `InvalidLogicalTime` for it after the checks that have
/// precedence.
fn time_arg(kind: TimeKind, value: Option<&microrti_proto::LogicalTime>) -> LogicalTime {
    convert::decode_time(kind, value).unwrap_or(match kind {
        TimeKind::Float64 => LogicalTime::Integer64(0),
        TimeKind::Integer64 => LogicalTime::Float64(0.0),
    })
}

/// An order type argument (8.24 to 8.26). The clauses list no exception for a value that is not an
/// order type, so it is an `RTIinternalError`, checked after everything else.
fn order_type_arg(value: i32) -> RtiResult<microrti_fom::OrderType> {
    convert::order_type(value)
        .map(convert::order_type_from_proto)
        .map_err(|e| RtiError::internal(format!("invalid order type argument: {}", e.message)))
}

/// The five services that request an advance of logical time (8.8 to 8.12). Exceptions, by precedence:
/// `RequestForTimeConstrainedPending`, `RequestForTimeRegulationPending`, `InTimeAdvancingState`,
/// `InvalidLogicalTime` (not a time of the federation execution, or before the optimistic logical time
/// of the last Flush Queue Grant), `LogicalTimeAlreadyPassed`.
fn request_advance(
    ctx: &mut Ctx<'_>,
    kind: AdvanceKind,
    time: Option<&microrti_proto::LogicalTime>,
) -> RtiResult<()> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let time = time_arg(federation.time_kind(), time);
    federation.with_time_manager(|manager, hooks| manager.request_advance(federate, kind, time, hooks))
}

/// Enable Time Regulation (8.2). Exceptions, by precedence: `TimeRegulationAlreadyEnabled`,
/// `RequestForTimeRegulationPending`, `InTimeAdvancingState`, `InvalidLookahead`. Answered by Time
/// Regulation Enabled † (8.3) with the logical time the federate gets.
pub(crate) fn enable_time_regulation(
    ctx: &mut Ctx<'_>,
    req: EnableTimeRegulationRequest,
) -> RtiResult<EnableTimeRegulationResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let lookahead = lookahead_arg(federation.time_kind(), req.lookahead.as_ref());
    federation
        .with_time_manager(|manager, hooks| manager.enable_time_regulation(federate, lookahead, hooks))?;
    Ok(EnableTimeRegulationResponse {})
}

/// Disable Time Regulation (8.4). Exception: `TimeRegulationIsNotEnabled`.
pub(crate) fn disable_time_regulation(
    ctx: &mut Ctx<'_>,
    req: DisableTimeRegulationRequest,
) -> RtiResult<DisableTimeRegulationResponse> {
    let DisableTimeRegulationRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.disable_time_regulation(federate)?;
    Ok(DisableTimeRegulationResponse {})
}

/// Enable Time Constrained (8.5). Exceptions, by precedence: `TimeConstrainedAlreadyEnabled`,
/// `RequestForTimeConstrainedPending`, `InTimeAdvancingState`. Answered by Time Constrained Enabled †
/// (8.6).
pub(crate) fn enable_time_constrained(
    ctx: &mut Ctx<'_>,
    req: EnableTimeConstrainedRequest,
) -> RtiResult<EnableTimeConstrainedResponse> {
    let EnableTimeConstrainedRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?
        .with_time_manager(|manager, hooks| manager.enable_time_constrained(federate, hooks))?;
    Ok(EnableTimeConstrainedResponse {})
}

/// Disable Time Constrained (8.7). Exception: `TimeConstrainedIsNotEnabled`.
pub(crate) fn disable_time_constrained(
    ctx: &mut Ctx<'_>,
    req: DisableTimeConstrainedRequest,
) -> RtiResult<DisableTimeConstrainedResponse> {
    let DisableTimeConstrainedRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.disable_time_constrained(federate)?;
    Ok(DisableTimeConstrainedResponse {})
}

/// Time Advance Request (8.8). Answered by Time Advance Grant † (8.14).
pub(crate) fn time_advance_request(
    ctx: &mut Ctx<'_>,
    req: TimeAdvanceRequestRequest,
) -> RtiResult<TimeAdvanceRequestResponse> {
    request_advance(ctx, AdvanceKind::TimeAdvanceRequest, req.time.as_ref())?;
    Ok(TimeAdvanceRequestResponse {})
}

/// Time Advance Request Available (8.9). Answered by Time Advance Grant † (8.14).
pub(crate) fn time_advance_request_available(
    ctx: &mut Ctx<'_>,
    req: TimeAdvanceRequestAvailableRequest,
) -> RtiResult<TimeAdvanceRequestAvailableResponse> {
    request_advance(ctx, AdvanceKind::TimeAdvanceRequestAvailable, req.time.as_ref())?;
    Ok(TimeAdvanceRequestAvailableResponse {})
}

/// Next Message Request (8.10). Answered by Time Advance Grant † (8.14).
pub(crate) fn next_message_request(
    ctx: &mut Ctx<'_>,
    req: NextMessageRequestRequest,
) -> RtiResult<NextMessageRequestResponse> {
    request_advance(ctx, AdvanceKind::NextMessageRequest, req.time.as_ref())?;
    Ok(NextMessageRequestResponse {})
}

/// Next Message Request Available (8.11). Answered by Time Advance Grant † (8.14).
pub(crate) fn next_message_request_available(
    ctx: &mut Ctx<'_>,
    req: NextMessageRequestAvailableRequest,
) -> RtiResult<NextMessageRequestAvailableResponse> {
    request_advance(ctx, AdvanceKind::NextMessageRequestAvailable, req.time.as_ref())?;
    Ok(NextMessageRequestAvailableResponse {})
}

/// Flush Queue Request (8.12). Answered by Flush Queue Grant † (8.13).
pub(crate) fn flush_queue_request(
    ctx: &mut Ctx<'_>,
    req: FlushQueueRequestRequest,
) -> RtiResult<FlushQueueRequestResponse> {
    request_advance(ctx, AdvanceKind::FlushQueueRequest, req.time.as_ref())?;
    Ok(FlushQueueRequestResponse {})
}

/// Enable Asynchronous Delivery (8.15). Exception: `AsynchronousDeliveryAlreadyEnabled`.
pub(crate) fn enable_asynchronous_delivery(
    ctx: &mut Ctx<'_>,
    req: EnableAsynchronousDeliveryRequest,
) -> RtiResult<EnableAsynchronousDeliveryResponse> {
    let EnableAsynchronousDeliveryRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?
        .with_time_manager(|manager, hooks| manager.enable_asynchronous_delivery(federate, hooks))?;
    Ok(EnableAsynchronousDeliveryResponse {})
}

/// Disable Asynchronous Delivery (8.16). Exception: `AsynchronousDeliveryAlreadyDisabled`.
pub(crate) fn disable_asynchronous_delivery(
    ctx: &mut Ctx<'_>,
    req: DisableAsynchronousDeliveryRequest,
) -> RtiResult<DisableAsynchronousDeliveryResponse> {
    let DisableAsynchronousDeliveryRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?
        .with_time_manager(|manager, hooks| manager.disable_asynchronous_delivery(federate, hooks))?;
    Ok(DisableAsynchronousDeliveryResponse {})
}

/// Query GALT (8.17): the Greatest Available Logical Time of the federate, or the indication that it
/// is undefined.
pub(crate) fn query_galt(ctx: &mut Ctx<'_>, req: QueryGaltRequest) -> RtiResult<QueryGaltResponse> {
    let QueryGaltRequest {} = req;
    let federate = ctx.federate_handle()?;
    let galt = ctx.federation()?.time.manager.query_galt(federate)?;
    Ok(QueryGaltResponse { result: Some(convert::time_query_return(galt)) })
}

/// Query Logical Time (8.18).
pub(crate) fn query_logical_time(
    ctx: &mut Ctx<'_>,
    req: QueryLogicalTimeRequest,
) -> RtiResult<QueryLogicalTimeResponse> {
    let QueryLogicalTimeRequest {} = req;
    let federate = ctx.federate_handle()?;
    let time = ctx.federation()?.time.manager.query_logical_time(federate)?;
    Ok(QueryLogicalTimeResponse { result: Some(convert::encode_time(time)) })
}

/// Query LITS (8.19): the Least Incoming Timestamp of the federate, or the indication that it is
/// undefined.
pub(crate) fn query_lits(ctx: &mut Ctx<'_>, req: QueryLitsRequest) -> RtiResult<QueryLitsResponse> {
    let QueryLitsRequest {} = req;
    let federate = ctx.federate_handle()?;
    let lits = ctx.federation()?.time.manager.query_lits(federate)?;
    Ok(QueryLitsResponse { result: Some(convert::time_query_return(lits)) })
}

/// Modify Lookahead (8.20). Exceptions, by precedence: `TimeRegulationIsNotEnabled`,
/// `InTimeAdvancingState`, `InvalidLookahead`.
pub(crate) fn modify_lookahead(
    ctx: &mut Ctx<'_>,
    req: ModifyLookaheadRequest,
) -> RtiResult<ModifyLookaheadResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let lookahead = lookahead_arg(federation.time_kind(), req.lookahead.as_ref());
    federation.with_time_manager(|manager, hooks| manager.modify_lookahead(federate, lookahead, hooks))?;
    Ok(ModifyLookaheadResponse {})
}

/// Query Lookahead (8.21): the actual lookahead. Exception: `TimeRegulationIsNotEnabled`.
pub(crate) fn query_lookahead(
    ctx: &mut Ctx<'_>,
    req: QueryLookaheadRequest,
) -> RtiResult<QueryLookaheadResponse> {
    let QueryLookaheadRequest {} = req;
    let federate = ctx.federate_handle()?;
    let lookahead = ctx.federation()?.time.manager.query_lookahead(federate)?;
    Ok(QueryLookaheadResponse { result: Some(convert::encode_interval(lookahead)) })
}

/// Retract (8.22). Exceptions, by precedence: `TimeRegulationIsNotEnabled`,
/// `InvalidMessageRetractionHandle` (malformed, or not given to this federate),
/// `MessageCanNoLongerBeRetracted`. The federates that received the message get Request Retraction †
/// (8.23); the copies still queued are never delivered.
pub(crate) fn retract(ctx: &mut Ctx<'_>, req: RetractRequest) -> RtiResult<RetractResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let invalid = ExceptionKind::InvalidMessageRetractionHandle;
    let handle = match convert::decode_handle::<MessageRetractionHandle>(req.retraction.as_ref(), invalid) {
        Ok(handle) => handle,
        Err(_) if !federation.is_time_regulating(federate) => {
            let message = "time regulation is not enabled";
            return Err(RtiError::new(ExceptionKind::TimeRegulationIsNotEnabled, message));
        }
        Err(malformed) => return Err(malformed),
    };
    federation.retract_message(federate, handle)?;
    Ok(RetractResponse {})
}

/// Change Attribute Order Type (8.24): the preferred order type of instance attributes the federate
/// owns, for its future updates. Exceptions, by precedence: `ObjectInstanceNotKnown`,
/// `AttributeNotDefined`, `AttributeNotOwned`.
pub(crate) fn change_attribute_order_type(
    ctx: &mut Ctx<'_>,
    req: ChangeAttributeOrderTypeRequest,
) -> RtiResult<ChangeAttributeOrderTypeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = federation.class_attributes_arg(
        known_class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    if let Some(attribute) =
        attributes.iter().find(|attribute| !federation.owns(federate, instance, **attribute))
    {
        let name = federation.fdd().attribute_name((*attribute).into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::AttributeNotOwned,
            format!("the federate does not own the attribute {name} of object instance {instance}"),
        ));
    }
    let order = order_type_arg(req.order_type)?;
    federation.set_attribute_order(instance, &attributes, order);
    Ok(ChangeAttributeOrderTypeResponse {})
}

/// Change Default Attribute Order Type (8.25): the preferred order type of the instance attributes the
/// federate comes to own from now on. Exceptions, by precedence: `ObjectClassNotDefined`,
/// `AttributeNotDefined`.
pub(crate) fn change_default_attribute_order_type(
    ctx: &mut Ctx<'_>,
    req: ChangeDefaultAttributeOrderTypeRequest,
) -> RtiResult<ChangeDefaultAttributeOrderTypeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.the_object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    let order = order_type_arg(req.order_type)?;
    federation.set_default_attribute_order(federate, &attributes, order);
    Ok(ChangeDefaultAttributeOrderTypeResponse {})
}

/// Change Interaction Order Type (8.26): the preferred order type of the interactions of the class the
/// federate sends from now on. Exceptions, by precedence: `InteractionClassNotDefined`,
/// `InteractionClassNotPublished`.
pub(crate) fn change_interaction_order_type(
    ctx: &mut Ctx<'_>,
    req: ChangeInteractionOrderTypeRequest,
) -> RtiResult<ChangeInteractionOrderTypeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    if !federation.expect_federate(federate)?.declarations.is_interaction_published(class) {
        let class_name = federation.fdd().interaction_class_name(class.into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::InteractionClassNotPublished,
            format!("the federate does not publish the interaction class {class_name}"),
        ));
    }
    let order = order_type_arg(req.order_type)?;
    federation.set_interaction_order(federate, class, order);
    Ok(ChangeInteractionOrderTypeResponse {})
}
