//! Clause 6 handlers: object management.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.
//!
//! The handlers decode and check the arguments in the precedence order of the exception list of their
//! clause; the operations are in `federation::objects` and, for 6.14 and 6.18 to 6.33, in the files of
//! `federation` named in each handler. Implemented: 6.2 to 6.33.
//!
//! Timestamps: a supplied timestamp is decoded and checked against the rules of clause 8
//! (`InvalidLogicalTime`: not a logical time of the federation execution, too early for a
//! time-regulating federate, or later than the deletion the federate has scheduled for the object
//! instance, 6.10.3 i). Whether the message is sent in timestamp order, and whether the service returns
//! a message retraction designator, is decided by `federation/time.rs` (table 2 of 8.1.4); the order
//! types and the retraction designator of the callbacks are stamped at delivery (12.10).
//!
//! Precedence: the exceptions of a service are listed in order of increasing precedence (1.5), so each
//! handler checks its arguments from the last exception of the list to the first.

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::*;

use crate::convert;
use crate::dispatch::Ctx;
use crate::federation::delivery::DeliveryClass;
use crate::federation::objects::is_legal_instance_name;

/// `IllegalName` for a name a federate cannot reserve (6.2, 6.5): it begins with `HLA` or is empty.
fn check_legal_name(name: &str) -> RtiResult<()> {
    if is_legal_instance_name(name) {
        return Ok(());
    }
    let message = if name.is_empty() {
        "an object instance name cannot be empty".to_owned()
    } else {
        format!("the object instance name '{name}' begins with \"HLA\", which is reserved for the RTI")
    };
    Err(RtiError::new(ExceptionKind::IllegalName, message))
}

/// The names of a request in the order given, each once.
fn unique_names(names: Vec<String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

/// Reserve Object Instance Name (6.2). Checks: the name is legal (`IllegalName`).
///
/// The result comes as Object Instance Name Reserved † (6.3): succeeded when nobody holds a reservation
/// for the name and no existing object instance has it, failed otherwise (also when the federate itself
/// holds the reservation already).
pub(crate) fn reserve_object_instance_name(
    ctx: &mut Ctx<'_>,
    req: ReserveObjectInstanceNameRequest,
) -> RtiResult<ReserveObjectInstanceNameResponse> {
    let object_instance_name = req.object_instance_name;
    check_legal_name(&object_instance_name)?;
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let callback = if federation.objects.reserve(&object_instance_name, federate) {
        Callback::ObjectInstanceNameReservationSucceeded(ObjectInstanceNameReservationSucceeded {
            object_instance_name,
        })
    } else {
        Callback::ObjectInstanceNameReservationFailed(ObjectInstanceNameReservationFailed {
            object_instance_name,
        })
    };
    federation.deliver(federate, callback, DeliveryClass::Callback);
    Ok(ReserveObjectInstanceNameResponse {})
}

/// Release Object Instance Name (6.4). Checks: the federate holds the reservation of the name
/// (`ObjectInstanceNameNotReserved`). An object instance registered with the name keeps it.
pub(crate) fn release_object_instance_name(
    ctx: &mut Ctx<'_>,
    req: ReleaseObjectInstanceNameRequest,
) -> RtiResult<ReleaseObjectInstanceNameResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    if !federation.objects.release(&req.object_instance_name, federate) {
        return Err(not_reserved(&req.object_instance_name));
    }
    Ok(ReleaseObjectInstanceNameResponse {})
}

fn not_reserved(name: &str) -> RtiError {
    RtiError::new(
        ExceptionKind::ObjectInstanceNameNotReserved,
        format!("the federate does not hold a reservation for the object instance name '{name}'"),
    )
}

/// Reserve Multiple Object Instance Names (6.5). Checks in the precedence of 6.5.5: every name is legal
/// (`IllegalName`), the set is not empty (`NameSetWasEmpty`).
///
/// The result comes as Multiple Object Instance Names Reserved † (6.6) for the whole set: succeeded
/// when every name could be reserved, failed, with no name reserved, otherwise. The callback lists the
/// names in the order of the request, each once.
pub(crate) fn reserve_multiple_object_instance_names(
    ctx: &mut Ctx<'_>,
    req: ReserveMultipleObjectInstanceNamesRequest,
) -> RtiResult<ReserveMultipleObjectInstanceNamesResponse> {
    let object_instance_names = unique_names(req.object_instance_names);
    for name in &object_instance_names {
        check_legal_name(name)?;
    }
    if object_instance_names.is_empty() {
        return Err(RtiError::new(ExceptionKind::NameSetWasEmpty, "no object instance name was supplied"));
    }
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let callback = if federation.objects.reserve_all(&object_instance_names, federate) {
        Callback::MultipleObjectInstanceNameReservationSucceeded(
            MultipleObjectInstanceNameReservationSucceeded { object_instance_names },
        )
    } else {
        Callback::MultipleObjectInstanceNameReservationFailed(MultipleObjectInstanceNameReservationFailed {
            object_instance_names,
        })
    };
    federation.deliver(federate, callback, DeliveryClass::Callback);
    Ok(ReserveMultipleObjectInstanceNamesResponse {})
}

/// Release Multiple Object Instance Names (6.7). Checks: the federate holds the reservation of every
/// name (`ObjectInstanceNameNotReserved`); one name it does not hold aborts the release of all.
pub(crate) fn release_multiple_object_instance_names(
    ctx: &mut Ctx<'_>,
    req: ReleaseMultipleObjectInstanceNamesRequest,
) -> RtiResult<ReleaseMultipleObjectInstanceNamesResponse> {
    let names = unique_names(req.object_instance_names);
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    if let Some(name) =
        names.iter().find(|name| federation.objects.reservation_holder(name) != Some(federate))
    {
        return Err(not_reserved(name));
    }
    for name in &names {
        federation.objects.release(name, federate);
    }
    Ok(ReleaseMultipleObjectInstanceNamesResponse {})
}

/// Register Object Instance (6.8) with a name the RTI creates.
pub(crate) fn register_object_instance(
    ctx: &mut Ctx<'_>,
    req: RegisterObjectInstanceRequest,
) -> RtiResult<RegisterObjectInstanceResponse> {
    let result = register(ctx, req.object_class.as_ref(), None)?;
    Ok(RegisterObjectInstanceResponse { result: Some(result) })
}

/// Register Object Instance (6.8) with a name the federate has reserved.
pub(crate) fn register_object_instance_with_name(
    ctx: &mut Ctx<'_>,
    req: RegisterObjectInstanceWithNameRequest,
) -> RtiResult<RegisterObjectInstanceWithNameResponse> {
    let result = register(ctx, req.object_class.as_ref(), Some(req.object_instance_name))?;
    Ok(RegisterObjectInstanceWithNameResponse { result: Some(result) })
}

/// The Register Object Instance service for both alternatives.
///
/// Checks in the precedence of 6.8.5: the object class is defined (`ObjectClassNotDefined`), the
/// federate publishes it (`ObjectClassNotPublished`), the federate holds the reservation of the name
/// (`ObjectInstanceNameNotReserved`), no existing object instance has the name
/// (`ObjectInstanceNameInUse`).
fn register(
    ctx: &mut Ctx<'_>,
    object_class: Option<&ObjectClassHandle>,
    name: Option<String>,
) -> RtiResult<ObjectInstanceHandle> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation.object_class_arg(object_class, ExceptionKind::ObjectClassNotDefined)?;
    if !federation.expect_federate(federate)?.declarations.is_class_published(class) {
        let class_name = federation.fdd().object_class_name(class.into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::ObjectClassNotPublished,
            format!("the federate does not publish an attribute of object class {class_name}"),
        ));
    }
    if let Some(name) = &name {
        if federation.objects.reservation_holder(name) != Some(federate) {
            return Err(not_reserved(name));
        }
        if let Some(existing) = federation.objects.handle_by_name(name) {
            return Err(RtiError::new(
                ExceptionKind::ObjectInstanceNameInUse,
                format!("object instance {existing} has the name '{name}'"),
            ));
        }
    }
    let instance = federation.register_object_instance(federate, class, name)?;
    Ok(instance.to_proto())
}

/// Update Attribute Values (6.10) without timestamp.
pub(crate) fn update_attribute_values(
    ctx: &mut Ctx<'_>,
    req: UpdateAttributeValuesRequest,
) -> RtiResult<UpdateAttributeValuesResponse> {
    update(ctx, req.object_instance.as_ref(), req.attribute_values.as_ref(), &req.user_supplied_tag, None)?;
    Ok(UpdateAttributeValuesResponse {})
}

/// Update Attribute Values (6.10) with timestamp.
pub(crate) fn update_attribute_values_with_time(
    ctx: &mut Ctx<'_>,
    req: UpdateAttributeValuesWithTimeRequest,
) -> RtiResult<UpdateAttributeValuesWithTimeResponse> {
    let time = Some(req.time.as_ref());
    let result = update(
        ctx,
        req.object_instance.as_ref(),
        req.attribute_values.as_ref(),
        &req.user_supplied_tag,
        time,
    )?;
    Ok(UpdateAttributeValuesWithTimeResponse { result: Some(result) })
}

/// The Update Attribute Values service for both alternatives. `time` is `None` for the alternative
/// without timestamp and the field of the request otherwise.
///
/// Checks in the precedence of 6.10.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attributes are available attributes of its known class
/// (`AttributeNotDefined`), the federate owns the instance attributes (`AttributeNotOwned`), the
/// timestamp is valid (`InvalidLogicalTime`).
fn update(
    ctx: &mut Ctx<'_>,
    object_instance: Option<&ObjectInstanceHandle>,
    attribute_values: Option<&AttributeHandleValueMap>,
    tag: &Bytes,
    time: Option<Option<&LogicalTime>>,
) -> RtiResult<MessageRetractionReturn> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) = federation.known_object_instance_arg(federate, object_instance)?;
    let values = convert::decode_attribute_values(attribute_values, ExceptionKind::AttributeNotDefined)?;
    for attribute in values.keys() {
        federation.check_class_attribute(known_class, *attribute, ExceptionKind::AttributeNotDefined)?;
    }
    if let Some(attribute) = values.keys().find(|attribute| !federation.owns(federate, instance, **attribute))
    {
        let name = federation.fdd().attribute_name((*attribute).into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::AttributeNotOwned,
            format!("the federate does not own the attribute {name} of object instance {instance}"),
        ));
    }
    let timestamp = match time {
        None => None,
        Some(value) => Some(federation.timestamp_arg(federate, value)?),
    };
    federation.check_update_timestamp(federate, instance, values.keys(), timestamp)?;
    let retraction = federation.update_attribute_values(federate, instance, &values, tag, timestamp);
    Ok(convert::retraction_return(retraction))
}

/// Send Interaction (6.12) without timestamp.
pub(crate) fn send_interaction(
    ctx: &mut Ctx<'_>,
    req: SendInteractionRequest,
) -> RtiResult<SendInteractionResponse> {
    send(ctx, req.interaction_class.as_ref(), req.parameter_values.as_ref(), &req.user_supplied_tag, None)?;
    Ok(SendInteractionResponse {})
}

/// Send Interaction (6.12) with timestamp.
pub(crate) fn send_interaction_with_time(
    ctx: &mut Ctx<'_>,
    req: SendInteractionWithTimeRequest,
) -> RtiResult<SendInteractionWithTimeResponse> {
    let time = Some(req.time.as_ref());
    let result = send(
        ctx,
        req.interaction_class.as_ref(),
        req.parameter_values.as_ref(),
        &req.user_supplied_tag,
        time,
    )?;
    Ok(SendInteractionWithTimeResponse { result: Some(result) })
}

/// The Send Interaction service for both alternatives. `time` is `None` for the alternative without
/// timestamp and the field of the request otherwise.
///
/// Checks in the precedence of 6.12.5: the interaction class is defined (`InteractionClassNotDefined`),
/// the parameters are available parameters of it (`InteractionParameterNotDefined`), the federate
/// publishes the class (`InteractionClassNotPublished`), the timestamp is valid (`InvalidLogicalTime`).
fn send(
    ctx: &mut Ctx<'_>,
    interaction_class: Option<&InteractionClassHandle>,
    parameter_values: Option<&ParameterHandleValueMap>,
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
    let timestamp = match time {
        None => None,
        Some(value) => Some(federation.timestamp_arg(federate, value)?),
    };
    federation.check_interaction_timestamp(federate, class, timestamp)?;
    let retraction = federation.send_interaction(federate, class, &values, tag, timestamp);
    Ok(convert::retraction_return(retraction))
}

/// Send Directed Interaction (6.14) without timestamp. The checks, in the precedence of 6.14.5, and the
/// routing are in `federation::directed`.
pub(crate) fn send_directed_interaction(
    ctx: &mut Ctx<'_>,
    req: SendDirectedInteractionRequest,
) -> RtiResult<SendDirectedInteractionResponse> {
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.send_directed_interaction_checked(
        federate,
        req.interaction_class.as_ref(),
        req.object_instance.as_ref(),
        req.parameter_values.as_ref(),
        &req.user_supplied_tag,
        None,
    )?;
    Ok(SendDirectedInteractionResponse {})
}

/// Send Directed Interaction (6.14) with timestamp.
pub(crate) fn send_directed_interaction_with_time(
    ctx: &mut Ctx<'_>,
    req: SendDirectedInteractionWithTimeRequest,
) -> RtiResult<SendDirectedInteractionWithTimeResponse> {
    let federate = ctx.federate_handle()?;
    let result = ctx.federation_mut()?.send_directed_interaction_checked(
        federate,
        req.interaction_class.as_ref(),
        req.object_instance.as_ref(),
        req.parameter_values.as_ref(),
        &req.user_supplied_tag,
        Some(req.time.as_ref()),
    )?;
    Ok(SendDirectedInteractionWithTimeResponse { result: Some(result) })
}

/// Delete Object Instance (6.16) without timestamp.
pub(crate) fn delete_object_instance(
    ctx: &mut Ctx<'_>,
    req: DeleteObjectInstanceRequest,
) -> RtiResult<DeleteObjectInstanceResponse> {
    delete(ctx, req.object_instance.as_ref(), &req.user_supplied_tag, None)?;
    Ok(DeleteObjectInstanceResponse {})
}

/// Delete Object Instance (6.16) with timestamp.
pub(crate) fn delete_object_instance_with_time(
    ctx: &mut Ctx<'_>,
    req: DeleteObjectInstanceWithTimeRequest,
) -> RtiResult<DeleteObjectInstanceWithTimeResponse> {
    let result = delete(ctx, req.object_instance.as_ref(), &req.user_supplied_tag, Some(req.time.as_ref()))?;
    Ok(DeleteObjectInstanceWithTimeResponse { result: Some(result) })
}

/// The Delete Object Instance service for both alternatives. `time` is `None` for the alternative
/// without timestamp and the field of the request otherwise.
///
/// Checks in the precedence of 6.16.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), it owns `HLAprivilegeToDeleteObject` of the instance
/// (`DeletePrivilegeNotHeld`), the timestamp is valid (`InvalidLogicalTime`).
fn delete(
    ctx: &mut Ctx<'_>,
    object_instance: Option<&ObjectInstanceHandle>,
    tag: &Bytes,
    time: Option<Option<&LogicalTime>>,
) -> RtiResult<MessageRetractionReturn> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, object_instance)?;
    let holds_privilege = federation
        .privilege_to_delete()
        .is_some_and(|privilege| federation.owns(federate, instance, privilege));
    if !holds_privilege {
        return Err(RtiError::new(
            ExceptionKind::DeletePrivilegeNotHeld,
            format!("the federate does not own HLAprivilegeToDeleteObject of object instance {instance}"),
        ));
    }
    let timestamp = match time {
        None => None,
        Some(value) => Some(federation.timestamp_arg(federate, value)?),
    };
    federation.check_delete_timestamp(federate, instance, timestamp)?;
    let retraction = federation.delete_object_instance(instance, Some(federate), tag, timestamp);
    Ok(convert::retraction_return(retraction))
}

/// Local Delete Object Instance (6.18).
///
/// Checks in the precedence of 6.18.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), it owns no attribute of it (`FederateOwnsAttributes`), it is not
/// acquiring an attribute of it (`OwnershipAcquisitionPending`).
///
/// The federate discovers the instance again at once when the conditions of discovery still hold
/// (`federation/local_delete.rs`).
pub(crate) fn local_delete_object_instance(
    ctx: &mut Ctx<'_>,
    req: LocalDeleteObjectInstanceRequest,
) -> RtiResult<LocalDeleteObjectInstanceResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, _) = federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    if federation.objects.get(instance).is_some_and(|object| object.has_attribute_owned_by(federate)) {
        return Err(RtiError::new(
            ExceptionKind::FederateOwnsAttributes,
            format!("the federate owns instance attributes of object instance {instance}"),
        ));
    }
    if federation.is_acquiring_attributes_of(federate, instance) {
        return Err(RtiError::new(
            ExceptionKind::OwnershipAcquisitionPending,
            format!("the federate is acquiring instance attributes of object instance {instance}"),
        ));
    }
    federation.local_delete_object_instance(federate, instance)?;
    Ok(LocalDeleteObjectInstanceResponse {})
}

/// Request Attribute Value Update (6.21) for one object instance.
///
/// Checks in the precedence of 6.21.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attributes are available attributes of its known class
/// (`AttributeNotDefined`).
///
/// Every other federate that owns some of the attributes gets one Provide Attribute Value Update †
/// (6.22) with the user-supplied tag; unowned attributes are solicited from nobody.
pub(crate) fn request_instance_attribute_value_update(
    ctx: &mut Ctx<'_>,
    req: RequestInstanceAttributeValueUpdateRequest,
) -> RtiResult<RequestInstanceAttributeValueUpdateResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attributes = federation.class_attributes_arg(
        known_class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    federation.request_instance_attribute_value_update(
        federate,
        instance,
        &attributes,
        &req.user_supplied_tag,
    );
    Ok(RequestInstanceAttributeValueUpdateResponse {})
}

/// Request Attribute Value Update (6.21) for an object class: all object instances registered at the
/// class or at a subclass of it.
///
/// Checks in the precedence of 6.21.5: the object class is defined (`ObjectClassNotDefined`), the
/// attributes are available attributes of it (`AttributeNotDefined`).
pub(crate) fn request_class_attribute_value_update(
    ctx: &mut Ctx<'_>,
    req: RequestClassAttributeValueUpdateRequest,
) -> RtiResult<RequestClassAttributeValueUpdateResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    federation.request_class_attribute_value_update(federate, class, &attributes, &req.user_supplied_tag);
    Ok(RequestClassAttributeValueUpdateResponse {})
}

/// Request Attribute Transportation Type Change (6.25).
///
/// Checks in the precedence of 6.25.5: the transportation type is one of the FDD
/// (`InvalidTransportationTypeHandle`), the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attributes are available attributes of its known class
/// (`AttributeNotDefined`), the federate owns the instance attributes (`AttributeNotOwned`).
/// `AttributeAlreadyBeingChanged` cannot happen: a change is complete when this service returns
/// (`federation/transportation.rs`).
///
/// The federate gets Confirm Attribute Transportation Type Change † (6.26) with all attributes.
pub(crate) fn request_attribute_transportation_type_change(
    ctx: &mut Ctx<'_>,
    req: RequestAttributeTransportationTypeChangeRequest,
) -> RtiResult<RequestAttributeTransportationTypeChangeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let transportation = federation.transportation_type_arg(
        req.transportation_type.as_ref(),
        ExceptionKind::InvalidTransportationTypeHandle,
    )?;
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
    federation.request_attribute_transportation_type_change(federate, instance, &attributes, transportation);
    Ok(RequestAttributeTransportationTypeChangeResponse {})
}

/// Change Default Attribute Transportation Type (6.27).
///
/// Checks in the precedence of 6.27.5: the transportation type is one of the FDD
/// (`InvalidTransportationTypeHandle`), the object class is defined (`ObjectClassNotDefined`), the
/// attributes are available attributes of it (`AttributeNotDefined`).
pub(crate) fn change_default_attribute_transportation_type(
    ctx: &mut Ctx<'_>,
    req: ChangeDefaultAttributeTransportationTypeRequest,
) -> RtiResult<ChangeDefaultAttributeTransportationTypeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let transportation = federation.transportation_type_arg(
        req.transportation_type.as_ref(),
        ExceptionKind::InvalidTransportationTypeHandle,
    )?;
    let class =
        federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let attributes = federation.class_attributes_arg(
        class,
        req.attributes.as_ref(),
        ExceptionKind::AttributeNotDefined,
    )?;
    federation.change_default_attribute_transportation_type(federate, &attributes, transportation);
    Ok(ChangeDefaultAttributeTransportationTypeResponse {})
}

/// Query Attribute Transportation Type (6.28).
///
/// Checks in the precedence of 6.28.5: the federate knows the object instance
/// (`ObjectInstanceNotKnown`), the attribute is an available attribute of its known class
/// (`AttributeNotDefined`).
///
/// The federate gets Report Attribute Transportation Type † (6.29), whoever owns the attribute.
pub(crate) fn query_attribute_transportation_type(
    ctx: &mut Ctx<'_>,
    req: QueryAttributeTransportationTypeRequest,
) -> RtiResult<QueryAttributeTransportationTypeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let (instance, known_class) =
        federation.known_object_instance_arg(federate, req.object_instance.as_ref())?;
    let attribute = convert::decode_handle(req.attribute.as_ref(), ExceptionKind::AttributeNotDefined)?;
    federation.check_class_attribute(known_class, attribute, ExceptionKind::AttributeNotDefined)?;
    federation.query_attribute_transportation_type(federate, instance, attribute)?;
    Ok(QueryAttributeTransportationTypeResponse {})
}

/// Request Interaction Transportation Type Change (6.30).
///
/// Checks in the precedence of 6.30.5: the transportation type is one of the FDD
/// (`InvalidTransportationTypeHandle`), the interaction class is defined
/// (`InteractionClassNotDefined`), the federate publishes it (`InteractionClassNotPublished`).
/// `InteractionClassAlreadyBeingChanged` cannot happen: a change is complete when this service returns.
///
/// The federate gets Confirm Interaction Transportation Type Change † (6.31).
pub(crate) fn request_interaction_transportation_type_change(
    ctx: &mut Ctx<'_>,
    req: RequestInteractionTransportationTypeChangeRequest,
) -> RtiResult<RequestInteractionTransportationTypeChangeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let transportation = federation.transportation_type_arg(
        req.transportation_type.as_ref(),
        ExceptionKind::InvalidTransportationTypeHandle,
    )?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    if !federation.expect_federate(federate)?.declarations.is_interaction_published(class) {
        let class_name = federation.fdd().interaction_class_name(class.into()).unwrap_or("?");
        return Err(RtiError::new(
            ExceptionKind::InteractionClassNotPublished,
            format!("the federate does not publish the interaction class {class_name}"),
        ));
    }
    federation.request_interaction_transportation_type_change(federate, class, transportation);
    Ok(RequestInteractionTransportationTypeChangeResponse {})
}

/// Query Interaction Transportation Type (6.32).
///
/// Checks: the interaction class is defined (`InteractionClassNotDefined`). The service has no
/// exception for the federate designator: a handle that cannot be decoded is answered with
/// `RTIinternalError`, and for a handle that designates no joined federate the report has the
/// transportation type of the FDD, as for a federate that does not publish the class (6.33).
///
/// The federate gets Report Interaction Transportation Type † (6.33).
pub(crate) fn query_interaction_transportation_type(
    ctx: &mut Ctx<'_>,
    req: QueryInteractionTransportationTypeRequest,
) -> RtiResult<QueryInteractionTransportationTypeResponse> {
    let requester = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let class = federation
        .interaction_class_arg(req.interaction_class.as_ref(), ExceptionKind::InteractionClassNotDefined)?;
    let federate = convert::decode_handle(req.federate.as_ref(), ExceptionKind::RTIinternalError)?;
    federation.query_interaction_transportation_type(requester, federate, class)?;
    Ok(QueryInteractionTransportationTypeResponse {})
}
