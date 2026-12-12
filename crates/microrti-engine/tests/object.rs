//! Object management (clause 6): object instance name reservation (6.2 to 6.7), Register Object
//! Instance (6.8), Discover Object Instance (6.9), Update and Reflect Attribute Values (6.10, 6.11), Send
//! and Receive Interaction (6.12, 6.13), Delete and Remove Object Instance (6.16, 6.17).

use crate::common;

use common::*;

const WATER: &str = "Food.Drink.Water";
const SODA: &str = "Food.Drink.Soda";
const DRINK: &str = "Food.Drink";
const MAIN_COURSE: &str = "CustomerTransactions.FoodServed.MainCourseServed";
const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

fn reserve(name: &str) -> proto::ReserveObjectInstanceNameRequest {
    proto::ReserveObjectInstanceNameRequest { object_instance_name: name.into() }
}

fn release(name: &str) -> proto::ReleaseObjectInstanceNameRequest {
    proto::ReleaseObjectInstanceNameRequest { object_instance_name: name.into() }
}

fn reserve_all(names: &[&str]) -> proto::ReserveMultipleObjectInstanceNamesRequest {
    proto::ReserveMultipleObjectInstanceNamesRequest {
        object_instance_names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn release_all(names: &[&str]) -> proto::ReleaseMultipleObjectInstanceNamesRequest {
    proto::ReleaseMultipleObjectInstanceNamesRequest {
        object_instance_names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn register_named(class: ObjectClassHandle, name: &str) -> proto::RegisterObjectInstanceWithNameRequest {
    proto::RegisterObjectInstanceWithNameRequest {
        object_class: Some(class.to_proto()),
        object_instance_name: name.into(),
    }
}

fn update(instance: proto::ObjectInstanceHandle, attribute: u32) -> proto::UpdateAttributeValuesRequest {
    proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance),
        attribute_values: Some(attribute_values([(attribute, "v")])),
        user_supplied_tag: bytes(""),
    }
}

fn update_at(
    instance: ObjectInstanceHandle,
    attribute: AttributeHandle,
    time: Option<proto::LogicalTime>,
) -> proto::UpdateAttributeValuesWithTimeRequest {
    proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(attribute.0, "v")])),
        user_supplied_tag: bytes("timed"),
        time,
    }
}

fn delete(instance: proto::ObjectInstanceHandle) -> proto::DeleteObjectInstanceRequest {
    proto::DeleteObjectInstanceRequest { object_instance: Some(instance), user_supplied_tag: bytes("") }
}

fn send(class: proto::InteractionClassHandle, parameters: &[u32]) -> proto::SendInteractionRequest {
    proto::SendInteractionRequest {
        interaction_class: Some(class),
        parameter_values: Some(parameter_values(parameters.iter().map(|parameter| (*parameter, "v")))),
        user_supplied_tag: bytes(""),
    }
}

fn instance_name(instance: ObjectInstanceHandle) -> proto::GetObjectInstanceNameRequest {
    proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) }
}

/// A logical time that is not a value of any time representation of the RTI.
fn malformed_time() -> proto::LogicalTime {
    proto::LogicalTime { data: bytes([1, 2, 3]) }
}

/// Federates `A` (publishes Soda and owns one instance), `B` (subscribed at Soda, has discovered it)
/// and `C` (no declarations).
struct Sodas {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    instance: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
}

fn sodas(rti: &TestRti) -> Sodas {
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    Sodas { a, b, c, instance, cups, flavor }
}

/// A federation execution with the vehicle FOM and the given time representation, and two federates.
fn vehicles(rti: &TestRti, time: &str) -> [TestFederate; 2] {
    rti.connect().call_ok(proto::CreateFederationExecutionWithTimeRequest {
        federation_name: "V".into(),
        fom_module: Some(file_module("VehicleFOM.xml", VEHICLE_FOM)),
        logical_time_implementation_name: time.into(),
    });
    [rti.join("V", "A"), rti.join("V", "B")]
}

// ---------------------------------------------------------------------------------------------------
// object instance names (6.2 to 6.7)

#[test]
fn reserved_name_is_used_for_registration() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(WATER, &["NumberCups"]);
    let water = a.publish(WATER, &["NumberCups"]);
    a.call_ok(reserve("table-7"));
    let reserved: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    assert_eq!(reserved.object_instance_name, "table-7");
    b.expect_no_callbacks(); // the result goes to the reserving federate only

    let instance = instance_of(&a.call_ok(register_named(water, "table-7")).result);
    assert_eq!(a.call_ok(instance_name(instance)).result, "table-7");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(discovery.object_instance_name, "table-7");
    // Both find the instance by its name (10.7).
    for federate in [&a, &b] {
        let handle = federate
            .call_ok(proto::GetObjectInstanceHandleRequest { object_instance_name: "table-7".into() });
        assert_eq!(instance_of(&handle.result), instance);
    }
}

#[test]
fn a_name_is_reserved_once() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(reserve("x"));
    let _: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    // Reserved by another federate, and reserved by the federate itself: both fail.
    b.call_ok(reserve("x"));
    assert_eq!(b.expect::<proto::ObjectInstanceNameReservationFailed>().object_instance_name, "x");
    a.call_ok(reserve("x"));
    assert_eq!(a.expect::<proto::ObjectInstanceNameReservationFailed>().object_instance_name, "x");
    // Names are case sensitive.
    b.call_ok(reserve("X"));
    assert_eq!(b.expect::<proto::ObjectInstanceNameReservationSucceeded>().object_instance_name, "X");
}

#[test]
fn the_name_of_an_existing_instance_cannot_be_reserved() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let instance = a.register_named(WATER, "glass");
    a.call_ok(release("glass"));
    // The reservation is released, but the instance keeps the name.
    b.call_ok(reserve("glass"));
    let _: proto::ObjectInstanceNameReservationFailed = b.expect();
    assert_eq!(a.call_ok(instance_name(instance)).result, "glass");
    a.expect_exception(register_named(water, "glass"), ExceptionKind::ObjectInstanceNameNotReserved);
    // Once the instance is deleted the name is free.
    a.delete(instance, "");
    b.call_ok(reserve("glass"));
    let _: proto::ObjectInstanceNameReservationSucceeded = b.expect();
}

#[test]
fn illegal_names() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    for name in ["HLAanything", "HLA", ""] {
        let e = a.expect_exception(reserve(name), ExceptionKind::IllegalName);
        assert!(e.message.contains("HLA") || name.is_empty(), "{}", e.message);
        a.expect_exception(reserve_all(&["fine", name]), ExceptionKind::IllegalName);
    }
    a.expect_no_callbacks();
    // The refused set reserved nothing; the prefix is case sensitive.
    a.call_ok(reserve_all(&["fine", "hla", "xHLA"]));
    let reserved: proto::MultipleObjectInstanceNameReservationSucceeded = a.expect();
    assert_eq!(reserved.object_instance_names, ["fine", "hla", "xHLA"]);
}

#[test]
fn releasing_a_name() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    a.call_ok(reserve("x"));
    let _: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    // Only the holder releases it.
    let e = b.expect_exception(release("x"), ExceptionKind::ObjectInstanceNameNotReserved);
    assert!(e.message.contains("'x'"), "{}", e.message);
    b.expect_exception(release("never reserved"), ExceptionKind::ObjectInstanceNameNotReserved);
    a.call_ok(release("x"));
    a.expect_exception(release("x"), ExceptionKind::ObjectInstanceNameNotReserved);
    a.expect_exception(register_named(water, "x"), ExceptionKind::ObjectInstanceNameNotReserved);
    // Now the other federate gets it.
    b.call_ok(reserve("x"));
    let _: proto::ObjectInstanceNameReservationSucceeded = b.expect();
    a.expect_no_callbacks();
}

#[test]
fn reserving_several_names_at_once() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    a.call_ok(reserve_all(&["one", "two", "one", "three"]));
    let reserved: proto::MultipleObjectInstanceNameReservationSucceeded = a.expect();
    assert_eq!(reserved.object_instance_names, ["one", "two", "three"], "in the order given, each once");
    for name in ["one", "two", "three"] {
        a.call_ok(register_named(water, name));
        b.call_ok(reserve(name));
        let _: proto::ObjectInstanceNameReservationFailed = b.expect();
    }
}

#[test]
fn reserving_several_names_fails_as_a_whole() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.call_ok(reserve("taken"));
    let _: proto::ObjectInstanceNameReservationSucceeded = b.expect();
    a.call_ok(reserve_all(&["free", "taken", "also free"]));
    let failed: proto::MultipleObjectInstanceNameReservationFailed = a.expect();
    assert_eq!(failed.object_instance_names, ["free", "taken", "also free"]);
    // None of the names was reserved for a.
    a.expect_exception(release("free"), ExceptionKind::ObjectInstanceNameNotReserved);
    b.call_ok(reserve_all(&["free", "also free"]));
    let _: proto::MultipleObjectInstanceNameReservationSucceeded = b.expect();
}

#[test]
fn name_set_was_empty() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.expect_exception(reserve_all(&[]), ExceptionKind::NameSetWasEmpty);
    a.expect_no_callbacks();
    // Releasing no name releases nothing and is no error.
    a.call_ok(release_all(&[]));
}

#[test]
fn releasing_several_names_at_once() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(reserve_all(&["one", "two", "three"]));
    let _: proto::MultipleObjectInstanceNameReservationSucceeded = a.expect();
    // One name the federate does not hold refuses the whole call.
    a.expect_exception(release_all(&["one", "four"]), ExceptionKind::ObjectInstanceNameNotReserved);
    b.expect_exception(release_all(&["one"]), ExceptionKind::ObjectInstanceNameNotReserved);
    b.call_ok(reserve("one"));
    let _: proto::ObjectInstanceNameReservationFailed = b.expect();
    a.call_ok(release_all(&["one", "two", "one"]));
    b.call_ok(reserve_all(&["one", "two"]));
    let _: proto::MultipleObjectInstanceNameReservationSucceeded = b.expect();
    a.call_ok(release("three"));
}

// ---------------------------------------------------------------------------------------------------
// Register Object Instance (6.8)

#[test]
fn registered_instances_have_unique_handles_and_names() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    for federate in [&a, &b] {
        federate.publish(WATER, &["NumberCups"]);
    }
    let handles = [a.register(WATER), b.register(WATER), a.register(WATER)];
    let names: BTreeSet<String> = [&a, &b, &a]
        .iter()
        .zip(handles)
        .map(|(federate, handle)| federate.call_ok(instance_name(handle)).result)
        .collect();
    assert_eq!(BTreeSet::from(handles).len(), 3);
    assert_eq!(names.len(), 3);
    // Names the RTI creates are in the name space federates cannot reserve.
    assert!(names.iter().all(|name| name.starts_with("HLA")), "{names:?}");
    // A federate does not know the instances of the other one: nobody is subscribed.
    b.expect_exception(instance_name(handles[0]), ExceptionKind::ObjectInstanceNotKnown);
}

#[test]
fn register_object_instance_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let soda = a.object_class(SODA);
    let malformed = proto::ObjectClassHandle { data: bytes([0; 5]) };
    for class in [Some(object_class(9999)), Some(malformed), None] {
        a.expect_exception(
            proto::RegisterObjectInstanceRequest { object_class: class.clone() },
            ExceptionKind::ObjectClassNotDefined,
        );
        a.expect_exception(
            proto::RegisterObjectInstanceWithNameRequest {
                object_class: class,
                object_instance_name: "x".into(),
            },
            ExceptionKind::ObjectClassNotDefined,
        );
    }
    // The class is defined but this federate does not publish it; that comes before the name.
    a.expect_exception(
        proto::RegisterObjectInstanceRequest { object_class: Some(soda.to_proto()) },
        ExceptionKind::ObjectClassNotPublished,
    );
    a.expect_exception(register_named(soda, "not reserved"), ExceptionKind::ObjectClassNotPublished);
    b.expect_exception(
        proto::RegisterObjectInstanceRequest { object_class: Some(water.to_proto()) },
        ExceptionKind::ObjectClassNotPublished,
    );
    // The name: not reserved at all, reserved by another federate, a name of the RTI.
    b.call_ok(reserve("of b"));
    let _: proto::ObjectInstanceNameReservationSucceeded = b.expect();
    for name in ["not reserved", "of b", "HLAobject", ""] {
        let e = a.expect_exception(register_named(water, name), ExceptionKind::ObjectInstanceNameNotReserved);
        assert!(e.message.contains(name), "{}", e.message);
    }
}

#[test]
fn a_name_is_used_by_one_instance_at_a_time() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let instance = a.register_named(WATER, "glass");
    // The reservation is still held, but the name is in use.
    let e = a.expect_exception(register_named(water, "glass"), ExceptionKind::ObjectInstanceNameInUse);
    assert!(e.message.contains("glass"), "{}", e.message);
    // After the deletion the federate, which still holds the reservation, uses the name again.
    a.delete(instance, "");
    let again = instance_of(&a.call_ok(register_named(water, "glass")).result);
    assert_ne!(again, instance, "handles are not used again");
}

// ---------------------------------------------------------------------------------------------------
// Update and Reflect Attribute Values (6.10, 6.11)

#[test]
fn reflection_carries_what_was_sent() {
    let rti = TestRti::new();
    let Sodas { a, b, c, instance, cups, flavor } = sodas(&rti);
    a.update(instance, &[(flavor, "cola"), (cups, "2")], "from a");
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(instance_of(&reflection.object_instance), instance);
    let expected = BTreeMap::from([(cups, "2".to_owned()), (flavor, "cola".to_owned())]);
    assert_eq!(values_of(&reflection.attribute_values), expected);
    assert_eq!(reflection.user_supplied_tag, bytes("from a"));
    assert_eq!(federate_of(&reflection.producing_federate), a.handle);
    assert_eq!(reflection.optional_sent_regions, None);
    let reliable = b.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAreliable".into(),
    });
    assert_eq!(reflection.transportation_type, reliable.result);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
}

#[test]
fn values_are_opaque_bytes() {
    let rti = TestRti::new();
    let Sodas { a, b, instance, cups, flavor, .. } = sodas(&rti);
    let binary: Vec<u8> = (0..=255).collect();
    a.call_ok(proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(cups.0, binary.as_slice()), (flavor.0, &[])])),
        user_supplied_tag: Bytes::from(binary.clone()),
    });
    let reflection: proto::ReflectAttributeValues = b.expect();
    let values = attribute_values_of(reflection.attribute_values.as_ref().unwrap());
    assert_eq!(values[&cups], Bytes::from(binary.clone()));
    assert_eq!(values[&flavor], Bytes::new(), "an empty value is a value");
    assert_eq!(reflection.user_supplied_tag, Bytes::from(binary));
}

#[test]
fn an_update_without_values_sends_nothing() {
    let rti = TestRti::new();
    let Sodas { a, b, instance, .. } = sodas(&rti);
    a.update(instance, &[], "nothing");
    a.call_ok(proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: None,
        user_supplied_tag: bytes(""),
    });
    b.expect_no_callbacks();
}

#[test]
fn update_with_timestamp_is_delivered_in_receive_order_with_the_timestamp() {
    let rti = TestRti::new();
    let Sodas { a, b, instance, cups, .. } = sodas(&rti);
    let response = a.call_ok(update_at(instance, cups, Some(time_f64(12.5))));
    // Nobody is time-regulating: the message is sent in receive order and cannot be retracted.
    let retraction = response.result.expect("the message retraction return");
    assert!(!retraction.retraction_handle_is_valid);
    assert_eq!(retraction.message_retraction_handle, None);

    let reflection: proto::ReflectAttributeValuesWithTime = b.expect();
    assert_eq!(instance_of(&reflection.object_instance), instance);
    assert_eq!(values_of(&reflection.attribute_values), BTreeMap::from([(cups, "v".to_owned())]));
    assert_eq!(reflection.user_supplied_tag, bytes("timed"));
    assert_eq!(federate_of(&reflection.producing_federate), a.handle);
    assert_eq!(time_of(TimeKind::Float64, reflection.time.as_ref()), LogicalTime::Float64(12.5));
    assert_eq!(reflection.sent_order_type, proto::OrderType::Receive as i32);
    assert_eq!(reflection.received_order_type, proto::OrderType::Receive as i32);
    assert_eq!(reflection.optional_retraction, None);
    // Timestamps need not increase while nobody is time-regulating.
    a.call_ok(update_at(instance, cups, Some(time_f64(3.0))));
    a.call_ok(update_at(instance, cups, Some(time_f64(-1.0))));
    let times: Vec<_> = b
        .take::<proto::ReflectAttributeValuesWithTime>()
        .iter()
        .map(|reflection| time_of(TimeKind::Float64, reflection.time.as_ref()))
        .collect();
    assert_eq!(times, [LogicalTime::Float64(3.0), LogicalTime::Float64(-1.0)], "in the order sent");
}

#[test]
fn an_update_is_split_by_transportation_type() {
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, "HLAinteger64Time");
    let car = a.publish("Vehicle.Car", &["Position", "Speed", "Name", "Doors"]);
    b.subscribe("Vehicle.Car", &["Position", "Speed", "Name", "Doors"]);
    let [position, speed, name, doors] = ["Position", "Speed", "Name", "Doors"].map(|n| a.attribute(car, n));
    let instance = a.register("Vehicle.Car");
    let _: proto::DiscoverObjectInstance = b.expect();
    let transportation = |name: &str| {
        let request = proto::GetTransportationTypeHandleRequest { transportation_type_name: name.into() };
        transportation_of(&b.call_ok(request).result)
    };
    let (reliable, best_effort) = (transportation("HLAreliable"), transportation("HLAbestEffort"));

    a.update(instance, &[(position, "p"), (speed, "s"), (name, "n"), (doors, "4")], "all");
    let passels: BTreeMap<TransportationTypeHandle, BTreeSet<AttributeHandle>> = b
        .take::<proto::ReflectAttributeValues>()
        .iter()
        .map(|r| {
            (transportation_of(&r.transportation_type), values_of(&r.attribute_values).into_keys().collect())
        })
        .collect();
    let expected = BTreeMap::from([
        (reliable, BTreeSet::from([name, doors])),
        (best_effort, BTreeSet::from([position, speed])),
    ]);
    assert_eq!(passels, expected);

    // With a timestamp: the same passels, each with the timestamp, all in receive order.
    a.call_ok(proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(position.0, "p"), (doors.0, "2")])),
        user_supplied_tag: bytes(""),
        time: Some(time_i64(40)),
    });
    let reflections: Vec<proto::ReflectAttributeValuesWithTime> = b.take();
    assert_eq!(reflections.len(), 2);
    for reflection in &reflections {
        assert_eq!(time_of(TimeKind::Integer64, reflection.time.as_ref()), LogicalTime::Integer64(40));
        assert_eq!(reflection.sent_order_type, proto::OrderType::Receive as i32);
        assert_eq!(values_of(&reflection.attribute_values).len(), 1);
    }
    // One passel only when the attributes share the transportation type.
    a.update(instance, &[(position, "p"), (speed, "s")], "");
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(transportation_of(&reflection.transportation_type), best_effort);
}

#[test]
fn update_attribute_values_exceptions() {
    let rti = TestRti::new();
    let Sodas { a, b, c, instance, cups, flavor } = sodas(&rti);
    let known = instance.to_proto();
    // The object instance: never assigned, malformed, missing, existing but not known to the caller.
    let malformed = proto::ObjectInstanceHandle { data: bytes([1, 2, 3, 4]) };
    for handle in [object_instance(9999), malformed] {
        a.expect_exception(update(handle, cups.0), ExceptionKind::ObjectInstanceNotKnown);
    }
    a.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: None,
            attribute_values: None,
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    let e = c.expect_exception(update(known.clone(), cups.0), ExceptionKind::ObjectInstanceNotKnown);
    assert!(e.message.contains("does not know"), "{}", e.message);
    // The attributes: not in the FDD, malformed, not available at the known class.
    a.expect_exception(update(known.clone(), 9999), ExceptionKind::AttributeNotDefined);
    let bad_attribute = proto::AttributeHandleValue {
        attribute_handle: Some(proto::AttributeHandle { data: bytes([1]) }),
        value: bytes("v"),
    };
    a.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(known.clone()),
            attribute_values: Some(proto::AttributeHandleValueMap {
                attribute_handle_value: vec![bad_attribute],
            }),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::AttributeNotDefined,
    );
    // Ownership: b knows the instance but owns nothing of it.
    let e = b.expect_exception(update(known.clone(), cups.0), ExceptionKind::AttributeNotOwned);
    assert!(e.message.contains("NumberCups"), "{}", e.message);
    // An undefined attribute has precedence over an attribute that is not owned.
    b.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(known.clone()),
            attribute_values: Some(attribute_values([(cups.0, "v"), (9999, "v")])),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::AttributeNotDefined,
    );
    // The timestamp: missing, malformed; it comes after everything else.
    for time in [None, Some(malformed_time())] {
        a.expect_exception(update_at(instance, cups, time.clone()), ExceptionKind::InvalidLogicalTime);
        b.expect_exception(update_at(instance, cups, time.clone()), ExceptionKind::AttributeNotOwned);
        c.expect_exception(update_at(instance, flavor, time), ExceptionKind::ObjectInstanceNotKnown);
    }
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
}

#[test]
fn attributes_outside_the_known_class_are_not_defined() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let flavor = a.attribute(soda, "Flavor");
    b.subscribe(DRINK, &["NumberCups"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    // b knows the instance as a Drink: Flavor is not an available attribute of that class.
    let e = b.expect_exception(update(instance.to_proto(), flavor.0), ExceptionKind::AttributeNotDefined);
    assert!(e.message.contains("Drink"), "{}", e.message);
}

#[test]
fn a_refused_update_reaches_nobody() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    // a owns NumberCups but not Flavor: nothing of the update is sent.
    a.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(cups.0, "1"), (flavor.0, "cola")])),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::AttributeNotOwned,
    );
    b.expect_no_callbacks();
    a.callbacks(); // the advisories for the owner (5.14, 6.23, auto provide), which the harness does not show
    assert_eq!(rti.ready(), Vec::<u64>::new());
}

// ---------------------------------------------------------------------------------------------------
// Send and Receive Interaction (6.12, 6.13)

#[test]
fn interaction_with_timestamp() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let main_course = a.publish_interaction(MAIN_COURSE);
    b.subscribe_interaction(MAIN_COURSE);
    let timeliness = a.parameter(main_course, "TimelinessOk");
    let response = a.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(main_course.to_proto()),
        parameter_values: Some(parameter_values([(timeliness.0, "late")])),
        user_supplied_tag: bytes("tag"),
        time: Some(time_f64(7.25)),
    });
    let retraction = response.result.expect("the message retraction return");
    assert!(!retraction.retraction_handle_is_valid);
    assert_eq!(retraction.message_retraction_handle, None);

    let received: proto::ReceiveInteractionWithTime = b.expect();
    assert_eq!(interaction_of(&received.interaction_class), main_course);
    assert_eq!(parameters_of(&received.parameter_values), BTreeMap::from([(timeliness, "late".to_owned())]));
    assert_eq!(received.user_supplied_tag, bytes("tag"));
    assert_eq!(federate_of(&received.producing_federate), a.handle);
    assert_eq!(time_of(TimeKind::Float64, received.time.as_ref()), LogicalTime::Float64(7.25));
    assert_eq!(received.sent_order_type, proto::OrderType::Receive as i32);
    assert_eq!(received.received_order_type, proto::OrderType::Receive as i32);
    assert_eq!(received.optional_retraction, None);
    assert_eq!(received.optional_sent_regions, None);
    a.expect_no_callbacks();
}

#[test]
fn interactions_arrive_in_the_order_sent() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let main_course = a.publish_interaction(MAIN_COURSE);
    c.publish_interaction(MAIN_COURSE);
    b.subscribe_interaction(MAIN_COURSE);
    a.send(main_course, &[], "1");
    c.send(main_course, &[], "2");
    a.send(main_course, &[], "3");
    let received: Vec<proto::ReceiveInteraction> = b.take();
    let seen: Vec<_> =
        received.iter().map(|r| (r.user_supplied_tag.clone(), federate_of(&r.producing_federate))).collect();
    assert_eq!(seen, [(bytes("1"), a.handle), (bytes("2"), c.handle), (bytes("3"), a.handle)]);
}

#[test]
fn send_interaction_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe_interaction("HLAinteractionRoot");
    let main_course = a.interaction_class(MAIN_COURSE);
    let drink_served = a.publish_interaction("CustomerTransactions.FoodServed.DrinkServed");
    let temperature = a.parameter(main_course, "TemperatureOk");
    // The class: not in the FDD, malformed, missing. It comes before the parameters.
    let malformed = proto::InteractionClassHandle { data: bytes([1, 2]) };
    for class in [interaction_class(9999), malformed] {
        a.expect_exception(send(class, &[9999]), ExceptionKind::InteractionClassNotDefined);
    }
    a.expect_exception(
        proto::SendInteractionRequest {
            interaction_class: None,
            parameter_values: None,
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    // The parameters: of another class, not in the FDD, malformed. They come before the publication.
    let e = a.expect_exception(
        send(drink_served.to_proto(), &[temperature.0]),
        ExceptionKind::InteractionParameterNotDefined,
    );
    assert!(e.message.contains("DrinkServed"), "{}", e.message);
    a.expect_exception(send(main_course.to_proto(), &[9999]), ExceptionKind::InteractionParameterNotDefined);
    let bad_parameter = proto::ParameterHandleValue {
        parameter_handle: Some(proto::ParameterHandle { data: bytes([0; 3]) }),
        value: bytes("v"),
    };
    a.expect_exception(
        proto::SendInteractionRequest {
            interaction_class: Some(drink_served.to_proto()),
            parameter_values: Some(proto::ParameterHandleValueMap {
                parameter_handle_value: vec![bad_parameter],
            }),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::InteractionParameterNotDefined,
    );
    a.expect_exception(
        send(main_course.to_proto(), &[temperature.0]),
        ExceptionKind::InteractionClassNotPublished,
    );
    // The timestamp comes last.
    let timed = |class: InteractionClassHandle, time: Option<proto::LogicalTime>| {
        proto::SendInteractionWithTimeRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: None,
            user_supplied_tag: bytes(""),
            time,
        }
    };
    for time in [None, Some(malformed_time())] {
        a.expect_exception(timed(drink_served, time.clone()), ExceptionKind::InvalidLogicalTime);
        a.expect_exception(timed(main_course, time), ExceptionKind::InteractionClassNotPublished);
    }
    b.expect_no_callbacks();
    a.call_ok(timed(drink_served, Some(time_f64(0.0))));
    let _: proto::ReceiveInteractionWithTime = b.expect();
}

// ---------------------------------------------------------------------------------------------------
// Delete and Remove Object Instance (6.16, 6.17)

#[test]
fn deleting_removes_the_instance_for_everybody() {
    let rti = TestRti::new();
    let Sodas { a, b, c, instance, cups, .. } = sodas(&rti);
    a.delete(instance, "closing time");
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    assert_eq!(removal.user_supplied_tag, bytes("closing time"));
    assert_eq!(federate_of(&removal.producing_federate), a.handle);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    // Nobody knows the instance any more.
    for federate in [&a, &b] {
        federate.expect_exception(instance_name(instance), ExceptionKind::ObjectInstanceNotKnown);
        federate.expect_exception(update(instance.to_proto(), cups.0), ExceptionKind::ObjectInstanceNotKnown);
        federate.expect_exception(delete(instance.to_proto()), ExceptionKind::ObjectInstanceNotKnown);
    }
    // A late subscriber does not discover it, and its handle is not assigned again.
    c.subscribe(SODA, &["NumberCups"]);
    c.expect_no_callbacks();
    let next = a.register(SODA);
    assert_ne!(next, instance);
    assert_eq!(instance_of(&c.expect::<proto::DiscoverObjectInstance>().object_instance), next);
}

#[test]
fn delete_with_timestamp() {
    let rti = TestRti::new();
    let Sodas { a, b, instance, .. } = sodas(&rti);
    let response = a.call_ok(proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes("at ten"),
        time: Some(time_f64(10.0)),
    });
    let retraction = response.result.expect("the message retraction return");
    assert!(!retraction.retraction_handle_is_valid);
    assert_eq!(retraction.message_retraction_handle, None);
    let removal: proto::RemoveObjectInstanceWithTime = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    assert_eq!(removal.user_supplied_tag, bytes("at ten"));
    assert_eq!(federate_of(&removal.producing_federate), a.handle);
    assert_eq!(time_of(TimeKind::Float64, removal.time.as_ref()), LogicalTime::Float64(10.0));
    assert_eq!(removal.sent_order_type, proto::OrderType::Receive as i32);
    assert_eq!(removal.received_order_type, proto::OrderType::Receive as i32);
    assert_eq!(removal.optional_retraction, None);
}

#[test]
fn delete_object_instance_exceptions() {
    let rti = TestRti::new();
    let Sodas { a, b, c, instance, .. } = sodas(&rti);
    let malformed = proto::ObjectInstanceHandle { data: bytes([0; 16]) };
    for handle in [object_instance(9999), malformed] {
        a.expect_exception(delete(handle), ExceptionKind::ObjectInstanceNotKnown);
    }
    a.expect_exception(
        proto::DeleteObjectInstanceRequest { object_instance: None, user_supplied_tag: bytes("") },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    c.expect_exception(delete(instance.to_proto()), ExceptionKind::ObjectInstanceNotKnown);
    // b knows it but a holds the privilege to delete.
    let e = b.expect_exception(delete(instance.to_proto()), ExceptionKind::DeletePrivilegeNotHeld);
    assert!(e.message.contains("HLAprivilegeToDeleteObject"), "{}", e.message);
    let timed = |time: Option<proto::LogicalTime>| proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes(""),
        time,
    };
    for time in [None, Some(malformed_time())] {
        a.expect_exception(timed(time.clone()), ExceptionKind::InvalidLogicalTime);
        b.expect_exception(timed(time.clone()), ExceptionKind::DeletePrivilegeNotHeld);
        c.expect_exception(timed(time), ExceptionKind::ObjectInstanceNotKnown);
    }
    // After all the refusals the instance is still there.
    b.expect_no_callbacks();
    assert!(!a.call_ok(instance_name(instance)).result.is_empty());
}

#[test]
fn removal_reaches_every_federate_that_knows_the_instance() {
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    a.publish(WATER, &["NumberCups"]);
    b.subscribe(WATER, &["NumberCups"]);
    c.subscribe(DRINK, &["NumberCups"]);
    let instance = a.register(WATER);
    // c ends its subscription but still knows the instance; d never knew it.
    let _: proto::DiscoverObjectInstance = c.expect();
    c.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(c.object_class(DRINK).to_proto()) });
    let _: proto::DiscoverObjectInstance = b.expect();
    a.delete(instance, "");
    let _: proto::RemoveObjectInstance = b.expect();
    let _: proto::RemoveObjectInstance = c.expect();
    d.expect_no_callbacks();
    a.callbacks(); // the advisories for the owner (5.14, 6.23, auto provide), which the harness does not show
    assert_eq!(rti.ready(), Vec::<u64>::new());
}

// ---------------------------------------------------------------------------------------------------
// several services together

#[test]
fn integer_time_federation_uses_integer_timestamps() {
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, "HLAinteger64Time");
    let horn = a.publish_interaction("Horn");
    b.subscribe_interaction("Horn");
    a.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(horn.to_proto()),
        parameter_values: None,
        user_supplied_tag: bytes(""),
        time: Some(time_i64(-3)),
    });
    let received: proto::ReceiveInteractionWithTime = b.expect();
    assert_eq!(time_of(TimeKind::Integer64, received.time.as_ref()), LogicalTime::Integer64(-3));
    let best_effort = b.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAbestEffort".into(),
    });
    assert_eq!(received.transportation_type, best_effort.result);
}

#[test]
fn not_a_number_is_not_a_logical_time() {
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, "HLAfloat64Time");
    let horn = a.publish_interaction("Horn");
    b.subscribe_interaction("Horn");
    a.expect_exception(
        proto::SendInteractionWithTimeRequest {
            interaction_class: Some(horn.to_proto()),
            parameter_values: None,
            user_supplied_tag: bytes(""),
            time: Some(time_f64(f64::NAN)),
        },
        ExceptionKind::InvalidLogicalTime,
    );
    b.expect_no_callbacks();
}

#[test]
fn callbacks_come_in_a_stable_order() {
    let run = || {
        let rti = TestRti::new();
        let [a, b, c] = rti.restaurant("F");
        let water = a.publish(WATER, &["NumberCups"]);
        let cups = a.attribute(water, "NumberCups");
        let main_course = a.publish_interaction(MAIN_COURSE);
        for federate in [&c, &b] {
            federate.subscribe(DRINK, &["NumberCups"]);
            federate.subscribe_interaction(MAIN_COURSE);
        }
        let instances = [a.register(WATER), a.register(WATER)];
        a.update(instances[1], &[(cups, "1")], "u");
        a.send(main_course, &[], "i");
        a.delete(instances[0], "d");
        a.callbacks(); // the advisories (5.14, 5.16, 6.23, auto provide), which the harness does not show
        let ready = rti.ready();
        (ready, b.callbacks(), c.callbacks())
    };
    let (ready, at_b, at_c) = run();
    assert_eq!(ready.len(), 2);
    assert!(ready[0] < ready[1], "connections with callbacks are listed in ascending order");
    let kinds: Vec<_> =
        at_b.iter().map(|callback| format!("{callback:?}").split('(').next().unwrap().to_owned()).collect();
    assert_eq!(
        kinds,
        [
            "DiscoverObjectInstance",
            "DiscoverObjectInstance",
            "ReflectAttributeValues",
            "ReceiveInteraction",
            "RemoveObjectInstance"
        ]
    );
    assert_eq!(at_b, at_c, "both subscribers see the same sequence");
    assert_eq!(run(), (ready, at_b, at_c), "and a second run gives the same again");
}

/// The scenario of the test section of the README of the crate.
#[test]
fn the_scenario_of_the_readme() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let flavor = a.attribute(soda, "Flavor");
    b.subscribe("Food.Drink", &["NumberCups"]);
    let instance = a.register("Food.Drink.Soda");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(class_of(&discovery.object_class), b.object_class("Food.Drink"));
    a.update(instance, &[(flavor, "cola")], "tag");
    b.expect_no_callbacks();
    let served = a.publish_interaction("CustomerTransactions.FoodServed");
    c.subscribe_interaction("CustomerTransactions");
    a.send(served, &[], "tag");
    let received: Vec<proto::ReceiveInteraction> = c.take();
    assert_eq!(received.len(), 1);
    assert_eq!(interaction_of(&received[0].interaction_class), c.interaction_class("CustomerTransactions"));
    a.delete(instance, "tag");
    a.resign(proto::ResignAction::NoAction);
    let _: proto::RemoveObjectInstance = b.expect();
    assert_eq!((a.handle, b.handle, c.handle), (FederateHandle(1), FederateHandle(2), FederateHandle(3)));
}

#[test]
fn object_management_needs_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let (closed, connected) = (rti.open(), rti.connect());
    for (conn, kind) in
        [(&closed, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        conn.expect_exception(reserve("x"), kind);
        conn.expect_exception(release("x"), kind);
        conn.expect_exception(reserve_all(&["x"]), kind);
        conn.expect_exception(release_all(&["x"]), kind);
        conn.expect_exception(
            proto::RegisterObjectInstanceRequest { object_class: Some(object_class(1)) },
            kind,
        );
        conn.expect_exception(register_named(ObjectClassHandle(1), "x"), kind);
        conn.expect_exception(update(object_instance(1), 1), kind);
        conn.expect_exception(send(interaction_class(1), &[]), kind);
        conn.expect_exception(delete(object_instance(1)), kind);
        conn.expect_no_callbacks();
    }
}
