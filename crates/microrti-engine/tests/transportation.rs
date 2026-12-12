//! Transportation types (6.1.11): the attribute services 6.25 to 6.29, the interaction services 6.30 to
//! 6.33, and their effect on passels (6.1.12), reflections and received interactions.

use crate::common;
use crate::om;

use common::*;
use om::*;

fn change(
    instance: ObjectInstanceHandle,
    attributes: proto::AttributeHandleSet,
    transportation: TransportationTypeHandle,
) -> proto::RequestAttributeTransportationTypeChangeRequest {
    proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(attributes),
        transportation_type: Some(transportation.to_proto()),
    }
}

fn change_default(
    class: ObjectClassHandle,
    attributes: proto::AttributeHandleSet,
    transportation: TransportationTypeHandle,
) -> proto::ChangeDefaultAttributeTransportationTypeRequest {
    proto::ChangeDefaultAttributeTransportationTypeRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(attributes),
        transportation_type: Some(transportation.to_proto()),
    }
}

fn query(
    instance: ObjectInstanceHandle,
    attribute: AttributeHandle,
) -> proto::QueryAttributeTransportationTypeRequest {
    proto::QueryAttributeTransportationTypeRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    }
}

/// Query Attribute Transportation Type (6.28) and the type of its report (6.29).
#[track_caller]
fn in_use(
    federate: &TestFederate,
    instance: ObjectInstanceHandle,
    attribute: AttributeHandle,
) -> TransportationTypeHandle {
    federate.call_ok(query(instance, attribute));
    let report: proto::ReportAttributeTransportationType = one(federate);
    assert_eq!(instance_of(&report.object_instance), instance);
    assert_eq!(handle_of::<AttributeHandle>(report.attribute.as_ref()), attribute);
    transportation_of(&report.transportation_type)
}

fn change_interaction(
    class: InteractionClassHandle,
    transportation: TransportationTypeHandle,
) -> proto::RequestInteractionTransportationTypeChangeRequest {
    proto::RequestInteractionTransportationTypeChangeRequest {
        interaction_class: Some(class.to_proto()),
        transportation_type: Some(transportation.to_proto()),
    }
}

fn query_interaction(
    federate: FederateHandle,
    class: InteractionClassHandle,
) -> proto::QueryInteractionTransportationTypeRequest {
    proto::QueryInteractionTransportationTypeRequest {
        federate: Some(federate.to_proto()),
        interaction_class: Some(class.to_proto()),
    }
}

/// Query Interaction Transportation Type (6.32) and the type of its report (6.33).
#[track_caller]
fn interaction_in_use(
    asking: &TestFederate,
    federate: FederateHandle,
    class: InteractionClassHandle,
) -> TransportationTypeHandle {
    asking.call_ok(query_interaction(federate, class));
    let report: proto::ReportInteractionTransportationType = one(asking);
    assert_eq!(federate_of(&report.federate), federate);
    assert_eq!(interaction_of(&report.interaction_class), class);
    transportation_of(&report.transportation_type)
}

/// `A` owns one Soda instance with both attributes, `B` reflects both; the advisories are muted.
struct Sodas {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    soda: ObjectClassHandle,
    instance: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
    reliable: TransportationTypeHandle,
    best_effort: TransportationTypeHandle,
}

fn sodas(rti: &TestRti) -> Sodas {
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    Sodas { a, b, c, soda, instance, cups, flavor, reliable, best_effort }
}

#[test]
fn a_changed_attribute_transportation_type_is_confirmed_and_splits_the_passel() {
    let rti = TestRti::new();
    let Sodas { a, b, instance, cups, flavor, reliable, best_effort, .. } = sodas(&rti);
    a.update(instance, &[(cups, "1"), (flavor, "cola")], "one");
    assert_eq!(
        told(&b),
        [Told::Reflect(instance, values([(cups, "1"), (flavor, "cola")]), reliable, "one".into())],
        "the FDD gives both attributes the same transportation type: one passel"
    );
    assert_eq!(in_use(&a, instance, cups), reliable);

    a.call_ok(change(instance, handles([cups]), best_effort));
    let confirmation: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    assert_eq!(instance_of(&confirmation.object_instance), instance);
    assert_eq!(set_of(confirmation.attributes.as_ref().unwrap()), set([cups]));
    assert_eq!(transportation_of(&confirmation.transportation_type), best_effort);
    nothing(&b);

    // Two passels now, each reflected on its own with the tag of the update (6.1.12, 6.11).
    a.update(instance, &[(cups, "2"), (flavor, "lime")], "two");
    let mut passels = told(&b);
    passels.sort_by_key(|passel| match passel {
        Told::Reflect(_, _, transportation, _) => *transportation == best_effort,
        _ => false,
    });
    assert_eq!(
        passels,
        [
            Told::Reflect(instance, values([(flavor, "lime")]), reliable, "two".into()),
            Told::Reflect(instance, values([(cups, "2")]), best_effort, "two".into()),
        ]
    );
    // Whoever knows the instance can ask what is in use (6.28).
    assert_eq!(in_use(&b, instance, cups), best_effort);
    assert_eq!(in_use(&b, instance, flavor), reliable);
    assert_eq!(in_use(&a, instance, cups), best_effort);

    // All attributes of one request are confirmed together, also when nothing changes for some.
    a.call_ok(change(instance, handles([cups, flavor]), best_effort));
    let confirmation: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    assert_eq!(set_of(confirmation.attributes.as_ref().unwrap()), set([cups, flavor]));
    a.update(instance, &[(cups, "3"), (flavor, "mint")], "three");
    assert_eq!(
        told(&b),
        [Told::Reflect(instance, values([(cups, "3"), (flavor, "mint")]), best_effort, "three".into())],
        "one passel again"
    );
    // A request without attributes is confirmed too.
    a.call_ok(change(instance, handles([]), reliable));
    let confirmation: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    assert_eq!(set_of(confirmation.attributes.as_ref().unwrap()), set([]));
    assert_eq!(in_use(&a, instance, cups), best_effort);
}

#[test]
fn the_default_transportation_type_is_for_the_instances_to_come_of_one_federate() {
    let rti = TestRti::new();
    let Sodas { a, b, soda, instance, cups, flavor, reliable, best_effort, .. } = sodas(&rti);
    // The class used to name the attribute does not matter: NumberCups is declared by Drink (6.27).
    let drink = a.object_class(DRINK);
    a.call_ok(change_default(drink, handles([cups]), best_effort));
    nothing(&a);
    assert_eq!(in_use(&a, instance, cups), reliable, "the instances the federate owns stay as they are");

    let second = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    assert_eq!(in_use(&a, second, cups), best_effort);
    assert_eq!(in_use(&a, second, flavor), reliable);
    a.update(second, &[(cups, "1"), (flavor, "cola")], "");
    assert_eq!(told(&b).len(), 2, "two passels");

    // The default of another federate is the one of the FDD.
    b.publish(SODA, &["NumberCups"]);
    a.subscribe(SODA, &["NumberCups"]);
    let third = b.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&a);
    assert_eq!(in_use(&a, third, cups), reliable);
    // Flavor of that instance has no owner: the type of the FDD is reported (6.29), also after the
    // owner of NumberCups of the second instance gave it up.
    assert_eq!(in_use(&b, third, flavor), reliable);
    unpublish(&a, SODA, &["NumberCups"]);
    assert_eq!(in_use(&b, second, cups), reliable);
    // An empty set changes nothing; setting the default again does.
    a.call_ok(change_default(soda, handles([]), reliable));
    a.call_ok(change_default(soda, handles([flavor]), best_effort));
    a.publish(SODA, &["NumberCups", "Flavor"]);
    let fourth = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    assert_eq!(in_use(&b, fourth, flavor), best_effort);
    assert_eq!(in_use(&b, fourth, cups), best_effort);
}

#[test]
fn request_attribute_transportation_type_change_exceptions() {
    let rti = TestRti::new();
    let Sodas { a, b, c, instance, cups, flavor, reliable, best_effort, .. } = sodas(&rti);
    let unknown = ObjectInstanceHandle(99);
    let (no_type, no_attribute) = (TransportationTypeHandle(99), AttributeHandle(9999));

    use ExceptionKind::*;
    // Each exception, then the precedence of 6.25.5 with two faults at once.
    a.expect_exception(change(instance, handles([cups]), no_type), InvalidTransportationTypeHandle);
    let mut missing = change(instance, handles([cups]), reliable);
    missing.transportation_type = None;
    a.expect_exception(missing, InvalidTransportationTypeHandle);
    a.expect_exception(change(unknown, handles([cups]), reliable), ObjectInstanceNotKnown);
    c.expect_exception(change(instance, handles([cups]), reliable), ObjectInstanceNotKnown);
    a.expect_exception(change(instance, handles([no_attribute]), reliable), AttributeNotDefined);
    b.expect_exception(change(instance, handles([cups]), reliable), AttributeNotOwned);
    a.expect_exception(change(unknown, handles([cups]), no_type), InvalidTransportationTypeHandle);
    a.expect_exception(change(unknown, handles([no_attribute]), reliable), ObjectInstanceNotKnown);
    b.expect_exception(change(instance, handles([cups, no_attribute]), reliable), AttributeNotDefined);

    // No partial effect: one attribute the federate owns, one it does not.
    unpublish(&a, SODA, &["Flavor"]);
    a.expect_exception(change(instance, handles([cups, flavor]), best_effort), AttributeNotOwned);
    nothing(&a);
    assert_eq!(in_use(&a, instance, cups), reliable);
    // An attribute outside the known class of the federate is not defined for it.
    let employee = a.object_class("Employee");
    let pay_rate = a.attribute(employee, "PayRate");
    a.expect_exception(change(instance, handles([pay_rate]), reliable), AttributeNotDefined);
}

#[test]
fn change_default_and_query_attribute_transportation_type_exceptions() {
    let rti = TestRti::new();
    let Sodas { a, c, soda, instance, cups, flavor, reliable, .. } = sodas(&rti);
    let drink = a.object_class(DRINK);
    let (no_class, no_type) = (ObjectClassHandle(9999), TransportationTypeHandle(99));

    use ExceptionKind::*;
    // 6.27.5.
    a.expect_exception(change_default(soda, handles([cups]), no_type), InvalidTransportationTypeHandle);
    a.expect_exception(change_default(no_class, handles([cups]), reliable), ObjectClassNotDefined);
    a.expect_exception(change_default(drink, handles([flavor]), reliable), AttributeNotDefined);
    a.expect_exception(change_default(no_class, handles([cups]), no_type), InvalidTransportationTypeHandle);
    a.expect_exception(
        change_default(no_class, handles([AttributeHandle(9999)]), reliable),
        ObjectClassNotDefined,
    );
    let mut missing = change_default(soda, handles([cups]), reliable);
    missing.object_class = None;
    a.expect_exception(missing, ObjectClassNotDefined);

    // 6.28.5.
    a.expect_exception(query(ObjectInstanceHandle(99), cups), ObjectInstanceNotKnown);
    c.expect_exception(query(instance, cups), ObjectInstanceNotKnown);
    a.expect_exception(query(instance, AttributeHandle(9999)), AttributeNotDefined);
    a.expect_exception(query(ObjectInstanceHandle(99), AttributeHandle(9999)), ObjectInstanceNotKnown);
    let mut missing = query(instance, cups);
    missing.attribute = None;
    a.expect_exception(missing, AttributeNotDefined);
    nothing(&a);
    // A federate that knows the instance at a superclass cannot ask for an attribute of the subclass.
    let d = rti.join("F", "D");
    d.subscribe(DRINK, &["NumberCups"]);
    let _: proto::DiscoverObjectInstance = one(&d);
    d.expect_exception(query(instance, flavor), AttributeNotDefined);
    assert_eq!(in_use(&d, instance, cups), reliable);
}

#[test]
fn the_interaction_transportation_type_is_the_one_of_the_sender() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let seated = a.publish_interaction(SEATED);
    b.publish_interaction(SEATED);
    c.subscribe_interaction("CustomerTransactions");
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let received = |tag: &str| -> TransportationTypeHandle {
        let interactions: Vec<proto::ReceiveInteraction> = c
            .callbacks()
            .into_iter()
            .filter_map(|callback| proto::ReceiveInteraction::from_callback(callback).ok())
            .collect();
        assert_eq!(interactions.len(), 1);
        assert_eq!(interactions[0].user_supplied_tag, bytes(tag));
        assert_eq!(
            federate_of(&interactions[0].producing_federate),
            if tag == "b" { b.handle } else { a.handle }
        );
        transportation_of(&interactions[0].transportation_type)
    };
    a.send(seated, &[], "a");
    assert_eq!(received("a"), reliable, "the FDD");

    a.call_ok(change_interaction(seated, best_effort));
    let confirmation: proto::ConfirmInteractionTransportationTypeChange = one(&a);
    assert_eq!(interaction_of(&confirmation.interaction_class), seated);
    assert_eq!(transportation_of(&confirmation.transportation_type), best_effort);
    a.send(seated, &[], "a");
    assert_eq!(received("a"), best_effort, "the type of the sending federate (6.13)");
    b.send(seated, &[], "b");
    assert_eq!(received("b"), reliable, "the change is for the invoking federate only (6.30)");

    // Any federate can ask for any federate (6.32, 6.33).
    assert_eq!(interaction_in_use(&c, a.handle, seated), best_effort);
    assert_eq!(interaction_in_use(&c, b.handle, seated), reliable);
    assert_eq!(interaction_in_use(&a, a.handle, seated), best_effort);
    assert_eq!(interaction_in_use(&a, c.handle, seated), reliable, "c does not publish it: the FDD");
    assert_eq!(interaction_in_use(&c, FederateHandle(99), seated), reliable, "nobody has this handle");
    // The type is per interaction class: the superclass of the changed one has the one of the FDD.
    let transactions = a.publish_interaction("CustomerTransactions");
    assert_eq!(interaction_in_use(&c, a.handle, transactions), reliable);
    // A federate that stops publishing the class is reported with the type of the FDD.
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(seated.to_proto()) });
    assert_eq!(interaction_in_use(&c, a.handle, seated), reliable);
    // The same type again is confirmed like a change.
    b.call_ok(change_interaction(seated, reliable));
    let confirmation: proto::ConfirmInteractionTransportationTypeChange = one(&b);
    assert_eq!(transportation_of(&confirmation.transportation_type), reliable);
}

#[test]
fn interaction_transportation_type_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let seated = a.publish_interaction(SEATED);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let (no_class, no_type) = (InteractionClassHandle(9999), TransportationTypeHandle(99));

    use ExceptionKind::*;
    // 6.30.5, each exception and the precedence with two faults at once.
    a.expect_exception(change_interaction(seated, no_type), InvalidTransportationTypeHandle);
    a.expect_exception(change_interaction(no_class, reliable), InteractionClassNotDefined);
    b.expect_exception(change_interaction(seated, best_effort), InteractionClassNotPublished);
    a.expect_exception(change_interaction(no_class, no_type), InvalidTransportationTypeHandle);
    b.expect_exception(change_interaction(seated, no_type), InvalidTransportationTypeHandle);
    let mut missing = change_interaction(seated, reliable);
    missing.interaction_class = None;
    a.expect_exception(missing, InteractionClassNotDefined);
    nothing(&a);
    nothing(&b);
    assert_eq!(interaction_in_use(&b, a.handle, seated), reliable, "a refused change changes nothing");

    // 6.32.5.
    a.expect_exception(query_interaction(b.handle, no_class), InteractionClassNotDefined);
    // The service has no exception for the federate designator: a handle that is no handle is an
    // internal error, and the interaction class is checked first.
    let mut malformed = query_interaction(b.handle, seated);
    malformed.federate = Some(proto::FederateHandle { data: bytes([1, 2, 3]) });
    assert_eq!(a.call_err(malformed.clone()).kind, RTIinternalError);
    malformed.interaction_class = None;
    a.expect_exception(malformed, InteractionClassNotDefined);
    nothing(&a);
}

#[test]
fn the_fdd_transportation_types_of_the_vehicle_fom_are_in_use() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, &[]);
    let car = a.publish("Vehicle.Car", &["Position", "Name"]);
    let (position, name) = (a.attribute(car, "Position"), a.attribute(car, "Name"));
    b.subscribe("Vehicle.Car", &["Position", "Name"]);
    let instance = a.register("Vehicle.Car");
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    assert_eq!(told(&b), [Told::Discover(instance, car)], "this FOM enables no advisory and no auto provide");
    nothing(&a);
    assert_eq!(in_use(&b, instance, position), best_effort);
    assert_eq!(in_use(&b, instance, name), reliable);
    // Making them equal joins the passels.
    a.call_ok(change(instance, handles([position]), reliable));
    let _: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    a.update(instance, &[(position, "p"), (name, "n")], "");
    assert_eq!(
        told(&b),
        [Told::Reflect(instance, values([(position, "p"), (name, "n")]), reliable, String::new())]
    );
    // The interaction class Horn is best effort in the FDD.
    let horn = a.publish_interaction("Horn");
    assert_eq!(interaction_in_use(&b, a.handle, horn), best_effort);
    a.call_ok(change_interaction(horn, reliable));
    let _: proto::ConfirmInteractionTransportationTypeChange = one(&a);
    assert_eq!(interaction_in_use(&b, a.handle, horn), reliable);
}

/// The FOM of the directed interaction tests: `Order.Fire` is best effort, no switch is enabled.
const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");

#[test]
fn a_directed_interaction_has_the_transportation_type_of_its_sender() {
    let rti = TestRti::new();
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    let [a, b, c] = ["A", "B", "C"].map(|name| rti.join("D", name));
    // a owns a tank and subscribes Fire by ownership; b and c know the tank and publish Fire at it.
    a.publish("Unit.Tank", &["Position"]);
    b.subscribe("Unit.Tank", &["Position"]);
    c.subscribe("Unit.Tank", &["Position"]);
    let tank = a.register("Unit.Tank");
    let fire = a.interaction_class("Order.Fire");
    let at_tank = |federate: &TestFederate| Some(federate.object_class("Unit.Tank").to_proto());
    a.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: at_tank(&a),
        interaction_classes: Some(convert::encode_handle_set([fire])),
    });
    for sender in [&b, &c] {
        sender.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
            object_class: at_tank(sender),
            interaction_classes: Some(convert::encode_handle_set([fire])),
        });
        let _: proto::DiscoverObjectInstance = one(sender);
    }
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let send = |sender: &TestFederate| -> TransportationTypeHandle {
        sender.call_ok(proto::SendDirectedInteractionRequest {
            interaction_class: Some(fire.to_proto()),
            object_instance: Some(tank.to_proto()),
            parameter_values: Some(parameter_values(std::iter::empty::<(u32, &str)>())),
            user_supplied_tag: bytes(""),
        });
        let received: proto::ReceiveDirectedInteraction = one(&a);
        assert_eq!(federate_of(&received.producing_federate), sender.handle);
        transportation_of(&received.transportation_type)
    };
    assert_eq!(send(&b), best_effort, "the FDD");

    // Only a federate that publishes the interaction class (5.4) can change its type (6.30); the
    // directed interactions of the class it sends then have that type too (6.15).
    b.expect_exception(change_interaction(fire, reliable), ExceptionKind::InteractionClassNotPublished);
    b.publish_interaction("Order.Fire");
    b.call_ok(change_interaction(fire, reliable));
    let _: proto::ConfirmInteractionTransportationTypeChange = one(&b);
    assert_eq!(send(&b), reliable, "the type of the sending federate");
    assert_eq!(send(&c), best_effort, "c did not change it");
    assert_eq!(interaction_in_use(&c, b.handle, fire), reliable);
}
