//! Clause 5 handlers: declaration management.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.
//!
//! The handlers decode and check the arguments in the precedence order of the exception list of their
//! clause; the operations are in `federation::declaration`. The operations also evaluate the advisories
//! of the other federates (5.14 to 5.17, `federation::advisories`).
//!
//! The FOM column `sharing` (Publish, Subscribe, PublishSubscribe, Neither) is not enforced: no service
//! of clause 5 has a precondition or an exception for it. A class or attribute is usable as soon as it
//! is defined in the FDD (5.2.3 d and e, 5.4.3 d, 5.8.3 d and e, 5.10.3 d).

use std::collections::BTreeSet;

use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::*;

use crate::dispatch::Ctx;
use crate::federation::declaration::DirectedSubscription;
use crate::handles;

/// Publish Object Class Attributes (5.2).
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), the attributes are available
/// attributes of it (`AttributeNotDefined`).
pub(crate) fn publish_object_class_attributes(
    ctx: &mut Ctx<'_>,
    req: PublishObjectClassAttributesRequest,
) -> RtiResult<PublishObjectClassAttributesResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    federation.publish_object_class_attributes(federate, class, &attributes)?;
    Ok(PublishObjectClassAttributesResponse {})
}

/// Unpublish Object Class Attributes (5.3) for the whole object class.
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), no pending ownership acquisition
/// stands in the way (`OwnershipAcquisitionPending`, a clause 7 hook).
pub(crate) fn unpublish_object_class(
    ctx: &mut Ctx<'_>,
    req: UnpublishObjectClassRequest,
) -> RtiResult<UnpublishObjectClassResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    if federation.unpublish_blocked_by_acquisition(federate, class, None) {
        return Err(acquisition_pending());
    }
    federation.unpublish_object_class_attributes(federate, class, None)?;
    Ok(UnpublishObjectClassResponse {})
}

/// Unpublish Object Class Attributes (5.3) for a set of attributes.
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), the attributes are available
/// attributes of it (`AttributeNotDefined`), no pending ownership acquisition stands in the way
/// (`OwnershipAcquisitionPending`, a clause 7 hook).
pub(crate) fn unpublish_object_class_attributes(
    ctx: &mut Ctx<'_>,
    req: UnpublishObjectClassAttributesRequest,
) -> RtiResult<UnpublishObjectClassAttributesResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    if federation.unpublish_blocked_by_acquisition(federate, class, Some(&attributes)) {
        return Err(acquisition_pending());
    }
    federation.unpublish_object_class_attributes(federate, class, Some(&attributes))?;
    Ok(UnpublishObjectClassAttributesResponse {})
}

fn acquisition_pending() -> RtiError {
    RtiError::new(
        ExceptionKind::OwnershipAcquisitionPending,
        "the federate is acquiring instance attributes whose class attributes it wants to unpublish",
    )
}

/// Publish Interaction Class (5.4). Checks: the interaction class is defined
/// (`InteractionClassNotDefined`).
pub(crate) fn publish_interaction_class(
    ctx: &mut Ctx<'_>,
    req: PublishInteractionClassRequest,
) -> RtiResult<PublishInteractionClassResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    federation.publish_interaction_class(federate, class)?;
    Ok(PublishInteractionClassResponse {})
}

/// Unpublish Interaction Class (5.5). Checks: the interaction class is defined
/// (`InteractionClassNotDefined`). Unpublishing a class that is not published has no effect.
pub(crate) fn unpublish_interaction_class(
    ctx: &mut Ctx<'_>,
    req: UnpublishInteractionClassRequest,
) -> RtiResult<UnpublishInteractionClassResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    federation.unpublish_interaction_class(federate, class)?;
    Ok(UnpublishInteractionClassResponse {})
}

/// The arguments of the directed interaction declaration services (5.6, 5.7, 5.12, 5.13), in the
/// precedence of their exception lists: the object class is defined (`ObjectClassNotDefined`), the
/// interaction classes of the set, when the alternative has one, are available directed interaction
/// classes of that object class (`InteractionClassNotDefined`).
fn directed_arguments(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    interaction_classes: Option<Option<&InteractionClassHandleSet>>,
) -> RtiResult<(handles::ObjectClassHandle, Option<BTreeSet<handles::InteractionClassHandle>>)> {
    let federation = ctx.federation()?;
    let class = federation.object_class_arg(object_class, ExceptionKind::ObjectClassNotDefined)?;
    let interactions = match interaction_classes {
        Some(set) => Some(federation.directed_interactions_arg(class, set)?),
        None => None,
    };
    Ok((class, interactions))
}

/// Publish Object Class Directed Interactions (5.6).
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), the interaction classes are available
/// directed interaction classes of it (`InteractionClassNotDefined`). An empty set publishes nothing.
pub(crate) fn publish_object_class_directed_interactions(
    ctx: &mut Ctx<'_>,
    req: PublishObjectClassDirectedInteractionsRequest,
) -> RtiResult<PublishObjectClassDirectedInteractionsResponse> {
    let federate = ctx.federate_handle()?;
    let (class, interactions) =
        directed_arguments(ctx, req.object_class.as_ref(), Some(req.interaction_classes.as_ref()))?;
    let interactions = interactions.unwrap_or_default();
    ctx.federation_mut()?.publish_object_class_directed_interactions(federate, class, &interactions)?;
    Ok(PublishObjectClassDirectedInteractionsResponse {})
}

/// Unpublish Object Class Directed Interactions (5.7) for all directed interaction classes of the
/// object class. Checks: the object class is defined (`ObjectClassNotDefined`).
pub(crate) fn unpublish_object_class_directed_interactions(
    ctx: &mut Ctx<'_>,
    req: UnpublishObjectClassDirectedInteractionsRequest,
) -> RtiResult<UnpublishObjectClassDirectedInteractionsResponse> {
    let federate = ctx.federate_handle()?;
    let (class, _) = directed_arguments(ctx, req.object_class.as_ref(), None)?;
    ctx.federation_mut()?.unpublish_object_class_directed_interactions(federate, class, None)?;
    Ok(UnpublishObjectClassDirectedInteractionsResponse {})
}

/// Unpublish Object Class Directed Interactions (5.7) for a set of interaction classes.
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), the interaction classes are available
/// directed interaction classes of it (`InteractionClassNotDefined`). Unpublishing a class that is not
/// published, or an empty set, has no effect.
pub(crate) fn unpublish_object_class_directed_interactions_with_set(
    ctx: &mut Ctx<'_>,
    req: UnpublishObjectClassDirectedInteractionsWithSetRequest,
) -> RtiResult<UnpublishObjectClassDirectedInteractionsWithSetResponse> {
    let federate = ctx.federate_handle()?;
    let (class, interactions) =
        directed_arguments(ctx, req.object_class.as_ref(), Some(req.interaction_classes.as_ref()))?;
    ctx.federation_mut()?.unpublish_object_class_directed_interactions(
        federate,
        class,
        interactions.as_ref(),
    )?;
    Ok(UnpublishObjectClassDirectedInteractionsWithSetResponse {})
}

/// Subscribe Object Class Attributes (5.8), actively, with the default update rate.
pub(crate) fn subscribe_object_class_attributes(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesRequest,
) -> RtiResult<SubscribeObjectClassAttributesResponse> {
    subscribe_attributes(ctx, req.object_class.as_ref(), req.attributes.as_ref(), true, None)?;
    Ok(SubscribeObjectClassAttributesResponse {})
}

/// Subscribe Object Class Attributes (5.8), actively, with an update rate designator.
pub(crate) fn subscribe_object_class_attributes_with_rate(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesWithRateRequest,
) -> RtiResult<SubscribeObjectClassAttributesWithRateResponse> {
    let rate = Some(req.update_rate_designator.as_str());
    subscribe_attributes(ctx, req.object_class.as_ref(), req.attributes.as_ref(), true, rate)?;
    Ok(SubscribeObjectClassAttributesWithRateResponse {})
}

/// Subscribe Object Class Attributes (5.8), passively, with the default update rate.
pub(crate) fn subscribe_object_class_attributes_passively(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesPassivelyRequest,
) -> RtiResult<SubscribeObjectClassAttributesPassivelyResponse> {
    subscribe_attributes(ctx, req.object_class.as_ref(), req.attributes.as_ref(), false, None)?;
    Ok(SubscribeObjectClassAttributesPassivelyResponse {})
}

/// Subscribe Object Class Attributes (5.8), passively, with an update rate designator.
pub(crate) fn subscribe_object_class_attributes_passively_with_rate(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesPassivelyWithRateRequest,
) -> RtiResult<SubscribeObjectClassAttributesPassivelyWithRateResponse> {
    let rate = Some(req.update_rate_designator.as_str());
    subscribe_attributes(ctx, req.object_class.as_ref(), req.attributes.as_ref(), false, rate)?;
    Ok(SubscribeObjectClassAttributesPassivelyWithRateResponse {})
}

/// The Subscribe Object Class Attributes service for all its alternatives.
///
/// Checks in the precedence of 5.8.5: the update rate designator is defined in the FDD
/// (`InvalidUpdateRateDesignator`, for the alternatives that have the argument), the object class is
/// defined (`ObjectClassNotDefined`), the attributes are available attributes of it
/// (`AttributeNotDefined`).
fn subscribe_attributes(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    attributes: Option<&AttributeHandleSet>,
    active: bool,
    update_rate: Option<&str>,
) -> RtiResult<()> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    if let Some(designator) = update_rate
        && federation.fdd().update_rate_by_name(designator).is_none()
    {
        return Err(RtiError::new(
            ExceptionKind::InvalidUpdateRateDesignator,
            format!("the FDD has no update rate named '{designator}'"),
        ));
    }
    let class = federation.object_class_arg(object_class, ExceptionKind::ObjectClassNotDefined)?;
    let attributes =
        federation.class_attributes_arg(class, attributes, ExceptionKind::AttributeNotDefined)?;
    federation.subscribe_object_class_attributes(federate, class, &attributes, active, update_rate)
}

/// Unsubscribe Object Class Attributes (5.9) for the whole object class. Checks: the object class is
/// defined (`ObjectClassNotDefined`).
pub(crate) fn unsubscribe_object_class(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeObjectClassRequest,
) -> RtiResult<UnsubscribeObjectClassResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    federation.unsubscribe_object_class_attributes(federate, class, None)?;
    Ok(UnsubscribeObjectClassResponse {})
}

/// Unsubscribe Object Class Attributes (5.9) for a set of attributes. Checks: the object class is
/// defined (`ObjectClassNotDefined`), the attributes are available attributes of it
/// (`AttributeNotDefined`).
pub(crate) fn unsubscribe_object_class_attributes(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeObjectClassAttributesRequest,
) -> RtiResult<UnsubscribeObjectClassAttributesResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    federation.unsubscribe_object_class_attributes(federate, class, Some(&attributes))?;
    Ok(UnsubscribeObjectClassAttributesResponse {})
}

/// Subscribe Interaction Class (5.10), actively.
pub(crate) fn subscribe_interaction_class(
    ctx: &mut Ctx<'_>,
    req: SubscribeInteractionClassRequest,
) -> RtiResult<SubscribeInteractionClassResponse> {
    subscribe_interaction(ctx, req.interaction_class.as_ref(), true)?;
    Ok(SubscribeInteractionClassResponse {})
}

/// Subscribe Interaction Class (5.10), passively.
pub(crate) fn subscribe_interaction_class_passively(
    ctx: &mut Ctx<'_>,
    req: SubscribeInteractionClassPassivelyRequest,
) -> RtiResult<SubscribeInteractionClassPassivelyResponse> {
    subscribe_interaction(ctx, req.interaction_class.as_ref(), false)?;
    Ok(SubscribeInteractionClassPassivelyResponse {})
}

/// The Subscribe Interaction Class service for both alternatives.
///
/// Checks in the precedence of 5.10.5: the interaction class is defined
/// (`InteractionClassNotDefined`); a federate whose Service Reporting Switch is enabled cannot
/// subscribe to the MOM interaction class `HLAreportServiceInvocation`
/// (`FederateServiceInvocationsAreBeingReportedViaMOM`).
fn subscribe_interaction(
    ctx: &mut Ctx<'_>,
    interaction_class: Option<&InteractionClassHandle>,
    active: bool,
) -> RtiResult<()> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.interaction_class_arg(interaction_class, ExceptionKind::InteractionClassNotDefined)?;
    let reporting = federation.expect_federate(federate)?.switches.service_reporting;
    if reporting && federation.report_service_invocation_class() == Some(class) {
        return Err(RtiError::new(
            ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM,
            "the Service Reporting Switch of the federate is enabled: it cannot subscribe to the reports of service invocations",
        ));
    }
    federation.subscribe_interaction_class(federate, class, active)
}

/// Unsubscribe Interaction Class (5.11). Checks: the interaction class is defined
/// (`InteractionClassNotDefined`). Unsubscribing a class that is not subscribed has no effect.
pub(crate) fn unsubscribe_interaction_class(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeInteractionClassRequest,
) -> RtiResult<UnsubscribeInteractionClassResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    federation.unsubscribe_interaction_class(federate, class)?;
    Ok(UnsubscribeInteractionClassResponse {})
}

/// Subscribe Object Class Directed Interactions (5.12), by ownership: received for the object
/// instances of which the federate owns an attribute.
pub(crate) fn subscribe_object_class_directed_interactions(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassDirectedInteractionsRequest,
) -> RtiResult<SubscribeObjectClassDirectedInteractionsResponse> {
    subscribe_directed(
        ctx,
        req.object_class.as_ref(),
        req.interaction_classes.as_ref(),
        DirectedSubscription::ByOwnership,
    )?;
    Ok(SubscribeObjectClassDirectedInteractionsResponse {})
}

/// Subscribe Object Class Directed Interactions (5.12), universally: received for every object instance
/// the federate knows.
pub(crate) fn subscribe_object_class_directed_interactions_universally(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassDirectedInteractionsUniversallyRequest,
) -> RtiResult<SubscribeObjectClassDirectedInteractionsUniversallyResponse> {
    subscribe_directed(
        ctx,
        req.object_class.as_ref(),
        req.interaction_classes.as_ref(),
        DirectedSubscription::Universal,
    )?;
    Ok(SubscribeObjectClassDirectedInteractionsUniversallyResponse {})
}

/// The Subscribe Object Class Directed Interactions service for both alternatives.
///
/// Checks in the precedence of 5.12.5: the object class is defined (`ObjectClassNotDefined`), the
/// interaction classes are available directed interaction classes of it (`InteractionClassNotDefined`).
/// Every class of the set takes the nature of the invocation; an empty set changes nothing.
fn subscribe_directed(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    interaction_classes: Option<&InteractionClassHandleSet>,
    nature: DirectedSubscription,
) -> RtiResult<()> {
    let federate = ctx.federate_handle()?;
    let (class, interactions) = directed_arguments(ctx, object_class, Some(interaction_classes))?;
    let interactions = interactions.unwrap_or_default();
    ctx.federation_mut()?.subscribe_object_class_directed_interactions(federate, class, &interactions, nature)
}

/// Unsubscribe Object Class Directed Interactions (5.13) for all directed interaction classes of the
/// object class. Checks: the object class is defined (`ObjectClassNotDefined`). The clause lists no
/// exceptions; these are the ones of the API.
pub(crate) fn unsubscribe_object_class_directed_interactions(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeObjectClassDirectedInteractionsRequest,
) -> RtiResult<UnsubscribeObjectClassDirectedInteractionsResponse> {
    let federate = ctx.federate_handle()?;
    let (class, _) = directed_arguments(ctx, req.object_class.as_ref(), None)?;
    ctx.federation_mut()?.unsubscribe_object_class_directed_interactions(federate, class, None)?;
    Ok(UnsubscribeObjectClassDirectedInteractionsResponse {})
}

/// Unsubscribe Object Class Directed Interactions (5.13) for a set of interaction classes.
///
/// Checks: the object class is defined (`ObjectClassNotDefined`), the interaction classes are available
/// directed interaction classes of it (`InteractionClassNotDefined`, precondition e of 5.13.3; the
/// clause lists no exceptions, these are the ones of the API). Unsubscribing a class that is not
/// subscribed, or an empty set, has no effect.
pub(crate) fn unsubscribe_object_class_directed_interactions_with_set(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeObjectClassDirectedInteractionsWithSetRequest,
) -> RtiResult<UnsubscribeObjectClassDirectedInteractionsWithSetResponse> {
    let federate = ctx.federate_handle()?;
    let (class, interactions) =
        directed_arguments(ctx, req.object_class.as_ref(), Some(req.interaction_classes.as_ref()))?;
    ctx.federation_mut()?.unsubscribe_object_class_directed_interactions(
        federate,
        class,
        interactions.as_ref(),
    )?;
    Ok(UnsubscribeObjectClassDirectedInteractionsWithSetResponse {})
}
