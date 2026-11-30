//! The supplied arguments of the services as their narratives list them (11.5.1, Table 20).
//!
//! `HLAsuppliedArguments` has one element per argument of the service narrative (clause n.m.1 of the
//! service), in that order, and an optional argument that is not used is `Null`. A protobuf message is
//! one alternative of a service: it has no field for an optional argument it does not use, says some
//! arguments by its name (`...Passively`, `FederationNotSaved`), and lists its fields in its own
//! order. [`of`] gives the layout of the narrative for every alternative where the fields of the
//! message, in their order, are not that list already. It also gives the title of the service for the
//! callback alternatives that are not named after their service.
//!
//! Limits: the callback model of Connect (4.2) never reaches the RTI (12.13.3.2) and is reported as
//! `Null`; Multiple Object Instance Names Reserved † (6.6) has one argument, a pair list of names and
//! indicators, for which Table 5 has no type of its own.

/// Enumerators of `HLAargumentType` used for the arguments an alternative stands for.
pub(super) mod code {
    pub(in crate::mom) const BOOLEAN: i32 = 6;
    pub(in crate::mom) const NULL: i32 = 34;
    pub(in crate::mom) const NUMBER: i32 = 35;
    pub(in crate::mom) const ORDER_TYPE: i32 = 38;
    pub(in crate::mom) const STRING: i32 = 53;
    pub(in crate::mom) const STRING_SET: i32 = 54;
    pub(in crate::mom) const USER_SUPPLIED_TAG: i32 = 60;
    pub(in crate::mom) const VARIABLE_LENGTH_DATA: i32 = 61;
}

/// One argument of a service narrative, as an alternative of the service supplies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    /// A field of the message.
    Field(&'static str),
    /// A field of the message in a field of the message.
    Nested(&'static str, &'static str),
    /// An optional argument this alternative does not use: `Null`, with this name.
    Unused(&'static str),
    /// An argument the alternative itself stands for: argument type, name, text of the value.
    Implied(i32, &'static str, &'static str),
    /// The optional passive subscription indicator of a message with an `active` field (the name of
    /// the field): used, and true, when the subscription is not active.
    Passive(&'static str),
    /// The names of a field, each with the same reservation-success indicator, as one pair list.
    Reserved(&'static str, bool),
}

/// The layout of the supplied arguments of one alternative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Narrative {
    /// The title of the service in upper camel case, for a callback alternative with another name.
    pub(super) service: Option<&'static str>,
    pub(super) slots: &'static [Slot],
}

use Slot::{Field as F, Implied, Nested as N, Passive as P, Reserved, Unused as U};

const fn args(slots: &'static [Slot]) -> Narrative {
    Narrative { service: None, slots }
}

const fn callback(service: &'static str, slots: &'static [Slot]) -> Narrative {
    Narrative { service: Some(service), slots }
}

const fn yes(name: &'static str) -> Slot {
    Implied(code::BOOLEAN, name, "true")
}

const fn no(name: &'static str) -> Slot {
    Implied(code::BOOLEAN, name, "false")
}

/// A message without timestamp was sent in receive order (8.1.1).
const SENT_RO: Slot = Implied(code::ORDER_TYPE, "SentOrderType", "\"RECEIVE\"");
const NO_TIME: Slot = U("Time");
const NO_RECEIVED_ORDER: Slot = U("ReceivedOrderType");
const NO_RETRACTION: Slot = U("OptionalRetraction");
const SUCCEEDED: &str = "Succeeded";
const PASSIVE: &str = "Passive";
const RATE: &str = "UpdateRateDesignator";
const CONFIGURATION: &str = "rti_configuration";
const MODEL: Slot = U("CallbackModel");
const CONFIGURED: [Slot; 3] = [
    N(CONFIGURATION, "configuration_name"),
    N(CONFIGURATION, "rti_address"),
    N(CONFIGURATION, "additional_settings"),
];
const NOT_CONFIGURED: [Slot; 3] = [U("ConfigurationName"), U("RtiAddress"), U("AdditionalSettings")];

/// The narrative layouts, by the name of the alternative as the generated enumerations spell it.
pub(super) const NARRATIVES: &[(&str, Narrative)] = &[
    // 4.2 Connect: callback model, optional configuration name, RTI address, additional settings,
    // credentials.
    (
        "ConnectRequest",
        args(&[MODEL, NOT_CONFIGURED[0], NOT_CONFIGURED[1], NOT_CONFIGURED[2], U("Credentials")]),
    ),
    (
        "ConnectWithCredentialsRequest",
        args(&[MODEL, NOT_CONFIGURED[0], NOT_CONFIGURED[1], NOT_CONFIGURED[2], F("credentials")]),
    ),
    (
        "ConnectWithConfigurationRequest",
        args(&[MODEL, CONFIGURED[0], CONFIGURED[1], CONFIGURED[2], U("Credentials")]),
    ),
    (
        "ConnectWithConfigurationAndCredentialsRequest",
        args(&[MODEL, CONFIGURED[0], CONFIGURED[1], CONFIGURED[2], F("credentials")]),
    ),
    // 4.5 Create Federation Execution: name, FOM modules, optional MIM, optional logical time.
    (
        "CreateFederationExecutionRequest",
        args(&[F("federation_name"), F("fom_module"), U("MimModule"), U("LogicalTimeImplementationName")]),
    ),
    (
        "CreateFederationExecutionWithTimeRequest",
        args(&[F("federation_name"), F("fom_module"), U("MimModule"), F("logical_time_implementation_name")]),
    ),
    (
        "CreateFederationExecutionWithModulesRequest",
        args(&[F("federation_name"), F("fom_modules"), U("MimModule"), U("LogicalTimeImplementationName")]),
    ),
    (
        "CreateFederationExecutionWithModulesAndTimeRequest",
        args(&[
            F("federation_name"),
            F("fom_modules"),
            U("MimModule"),
            F("logical_time_implementation_name"),
        ]),
    ),
    (
        "CreateFederationExecutionWithMimRequest",
        args(&[F("federation_name"), F("fom_modules"), F("mim_module"), U("LogicalTimeImplementationName")]),
    ),
    // 4.11 Join Federation Execution: optional federate name, type, federation, optional modules.
    (
        "JoinFederationExecutionRequest",
        args(&[U("FederateName"), F("federate_type"), F("federation_name"), U("AdditionalFomModules")]),
    ),
    (
        "JoinFederationExecutionWithNameRequest",
        args(&[F("federate_name"), F("federate_type"), F("federation_name"), U("AdditionalFomModules")]),
    ),
    (
        "JoinFederationExecutionWithModulesRequest",
        args(&[U("FederateName"), F("federate_type"), F("federation_name"), F("additional_fom_modules")]),
    ),
    // 4.14, 4.15: label, tag, optional set; label, success indicator, optional failure reason.
    (
        "RegisterFederationSynchronizationPointRequest",
        args(&[F("synchronization_point_label"), F("user_supplied_tag"), U("SynchronizationSet")]),
    ),
    (
        "SynchronizationPointRegistrationSucceeded",
        callback(
            "ConfirmSynchronizationPointRegistration",
            &[F("synchronization_point_label"), yes(SUCCEEDED), U("Reason")],
        ),
    ),
    (
        "SynchronizationPointRegistrationFailed",
        callback(
            "ConfirmSynchronizationPointRegistration",
            &[F("synchronization_point_label"), no(SUCCEEDED), F("reason")],
        ),
    ),
    // 4.19, 4.20: label, optional timestamp. 4.23, 4.32: success indicator, optional failure reason.
    ("RequestFederationSaveRequest", args(&[F("label"), NO_TIME])),
    ("InitiateFederateSave", args(&[F("label"), NO_TIME])),
    ("FederationSaved", args(&[yes(SUCCEEDED), U("Reason")])),
    ("FederationNotSaved", callback("FederationSaved", &[no(SUCCEEDED), F("reason")])),
    ("FederationRestored", args(&[yes(SUCCEEDED), U("Reason")])),
    ("FederationNotRestored", callback("FederationRestored", &[no(SUCCEEDED), F("reason")])),
    // 4.10: federation execution name, exist indicator, list of members.
    (
        "ReportFederationExecutionMembers",
        args(&[F("federation_name"), yes("FederationExecutionExists"), F("report")]),
    ),
    (
        "ReportFederationExecutionDoesNotExist",
        callback(
            "ReportFederationExecutionMembers",
            &[F("federation_name"), no("FederationExecutionExists"), Implied(24, "Report", "[]")],
        ),
    ),
    // 4.28: label, request-success indicator.
    (
        "RequestFederationRestoreSucceeded",
        callback("ConfirmFederationRestorationRequest", &[F("label"), yes(SUCCEEDED)]),
    ),
    (
        "RequestFederationRestoreFailed",
        callback("ConfirmFederationRestorationRequest", &[F("label"), no(SUCCEEDED)]),
    ),
    // 5.3, 5.7, 5.9, 5.13: object class, optional set.
    ("UnpublishObjectClassRequest", args(&[F("object_class"), U("Attributes")])),
    ("UnsubscribeObjectClassRequest", args(&[F("object_class"), U("Attributes")])),
    ("UnpublishObjectClassDirectedInteractionsRequest", args(&[F("object_class"), U("InteractionClasses")])),
    (
        "UnsubscribeObjectClassDirectedInteractionsRequest",
        args(&[F("object_class"), U("InteractionClasses")]),
    ),
    // 5.8: object class, attributes, optional passive indicator, optional update rate designator.
    (
        "SubscribeObjectClassAttributesRequest",
        args(&[F("object_class"), F("attributes"), U(PASSIVE), U(RATE)]),
    ),
    (
        "SubscribeObjectClassAttributesWithRateRequest",
        args(&[F("object_class"), F("attributes"), U(PASSIVE), F("update_rate_designator")]),
    ),
    (
        "SubscribeObjectClassAttributesPassivelyRequest",
        args(&[F("object_class"), F("attributes"), yes(PASSIVE), U(RATE)]),
    ),
    (
        "SubscribeObjectClassAttributesPassivelyWithRateRequest",
        args(&[F("object_class"), F("attributes"), yes(PASSIVE), F("update_rate_designator")]),
    ),
    // 5.10: interaction class, optional passive indicator. 5.12: optional universal indicator.
    ("SubscribeInteractionClassRequest", args(&[F("interaction_class"), U(PASSIVE)])),
    ("SubscribeInteractionClassPassivelyRequest", args(&[F("interaction_class"), yes(PASSIVE)])),
    (
        "SubscribeObjectClassDirectedInteractionsRequest",
        args(&[F("object_class"), F("interaction_classes"), U("Universal")]),
    ),
    (
        "SubscribeObjectClassDirectedInteractionsUniversallyRequest",
        args(&[F("object_class"), F("interaction_classes"), yes("Universal")]),
    ),
    // 6.3, 6.6: name and reservation-success indicator.
    (
        "ObjectInstanceNameReservationSucceeded",
        callback("ObjectInstanceNameReserved", &[F("object_instance_name"), yes(SUCCEEDED)]),
    ),
    (
        "ObjectInstanceNameReservationFailed",
        callback("ObjectInstanceNameReserved", &[F("object_instance_name"), no(SUCCEEDED)]),
    ),
    (
        "MultipleObjectInstanceNameReservationSucceeded",
        callback("MultipleObjectInstanceNamesReserved", &[Reserved("object_instance_names", true)]),
    ),
    (
        "MultipleObjectInstanceNameReservationFailed",
        callback("MultipleObjectInstanceNamesReserved", &[Reserved("object_instance_names", false)]),
    ),
    // 6.8, 9.5: optional object instance name.
    ("RegisterObjectInstanceRequest", args(&[F("object_class"), U("ObjectInstanceName")])),
    (
        "RegisterObjectInstanceWithRegionsRequest",
        args(&[F("object_class"), F("attributes_and_regions"), U("ObjectInstanceName")]),
    ),
    // 6.10, 6.12, 6.14, 6.16, 9.12: optional timestamp.
    (
        "UpdateAttributeValuesRequest",
        args(&[F("object_instance"), F("attribute_values"), F("user_supplied_tag"), NO_TIME]),
    ),
    (
        "SendInteractionRequest",
        args(&[F("interaction_class"), F("parameter_values"), F("user_supplied_tag"), NO_TIME]),
    ),
    (
        "SendDirectedInteractionRequest",
        args(&[
            F("interaction_class"),
            F("object_instance"),
            F("parameter_values"),
            F("user_supplied_tag"),
            NO_TIME,
        ]),
    ),
    ("DeleteObjectInstanceRequest", args(&[F("object_instance"), F("user_supplied_tag"), NO_TIME])),
    (
        "SendInteractionWithRegionsRequest",
        args(&[F("interaction_class"), F("parameter_values"), F("regions"), F("user_supplied_tag"), NO_TIME]),
    ),
    // 6.11, 6.13: ..., tag, sent order type, transportation type, producing federate, optional
    // timestamp, receive order type, retraction designator, sent region designators.
    (
        "ReflectAttributeValues",
        args(&[
            F("object_instance"),
            F("attribute_values"),
            F("user_supplied_tag"),
            SENT_RO,
            F("transportation_type"),
            F("producing_federate"),
            NO_TIME,
            NO_RECEIVED_ORDER,
            NO_RETRACTION,
            F("optional_sent_regions"),
        ]),
    ),
    (
        "ReflectAttributeValuesWithTime",
        args(&[
            F("object_instance"),
            F("attribute_values"),
            F("user_supplied_tag"),
            F("sent_order_type"),
            F("transportation_type"),
            F("producing_federate"),
            F("time"),
            F("received_order_type"),
            F("optional_retraction"),
            F("optional_sent_regions"),
        ]),
    ),
    (
        "ReceiveInteraction",
        args(&[
            F("interaction_class"),
            F("parameter_values"),
            F("user_supplied_tag"),
            SENT_RO,
            F("transportation_type"),
            F("producing_federate"),
            NO_TIME,
            NO_RECEIVED_ORDER,
            NO_RETRACTION,
            F("optional_sent_regions"),
        ]),
    ),
    (
        "ReceiveInteractionWithTime",
        args(&[
            F("interaction_class"),
            F("parameter_values"),
            F("user_supplied_tag"),
            F("sent_order_type"),
            F("transportation_type"),
            F("producing_federate"),
            F("time"),
            F("received_order_type"),
            F("optional_retraction"),
            F("optional_sent_regions"),
        ]),
    ),
    // 6.15: as 6.13 with the object instance and without sent regions.
    (
        "ReceiveDirectedInteraction",
        args(&[
            F("interaction_class"),
            F("object_instance"),
            F("parameter_values"),
            F("user_supplied_tag"),
            SENT_RO,
            F("transportation_type"),
            F("producing_federate"),
            NO_TIME,
            NO_RECEIVED_ORDER,
            NO_RETRACTION,
        ]),
    ),
    (
        "ReceiveDirectedInteractionWithTime",
        args(&[
            F("interaction_class"),
            F("object_instance"),
            F("parameter_values"),
            F("user_supplied_tag"),
            F("sent_order_type"),
            F("transportation_type"),
            F("producing_federate"),
            F("time"),
            F("received_order_type"),
            F("optional_retraction"),
        ]),
    ),
    // 6.17: object instance, tag, sent order type, producing federate, optional timestamp, receive
    // order type, retraction designator.
    (
        "RemoveObjectInstance",
        args(&[
            F("object_instance"),
            F("user_supplied_tag"),
            SENT_RO,
            F("producing_federate"),
            NO_TIME,
            NO_RECEIVED_ORDER,
            NO_RETRACTION,
        ]),
    ),
    (
        "RemoveObjectInstanceWithTime",
        args(&[
            F("object_instance"),
            F("user_supplied_tag"),
            F("sent_order_type"),
            F("producing_federate"),
            F("time"),
            F("received_order_type"),
            F("optional_retraction"),
        ]),
    ),
    // 6.23: optional maximum update rate designator.
    ("TurnUpdatesOnForObjectInstance", args(&[F("object_instance"), F("attributes"), U(RATE)])),
    // 7.18 Inform Attribute Ownership †: object instance, attributes, ownership designator.
    (
        "AttributeIsNotOwned",
        callback(
            "InformAttributeOwnership",
            &[F("object_instance"), F("attributes"), Implied(code::STRING, "Owner", "\"UNOWNED\"")],
        ),
    ),
    (
        "AttributeIsOwnedByRti",
        callback(
            "InformAttributeOwnership",
            &[F("object_instance"), F("attributes"), Implied(code::STRING, "Owner", "\"RTI\"")],
        ),
    ),
    // 9.8, 9.10: optional passive subscription indicator, optional update rate designator.
    (
        "SubscribeObjectClassAttributesWithRegionsRequest",
        args(&[F("object_class"), F("attributes_and_regions"), P("active"), U(RATE)]),
    ),
    (
        "SubscribeObjectClassAttributesWithRegionsAndRateRequest",
        args(&[F("object_class"), F("attributes_and_regions"), P("active"), F("update_rate_designator")]),
    ),
    (
        "SubscribeInteractionClassWithRegionsRequest",
        args(&[F("interaction_class"), F("regions"), P("active")]),
    ),
];

/// The layout of the narrative for an alternative; `None` when the fields of its message are the
/// arguments of the narrative, in order.
pub(super) fn of(alternative: &str) -> Option<&'static Narrative> {
    NARRATIVES.iter().find(|(name, _)| *name == alternative).map(|(_, narrative)| narrative)
}
