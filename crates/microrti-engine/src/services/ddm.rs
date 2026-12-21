//! Clause 9 handlers: data distribution management.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.
//!
//! The handlers decode and check the arguments in the precedence order of the exception list of their
//! clause and change nothing when they answer with an exception; the operations are in
//! `federation::ddm`, the regions in `regions`. All of 9.2 to 9.13 is implemented.
//!
//! # Region arguments
//!
//! In every service of 9.5 to 9.13 the exceptions for the class, the attributes, the object instance and
//! the publication rank above the ones for the regions, which are checked for the whole argument in
//! this order: `InvalidRegion` (a malformed handle, a region that does not exist, a region template),
//! `RegionNotCreatedByThisFederate`, `InvalidRegionContext` (a specified dimension of the region is not
//! an available dimension of the class; only for the services that use the regions, and only for a
//! region that is paired with at least one attribute). The exceptions for the object instance name
//! (9.5), for MOM reports (9.10) and for the timestamp (9.12) rank below.
//!
//! A collection of attribute set / region set pairs is read as the union of the cross products of its
//! pairs (9.1.1). An empty region set, alone or paired with attributes, changes nothing, as the clause
//! of each service says; its other arguments are checked all the same.

use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_fom::DimensionId;
use microrti_proto::*;

use crate::convert;
use crate::dispatch::Ctx;
use crate::federation::Federation;
use crate::federation::ddm::AttributeRegions;
use crate::handles as h;
use crate::regions::RegionService;

/// The attribute sets of a collection of attribute set / region set pairs, in the order of the pairs:
/// `AttributeNotDefined` for a malformed handle and for an attribute that is not an available attribute
/// of the object class.
fn pair_attributes(
    federation: &Federation,
    class: h::ObjectClassHandle,
    pairs: Option<&AttributeSetRegionSetPairList>,
) -> RtiResult<Vec<BTreeSet<h::AttributeHandle>>> {
    let pairs = pairs.map(|list| list.attribute_set_region_set_pair.as_slice()).unwrap_or_default();
    pairs
        .iter()
        .map(|pair| {
            federation.class_attributes_arg(
                class,
                pair.attribute_set.as_ref(),
                ExceptionKind::AttributeNotDefined,
            )
        })
        .collect()
}

/// Checks the region sets of a collection of attribute set / region set pairs for `federate` and
/// returns the interpreted form of the collection. `attributes` are the attribute sets of the pairs
/// ([`pair_attributes`]) and `available` the available dimensions of the class the service refers to.
///
/// Exceptions, for all pairs together: `InvalidRegion`, `RegionNotCreatedByThisFederate`,
/// `InvalidRegionContext` (see the module documentation).
fn pair_regions(
    federation: &Federation,
    federate: h::FederateHandle,
    service: RegionService,
    attributes: Vec<BTreeSet<h::AttributeHandle>>,
    pairs: Option<&AttributeSetRegionSetPairList>,
    available: &BTreeSet<DimensionId>,
) -> RtiResult<AttributeRegions> {
    let pairs = pairs.map(|list| list.attribute_set_region_set_pair.as_slice()).unwrap_or_default();
    let region_sets: Vec<BTreeSet<h::RegionHandle>> = pairs
        .iter()
        .map(|pair| convert::decode_handle_set(pair.region_set.as_ref(), ExceptionKind::InvalidRegion))
        .collect::<RtiResult<_>>()?;
    let store = &federation.ddm.regions;
    store.check_region_designators(federate, region_sets.iter().flatten().copied())?;
    let used = attributes.iter().zip(&region_sets).filter(|(attributes, _)| !attributes.is_empty());
    store.check_region_context(service, used.flat_map(|(_, regions)| regions.iter().copied()), available)?;

    let mut interpreted = AttributeRegions::new();
    for (attributes, regions) in attributes.iter().zip(&region_sets) {
        if regions.is_empty() {
            continue;
        }
        for attribute in attributes {
            interpreted.entry(*attribute).or_default().extend(regions.iter().copied());
        }
    }
    Ok(interpreted)
}

/// Checks a set of region designators that is an argument of its own (9.10 to 9.12) for `federate`:
/// `InvalidRegion`, `RegionNotCreatedByThisFederate`, `InvalidRegionContext`.
fn region_set(
    federation: &Federation,
    federate: h::FederateHandle,
    service: RegionService,
    regions: Option<&RegionHandleSet>,
    available: &BTreeSet<DimensionId>,
) -> RtiResult<BTreeSet<h::RegionHandle>> {
    let regions: BTreeSet<h::RegionHandle> =
        convert::decode_handle_set(regions, ExceptionKind::InvalidRegion)?;
    federation.ddm.regions.validate_regions(federate, service, regions.iter().copied(), available)?;
    Ok(regions)
}

/// Create Region (9.2): a region template with the given dimensions, possibly none.
/// `InvalidDimensionHandle` for a malformed handle and for a handle that is not a dimension of the FDD.
pub(crate) fn create_region(ctx: &mut Ctx<'_>, req: CreateRegionRequest) -> RtiResult<CreateRegionResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let dimensions: BTreeSet<h::DimensionHandle> =
        convert::decode_handle_set(req.dimensions.as_ref(), ExceptionKind::InvalidDimensionHandle)?;
    let region = federation.ddm.regions.create_region(federate, &dimensions)?;
    Ok(CreateRegionResponse { result: Some(region.to_proto()) })
}

/// Commit Region Modifications (9.3) for a set of regions, all or none.
///
/// Checks in the precedence of 9.3.5: every region exists and is a region specification or a region
/// template with range bounds for all its dimensions (`InvalidRegion`), the federate created every
/// region (`RegionNotCreatedByThisFederate`). Afterwards discovery is evaluated for what the modified
/// regions are used for.
pub(crate) fn commit_region_modifications(
    ctx: &mut Ctx<'_>,
    req: CommitRegionModificationsRequest,
) -> RtiResult<CommitRegionModificationsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let regions: BTreeSet<h::RegionHandle> =
        convert::decode_handle_set(req.regions.as_ref(), ExceptionKind::InvalidRegion)?;
    federation.commit_region_modifications(federate, &regions)?;
    Ok(CommitRegionModificationsResponse {})
}

/// Delete Region (9.4), for a region template or a region specification.
///
/// Checks in the precedence of 9.4.5: the region exists (`InvalidRegion`), the federate created it
/// (`RegionNotCreatedByThisFederate`), it is not used for update or subscription
/// (`RegionInUseForUpdateOrSubscription`). An update association with an attribute the federate does not
/// own waits for ownership and does not count (9.1.3.2 a): it is dropped with the region.
pub(crate) fn delete_region(ctx: &mut Ctx<'_>, req: DeleteRegionRequest) -> RtiResult<DeleteRegionResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let region: h::RegionHandle = convert::decode_handle(req.region.as_ref(), ExceptionKind::InvalidRegion)?;
    federation.delete_region(federate, region)?;
    Ok(DeleteRegionResponse {})
}

/// Register Object Instance With Regions (9.5) with a name the RTI creates.
pub(crate) fn register_object_instance_with_regions(
    ctx: &mut Ctx<'_>,
    req: RegisterObjectInstanceWithRegionsRequest,
) -> RtiResult<RegisterObjectInstanceWithRegionsResponse> {
    let result = register(ctx, req.object_class.as_ref(), req.attributes_and_regions.as_ref(), None)?;
    Ok(RegisterObjectInstanceWithRegionsResponse { result: Some(result) })
}

/// Register Object Instance With Regions (9.5) with a name the federate has reserved.
pub(crate) fn register_object_instance_with_name_and_regions(
    ctx: &mut Ctx<'_>,
    req: RegisterObjectInstanceWithNameAndRegionsRequest,
) -> RtiResult<RegisterObjectInstanceWithNameAndRegionsResponse> {
    let name = Some(req.object_instance_name);
    let result = register(ctx, req.object_class.as_ref(), req.attributes_and_regions.as_ref(), name)?;
    Ok(RegisterObjectInstanceWithNameAndRegionsResponse { result: Some(result) })
}

/// The Register Object Instance With Regions service for both alternatives.
///
/// Checks in the precedence of 9.5.5: the object class is defined (`ObjectClassNotDefined`), the
/// attributes are available attributes of it (`AttributeNotDefined`), the federate publishes the class
/// (`ObjectClassNotPublished`) and every attribute of the argument (`AttributeNotPublished`), the
/// regions (see the module documentation), the federate holds the reservation of the name
/// (`ObjectInstanceNameNotReserved`), no existing object instance has the name
/// (`ObjectInstanceNameInUse`).
///
/// The federate owns the instance attributes it publishes, as with Register Object Instance (6.8). An
/// attribute that is paired with regions uses them for update from the start; every other attribute
/// uses the default region.
fn register(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    pairs: Option<&AttributeSetRegionSetPairList>,
    name: Option<String>,
) -> RtiResult<ObjectInstanceHandle> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation.object_class_arg(object_class, ExceptionKind::ObjectClassNotDefined)?;
    let attributes = pair_attributes(federation, class, pairs)?;
    let declarations = &federation.expect_federate(federate)?.declarations;
    if !declarations.is_class_published(class) {
        let class_name = federation.fdd().object_class_name(class.into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::ObjectClassNotPublished,
            format!("the federate does not publish an attribute of object class {class_name}"),
        ));
    }
    let unpublished = attributes
        .iter()
        .flatten()
        .find(|attribute| !declarations.is_attribute_published(class, **attribute));
    if let Some(attribute) = unpublished {
        let name = federation.fdd().attribute_name((*attribute).into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::AttributeNotPublished,
            format!("the federate does not publish the attribute {name} of the object class"),
        ));
    }
    let service = RegionService::RegisterObjectInstanceWithRegions;
    let available = federation.available_object_dimensions(class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    if let Some(name) = &name {
        if federation.objects.reservation_holder(name) != Some(federate) {
            return Err(RtiError::new(
                ExceptionKind::ObjectInstanceNameNotReserved,
                format!("the federate does not hold a reservation for the object instance name '{name}'"),
            ));
        }
        if let Some(existing) = federation.objects.handle_by_name(name) {
            return Err(RtiError::new(
                ExceptionKind::ObjectInstanceNameInUse,
                format!("object instance {existing} has the name '{name}'"),
            ));
        }
    }
    let instance = federation.register_object_instance_with_regions(federate, class, name, &regions)?;
    Ok(instance.to_proto())
}

/// Associate Regions For Updates (9.6).
///
/// Checks in the precedence of 9.6.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attributes are available attributes of its known class
/// (`AttributeNotDefined`), the regions (see the module documentation; the available dimensions are
/// those of the known class). The federate need not own the attributes: an association with an
/// attribute it does not own takes effect when it acquires the attribute (9.1.3.2 a).
pub(crate) fn associate_regions_for_updates(
    ctx: &mut Ctx<'_>,
    req: AssociateRegionsForUpdatesRequest,
) -> RtiResult<AssociateRegionsForUpdatesResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let pairs = req.attributes_and_regions.as_ref();
    let attributes = pair_attributes(federation, known_class, pairs)?;
    let service = RegionService::AssociateRegionsForUpdates;
    let available = federation.available_object_dimensions(known_class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    federation.associate_regions_for_updates(federate, instance, &regions);
    Ok(AssociateRegionsForUpdatesResponse {})
}

/// Unassociate Regions For Updates (9.7).
///
/// Checks in the precedence of 9.7.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attributes are available attributes of its known class
/// (`AttributeNotDefined`), the regions (`InvalidRegion`, `RegionNotCreatedByThisFederate`). Regions
/// that are not associated with an attribute are ignored.
pub(crate) fn unassociate_regions_for_updates(
    ctx: &mut Ctx<'_>,
    req: UnassociateRegionsForUpdatesRequest,
) -> RtiResult<UnassociateRegionsForUpdatesResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let pairs = req.attributes_and_regions.as_ref();
    let attributes = pair_attributes(federation, known_class, pairs)?;
    let service = RegionService::UnassociateRegionsForUpdates;
    let available = federation.available_object_dimensions(known_class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    federation.unassociate_regions_for_updates(federate, instance, &regions);
    Ok(UnassociateRegionsForUpdatesResponse {})
}

/// Subscribe Object Class Attributes With Regions (9.8), actively or passively, with the default update
/// rate.
pub(crate) fn subscribe_object_class_attributes_with_regions(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesWithRegionsRequest,
) -> RtiResult<SubscribeObjectClassAttributesWithRegionsResponse> {
    let pairs = req.attributes_and_regions.as_ref();
    subscribe_attributes(ctx, req.object_class.as_ref(), pairs, req.active, None)?;
    Ok(SubscribeObjectClassAttributesWithRegionsResponse {})
}

/// Subscribe Object Class Attributes With Regions (9.8), actively or passively, with an update rate
/// designator.
pub(crate) fn subscribe_object_class_attributes_with_regions_and_rate(
    ctx: &mut Ctx<'_>,
    req: SubscribeObjectClassAttributesWithRegionsAndRateRequest,
) -> RtiResult<SubscribeObjectClassAttributesWithRegionsAndRateResponse> {
    let pairs = req.attributes_and_regions.as_ref();
    let rate = Some(req.update_rate_designator.as_str());
    subscribe_attributes(ctx, req.object_class.as_ref(), pairs, req.active, rate)?;
    Ok(SubscribeObjectClassAttributesWithRegionsAndRateResponse {})
}

/// The Subscribe Object Class Attributes With Regions service for both alternatives.
///
/// Checks in the precedence of 9.8.5: the update rate designator is defined in the FDD
/// (`InvalidUpdateRateDesignator`, for the alternative that has the argument), the object class is
/// defined (`ObjectClassNotDefined`), the attributes are available attributes of it
/// (`AttributeNotDefined`), the regions (see the module documentation).
fn subscribe_attributes(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    pairs: Option<&AttributeSetRegionSetPairList>,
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
    let attributes = pair_attributes(federation, class, pairs)?;
    let service = RegionService::SubscribeObjectClassAttributesWithRegions;
    let available = federation.available_object_dimensions(class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    federation.subscribe_object_class_attributes_with_regions(federate, class, &regions, active, update_rate);
    Ok(())
}

/// Unsubscribe Object Class Attributes With Regions (9.9).
///
/// Checks in the precedence of 9.9.5: the object class is defined (`ObjectClassNotDefined`), the
/// attributes are available attributes of it (`AttributeNotDefined`), the regions (`InvalidRegion`,
/// `RegionNotCreatedByThisFederate`). Regions that are not used for subscription of an attribute are
/// ignored.
pub(crate) fn unsubscribe_object_class_attributes_with_regions(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeObjectClassAttributesWithRegionsRequest,
) -> RtiResult<UnsubscribeObjectClassAttributesWithRegionsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let pairs = req.attributes_and_regions.as_ref();
    let attributes = pair_attributes(federation, class, pairs)?;
    let service = RegionService::UnsubscribeObjectClassAttributesWithRegions;
    let available = federation.available_object_dimensions(class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    federation.unsubscribe_object_class_attributes_with_regions(federate, class, &regions);
    Ok(UnsubscribeObjectClassAttributesWithRegionsResponse {})
}

/// Subscribe Interaction Class With Regions (9.10), actively or passively.
///
/// Checks in the precedence of 9.10.5: the interaction class is defined
/// (`InteractionClassNotDefined`), the regions (see the module documentation); a federate whose Service
/// Reporting Switch is enabled cannot subscribe to the MOM interaction class
/// `HLAreportServiceInvocation` (`FederateServiceInvocationsAreBeingReportedViaMOM`).
pub(crate) fn subscribe_interaction_class_with_regions(
    ctx: &mut Ctx<'_>,
    req: SubscribeInteractionClassWithRegionsRequest,
) -> RtiResult<SubscribeInteractionClassWithRegionsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    let service = RegionService::SubscribeInteractionClassWithRegions;
    let available = federation.available_interaction_dimensions(class);
    let regions = region_set(federation, federate, service, req.regions.as_ref(), available)?;
    let reporting = federation.expect_federate(federate)?.switches.service_reporting;
    if reporting && federation.report_service_invocation_class() == Some(class) {
        return Err(RtiError::new(
            ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM,
            "the Service Reporting Switch of the federate is enabled: it cannot subscribe to the reports of service invocations",
        ));
    }
    federation.subscribe_interaction_class_with_regions(federate, class, &regions, req.active);
    Ok(SubscribeInteractionClassWithRegionsResponse {})
}

/// Unsubscribe Interaction Class With Regions (9.11).
///
/// Checks in the precedence of 9.11.5: the interaction class is defined
/// (`InteractionClassNotDefined`), the regions (`InvalidRegion`, `RegionNotCreatedByThisFederate`).
/// Regions that are not used for subscription of the class are ignored.
pub(crate) fn unsubscribe_interaction_class_with_regions(
    ctx: &mut Ctx<'_>,
    req: UnsubscribeInteractionClassWithRegionsRequest,
) -> RtiResult<UnsubscribeInteractionClassWithRegionsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    let service = RegionService::UnsubscribeInteractionClassWithRegions;
    let available = federation.available_interaction_dimensions(class);
    let regions = region_set(federation, federate, service, req.regions.as_ref(), available)?;
    federation.unsubscribe_interaction_class_with_regions(federate, class, &regions);
    Ok(UnsubscribeInteractionClassWithRegionsResponse {})
}

/// Send Interaction With Regions (9.12) without timestamp.
pub(crate) fn send_interaction_with_regions(
    ctx: &mut Ctx<'_>,
    req: SendInteractionWithRegionsRequest,
) -> RtiResult<SendInteractionWithRegionsResponse> {
    send(
        ctx,
        req.interaction_class.as_ref(),
        req.parameter_values.as_ref(),
        req.regions.as_ref(),
        &req.user_supplied_tag,
        None,
    )?;
    Ok(SendInteractionWithRegionsResponse {})
}

/// Send Interaction With Regions (9.12) with timestamp.
pub(crate) fn send_interaction_with_regions_and_time(
    ctx: &mut Ctx<'_>,
    req: SendInteractionWithRegionsAndTimeRequest,
) -> RtiResult<SendInteractionWithRegionsAndTimeResponse> {
    let result = send(
        ctx,
        req.interaction_class.as_ref(),
        req.parameter_values.as_ref(),
        req.regions.as_ref(),
        &req.user_supplied_tag,
        Some(req.time.as_ref()),
    )?;
    Ok(SendInteractionWithRegionsAndTimeResponse { result: Some(result) })
}

/// The Send Interaction With Regions service for both alternatives. `time` is `None` for the
/// alternative without timestamp and the field of the request otherwise.
///
/// Checks in the precedence of 9.12.5: the interaction class is defined
/// (`InteractionClassNotDefined`), the parameters are available parameters of it
/// (`InteractionParameterNotDefined`), the federate publishes the class
/// (`InteractionClassNotPublished`), the regions (see the module documentation), the timestamp is valid
/// (`InvalidLogicalTime`: it decodes, and a time-regulating federate that sends the class in timestamp
/// order may use it, 8.1.5).
///
/// With an empty region set the interaction is not sent, and there is no message retraction
/// designator.
fn send(
    ctx: &mut Ctx<'_>,
    interaction_class: Option<&InteractionClassHandle>,
    parameter_values: Option<&ParameterHandleValueMap>,
    regions: Option<&RegionHandleSet>,
    tag: &Bytes,
    time: Option<Option<&LogicalTime>>,
) -> RtiResult<MessageRetractionReturn> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.interaction_class_arg(interaction_class, ExceptionKind::InteractionClassNotDefined)?;
    let values =
        convert::decode_parameter_values(parameter_values, ExceptionKind::InteractionParameterNotDefined)?;
    for parameter in values.keys() {
        federation.check_class_parameter(class, *parameter, ExceptionKind::InteractionParameterNotDefined)?;
    }
    if !federation.expect_federate(federate)?.declarations.is_interaction_published(class) {
        let class_name = federation.fdd().interaction_class_name(class.into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::InteractionClassNotPublished,
            format!("the federate does not publish the interaction class {class_name}"),
        ));
    }
    let service = RegionService::SendInteractionWithRegions;
    let available = federation.available_interaction_dimensions(class);
    let regions = region_set(federation, federate, service, regions, available)?;
    let timestamp = match time {
        None => None,
        Some(value) => Some(federation.timestamp_arg(federate, value)?),
    };
    // TIME MANAGEMENT (8.1.5): the constraint on the timestamp of a timestamp-order message, as in 6.12.
    federation.check_interaction_timestamp(federate, class, timestamp)?;
    if regions.is_empty() {
        return Ok(convert::retraction_return(None));
    }
    let retraction =
        federation.send_interaction_with_regions(federate, class, &values, tag, timestamp, Some(&regions));
    Ok(convert::retraction_return(retraction))
}

/// Request Attribute Value Update With Regions (9.13).
///
/// Checks in the precedence of 9.13.5: the object class is defined (`ObjectClassNotDefined`), the
/// attributes are available attributes of it (`AttributeNotDefined`), the regions (see the module
/// documentation). The owners are asked with Provide Attribute Value Update † (6.22).
pub(crate) fn request_attribute_value_update_with_regions(
    ctx: &mut Ctx<'_>,
    req: RequestAttributeValueUpdateWithRegionsRequest,
) -> RtiResult<RequestAttributeValueUpdateWithRegionsResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let pairs = req.attributes_and_regions.as_ref();
    let attributes = pair_attributes(federation, class, pairs)?;
    let service = RegionService::RequestAttributeValueUpdateWithRegions;
    let available = federation.available_object_dimensions(class);
    let regions = pair_regions(federation, federate, service, attributes, pairs, available)?;
    federation.request_attribute_value_update_with_regions(federate, class, &regions, &req.user_supplied_tag);
    Ok(RequestAttributeValueUpdateWithRegionsResponse {})
}
