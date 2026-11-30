//! Clause 10 handlers: support services.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.
//!
//! Implemented: the name and handle lookups (10.2 to 10.26), the range bounds of regions (10.27, 10.28,
//! on the region store of the DDM component), handle normalization (10.29 to 10.33) and the switches
//! (10.34 to 10.56).
//!
//! # Invalid handles
//!
//! A handle argument that is malformed (wrong number of bytes, missing) or that designates nothing gets
//! the exception the service has for it in the API (the `exceptions` of its row in `meta`):
//! `Invalid...Handle` where the service has one, else `ObjectInstanceNotKnown`, `AttributeNotDefined` or
//! `InvalidRegion`. Checks run in the precedence of the exception list of the clause: the exception
//! listed last is checked first.

use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::*;

use crate::convert;
use crate::dispatch::Ctx;
use crate::federation::RTI_DIMENSION_UPPER_BOUND;
use crate::federation::switches::FederateSwitches;
use crate::handles as h;

fn name_not_found(what: &str, name: &str) -> RtiError {
    RtiError::new(ExceptionKind::NameNotFound, format!("there is no {what} named '{name}'"))
}

/// Get Federate Handle (10.2). `NameNotFound` when no joined federate has the name.
pub(crate) fn get_federate_handle(
    ctx: &mut Ctx<'_>,
    req: GetFederateHandleRequest,
) -> RtiResult<GetFederateHandleResponse> {
    let federation = ctx.federation()?;
    let federate = federation
        .federate_by_name(&req.federate_name)
        .ok_or_else(|| name_not_found("joined federate", &req.federate_name))?;
    Ok(GetFederateHandleResponse { result: Some(federate.handle().to_proto()) })
}

/// Get Federate Name (10.3). `InvalidFederateHandle` for a handle the federation execution never
/// assigned, `FederateHandleNotKnown` for the handle of a federate that has resigned.
pub(crate) fn get_federate_name(
    ctx: &mut Ctx<'_>,
    req: GetFederateNameRequest,
) -> RtiResult<GetFederateNameResponse> {
    let federation = ctx.federation()?;
    let handle =
        federation.assigned_federate_arg(req.federate.as_ref(), ExceptionKind::InvalidFederateHandle)?;
    let federate = federation.federate(handle).ok_or_else(|| {
        RtiError::new(
            ExceptionKind::FederateHandleNotKnown,
            format!("federate {handle} is not joined to the federation execution any more"),
        )
    })?;
    Ok(GetFederateNameResponse { result: federate.name().to_owned() })
}

/// Get Object Class Handle (10.4). The name lists the superclasses; `HLAobjectRoot.` is optional
/// (10.1.1). `NameNotFound` when the FDD has no such object class.
pub(crate) fn get_object_class_handle(
    ctx: &mut Ctx<'_>,
    req: GetObjectClassHandleRequest,
) -> RtiResult<GetObjectClassHandleResponse> {
    let class = ctx
        .federation()?
        .fdd()
        .object_class_by_name(&req.object_class_name)
        .ok_or_else(|| name_not_found("object class", &req.object_class_name))?;
    Ok(GetObjectClassHandleResponse { result: Some(h::ObjectClassHandle::from(class).to_proto()) })
}

/// Get Object Class Name (10.5): the fully qualified name. `InvalidObjectClassHandle`.
pub(crate) fn get_object_class_name(
    ctx: &mut Ctx<'_>,
    req: GetObjectClassNameRequest,
) -> RtiResult<GetObjectClassNameResponse> {
    let federation = ctx.federation()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::InvalidObjectClassHandle)?;
    let name = federation.fdd().object_class_name(class.into()).unwrap_or_default();
    Ok(GetObjectClassNameResponse { result: name.to_owned() })
}

/// Get Known Object Class Handle (10.6): the known class of an object instance at the calling
/// federate. `ObjectInstanceNotKnown`.
pub(crate) fn get_known_object_class_handle(
    ctx: &mut Ctx<'_>,
    req: GetKnownObjectClassHandleRequest,
) -> RtiResult<GetKnownObjectClassHandleResponse> {
    let federate = ctx.federate_handle()?;
    let (_, class) = ctx.federation()?.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    Ok(GetKnownObjectClassHandleResponse { result: Some(class.to_proto()) })
}

/// Get Object Instance Handle (10.7). `ObjectInstanceNotKnown` when no object instance has the name
/// or the calling federate does not know it.
pub(crate) fn get_object_instance_handle(
    ctx: &mut Ctx<'_>,
    req: GetObjectInstanceHandleRequest,
) -> RtiResult<GetObjectInstanceHandleResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation()?;
    let known = federation
        .objects
        .handle_by_name(&req.object_instance_name)
        .filter(|instance| federation.known_class(federate, *instance).is_some());
    let instance = known.ok_or_else(|| {
        RtiError::new(
            ExceptionKind::ObjectInstanceNotKnown,
            format!("the federate does not know an object instance named '{}'", req.object_instance_name),
        )
    })?;
    Ok(GetObjectInstanceHandleResponse { result: Some(instance.to_proto()) })
}

/// Get Object Instance Name (10.8). `ObjectInstanceNotKnown`.
pub(crate) fn get_object_instance_name(
    ctx: &mut Ctx<'_>,
    req: GetObjectInstanceNameRequest,
) -> RtiResult<GetObjectInstanceNameResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let name = federation.objects.get(instance).map(|object| object.name().to_owned()).unwrap_or_default();
    Ok(GetObjectInstanceNameResponse { result: name })
}

/// Get Attribute Handle (10.9), for an available attribute of the object class, inherited ones
/// included. Checks: `InvalidObjectClassHandle`, then `NameNotFound`.
pub(crate) fn get_attribute_handle(
    ctx: &mut Ctx<'_>,
    req: GetAttributeHandleRequest,
) -> RtiResult<GetAttributeHandleResponse> {
    let federation = ctx.federation()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::InvalidObjectClassHandle)?;
    let attribute =
        federation.fdd().attribute_by_name(class.into(), &req.attribute_name).ok_or_else(|| {
            let class_name = federation.fdd().object_class_name(class.into()).unwrap_or("?");
            name_not_found(&format!("available attribute of {class_name}"), &req.attribute_name)
        })?;
    Ok(GetAttributeHandleResponse { result: Some(h::AttributeHandle::from(attribute).to_proto()) })
}

/// Get Attribute Name (10.10). Checks: `InvalidObjectClassHandle`, `InvalidAttributeHandle` (not an
/// attribute of the FDD), `AttributeNotDefined` (not an available attribute of the object class).
pub(crate) fn get_attribute_name(
    ctx: &mut Ctx<'_>,
    req: GetAttributeNameRequest,
) -> RtiResult<GetAttributeNameResponse> {
    let federation = ctx.federation()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::InvalidObjectClassHandle)?;
    let attribute =
        federation.attribute_arg(req.attribute.as_ref(), ExceptionKind::InvalidAttributeHandle)?;
    federation.check_class_attribute(class, attribute, ExceptionKind::AttributeNotDefined)?;
    let name = federation.fdd().attribute_name(attribute.into()).unwrap_or_default();
    Ok(GetAttributeNameResponse { result: name.to_owned() })
}

fn invalid_update_rate(designator: &str) -> RtiError {
    RtiError::new(
        ExceptionKind::InvalidUpdateRateDesignator,
        format!("the FDD has no update rate named '{designator}'"),
    )
}

/// Get Update Rate Value (10.11): the maximum update rate of an update rate designator of the FDD.
/// `InvalidUpdateRateDesignator`.
pub(crate) fn get_update_rate_value(
    ctx: &mut Ctx<'_>,
    req: GetUpdateRateValueRequest,
) -> RtiResult<GetUpdateRateValueResponse> {
    let rate = ctx
        .federation()?
        .fdd()
        .update_rate_value(&req.update_rate_designator)
        .ok_or_else(|| invalid_update_rate(&req.update_rate_designator))?;
    Ok(GetUpdateRateValueResponse { result: rate })
}

/// Get Update Rate Value For Attribute (10.12): the maximum update rate at which the calling federate
/// has subscribed the attribute at its known class of the object instance, without regions or with
/// regions that overlap the update regions of the instance attribute: the rate update rate reduction
/// applies (6.1.13, `federation/update_rate.rs`). 0 when one of these subscriptions has the default
/// update rate (no reduction) or when there is none.
///
/// Checks: the attribute is an attribute of the FDD (`AttributeNotDefined`), the federate knows the
/// object instance (`ObjectInstanceNotKnown`), the attribute is an available attribute of the known
/// class (`AttributeNotDefined`).
pub(crate) fn get_update_rate_value_for_attribute(
    ctx: &mut Ctx<'_>,
    req: GetUpdateRateValueForAttributeRequest,
) -> RtiResult<GetUpdateRateValueForAttributeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation()?;
    let attribute = federation.attribute_arg(req.attribute.as_ref(), ExceptionKind::AttributeNotDefined)?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    federation.check_class_attribute(known_class, attribute, ExceptionKind::AttributeNotDefined)?;
    let subscriber = federation.expect_federate(federate)?;
    let rate = federation
        .objects
        .get(instance)
        .and_then(|object| federation.reduced_update_rate(subscriber, object, attribute))
        .unwrap_or(0.0);
    Ok(GetUpdateRateValueForAttributeResponse { result: rate })
}

/// Get Interaction Class Handle (10.13). The name lists the superclasses; `HLAinteractionRoot.` is
/// optional (10.1.1). `NameNotFound` when the FDD has no such interaction class.
pub(crate) fn get_interaction_class_handle(
    ctx: &mut Ctx<'_>,
    req: GetInteractionClassHandleRequest,
) -> RtiResult<GetInteractionClassHandleResponse> {
    let class = ctx
        .federation()?
        .fdd()
        .interaction_class_by_name(&req.interaction_class_name)
        .ok_or_else(|| name_not_found("interaction class", &req.interaction_class_name))?;
    Ok(GetInteractionClassHandleResponse { result: Some(h::InteractionClassHandle::from(class).to_proto()) })
}

/// Get Interaction Class Name (10.14): the fully qualified name. `InvalidInteractionClassHandle`.
pub(crate) fn get_interaction_class_name(
    ctx: &mut Ctx<'_>,
    req: GetInteractionClassNameRequest,
) -> RtiResult<GetInteractionClassNameResponse> {
    let federation = ctx.federation()?;
    let class = federation.interaction_class_arg(
        req.interaction_class.as_ref(),
        ExceptionKind::InvalidInteractionClassHandle,
    )?;
    let name = federation.fdd().interaction_class_name(class.into()).unwrap_or_default();
    Ok(GetInteractionClassNameResponse { result: name.to_owned() })
}

/// Get Parameter Handle (10.15), for an available parameter of the interaction class, inherited ones
/// included. Checks: `InvalidInteractionClassHandle`, then `NameNotFound`.
pub(crate) fn get_parameter_handle(
    ctx: &mut Ctx<'_>,
    req: GetParameterHandleRequest,
) -> RtiResult<GetParameterHandleResponse> {
    let federation = ctx.federation()?;
    let class = federation.interaction_class_arg(
        req.interaction_class.as_ref(),
        ExceptionKind::InvalidInteractionClassHandle,
    )?;
    let parameter =
        federation.fdd().parameter_by_name(class.into(), &req.parameter_name).ok_or_else(|| {
            let class_name = federation.fdd().interaction_class_name(class.into()).unwrap_or("?");
            name_not_found(&format!("available parameter of {class_name}"), &req.parameter_name)
        })?;
    Ok(GetParameterHandleResponse { result: Some(h::ParameterHandle::from(parameter).to_proto()) })
}

/// Get Parameter Name (10.16). Checks: `InvalidInteractionClassHandle`, `InvalidParameterHandle` (not
/// a parameter of the FDD), `InteractionParameterNotDefined` (not an available parameter of the class).
pub(crate) fn get_parameter_name(
    ctx: &mut Ctx<'_>,
    req: GetParameterNameRequest,
) -> RtiResult<GetParameterNameResponse> {
    let federation = ctx.federation()?;
    let class = federation.interaction_class_arg(
        req.interaction_class.as_ref(),
        ExceptionKind::InvalidInteractionClassHandle,
    )?;
    let parameter =
        federation.parameter_arg(req.parameter.as_ref(), ExceptionKind::InvalidParameterHandle)?;
    federation.check_class_parameter(class, parameter, ExceptionKind::InteractionParameterNotDefined)?;
    let name = federation.fdd().parameter_name(parameter.into()).unwrap_or_default();
    Ok(GetParameterNameResponse { result: name.to_owned() })
}

/// Get Order Type (10.17) for the names of 8.1.11, `Receive` and `TimeStamp`. `InvalidOrderName`.
pub(crate) fn get_order_type(ctx: &mut Ctx<'_>, req: GetOrderTypeRequest) -> RtiResult<GetOrderTypeResponse> {
    let _ = ctx;
    let order = microrti_fom::OrderType::from_name(&req.order_type_name).ok_or_else(|| {
        RtiError::new(
            ExceptionKind::InvalidOrderName,
            format!("'{}' is not an order name: the names are Receive and TimeStamp", req.order_type_name),
        )
    })?;
    Ok(GetOrderTypeResponse { result: convert::order_type_to_proto(order) as i32 })
}

/// Get Order Name (10.18): `Receive` or `TimeStamp` (8.1.11). `InvalidOrderType`.
pub(crate) fn get_order_name(ctx: &mut Ctx<'_>, req: GetOrderNameRequest) -> RtiResult<GetOrderNameResponse> {
    let _ = ctx;
    let order = convert::order_type_from_proto(convert::order_type(req.order_type)?);
    Ok(GetOrderNameResponse { result: order.name().to_owned() })
}

/// Get Transportation Type Handle (10.19). `InvalidTransportationName`.
pub(crate) fn get_transportation_type_handle(
    ctx: &mut Ctx<'_>,
    req: GetTransportationTypeHandleRequest,
) -> RtiResult<GetTransportationTypeHandleResponse> {
    let name = &req.transportation_type_name;
    let transportation = ctx.federation()?.fdd().transportation_by_name(name).ok_or_else(|| {
        RtiError::new(
            ExceptionKind::InvalidTransportationName,
            format!("the FDD has no transportation type named '{name}'"),
        )
    })?;
    let handle = h::TransportationTypeHandle::from(transportation);
    Ok(GetTransportationTypeHandleResponse { result: Some(handle.to_proto()) })
}

/// Get Transportation Type Name (10.20). `InvalidTransportationTypeHandle`.
pub(crate) fn get_transportation_type_name(
    ctx: &mut Ctx<'_>,
    req: GetTransportationTypeNameRequest,
) -> RtiResult<GetTransportationTypeNameResponse> {
    let federation = ctx.federation()?;
    let transportation = federation.transportation_type_arg(
        req.transportation_type.as_ref(),
        ExceptionKind::InvalidTransportationTypeHandle,
    )?;
    let name = federation.fdd().transportation_name(transportation.into()).unwrap_or_default();
    Ok(GetTransportationTypeNameResponse { result: name.to_owned() })
}

/// Get Available Dimensions For Object Class (10.21): the dimensions of the class and of its
/// superclasses, possibly none. `InvalidObjectClassHandle`.
pub(crate) fn get_available_dimensions_for_object_class(
    ctx: &mut Ctx<'_>,
    req: GetAvailableDimensionsForObjectClassRequest,
) -> RtiResult<GetAvailableDimensionsForObjectClassResponse> {
    let federation = ctx.federation()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::InvalidObjectClassHandle)?;
    let dimensions = federation.fdd().object_class_dimensions(class.into()).into_iter().flatten();
    let result = convert::encode_handle_set(dimensions.map(|dimension| h::DimensionHandle::from(*dimension)));
    Ok(GetAvailableDimensionsForObjectClassResponse { result: Some(result) })
}

/// Get Available Dimensions For Interaction Class (10.22): the dimensions of the class and of its
/// superclasses, possibly none. `InvalidInteractionClassHandle`.
pub(crate) fn get_available_dimensions_for_interaction_class(
    ctx: &mut Ctx<'_>,
    req: GetAvailableDimensionsForInteractionClassRequest,
) -> RtiResult<GetAvailableDimensionsForInteractionClassResponse> {
    let federation = ctx.federation()?;
    let class = federation.interaction_class_arg(
        req.interaction_class.as_ref(),
        ExceptionKind::InvalidInteractionClassHandle,
    )?;
    let dimensions = federation.fdd().interaction_class_dimensions(class.into()).into_iter().flatten();
    let result = convert::encode_handle_set(dimensions.map(|dimension| h::DimensionHandle::from(*dimension)));
    Ok(GetAvailableDimensionsForInteractionClassResponse { result: Some(result) })
}

/// Get Dimension Handle (10.23). `NameNotFound`.
pub(crate) fn get_dimension_handle(
    ctx: &mut Ctx<'_>,
    req: GetDimensionHandleRequest,
) -> RtiResult<GetDimensionHandleResponse> {
    let dimension = ctx
        .federation()?
        .fdd()
        .dimension_by_name(&req.dimension_name)
        .ok_or_else(|| name_not_found("dimension", &req.dimension_name))?;
    Ok(GetDimensionHandleResponse { result: Some(h::DimensionHandle::from(dimension).to_proto()) })
}

/// Get Dimension Name (10.24). `InvalidDimensionHandle`.
pub(crate) fn get_dimension_name(
    ctx: &mut Ctx<'_>,
    req: GetDimensionNameRequest,
) -> RtiResult<GetDimensionNameResponse> {
    let federation = ctx.federation()?;
    let dimension =
        federation.dimension_arg(req.dimension.as_ref(), ExceptionKind::InvalidDimensionHandle)?;
    let name = federation.fdd().dimension_name(dimension.into()).unwrap_or_default();
    Ok(GetDimensionNameResponse { result: name.to_owned() })
}

/// Get Dimension Upper Bound (10.25). `InvalidDimensionHandle`. A dimension for which the FDD gives no
/// upper bound (the dimensions of the MIM for normalized handles) has the upper bound of the RTI,
/// `RTI_DIMENSION_UPPER_BOUND`.
pub(crate) fn get_dimension_upper_bound(
    ctx: &mut Ctx<'_>,
    req: GetDimensionUpperBoundRequest,
) -> RtiResult<GetDimensionUpperBoundResponse> {
    let federation = ctx.federation()?;
    let dimension =
        federation.dimension_arg(req.dimension.as_ref(), ExceptionKind::InvalidDimensionHandle)?;
    let bound = federation.dimension_upper_bound(dimension).unwrap_or(RTI_DIMENSION_UPPER_BOUND);
    Ok(GetDimensionUpperBoundResponse { result: bound })
}

/// Get Dimension Handle Set (10.26): the specified dimensions of a region the calling federate created,
/// template or specification. `InvalidRegion` for every other region handle: a malformed one, a region
/// that does not exist, the region of another federate.
///
/// The regions conveyed with Reflect Attribute Values † and Receive Interaction † are conveyed by value
/// in the Federate Protocol (dimensions and ranges, no designator), so the federate has their dimensions
/// already and no handle of such a copy can reach this service.
pub(crate) fn get_dimension_handle_set(
    ctx: &mut Ctx<'_>,
    req: GetDimensionHandleSetRequest,
) -> RtiResult<GetDimensionHandleSetResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation()?;
    let region: h::RegionHandle = convert::decode_handle(req.region.as_ref(), ExceptionKind::InvalidRegion)?;
    let dimensions = federation.ddm.regions.dimension_handle_set(federate, region)?;
    Ok(GetDimensionHandleSetResponse { result: Some(convert::encode_handle_set(dimensions)) })
}

/// Get Range Bounds (10.27): the committed bounds of one dimension of a region specification the calling
/// federate created. Bounds given to Set Range Bounds are pending and not visible here before Commit
/// Region Modifications (9.1.3.1).
///
/// Checks in the precedence of 10.27.5: the dimension is a dimension of the FDD
/// (`InvalidDimensionHandle`; the clause lists the exception, the API of the service does not), the
/// region exists, was created by the federate and is a region specification (`InvalidRegion`), the
/// region has the dimension (`RegionDoesNotContainSpecifiedDimension`).
pub(crate) fn get_range_bounds(
    ctx: &mut Ctx<'_>,
    req: GetRangeBoundsRequest,
) -> RtiResult<GetRangeBoundsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation()?;
    let dimension =
        federation.dimension_arg(req.dimension.as_ref(), ExceptionKind::InvalidDimensionHandle)?;
    let region: h::RegionHandle = convert::decode_handle(req.region.as_ref(), ExceptionKind::InvalidRegion)?;
    let range = federation.ddm.regions.get_range_bounds(federate, region, dimension)?;
    Ok(GetRangeBoundsResponse { result: Some(range.to_proto()) })
}

/// Set Range Bounds (10.28) for a region template or a region specification the calling federate
/// created. The bounds are pending until Commit Region Modifications (9.3); the last invocation for a
/// dimension wins.
///
/// Checks in the precedence of 10.28.5: the dimension is a dimension of the FDD
/// (`InvalidDimensionHandle`; the clause lists the exception, the API of the service does not), the
/// region exists (`InvalidRegion`), the federate created it (`RegionNotCreatedByThisFederate`), the
/// region has the dimension (`RegionDoesNotContainSpecifiedDimension`), the lower bound is below the
/// upper bound and the upper bound is not above the upper bound of the dimension (`InvalidRangeBound`,
/// also for missing bounds).
pub(crate) fn set_range_bounds(
    ctx: &mut Ctx<'_>,
    req: SetRangeBoundsRequest,
) -> RtiResult<SetRangeBoundsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let dimension =
        federation.dimension_arg(req.dimension.as_ref(), ExceptionKind::InvalidDimensionHandle)?;
    let region: h::RegionHandle = convert::decode_handle(req.region.as_ref(), ExceptionKind::InvalidRegion)?;
    let (lower, upper) = req.range_bounds.map_or((0, 0), |bounds| (bounds.lower, bounds.upper));
    federation.ddm.regions.set_range_bounds(federate, region, dimension, lower, upper)?;
    Ok(SetRangeBoundsResponse {})
}

/// Normalize Service Group (10.29).
///
/// The normalized value is the position of the service group, 0 for federation management to 6 for
/// support services: the dimension `HLAserviceGroup` of the standard MIM has the upper bound 7.
pub(crate) fn normalize_service_group(
    ctx: &mut Ctx<'_>,
    req: NormalizeServiceGroupRequest,
) -> RtiResult<NormalizeServiceGroupResponse> {
    let _ = ctx;
    let group = convert::service_group(req.service_group)?;
    Ok(NormalizeServiceGroupResponse { result: group.index() })
}

/// Normalize Federate Handle (10.30), for the dimension `HLAfederate`. `InvalidFederateHandle` for a
/// handle the federation execution never assigned.
pub(crate) fn normalize_federate_handle(
    ctx: &mut Ctx<'_>,
    req: NormalizeFederateHandleRequest,
) -> RtiResult<NormalizeFederateHandleResponse> {
    let federation = ctx.federation()?;
    let federate =
        federation.assigned_federate_arg(req.federate.as_ref(), ExceptionKind::InvalidFederateHandle)?;
    Ok(NormalizeFederateHandleResponse {
        result: federation.normalized_handle("HLAfederate", federate.0.into()),
    })
}

/// Normalize Object Class Handle (10.31), for the dimension `HLAobjectClass`.
/// `InvalidObjectClassHandle`.
pub(crate) fn normalize_object_class_handle(
    ctx: &mut Ctx<'_>,
    req: NormalizeObjectClassHandleRequest,
) -> RtiResult<NormalizeObjectClassHandleResponse> {
    let federation = ctx.federation()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::InvalidObjectClassHandle)?;
    Ok(NormalizeObjectClassHandleResponse {
        result: federation.normalized_handle("HLAobjectClass", class.0.into()),
    })
}

/// Normalize Interaction Class Handle (10.32), for the dimension `HLAinteractionClass`.
/// `InvalidInteractionClassHandle`.
pub(crate) fn normalize_interaction_class_handle(
    ctx: &mut Ctx<'_>,
    req: NormalizeInteractionClassHandleRequest,
) -> RtiResult<NormalizeInteractionClassHandleResponse> {
    let federation = ctx.federation()?;
    let class = federation.interaction_class_arg(
        req.interaction_class.as_ref(),
        ExceptionKind::InvalidInteractionClassHandle,
    )?;
    let result = federation.normalized_handle("HLAinteractionClass", class.0.into());
    Ok(NormalizeInteractionClassHandleResponse { result })
}

/// Normalize Object Instance Handle (10.33), for the dimension `HLAobjectInstance`.
/// `InvalidObjectInstanceHandle` for a handle the federation execution never assigned.
pub(crate) fn normalize_object_instance_handle(
    ctx: &mut Ctx<'_>,
    req: NormalizeObjectInstanceHandleRequest,
) -> RtiResult<NormalizeObjectInstanceHandleResponse> {
    let federation = ctx.federation()?;
    let instance = federation.assigned_object_instance_arg(
        req.object_instance.as_ref(),
        ExceptionKind::InvalidObjectInstanceHandle,
    )?;
    Ok(NormalizeObjectInstanceHandleResponse {
        result: federation.normalized_handle("HLAobjectInstance", instance.0),
    })
}

// ---------------------------------------------------------------------------------------------------
// switches (10.34 to 10.56): see `federation::switches` for which are per federate

/// The switches of the calling federate.
fn federate_switches<'a>(ctx: &'a Ctx<'_>) -> RtiResult<&'a FederateSwitches> {
    let federate = ctx.federate_handle()?;
    Ok(&ctx.federation()?.expect_federate(federate)?.switches)
}

/// The switches of the calling federate, to set one.
fn federate_switches_mut<'a>(ctx: &'a mut Ctx<'_>) -> RtiResult<&'a mut FederateSwitches> {
    let federate = ctx.federate_handle()?;
    Ok(&mut ctx.federation_mut()?.expect_federate_mut(federate)?.switches)
}

/// Get Object Class Relevance Advisory Switch (10.34).
pub(crate) fn get_object_class_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: GetObjectClassRelevanceAdvisorySwitchRequest,
) -> RtiResult<GetObjectClassRelevanceAdvisorySwitchResponse> {
    let GetObjectClassRelevanceAdvisorySwitchRequest {} = req;
    Ok(GetObjectClassRelevanceAdvisorySwitchResponse {
        result: federate_switches(ctx)?.object_class_relevance_advisory,
    })
}

/// Set Object Class Relevance Advisory Switch (10.35).
pub(crate) fn set_object_class_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: SetObjectClassRelevanceAdvisorySwitchRequest,
) -> RtiResult<SetObjectClassRelevanceAdvisorySwitchResponse> {
    federate_switches_mut(ctx)?.object_class_relevance_advisory = req.value;
    Ok(SetObjectClassRelevanceAdvisorySwitchResponse {})
}

/// Get Attribute Relevance Advisory Switch (10.36).
pub(crate) fn get_attribute_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: GetAttributeRelevanceAdvisorySwitchRequest,
) -> RtiResult<GetAttributeRelevanceAdvisorySwitchResponse> {
    let GetAttributeRelevanceAdvisorySwitchRequest {} = req;
    Ok(GetAttributeRelevanceAdvisorySwitchResponse {
        result: federate_switches(ctx)?.attribute_relevance_advisory,
    })
}

/// Set Attribute Relevance Advisory Switch (10.37).
pub(crate) fn set_attribute_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: SetAttributeRelevanceAdvisorySwitchRequest,
) -> RtiResult<SetAttributeRelevanceAdvisorySwitchResponse> {
    federate_switches_mut(ctx)?.attribute_relevance_advisory = req.value;
    Ok(SetAttributeRelevanceAdvisorySwitchResponse {})
}

/// Get Attribute Scope Advisory Switch (10.38).
pub(crate) fn get_attribute_scope_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: GetAttributeScopeAdvisorySwitchRequest,
) -> RtiResult<GetAttributeScopeAdvisorySwitchResponse> {
    let GetAttributeScopeAdvisorySwitchRequest {} = req;
    Ok(GetAttributeScopeAdvisorySwitchResponse { result: federate_switches(ctx)?.attribute_scope_advisory })
}

/// Set Attribute Scope Advisory Switch (10.39).
pub(crate) fn set_attribute_scope_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: SetAttributeScopeAdvisorySwitchRequest,
) -> RtiResult<SetAttributeScopeAdvisorySwitchResponse> {
    federate_switches_mut(ctx)?.attribute_scope_advisory = req.value;
    Ok(SetAttributeScopeAdvisorySwitchResponse {})
}

/// Get Interaction Relevance Advisory Switch (10.40).
pub(crate) fn get_interaction_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: GetInteractionRelevanceAdvisorySwitchRequest,
) -> RtiResult<GetInteractionRelevanceAdvisorySwitchResponse> {
    let GetInteractionRelevanceAdvisorySwitchRequest {} = req;
    Ok(GetInteractionRelevanceAdvisorySwitchResponse {
        result: federate_switches(ctx)?.interaction_relevance_advisory,
    })
}

/// Set Interaction Relevance Advisory Switch (10.41).
pub(crate) fn set_interaction_relevance_advisory_switch(
    ctx: &mut Ctx<'_>,
    req: SetInteractionRelevanceAdvisorySwitchRequest,
) -> RtiResult<SetInteractionRelevanceAdvisorySwitchResponse> {
    federate_switches_mut(ctx)?.interaction_relevance_advisory = req.value;
    Ok(SetInteractionRelevanceAdvisorySwitchResponse {})
}

/// Get Convey Region Designator Sets Switch (10.42).
pub(crate) fn get_convey_region_designator_sets_switch(
    ctx: &mut Ctx<'_>,
    req: GetConveyRegionDesignatorSetsSwitchRequest,
) -> RtiResult<GetConveyRegionDesignatorSetsSwitchResponse> {
    let GetConveyRegionDesignatorSetsSwitchRequest {} = req;
    Ok(GetConveyRegionDesignatorSetsSwitchResponse {
        result: federate_switches(ctx)?.convey_region_designator_sets,
    })
}

/// Set Convey Region Designator Sets Switch (10.43).
pub(crate) fn set_convey_region_designator_sets_switch(
    ctx: &mut Ctx<'_>,
    req: SetConveyRegionDesignatorSetsSwitchRequest,
) -> RtiResult<SetConveyRegionDesignatorSetsSwitchResponse> {
    federate_switches_mut(ctx)?.convey_region_designator_sets = req.value;
    Ok(SetConveyRegionDesignatorSetsSwitchResponse {})
}

/// Get Automatic Resign Directive (10.44): the directive the RTI uses when the federate is lost.
pub(crate) fn get_automatic_resign_directive(
    ctx: &mut Ctx<'_>,
    req: GetAutomaticResignDirectiveRequest,
) -> RtiResult<GetAutomaticResignDirectiveResponse> {
    let GetAutomaticResignDirectiveRequest {} = req;
    let federate = ctx.federate_handle()?;
    let directive = ctx.federation()?.expect_federate(federate)?.switches.automatic_resign_directive;
    Ok(GetAutomaticResignDirectiveResponse { result: convert::resign_action_to_proto(directive) as i32 })
}

/// Set Automatic Resign Directive (10.45). `InvalidResignAction` for a value that is not one of the six
/// resign actions.
pub(crate) fn set_automatic_resign_directive(
    ctx: &mut Ctx<'_>,
    req: SetAutomaticResignDirectiveRequest,
) -> RtiResult<SetAutomaticResignDirectiveResponse> {
    let directive = convert::resign_action_from_proto(convert::resign_action(req.value)?);
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.expect_federate_mut(federate)?.switches.automatic_resign_directive = directive;
    Ok(SetAutomaticResignDirectiveResponse {})
}

/// Get Service Reporting Switch (10.46).
pub(crate) fn get_service_reporting_switch(
    ctx: &mut Ctx<'_>,
    req: GetServiceReportingSwitchRequest,
) -> RtiResult<GetServiceReportingSwitchResponse> {
    let GetServiceReportingSwitchRequest {} = req;
    Ok(GetServiceReportingSwitchResponse { result: federate_switches(ctx)?.service_reporting })
}

/// Set Service Reporting Switch (10.47). A federate that is subscribed to the MOM interaction class
/// `HLAreportServiceInvocation` cannot enable the switch (`ReportServiceInvocationsAreSubscribed`).
pub(crate) fn set_service_reporting_switch(
    ctx: &mut Ctx<'_>,
    req: SetServiceReportingSwitchRequest,
) -> RtiResult<SetServiceReportingSwitchResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let reports = federation.report_service_invocation_class();
    // A subscription with regions (9.10) is a subscription to the reports as well.
    if req.value && reports.is_some_and(|class| federation.ddm.is_interaction_subscribed(federate, class)) {
        return Err(RtiError::new(
            ExceptionKind::ReportServiceInvocationsAreSubscribed,
            "the federate is subscribed with regions to the reports of service invocations: it cannot have its own invocations reported",
        ));
    }
    let state = federation.expect_federate_mut(federate)?;
    if req.value && reports.is_some_and(|class| state.declarations.is_interaction_subscribed(class)) {
        return Err(RtiError::new(
            ExceptionKind::ReportServiceInvocationsAreSubscribed,
            "the federate is subscribed to the reports of service invocations: it cannot have its own invocations reported",
        ));
    }
    state.switches.service_reporting = req.value;
    Ok(SetServiceReportingSwitchResponse {})
}

/// Get Exception Reporting Switch (10.48).
pub(crate) fn get_exception_reporting_switch(
    ctx: &mut Ctx<'_>,
    req: GetExceptionReportingSwitchRequest,
) -> RtiResult<GetExceptionReportingSwitchResponse> {
    let GetExceptionReportingSwitchRequest {} = req;
    Ok(GetExceptionReportingSwitchResponse { result: federate_switches(ctx)?.exception_reporting })
}

/// Set Exception Reporting Switch (10.49).
pub(crate) fn set_exception_reporting_switch(
    ctx: &mut Ctx<'_>,
    req: SetExceptionReportingSwitchRequest,
) -> RtiResult<SetExceptionReportingSwitchResponse> {
    federate_switches_mut(ctx)?.exception_reporting = req.value;
    Ok(SetExceptionReportingSwitchResponse {})
}

/// Get Send Service Reports To File Switch (10.50).
pub(crate) fn get_send_service_reports_to_file_switch(
    ctx: &mut Ctx<'_>,
    req: GetSendServiceReportsToFileSwitchRequest,
) -> RtiResult<GetSendServiceReportsToFileSwitchResponse> {
    let GetSendServiceReportsToFileSwitchRequest {} = req;
    Ok(GetSendServiceReportsToFileSwitchResponse {
        result: federate_switches(ctx)?.send_service_reports_to_file,
    })
}

/// Set Send Service Reports To File Switch (10.51).
pub(crate) fn set_send_service_reports_to_file_switch(
    ctx: &mut Ctx<'_>,
    req: SetSendServiceReportsToFileSwitchRequest,
) -> RtiResult<SetSendServiceReportsToFileSwitchResponse> {
    federate_switches_mut(ctx)?.send_service_reports_to_file = req.value;
    Ok(SetSendServiceReportsToFileSwitchResponse {})
}

/// Get Auto Provide Switch (10.52).
pub(crate) fn get_auto_provide_switch(
    ctx: &mut Ctx<'_>,
    req: GetAutoProvideSwitchRequest,
) -> RtiResult<GetAutoProvideSwitchResponse> {
    let GetAutoProvideSwitchRequest {} = req;
    Ok(GetAutoProvideSwitchResponse { result: ctx.federation()?.switches.auto_provide })
}

/// Get Delay Subscription Evaluation Switch (10.53).
pub(crate) fn get_delay_subscription_evaluation_switch(
    ctx: &mut Ctx<'_>,
    req: GetDelaySubscriptionEvaluationSwitchRequest,
) -> RtiResult<GetDelaySubscriptionEvaluationSwitchResponse> {
    let GetDelaySubscriptionEvaluationSwitchRequest {} = req;
    Ok(GetDelaySubscriptionEvaluationSwitchResponse {
        result: ctx.federation()?.switches.delay_subscription_evaluation,
    })
}

/// Get Advisories Use Known Class Switch (10.54).
pub(crate) fn get_advisories_use_known_class_switch(
    ctx: &mut Ctx<'_>,
    req: GetAdvisoriesUseKnownClassSwitchRequest,
) -> RtiResult<GetAdvisoriesUseKnownClassSwitchResponse> {
    let GetAdvisoriesUseKnownClassSwitchRequest {} = req;
    Ok(GetAdvisoriesUseKnownClassSwitchResponse {
        result: ctx.federation()?.switches.advisories_use_known_class,
    })
}

/// Get Allow Relaxed DDM Switch (10.55).
pub(crate) fn get_allow_relaxed_ddm_switch(
    ctx: &mut Ctx<'_>,
    req: GetAllowRelaxedDdmSwitchRequest,
) -> RtiResult<GetAllowRelaxedDdmSwitchResponse> {
    let GetAllowRelaxedDdmSwitchRequest {} = req;
    Ok(GetAllowRelaxedDdmSwitchResponse { result: ctx.federation()?.switches.allow_relaxed_ddm })
}

/// Get Non Regulated Grant Switch (10.56).
pub(crate) fn get_non_regulated_grant_switch(
    ctx: &mut Ctx<'_>,
    req: GetNonRegulatedGrantSwitchRequest,
) -> RtiResult<GetNonRegulatedGrantSwitchResponse> {
    let GetNonRegulatedGrantSwitchRequest {} = req;
    Ok(GetNonRegulatedGrantSwitchResponse { result: ctx.federation()?.switches.non_regulated_grant })
}
