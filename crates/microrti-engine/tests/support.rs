//! Support services (clause 10): name and handle lookups (10.2 to 10.26), handle normalization (10.30
//! to 10.33) and the switches (10.34 to 10.56).

use crate::common;

use common::*;

const SODA: &str = "Food.Drink.Soda";
const WATER: &str = "Food.Drink.Water";
const MAIN_COURSE: &str = "CustomerTransactions.FoodServed.MainCourseServed";
const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

/// A handle of four bytes that is too short, and one that is too long, for any kind of handle.
fn malformed() -> [Bytes; 2] {
    [bytes([1, 2, 3]), bytes([0; 9])]
}

// ---------------------------------------------------------------------------------------------------
// federates (10.2, 10.3)

#[test]
fn federate_handle_and_name() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    for federate in [&a, &b] {
        let handle = federate.call_ok(proto::GetFederateHandleRequest { federate_name: "B".into() }).result;
        assert_eq!(federate_of(&handle), b.handle);
        let name =
            federate.call_ok(proto::GetFederateNameRequest { federate: Some(a.handle.to_proto()) }).result;
        assert_eq!(name, "A");
    }
    for name in ["b", "", "C", "A "] {
        let e = a.expect_exception(
            proto::GetFederateHandleRequest { federate_name: name.into() },
            ExceptionKind::NameNotFound,
        );
        assert!(e.message.contains(name), "{}", e.message);
    }
}

#[test]
fn federate_handles_that_are_invalid_or_not_known() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let name = |handle: Option<proto::FederateHandle>| proto::GetFederateNameRequest { federate: handle };
    // Never assigned by this federation execution, malformed, missing.
    a.expect_exception(name(Some(federate(4))), ExceptionKind::InvalidFederateHandle);
    a.expect_exception(name(Some(federate(0))), ExceptionKind::InvalidFederateHandle);
    for data in malformed() {
        a.expect_exception(name(Some(proto::FederateHandle { data })), ExceptionKind::InvalidFederateHandle);
    }
    a.expect_exception(name(None), ExceptionKind::InvalidFederateHandle);
    // Assigned, but the federate has left: resigned, or lost.
    b.resign(proto::ResignAction::NoAction);
    c.lose("gone");
    for handle in [b.handle, c.handle] {
        a.expect_exception(name(Some(handle.to_proto())), ExceptionKind::FederateHandleNotKnown);
    }
    assert_eq!(a.call_ok(name(Some(a.handle.to_proto()))).result, "A");
}

// ---------------------------------------------------------------------------------------------------
// object classes and attributes (10.4, 10.5, 10.9, 10.10)

#[test]
fn object_class_handle_and_name() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.object_class(SODA);
    // The root is optional in the name; both federates get the same handle.
    assert_eq!(a.object_class("HLAobjectRoot.Food.Drink.Soda"), soda);
    assert_eq!(b.object_class(SODA), soda);
    assert_ne!(a.object_class("Food.Drink"), soda);
    let name = |class: ObjectClassHandle| {
        a.call_ok(proto::GetObjectClassNameRequest { object_class: Some(class.to_proto()) }).result
    };
    assert_eq!(name(soda), "HLAobjectRoot.Food.Drink.Soda");
    assert_eq!(name(a.object_class("HLAobjectRoot")), "HLAobjectRoot");
    assert_eq!(name(a.object_class("HLAmanager.HLAfederate")), "HLAobjectRoot.HLAmanager.HLAfederate");
    // Every class of the FDD can be found by the name the RTI gives for it.
    for class in 0..40 {
        let class = ObjectClassHandle(class);
        assert_eq!(a.object_class(&name(class)), class);
    }
}

#[test]
fn object_class_names_that_are_not_found() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    // Unknown, not qualified by its superclasses, wrong case, an interaction class, a partial name.
    for name in ["Wine", "Soda", "food.drink.soda", "CustomerTransactions", "Food.", "", "HLAobjectRoot.Soda"]
    {
        let e = a.expect_exception(
            proto::GetObjectClassHandleRequest { object_class_name: name.into() },
            ExceptionKind::NameNotFound,
        );
        assert!(e.message.contains(name), "{}", e.message);
    }
}

#[test]
fn invalid_object_class_handles() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let mut handles = vec![Some(object_class(9999)), None];
    handles.extend(malformed().map(|data| Some(proto::ObjectClassHandle { data })));
    let kind = ExceptionKind::InvalidObjectClassHandle;
    for handle in handles {
        a.expect_exception(proto::GetObjectClassNameRequest { object_class: handle.clone() }, kind);
        a.expect_exception(
            proto::GetAttributeHandleRequest {
                object_class: handle.clone(),
                attribute_name: "no such".into(),
            },
            kind,
        );
        // The class has precedence over the attribute, whatever is wrong with the attribute.
        for attribute in [Some(attribute(9999)), Some(proto::AttributeHandle { data: bytes([1]) }), None] {
            a.expect_exception(
                proto::GetAttributeNameRequest { object_class: handle.clone(), attribute },
                kind,
            );
        }
        a.expect_exception(
            proto::GetAvailableDimensionsForObjectClassRequest { object_class: handle.clone() },
            kind,
        );
        a.expect_exception(proto::NormalizeObjectClassHandleRequest { object_class: handle }, kind);
    }
}

#[test]
fn attribute_handle_and_name() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let (drink, soda, water) = (a.object_class("Food.Drink"), a.object_class(SODA), a.object_class(WATER));
    let cups = a.attribute(drink, "NumberCups");
    let flavor = a.attribute(soda, "Flavor");
    // An inherited attribute has the same handle at every class (5.1.1).
    assert_eq!(a.attribute(soda, "NumberCups"), cups);
    assert_eq!(a.attribute(water, "NumberCups"), cups);
    let privilege = a.attribute(a.object_class("HLAobjectRoot"), "HLAprivilegeToDeleteObject");
    assert_eq!(a.attribute(soda, "HLAprivilegeToDeleteObject"), privilege);
    assert_eq!(BTreeSet::from([cups, flavor, privilege]).len(), 3);
    let name = |class: ObjectClassHandle, attribute: AttributeHandle| {
        let request = proto::GetAttributeNameRequest {
            object_class: Some(class.to_proto()),
            attribute: Some(attribute.to_proto()),
        };
        a.call_ok(request).result
    };
    assert_eq!(name(soda, flavor), "Flavor");
    assert_eq!(name(water, cups), "NumberCups");
    assert_eq!(name(water, privilege), "HLAprivilegeToDeleteObject");
}

#[test]
fn attribute_lookup_exceptions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let (soda, water) = (a.object_class(SODA), a.object_class(WATER));
    let flavor = a.attribute(soda, "Flavor");
    // By name: not an attribute at all, an attribute of a subclass or sibling, wrong case.
    for (class, name) in [(water, "Temperature"), (water, "Flavor"), (soda, "flavor"), (soda, "")] {
        let request = proto::GetAttributeHandleRequest {
            object_class: Some(class.to_proto()),
            attribute_name: name.into(),
        };
        a.expect_exception(request, ExceptionKind::NameNotFound);
    }
    let name = |attribute: Option<proto::AttributeHandle>| proto::GetAttributeNameRequest {
        object_class: Some(water.to_proto()),
        attribute,
    };
    // By handle: not an attribute of the FDD (or malformed, or missing) ...
    a.expect_exception(name(Some(attribute(9999))), ExceptionKind::InvalidAttributeHandle);
    for data in malformed() {
        a.expect_exception(
            name(Some(proto::AttributeHandle { data })),
            ExceptionKind::InvalidAttributeHandle,
        );
    }
    a.expect_exception(name(None), ExceptionKind::InvalidAttributeHandle);
    // ... or an attribute of the FDD that is not available at this class.
    let e = a.expect_exception(name(Some(flavor.to_proto())), ExceptionKind::AttributeNotDefined);
    assert!(e.message.contains("Water"), "{}", e.message);
}

// ---------------------------------------------------------------------------------------------------
// object instances (10.6, 10.7, 10.8)

#[test]
fn object_instance_lookups() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let drink = b.subscribe("Food.Drink", &["NumberCups"]);
    let instance = a.register_named(SODA, "can");
    let _: proto::DiscoverObjectInstance = b.expect();

    for (federate, class) in [(&a, soda), (&b, drink)] {
        let handle =
            federate.call_ok(proto::GetObjectInstanceHandleRequest { object_instance_name: "can".into() });
        assert_eq!(instance_of(&handle.result), instance);
        let name = federate
            .call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
        assert_eq!(name.result, "can");
        let known = federate
            .call_ok(proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) });
        assert_eq!(class_of(&known.result), class, "the known class is per federate");
    }
    // c does not know the instance, by handle or by name.
    let kind = ExceptionKind::ObjectInstanceNotKnown;
    c.expect_exception(proto::GetObjectInstanceHandleRequest { object_instance_name: "can".into() }, kind);
    c.expect_exception(
        proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) },
        kind,
    );
    c.expect_exception(
        proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) },
        kind,
    );
    // A name that is only reserved is not the name of an instance.
    a.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "bottle".into() });
    let _: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    for name in ["bottle", "Can", ""] {
        a.expect_exception(proto::GetObjectInstanceHandleRequest { object_instance_name: name.into() }, kind);
    }
}

#[test]
fn object_instance_handles_that_designate_nothing() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish(WATER, &["NumberCups"]);
    let deleted = a.register(WATER);
    a.delete(deleted, "");
    let mut handles = vec![Some(object_instance(9999)), Some(deleted.to_proto()), None];
    handles.extend(malformed().map(|data| Some(proto::ObjectInstanceHandle { data })));
    handles.push(Some(proto::ObjectInstanceHandle { data: bytes([0, 0, 0, 1]) })); // four bytes: too short
    let kind = ExceptionKind::ObjectInstanceNotKnown;
    for handle in handles {
        a.expect_exception(proto::GetObjectInstanceNameRequest { object_instance: handle.clone() }, kind);
        a.expect_exception(proto::GetKnownObjectClassHandleRequest { object_instance: handle.clone() }, kind);
        let rate = proto::GetUpdateRateValueForAttributeRequest {
            object_instance: handle,
            attribute: Some(a.attribute(a.object_class(WATER), "NumberCups").to_proto()),
        };
        a.expect_exception(rate, kind);
    }
}

// ---------------------------------------------------------------------------------------------------
// update rates (10.11, 10.12)

#[test]
fn update_rate_values() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let rate = |name: &str| proto::GetUpdateRateValueRequest { update_rate_designator: name.into() };
    assert_eq!(a.call_ok(rate("High")).result, 30.0);
    assert_eq!(a.call_ok(rate("Medium")).result, 5.0);
    assert_eq!(a.call_ok(rate("Low")).result, 0.2);
    for name in ["high", "Highest", ""] {
        let e = a.expect_exception(rate(name), ExceptionKind::InvalidUpdateRateDesignator);
        assert!(e.message.contains(name), "{}", e.message);
    }
}

#[test]
fn update_rate_value_for_attribute() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let drink = b.object_class("Food.Drink");
    b.call_ok(proto::SubscribeObjectClassAttributesWithRateRequest {
        object_class: Some(drink.to_proto()),
        attributes: Some(attributes([cups.0])),
        update_rate_designator: "Medium".into(),
    });
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let rate = |instance: proto::ObjectInstanceHandle, attribute: Option<proto::AttributeHandle>| {
        proto::GetUpdateRateValueForAttributeRequest { object_instance: Some(instance), attribute }
    };
    assert_eq!(b.call_ok(rate(instance.to_proto(), Some(cups.to_proto()))).result, 5.0);
    // The owner is not subscribed: no reduction, which is the value 0.
    assert_eq!(a.call_ok(rate(instance.to_proto(), Some(cups.to_proto()))).result, 0.0);
    assert_eq!(a.call_ok(rate(instance.to_proto(), Some(flavor.to_proto()))).result, 0.0);
    // An attribute that is not in the FDD has precedence over an instance that is not known.
    b.expect_exception(
        rate(object_instance(9999), Some(attribute(9999))),
        ExceptionKind::AttributeNotDefined,
    );
    b.expect_exception(rate(object_instance(9999), None), ExceptionKind::AttributeNotDefined);
    b.expect_exception(
        rate(object_instance(9999), Some(cups.to_proto())),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    // b knows the instance as a Drink, which has no Flavor.
    b.expect_exception(
        rate(instance.to_proto(), Some(flavor.to_proto())),
        ExceptionKind::AttributeNotDefined,
    );
}

// ---------------------------------------------------------------------------------------------------
// interaction classes and parameters (10.13 to 10.16)

#[test]
fn interaction_class_handle_and_name() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let main_course = a.interaction_class(MAIN_COURSE);
    assert_eq!(a.interaction_class(&format!("HLAinteractionRoot.{MAIN_COURSE}")), main_course);
    assert_eq!(b.interaction_class(MAIN_COURSE), main_course);
    let name = |class: InteractionClassHandle| {
        a.call_ok(proto::GetInteractionClassNameRequest { interaction_class: Some(class.to_proto()) }).result
    };
    assert_eq!(name(main_course), format!("HLAinteractionRoot.{MAIN_COURSE}"));
    assert_eq!(name(a.interaction_class("HLAinteractionRoot")), "HLAinteractionRoot");
    for class in 0..30 {
        let class = InteractionClassHandle(class);
        assert_eq!(a.interaction_class(&name(class)), class);
    }
    for name in ["MainCourseServed", "customertransactions", "Food", "", "CustomerTransactions."] {
        a.expect_exception(
            proto::GetInteractionClassHandleRequest { interaction_class_name: name.into() },
            ExceptionKind::NameNotFound,
        );
    }
}

#[test]
fn invalid_interaction_class_handles() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let mut handles = vec![Some(interaction_class(9999)), None];
    handles.extend(malformed().map(|data| Some(proto::InteractionClassHandle { data })));
    let kind = ExceptionKind::InvalidInteractionClassHandle;
    for handle in handles {
        a.expect_exception(proto::GetInteractionClassNameRequest { interaction_class: handle.clone() }, kind);
        a.expect_exception(
            proto::GetParameterHandleRequest {
                interaction_class: handle.clone(),
                parameter_name: "no such".into(),
            },
            kind,
        );
        for parameter in [Some(parameter(9999)), None] {
            a.expect_exception(
                proto::GetParameterNameRequest { interaction_class: handle.clone(), parameter },
                kind,
            );
        }
        a.expect_exception(
            proto::GetAvailableDimensionsForInteractionClassRequest { interaction_class: handle.clone() },
            kind,
        );
        a.expect_exception(proto::NormalizeInteractionClassHandleRequest { interaction_class: handle }, kind);
    }
}

#[test]
fn parameter_handle_and_name() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let main_course = a.interaction_class(MAIN_COURSE);
    let served = a.interaction_class("CustomerTransactions.FoodServed");
    let names = ["TemperatureOk", "AccuracyOk", "TimelinessOk"];
    let handles = names.map(|name| a.parameter(main_course, name));
    assert_eq!(BTreeSet::from(handles).len(), 3);
    let name = |class: InteractionClassHandle, parameter: Option<proto::ParameterHandle>| {
        proto::GetParameterNameRequest { interaction_class: Some(class.to_proto()), parameter }
    };
    for (handle, expected) in handles.iter().zip(names) {
        assert_eq!(a.call_ok(name(main_course, Some(handle.to_proto()))).result, expected);
    }
    // By name: no such parameter, a parameter of a subclass, wrong case.
    for (class, parameter_name) in
        [(main_course, "Taste"), (served, "TemperatureOk"), (main_course, "temperatureOk")]
    {
        let request = proto::GetParameterHandleRequest {
            interaction_class: Some(class.to_proto()),
            parameter_name: parameter_name.into(),
        };
        a.expect_exception(request, ExceptionKind::NameNotFound);
    }
    // By handle: not a parameter of the FDD, or not available at this class.
    a.expect_exception(name(main_course, Some(parameter(9999))), ExceptionKind::InvalidParameterHandle);
    a.expect_exception(name(main_course, None), ExceptionKind::InvalidParameterHandle);
    for data in malformed() {
        let handle = Some(proto::ParameterHandle { data });
        a.expect_exception(name(main_course, handle), ExceptionKind::InvalidParameterHandle);
    }
    let e = a.expect_exception(
        name(served, Some(handles[0].to_proto())),
        ExceptionKind::InteractionParameterNotDefined,
    );
    assert!(e.message.contains("FoodServed"), "{}", e.message);
}

// ---------------------------------------------------------------------------------------------------
// order types and transportation types (10.17 to 10.20)

#[test]
fn order_type_and_name() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    for (name, order) in [("Receive", proto::OrderType::Receive), ("TimeStamp", proto::OrderType::Timestamp)]
    {
        let found = a.call_ok(proto::GetOrderTypeRequest { order_type_name: name.into() }).result;
        assert_eq!(found, order as i32);
        assert_eq!(a.call_ok(proto::GetOrderNameRequest { order_type: order as i32 }).result, name);
    }
    for name in ["receive", "Timestamp", "RECEIVE", ""] {
        a.expect_exception(
            proto::GetOrderTypeRequest { order_type_name: name.into() },
            ExceptionKind::InvalidOrderName,
        );
    }
    for value in [2, -1, i32::MAX] {
        a.expect_exception(proto::GetOrderNameRequest { order_type: value }, ExceptionKind::InvalidOrderType);
    }
}

#[test]
fn transportation_type_handle_and_name() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let handle = |federate: &TestFederate, name: &str| {
        let request = proto::GetTransportationTypeHandleRequest { transportation_type_name: name.into() };
        transportation_of(&federate.call_ok(request).result)
    };
    // The two types of the MIM and the one the Restaurant FOM adds.
    let names = ["HLAreliable", "HLAbestEffort", "PriorityBestEffort"];
    let handles = names.map(|name| handle(&a, name));
    assert_eq!(BTreeSet::from(handles).len(), 3);
    // Interoperability: third-party Federate Protocol clients expect exactly these two encodings.
    assert_eq!(handles[0].to_proto().data.as_ref(), [0, 0, 0, 1]);
    assert_eq!(handles[1].to_proto().data.as_ref(), [0, 0, 0, 2]);
    for (found, name) in handles.iter().zip(names) {
        assert_eq!(handle(&b, name), *found);
        let request = proto::GetTransportationTypeNameRequest { transportation_type: Some(found.to_proto()) };
        assert_eq!(a.call_ok(request).result, name);
    }
    for name in ["hlareliable", "Reliable", ""] {
        a.expect_exception(
            proto::GetTransportationTypeHandleRequest { transportation_type_name: name.into() },
            ExceptionKind::InvalidTransportationName,
        );
    }
    let mut invalid = vec![Some(transportation_type(9999)), None];
    invalid.extend(malformed().map(|data| Some(proto::TransportationTypeHandle { data })));
    for transportation_type in invalid {
        a.expect_exception(
            proto::GetTransportationTypeNameRequest { transportation_type },
            ExceptionKind::InvalidTransportationTypeHandle,
        );
    }
}

// ---------------------------------------------------------------------------------------------------
// dimensions (10.21 to 10.26)

#[test]
fn dimension_handle_name_and_upper_bound() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let handle = |name: &str| {
        let found = a.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.into() }).result;
        handle_of::<DimensionHandle>(found.as_ref())
    };
    let bounds =
        [("SodaFlavor", 4), ("BarQuantity", 25), ("Sweetener", 3), ("ServerId", 20), ("HLAserviceGroup", 7)];
    for (name, bound) in bounds {
        let dimension = Some(handle(name).to_proto());
        assert_eq!(a.call_ok(proto::GetDimensionNameRequest { dimension: dimension.clone() }).result, name);
        assert_eq!(a.call_ok(proto::GetDimensionUpperBoundRequest { dimension }).result, bound);
    }
    // The MIM leaves the upper bound of the dimensions for normalized handles to the RTI.
    for name in ["HLAfederate", "HLAobjectClass", "HLAinteractionClass", "HLAobjectInstance"] {
        let dimension = Some(handle(name).to_proto());
        assert_eq!(a.call_ok(proto::GetDimensionUpperBoundRequest { dimension }).result, u32::MAX);
    }
    for name in ["sodaFlavor", "Flavor", ""] {
        a.expect_exception(
            proto::GetDimensionHandleRequest { dimension_name: name.into() },
            ExceptionKind::NameNotFound,
        );
    }
    let mut invalid = vec![Some(dimension(9999)), None];
    invalid.extend(malformed().map(|data| Some(proto::DimensionHandle { data })));
    for dimension in invalid {
        let kind = ExceptionKind::InvalidDimensionHandle;
        a.expect_exception(proto::GetDimensionNameRequest { dimension: dimension.clone() }, kind);
        a.expect_exception(proto::GetDimensionUpperBoundRequest { dimension }, kind);
    }
}

#[test]
fn available_dimensions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let dimension = |name: &str| {
        let found = a.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.into() }).result;
        handle_of::<DimensionHandle>(found.as_ref())
    };
    let of_interaction = |name: &str| {
        let class = Some(a.interaction_class(name).to_proto());
        let found =
            a.call_ok(proto::GetAvailableDimensionsForInteractionClassRequest { interaction_class: class });
        set_of(&found.result.expect("a dimension handle set"))
    };
    assert_eq!(of_interaction(MAIN_COURSE), BTreeSet::from([dimension("ServerId")]));
    assert_eq!(of_interaction("CustomerTransactions.FoodServed"), BTreeSet::new());
    let reports = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";
    assert_eq!(
        of_interaction(reports),
        BTreeSet::from([dimension("HLAfederate"), dimension("HLAserviceGroup")])
    );
    let of_class = |name: &str| {
        let class = Some(a.object_class(name).to_proto());
        let found = a.call_ok(proto::GetAvailableDimensionsForObjectClassRequest { object_class: class });
        set_of(&found.result.expect("a dimension handle set"))
    };
    // An object class has the dimensions it declares and the ones of its superclasses.
    assert_eq!(of_class("Food"), BTreeSet::new());
    assert_eq!(of_class(WATER), BTreeSet::from([dimension("BarQuantity")]));
    assert_eq!(of_class(SODA), BTreeSet::from([dimension("BarQuantity"), dimension("SodaFlavor")]));
    let light = BTreeSet::from([dimension("BarQuantity"), dimension("SodaFlavor"), dimension("Sweetener")]);
    assert_eq!(of_class("Food.Drink.Soda.Light"), light);
    assert_eq!(of_class("HLAmanager.HLAfederate"), BTreeSet::from([dimension("HLAfederate")]));
}

#[test]
fn every_region_handle_is_invalid_without_regions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let mut handles = vec![Some(region(1)), Some(region(0)), None];
    handles.extend(malformed().map(|data| Some(proto::RegionHandle { data })));
    for region in handles {
        a.expect_exception(proto::GetDimensionHandleSetRequest { region }, ExceptionKind::InvalidRegion);
    }
}

// ---------------------------------------------------------------------------------------------------
// normalization (10.30 to 10.33)

#[test]
fn handles_normalize_to_points_inside_their_dimension() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(WATER, &["NumberCups"]);
    let instances = [a.register(WATER), a.register(WATER)];
    let federates: Vec<u32> = [a.handle, b.handle]
        .iter()
        .map(|handle| {
            a.call_ok(proto::NormalizeFederateHandleRequest { federate: Some(handle.to_proto()) }).result
        })
        .collect();
    let classes: Vec<u32> = [SODA, WATER]
        .iter()
        .map(|name| Some(a.object_class(name).to_proto()))
        .map(|object_class| a.call_ok(proto::NormalizeObjectClassHandleRequest { object_class }).result)
        .collect();
    let interactions: Vec<u32> = [MAIN_COURSE, "CustomerTransactions"]
        .iter()
        .map(|name| Some(a.interaction_class(name).to_proto()))
        .map(|interaction_class| {
            a.call_ok(proto::NormalizeInteractionClassHandleRequest { interaction_class }).result
        })
        .collect();
    let objects: Vec<u32> = instances
        .iter()
        .map(|handle| Some(handle.to_proto()))
        .map(|object_instance| {
            a.call_ok(proto::NormalizeObjectInstanceHandleRequest { object_instance }).result
        })
        .collect();
    for values in [&federates, &classes, &interactions, &objects] {
        assert_ne!(values[0], values[1], "different handles, different points");
        assert!(values.iter().all(|value| *value < u32::MAX), "below the upper bound of the dimension");
    }
    // The same handle normalizes to the same value for every federate.
    let again =
        b.call_ok(proto::NormalizeFederateHandleRequest { federate: Some(a.handle.to_proto()) }).result;
    assert_eq!(again, federates[0]);
    // An object instance need not be known to the caller to be normalized, only to exist or have existed.
    let of_b = b.call_ok(proto::NormalizeObjectInstanceHandleRequest {
        object_instance: Some(instances[0].to_proto()),
    });
    assert_eq!(of_b.result, objects[0]);
}

#[test]
fn normalizing_invalid_handles() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let mut federates = vec![Some(federate(2)), Some(federate(0)), None];
    federates.extend(malformed().map(|data| Some(proto::FederateHandle { data })));
    for federate in federates {
        a.expect_exception(
            proto::NormalizeFederateHandleRequest { federate },
            ExceptionKind::InvalidFederateHandle,
        );
    }
    let mut instances = vec![Some(object_instance(1)), Some(object_instance(0)), None];
    instances.extend(malformed().map(|data| Some(proto::ObjectInstanceHandle { data })));
    for object_instance in instances {
        a.expect_exception(
            proto::NormalizeObjectInstanceHandleRequest { object_instance },
            ExceptionKind::InvalidObjectInstanceHandle,
        );
    }
    // The handle of a federate that has resigned is still a handle of the federation execution.
    let b = rti.join("F", "B");
    b.resign(proto::ResignAction::NoAction);
    a.call_ok(proto::NormalizeFederateHandleRequest { federate: Some(b.handle.to_proto()) });
}

// ---------------------------------------------------------------------------------------------------
// switches (10.34 to 10.56)

/// Reads the nine per-federate settings in the order of their clauses; the resign directive as number.
fn federate_switches(f: &TestFederate) -> [i32; 9] {
    [
        i32::from(f.call_ok(proto::GetObjectClassRelevanceAdvisorySwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetAttributeRelevanceAdvisorySwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetInteractionRelevanceAdvisorySwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).result),
        f.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result,
        i32::from(f.call_ok(proto::GetServiceReportingSwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetExceptionReportingSwitchRequest {}).result),
        i32::from(f.call_ok(proto::GetSendServiceReportsToFileSwitchRequest {}).result),
    ]
}

/// Reads the five federation execution-wide switches in the order of their clauses.
fn federation_switches(f: &TestFederate) -> [bool; 5] {
    [
        f.call_ok(proto::GetAutoProvideSwitchRequest {}).result,
        f.call_ok(proto::GetDelaySubscriptionEvaluationSwitchRequest {}).result,
        f.call_ok(proto::GetAdvisoriesUseKnownClassSwitchRequest {}).result,
        f.call_ok(proto::GetAllowRelaxedDdmSwitchRequest {}).result,
        f.call_ok(proto::GetNonRegulatedGrantSwitchRequest {}).result,
    ]
}

#[test]
fn switches_start_with_the_values_of_the_fdd() {
    let rti = TestRti::new();
    // The Restaurant FOM enables the three relevance advisories and auto-provide.
    let [a] = rti.restaurant("F");
    // Neither FOM specifies the automatic resign directive: CancelThenDeleteThenDivest (1516.2 4.13.3).
    let default_directive = proto::ResignAction::CancelThenDeleteThenDivest as i32;
    assert_eq!(federate_switches(&a), [1, 1, 0, 1, 0, default_directive, 0, 0, 0]);
    assert_eq!(federation_switches(&a), [true, false, false, false, false]);
    // The vehicle FOM has no switches table: everything is disabled.
    rti.create_federation("V", [file_module("V.xml", VEHICLE_FOM)]);
    let v = rti.join("V", "A");
    assert_eq!(federate_switches(&v), [0, 0, 0, 0, 0, default_directive, 0, 0, 0]);
    assert_eq!(federation_switches(&v), [false; 5]);
}

#[test]
fn a_federate_sets_its_own_switches() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let initial = federate_switches(&a);
    // Invert every on/off switch of a, one after the other, and read all of them after each change.
    let mut expected = initial;
    for index in [0, 1, 2, 3, 4, 6, 7, 8] {
        let value = expected[index] == 0;
        match index {
            0 => drop(a.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value })),
            1 => drop(a.call_ok(proto::SetAttributeRelevanceAdvisorySwitchRequest { value })),
            2 => drop(a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value })),
            3 => drop(a.call_ok(proto::SetInteractionRelevanceAdvisorySwitchRequest { value })),
            4 => drop(a.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value })),
            6 => drop(a.call_ok(proto::SetServiceReportingSwitchRequest { value })),
            7 => drop(a.call_ok(proto::SetExceptionReportingSwitchRequest { value })),
            _ => drop(a.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value })),
        }
        expected[index] = i32::from(value);
        assert_eq!(federate_switches(&a), expected, "after setting switch {index}");
    }
    assert!(
        expected.iter().zip(initial).enumerate().all(|(index, (now, before))| index == 5 || *now != before)
    );
    // Nothing changed for the other federate, nor for one that joins later.
    assert_eq!(federate_switches(&b), initial);
    assert_eq!(federate_switches(&rti.join("F", "late")), initial);
    // Setting a switch to the value it has is fine, and setting it back works.
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: false });
    assert!(!a.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result);
    a.expect_no_callbacks();
}

#[test]
fn automatic_resign_directive() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    use proto::ResignAction::*;
    for action in [
        UnconditionallyDivestAttributes,
        DeleteObjects,
        CancelPendingOwnershipAcquisitions,
        DeleteObjectsThenDivest,
        CancelThenDeleteThenDivest,
        NoAction,
    ] {
        a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: action as i32 });
        assert_eq!(a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result, action as i32);
        assert_eq!(
            b.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result,
            CancelThenDeleteThenDivest as i32
        );
    }
    // A value that is no resign action is refused (10.45.5) and changes nothing. The API does not have
    // the exception in the list of the service, so it is checked here without `expect_exception`.
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: DeleteObjects as i32 });
    for value in [6, -1] {
        let e = a.call_err(proto::SetAutomaticResignDirectiveRequest { value });
        assert_eq!(e.kind, ExceptionKind::InvalidResignAction);
    }
    assert_eq!(a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result, DeleteObjects as i32);
}

#[test]
fn service_reporting_cannot_be_enabled_while_subscribed_to_the_reports() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let reports = a.subscribe_interaction("HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation");
    let set = |value: bool| proto::SetServiceReportingSwitchRequest { value };
    a.expect_exception(set(true), ExceptionKind::ReportServiceInvocationsAreSubscribed);
    assert!(!a.call_ok(proto::GetServiceReportingSwitchRequest {}).result);
    a.call_ok(set(false)); // disabling is always possible
    b.call_ok(set(true)); // another federate is not concerned
    // A subscription to a superclass of the reports does not count, nor a passive one less.
    a.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(reports.to_proto()) });
    a.subscribe_interaction("HLAmanager.HLAfederate.HLAreport");
    a.call_ok(set(true));
    a.call_ok(set(false));
    a.call_ok(proto::SubscribeInteractionClassPassivelyRequest {
        interaction_class: Some(reports.to_proto()),
    });
    a.expect_exception(set(true), ExceptionKind::ReportServiceInvocationsAreSubscribed);
}

#[test]
fn switches_are_reset_when_the_federate_joins_again() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let initial = federate_switches(&a);
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: proto::ResignAction::DeleteObjects as i32 });
    a.resign(proto::ResignAction::NoAction);
    let again = rti.join("F", "A");
    assert_eq!(federate_switches(&again), initial);
}

// ---------------------------------------------------------------------------------------------------
// common

#[test]
fn lookups_are_answered_from_the_fdd_of_the_joined_federation_execution() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    rti.create_federation("V", [file_module("V.xml", VEHICLE_FOM)]);
    let v = rti.join("V", "A");
    let car = v.object_class("Vehicle.Car");
    assert_eq!(v.attribute(car, "Position"), v.attribute(v.object_class("Vehicle"), "Position"));
    v.interaction_class("Horn");
    a.expect_exception(
        proto::GetObjectClassHandleRequest { object_class_name: "Vehicle".into() },
        ExceptionKind::NameNotFound,
    );
    v.expect_exception(
        proto::GetObjectClassHandleRequest { object_class_name: "Food".into() },
        ExceptionKind::NameNotFound,
    );
    v.expect_exception(
        proto::GetTransportationTypeHandleRequest { transportation_type_name: "PriorityBestEffort".into() },
        ExceptionKind::InvalidTransportationName,
    );
    v.expect_exception(
        proto::GetUpdateRateValueRequest { update_rate_designator: "High".into() },
        ExceptionKind::InvalidUpdateRateDesignator,
    );
}

#[test]
fn support_services_need_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let (closed, connected) = (rti.open(), rti.connect());
    for (conn, kind) in
        [(&closed, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        conn.expect_exception(proto::GetFederateHandleRequest { federate_name: "A".into() }, kind);
        conn.expect_exception(proto::GetObjectClassHandleRequest { object_class_name: "Food".into() }, kind);
        conn.expect_exception(proto::GetOrderTypeRequest { order_type_name: "Receive".into() }, kind);
        conn.expect_exception(proto::GetDimensionHandleRequest { dimension_name: "ServerId".into() }, kind);
        conn.expect_exception(proto::NormalizeFederateHandleRequest { federate: Some(federate(1)) }, kind);
        conn.expect_exception(proto::GetAutoProvideSwitchRequest {}, kind);
        conn.expect_exception(proto::SetAttributeScopeAdvisorySwitchRequest { value: true }, kind);
        conn.expect_exception(proto::GetAutomaticResignDirectiveRequest {}, kind);
    }
}
