//! Helpers of the object management tests (`scope.rs`, `update_advisories.rs`, `transportation.rs`,
//! `object_full.rs`, `ddm_object.rs`, `advisory_order.rs`): what a federate was told as comparable
//! values, and short forms of the requests, of declaration management, of save and restore and of DDM.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use crate::common::*;

pub const SODA: &str = "Food.Drink.Soda";
pub const DRINK: &str = "Food.Drink";
pub const WATER: &str = "Food.Drink.Water";
pub const SEATED: &str = "CustomerTransactions.CustomerSeated";

/// The vehicle FOM of the engine tests: no switch is enabled, `Position` and `Speed` are best effort.
pub const VEHICLE_FOM: &[u8] = include_bytes!("../data/VehicleFOM.xml");

/// A FOM module that only has a switches table: the advisories use the known class (6.1.5) and every
/// federate starts with the Attribute Relevance Advisory Switch enabled.
pub const KNOWN_CLASS_SWITCHES_FOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <switches>
    <attributeRelevanceAdvisory isEnabled="true"/>
    <advisoriesUseKnownClass isEnabled="true"/>
  </switches>
</objectModel>
"#;

/// A callback as a value a test can compare. Which advisories a test sees is decided by the harness
/// (`show_advisories`, `show_object_advisories` of `common`): the tests of scope, update relevance and
/// auto provide hold the second guard; the advisories of declaration management (5.14 to 5.17) are
/// not their subject and stay hidden.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    Discover(ObjectInstanceHandle, ObjectClassHandle),
    InScope(ObjectInstanceHandle, BTreeSet<AttributeHandle>),
    OutOfScope(ObjectInstanceHandle, BTreeSet<AttributeHandle>),
    /// Turn Updates On For Object Instance †, with the update rate designator if there is one.
    On(ObjectInstanceHandle, BTreeSet<AttributeHandle>, Option<String>),
    Off(ObjectInstanceHandle, BTreeSet<AttributeHandle>),
    /// Provide Attribute Value Update † with its user-supplied tag as text.
    Provide(ObjectInstanceHandle, BTreeSet<AttributeHandle>, String),
    /// Reflect Attribute Values † (without timestamp): values as text, transportation type, tag.
    Reflect(ObjectInstanceHandle, BTreeMap<AttributeHandle, String>, TransportationTypeHandle, String),
    Remove(ObjectInstanceHandle),
    /// Start / Stop Registration For Object Class † (5.14, 5.15), seen with `show_advisories`.
    StartRegistration(ObjectClassHandle),
    StopRegistration(ObjectClassHandle),
    /// Turn Interactions On / Off † (5.16, 5.17), seen with `show_advisories`.
    InteractionsOn(InteractionClassHandle),
    InteractionsOff(InteractionClassHandle),
    Other(String),
}

fn text(bytes: &Bytes) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn attributes_of(set: &Option<proto::AttributeHandleSet>) -> BTreeSet<AttributeHandle> {
    set_of(set.as_ref().expect("a set of attribute handles"))
}

/// Drains the callbacks of a federate and returns the only one, which must be of the alternative `T`.
#[track_caller]
pub fn one<T: CallbackAlternative>(federate: &TestFederate) -> T {
    federate.expect()
}

/// Asserts that the federate was told nothing the test can see.
#[track_caller]
pub fn nothing(federate: &TestFederate) {
    assert_eq!(told(federate), [], "federate {}", federate.name);
}

/// Drains the callbacks of a federate, in delivery order, as the harness shows them.
#[track_caller]
pub fn told(federate: &TestFederate) -> Vec<Told> {
    let callbacks = federate.callbacks().into_iter().map(|callback| match callback {
        Callback::DiscoverObjectInstance(m) => {
            Told::Discover(instance_of(&m.object_instance), class_of(&m.object_class))
        }
        Callback::AttributesInScope(m) => {
            Told::InScope(instance_of(&m.object_instance), attributes_of(&m.attributes))
        }
        Callback::AttributesOutOfScope(m) => {
            Told::OutOfScope(instance_of(&m.object_instance), attributes_of(&m.attributes))
        }
        Callback::TurnUpdatesOnForObjectInstance(m) => {
            Told::On(instance_of(&m.object_instance), attributes_of(&m.attributes), None)
        }
        Callback::TurnUpdatesOnForObjectInstanceWithRate(m) => Told::On(
            instance_of(&m.object_instance),
            attributes_of(&m.attributes),
            Some(m.update_rate_designator),
        ),
        Callback::TurnUpdatesOffForObjectInstance(m) => {
            Told::Off(instance_of(&m.object_instance), attributes_of(&m.attributes))
        }
        Callback::ProvideAttributeValueUpdate(m) => Told::Provide(
            instance_of(&m.object_instance),
            attributes_of(&m.attributes),
            text(&m.user_supplied_tag),
        ),
        Callback::ReflectAttributeValues(m) => Told::Reflect(
            instance_of(&m.object_instance),
            values_of(&m.attribute_values),
            transportation_of(&m.transportation_type),
            text(&m.user_supplied_tag),
        ),
        Callback::RemoveObjectInstance(m) => Told::Remove(instance_of(&m.object_instance)),
        Callback::StartRegistrationForObjectClass(m) => Told::StartRegistration(class_of(&m.object_class)),
        Callback::StopRegistrationForObjectClass(m) => Told::StopRegistration(class_of(&m.object_class)),
        Callback::TurnInteractionsOn(m) => Told::InteractionsOn(interaction_of(&m.interaction_class)),
        Callback::TurnInteractionsOff(m) => Told::InteractionsOff(interaction_of(&m.interaction_class)),
        other => Told::Other(format!("{other:?}")),
    });
    callbacks.collect()
}

/// A set of attribute handles.
pub fn set<const N: usize>(attributes: [AttributeHandle; N]) -> BTreeSet<AttributeHandle> {
    BTreeSet::from(attributes)
}

/// A set of attribute handles as a service argument.
pub fn handles<const N: usize>(attributes: [AttributeHandle; N]) -> proto::AttributeHandleSet {
    convert::encode_handle_set(attributes)
}

/// Attribute values as text, for [`Told::Reflect`].
pub fn values<const N: usize>(values: [(AttributeHandle, &str); N]) -> BTreeMap<AttributeHandle, String> {
    values.into_iter().map(|(attribute, value)| (attribute, value.to_owned())).collect()
}

/// Set Attribute Scope Advisory Switch (10.39).
#[track_caller]
pub fn scope_advisory(federate: &TestFederate, value: bool) {
    federate.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value });
}

/// Set Attribute Relevance Advisory Switch (10.37).
#[track_caller]
pub fn relevance_advisory(federate: &TestFederate, value: bool) {
    federate.call_ok(proto::SetAttributeRelevanceAdvisorySwitchRequest { value });
}

/// Get Transportation Type Handle (10.19).
#[track_caller]
pub fn transportation(federate: &TestFederate, name: &str) -> TransportationTypeHandle {
    let request = proto::GetTransportationTypeHandleRequest { transportation_type_name: name.to_owned() };
    transportation_of(&federate.call_ok(request).result)
}

/// The handles of `HLAreliable` and `HLAbestEffort`.
#[track_caller]
pub fn reliable_and_best_effort(
    federate: &TestFederate,
) -> (TransportationTypeHandle, TransportationTypeHandle) {
    (transportation(federate, "HLAreliable"), transportation(federate, "HLAbestEffort"))
}

/// Subscribe Object Class Attributes (5.8) with every optional argument: actively or passively, with
/// or without update rate designator. Returns the class handle.
#[track_caller]
pub fn subscribe_with(
    federate: &TestFederate,
    class_name: &str,
    names: &[&str],
    active: bool,
    rate: Option<&str>,
) -> ObjectClassHandle {
    let class = federate.object_class(class_name);
    let object_class = Some(class.to_proto());
    let attributes = Some(federate.attribute_set(class, names));
    match (active, rate) {
        (true, None) => {
            federate.call_ok(proto::SubscribeObjectClassAttributesRequest { object_class, attributes });
        }
        (true, Some(rate)) => {
            federate.call_ok(proto::SubscribeObjectClassAttributesWithRateRequest {
                object_class,
                attributes,
                update_rate_designator: rate.to_owned(),
            });
        }
        (false, None) => {
            federate
                .call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest { object_class, attributes });
        }
        (false, Some(rate)) => {
            federate.call_ok(proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
                object_class,
                attributes,
                update_rate_designator: rate.to_owned(),
            });
        }
    }
    class
}

/// Unsubscribe Object Class Attributes (5.9) for some attributes of a class, by names.
#[track_caller]
pub fn unsubscribe(federate: &TestFederate, class_name: &str, names: &[&str]) {
    let class = federate.object_class(class_name);
    federate.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(federate.attribute_set(class, names)),
    });
}

/// Unsubscribe Object Class Attributes (5.9) for the whole class.
#[track_caller]
pub fn unsubscribe_class(federate: &TestFederate, class_name: &str) {
    let class = federate.object_class(class_name);
    federate.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(class.to_proto()) });
}

/// Unpublish Object Class Attributes (5.3) for some attributes of a class, by names.
#[track_caller]
pub fn unpublish(federate: &TestFederate, class_name: &str, names: &[&str]) {
    let class = federate.object_class(class_name);
    federate.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(federate.attribute_set(class, names)),
    });
}

/// Local Delete Object Instance (6.18).
pub fn local_delete(instance: ObjectInstanceHandle) -> proto::LocalDeleteObjectInstanceRequest {
    proto::LocalDeleteObjectInstanceRequest { object_instance: Some(instance.to_proto()) }
}

/// Get Known Object Class Handle (10.7) as the federate sees the instance.
#[track_caller]
pub fn known_class(federate: &TestFederate, instance: ObjectInstanceHandle) -> ObjectClassHandle {
    let request = proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) };
    class_of(&federate.call_ok(request).result)
}

/// A federation execution `V` with the vehicle FOM and, optionally, more FOM modules, and `N`
/// federates `A`, `B`... joined to it.
#[track_caller]
pub fn vehicles<const N: usize>(rti: &TestRti, more: &[(&str, &str)]) -> [TestFederate; N] {
    let mut modules = vec![file_module("VehicleFOM.xml", VEHICLE_FOM)];
    modules.extend(more.iter().map(|(name, content)| file_module(name, content)));
    rti.create_federation("V", modules);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("at most 26 federates"));
        rti.join("V", &letter.to_string())
    })
}

/// A clock for `Rti::tick`: the engine reads no other one (update rate reduction, 6.1.13).
pub struct Clock {
    start: Instant,
}

impl Clock {
    /// Starts the clock: the first tick, at 0 ms.
    pub fn start(rti: &TestRti) -> Self {
        let clock = Self { start: Instant::now() };
        clock.at(rti, 0);
        clock
    }

    /// Ticks the engine at `milliseconds` after the start.
    pub fn at(&self, rti: &TestRti, milliseconds: u64) {
        let now = self.start + Duration::from_millis(milliseconds);
        rti.with_rti(|engine| engine.tick(now));
    }
}

// ---------------------------------------------------------------------------------------------------
// federation save and restore (4.19 to 4.32)

/// A federation save by all federates, requested by the first one (4.19 to 4.23).
#[track_caller]
pub fn save_federation(federates: &[&TestFederate], label: &str) {
    federates[0].call_ok(proto::RequestFederationSaveRequest { label: label.to_owned() });
    for federate in federates {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in federates {
        let saved = federate.callbacks().into_iter().any(|c| matches!(c, Callback::FederationSaved(_)));
        assert!(saved, "federate {} was told that the federation is saved", federate.name);
    }
}

/// A federation restore by all federates, requested by the first one (4.27 to 4.32).
#[track_caller]
pub fn restore_federation(federates: &[&TestFederate], label: &str) {
    federates[0].call_ok(proto::RequestFederationRestoreRequest { label: label.to_owned() });
    for federate in federates {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    for federate in federates {
        let restored = federate.callbacks().into_iter().any(|c| matches!(c, Callback::FederationRestored(_)));
        assert!(restored, "federate {} was told that the federation is restored", federate.name);
    }
}

// ---------------------------------------------------------------------------------------------------
// data distribution management (clause 9)

/// The FOM of the DDM tests: `Track` (dimensions X and Y; Position, Speed, Label) with the subclass
/// `AirTrack`, the interaction class `Event` (dimension X), the update rate `Slow` (0.5 Hz). All
/// attributes and interactions are reliable; there is no switches table.
pub const DDM_FOM: &str = include_str!("../data/DdmFOM.xml");

/// A FOM module that only has a switches table: every advisory switch and auto provide are enabled.
pub const ALL_ADVISORIES_FOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <switches>
    <autoProvide isEnabled="true"/>
    <attributeScopeAdvisory isEnabled="true"/>
    <attributeRelevanceAdvisory isEnabled="true"/>
    <objectClassRelevanceAdvisory isEnabled="true"/>
    <interactionRelevanceAdvisory isEnabled="true"/>
  </switches>
</objectModel>
"#;

/// A federation execution `D` with the DDM FOM and, optionally, more FOM modules, and `N` federates
/// `A`, `B`... joined to it.
#[track_caller]
pub fn ddm_federation<const N: usize>(rti: &TestRti, more: &[(&str, &str)]) -> [TestFederate; N] {
    let mut modules = vec![file_module("DdmFOM.xml", DDM_FOM)];
    modules.extend(more.iter().map(|(name, content)| file_module(name, content)));
    rti.create_federation("D", modules);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("at most 26 federates"));
        rti.join("D", &letter.to_string())
    })
}

/// Ranges of a region by dimension name: `(dimension, lower, upper)`.
pub type Ranges<'a> = &'a [(&'a str, u32, u32)];

fn dimension_named(federate: &TestFederate, name: &str) -> DimensionHandle {
    let request = proto::GetDimensionHandleRequest { dimension_name: name.to_owned() };
    handle_of(federate.call_ok(request).result.as_ref())
}

/// Set Range Bounds (10.28) for every range, then Commit Region Modifications (9.3).
#[track_caller]
pub fn move_region(federate: &TestFederate, region: RegionHandle, ranges: Ranges) {
    for (name, lower, upper) in ranges {
        federate.call_ok(proto::SetRangeBoundsRequest {
            region: Some(region.to_proto()),
            dimension: Some(dimension_named(federate, name).to_proto()),
            range_bounds: Some(range(*lower, *upper)),
        });
    }
    federate.call_ok(proto::CommitRegionModificationsRequest {
        regions: Some(convert::encode_handle_set([region])),
    });
}

/// A region specification: Create Region (9.2) with the dimensions of the ranges, then [`move_region`].
#[track_caller]
pub fn new_region(federate: &TestFederate, ranges: Ranges) -> RegionHandle {
    let dimensions =
        convert::encode_handle_set(ranges.iter().map(|(name, _, _)| dimension_named(federate, name)));
    let created = federate.call_ok(proto::CreateRegionRequest { dimensions: Some(dimensions) });
    let region = handle_of(created.result.as_ref());
    move_region(federate, region, ranges);
    region
}

/// One attribute set / region set pair as a service argument.
pub fn region_pairs(
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> Option<proto::AttributeSetRegionSetPairList> {
    let pair = (attributes.iter().copied().collect(), regions.iter().copied().collect());
    Some(convert::encode_attribute_region_pairs([pair]))
}

/// Subscribe Object Class Attributes With Regions (9.8), actively or passively, with or without
/// update rate designator.
#[track_caller]
pub fn subscribe_regions(
    federate: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
    active: bool,
    rate: Option<&str>,
) {
    let object_class = Some(class.to_proto());
    let attributes_and_regions = region_pairs(attributes, regions);
    match rate {
        None => {
            federate.call_ok(proto::SubscribeObjectClassAttributesWithRegionsRequest {
                object_class,
                attributes_and_regions,
                active,
            });
        }
        Some(rate) => {
            federate.call_ok(proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
                object_class,
                attributes_and_regions,
                active,
                update_rate_designator: rate.to_owned(),
            });
        }
    }
}

/// Unsubscribe Object Class Attributes With Regions (9.9).
#[track_caller]
pub fn unsubscribe_regions(
    federate: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    federate.call_ok(proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: region_pairs(attributes, regions),
    });
}

/// Register Object Instance With Regions (9.5) with a name the RTI creates.
#[track_caller]
pub fn register_regions(
    federate: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> ObjectInstanceHandle {
    let request = proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: region_pairs(attributes, regions),
    };
    instance_of(&federate.call_ok(request).result)
}

/// Associate Regions For Updates (9.6).
#[track_caller]
pub fn associate(
    federate: &TestFederate,
    instance: ObjectInstanceHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    federate.call_ok(proto::AssociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: region_pairs(attributes, regions),
    });
}

/// Unassociate Regions For Updates (9.7).
#[track_caller]
pub fn unassociate(
    federate: &TestFederate,
    instance: ObjectInstanceHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    federate.call_ok(proto::UnassociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: region_pairs(attributes, regions),
    });
}
