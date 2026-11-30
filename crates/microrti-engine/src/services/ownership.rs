//! Clause 7 handlers: ownership management.
//!
//! Wire adapter for the ownership state machine. Each handler validates the object and decodes its
//! request before handing the operation to the federation.

use microrti_core::{ExceptionKind, RtiResult};

use microrti_proto::{
    AttributeOwnershipAcquisitionIfAvailableRequest, AttributeOwnershipAcquisitionIfAvailableResponse,
    AttributeOwnershipAcquisitionRequest, AttributeOwnershipAcquisitionResponse,
    AttributeOwnershipDivestitureIfWantedRequest, AttributeOwnershipDivestitureIfWantedResponse,
    AttributeOwnershipReleaseDeniedRequest, AttributeOwnershipReleaseDeniedResponse,
    CancelAttributeOwnershipAcquisitionRequest, CancelAttributeOwnershipAcquisitionResponse,
    CancelNegotiatedAttributeOwnershipDivestitureRequest,
    CancelNegotiatedAttributeOwnershipDivestitureResponse, ConfirmDivestitureRequest,
    ConfirmDivestitureResponse, IsAttributeOwnedByFederateRequest, IsAttributeOwnedByFederateResponse,
    NegotiatedAttributeOwnershipDivestitureRequest, NegotiatedAttributeOwnershipDivestitureResponse,
    QueryAttributeOwnershipRequest, QueryAttributeOwnershipResponse,
    UnconditionalAttributeOwnershipDivestitureRequest, UnconditionalAttributeOwnershipDivestitureResponse,
};

use crate::convert;
use crate::dispatch::Ctx;

/// Unconditional Attribute Ownership Divestiture (7.2).
pub(crate) fn unconditional_attribute_ownership_divestiture(
    ctx: &mut Ctx<'_>,
    req: UnconditionalAttributeOwnershipDivestitureRequest,
) -> RtiResult<UnconditionalAttributeOwnershipDivestitureResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.unconditional_attribute_ownership_divestiture(
            federate,
            &attributes,
            &req.user_supplied_tag,
            outcome,
        )
    })?;
    Ok(UnconditionalAttributeOwnershipDivestitureResponse {})
}

/// Negotiated Attribute Ownership Divestiture (7.3).
pub(crate) fn negotiated_attribute_ownership_divestiture(
    ctx: &mut Ctx<'_>,
    req: NegotiatedAttributeOwnershipDivestitureRequest,
) -> RtiResult<NegotiatedAttributeOwnershipDivestitureResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.negotiated_attribute_ownership_divestiture(
            federate,
            &attributes,
            &req.user_supplied_tag,
            outcome,
        )
    })?;
    Ok(NegotiatedAttributeOwnershipDivestitureResponse {})
}

/// Confirm Divestiture (7.6).
pub(crate) fn confirm_divestiture(
    ctx: &mut Ctx<'_>,
    req: ConfirmDivestitureRequest,
) -> RtiResult<ConfirmDivestitureResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes =
        convert::decode_handle_set(req.confirmed_attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.confirm_divestiture(federate, &attributes, &req.user_supplied_tag, outcome)
    })?;
    Ok(ConfirmDivestitureResponse {})
}

/// Attribute Ownership Acquisition (7.8).
pub(crate) fn attribute_ownership_acquisition(
    ctx: &mut Ctx<'_>,
    req: AttributeOwnershipAcquisitionRequest,
) -> RtiResult<AttributeOwnershipAcquisitionResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes =
        convert::decode_handle_set(req.desired_attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.attribute_ownership_acquisition(federate, &attributes, &req.user_supplied_tag, outcome)
    })?;
    Ok(AttributeOwnershipAcquisitionResponse {})
}

/// Attribute Ownership Acquisition If Available (7.9).
pub(crate) fn attribute_ownership_acquisition_if_available(
    ctx: &mut Ctx<'_>,
    req: AttributeOwnershipAcquisitionIfAvailableRequest,
) -> RtiResult<AttributeOwnershipAcquisitionIfAvailableResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes =
        convert::decode_handle_set(req.desired_attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.attribute_ownership_acquisition_if_available(
            federate,
            &attributes,
            &req.user_supplied_tag,
            outcome,
        )
    })?;
    Ok(AttributeOwnershipAcquisitionIfAvailableResponse {})
}

/// Attribute Ownership Release Denied (7.12).
pub(crate) fn attribute_ownership_release_denied(
    ctx: &mut Ctx<'_>,
    req: AttributeOwnershipReleaseDeniedRequest,
) -> RtiResult<AttributeOwnershipReleaseDeniedResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.attribute_ownership_release_denied(federate, &attributes, &req.user_supplied_tag, outcome)
    })?;
    Ok(AttributeOwnershipReleaseDeniedResponse {})
}

/// Attribute Ownership Divestiture If Wanted (7.13).
pub(crate) fn attribute_ownership_divestiture_if_wanted(
    ctx: &mut Ctx<'_>,
    req: AttributeOwnershipDivestitureIfWantedRequest,
) -> RtiResult<AttributeOwnershipDivestitureIfWantedResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    let result = federation.operate_ownership(instance, |state, outcome| {
        state.attribute_ownership_divestiture_if_wanted(
            federate,
            &attributes,
            &req.user_supplied_tag,
            outcome,
        )
    })?;
    Ok(AttributeOwnershipDivestitureIfWantedResponse { result: Some(convert::encode_handle_set(result)) })
}

/// Cancel Negotiated Attribute Ownership Divestiture (7.14).
pub(crate) fn cancel_negotiated_attribute_ownership_divestiture(
    ctx: &mut Ctx<'_>,
    req: CancelNegotiatedAttributeOwnershipDivestitureRequest,
) -> RtiResult<CancelNegotiatedAttributeOwnershipDivestitureResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.cancel_negotiated_attribute_ownership_divestiture(federate, &attributes, outcome)
    })?;
    Ok(CancelNegotiatedAttributeOwnershipDivestitureResponse {})
}

/// Cancel Attribute Ownership Acquisition (7.15).
pub(crate) fn cancel_attribute_ownership_acquisition(
    ctx: &mut Ctx<'_>,
    req: CancelAttributeOwnershipAcquisitionRequest,
) -> RtiResult<CancelAttributeOwnershipAcquisitionResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.cancel_attribute_ownership_acquisition(federate, &attributes, outcome)
    })?;
    Ok(CancelAttributeOwnershipAcquisitionResponse {})
}

/// Query Attribute Ownership (7.17).
pub(crate) fn query_attribute_ownership(
    ctx: &mut Ctx<'_>,
    req: QueryAttributeOwnershipRequest,
) -> RtiResult<QueryAttributeOwnershipResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = convert::decode_handle_set(req.attributes.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.operate_ownership(instance, |state, outcome| {
        state.query_attribute_ownership(federate, &attributes, outcome)
    })?;
    Ok(QueryAttributeOwnershipResponse {})
}

/// Is Attribute Owned By Federate (7.19).
pub(crate) fn is_attribute_owned_by_federate(
    ctx: &mut Ctx<'_>,
    req: IsAttributeOwnedByFederateRequest,
) -> RtiResult<IsAttributeOwnedByFederateResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attribute = convert::decode_handle(req.attribute.as_ref(), ExceptionKind::AttributeNotDefined)?;
    let result = federation
        .operate_ownership(instance, |state, _| state.is_attribute_owned_by_federate(federate, attribute))?;
    Ok(IsAttributeOwnedByFederateResponse { result })
}
