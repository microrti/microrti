//! Object management beyond the kernel: Local Delete Object Instance (6.18) with rediscovery, Request
//! Attribute Value Update (6.21) and Provide Attribute Value Update † (6.22) with the Auto-Provide
//! Switch (6.1.9), orphan object instances (6.1.6), the rules for object instance names (6.2 to 6.8),
//! and the common preconditions of the services 6.18 to 6.32.

use crate::common;
use crate::om;

use common::*;
use om::*;
use proto::ResignAction;

fn request(
    instance: ObjectInstanceHandle,
    attributes: proto::AttributeHandleSet,
    tag: &str,
) -> proto::RequestInstanceAttributeValueUpdateRequest {
    proto::RequestInstanceAttributeValueUpdateRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(attributes),
        user_supplied_tag: bytes(tag),
    }
}

fn request_class(
    class: ObjectClassHandle,
    attributes: proto::AttributeHandleSet,
    tag: &str,
) -> proto::RequestClassAttributeValueUpdateRequest {
    proto::RequestClassAttributeValueUpdateRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(attributes),
        user_supplied_tag: bytes(tag),
    }
}

fn reserve(federate: &TestFederate, name: &str) -> bool {
    federate.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: name.into() });
    let results: Vec<bool> = federate
        .callbacks()
        .into_iter()
        .filter_map(|callback| match callback {
            Callback::ObjectInstanceNameReservationSucceeded(m) if m.object_instance_name == name => {
                Some(true)
            }
            Callback::ObjectInstanceNameReservationFailed(m) if m.object_instance_name == name => Some(false),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "one result for the reservation of '{name}'");
    results[0]
}

fn release(name: &str) -> proto::ReleaseObjectInstanceNameRequest {
    proto::ReleaseObjectInstanceNameRequest { object_instance_name: name.into() }
}

// ---------------------------------------------------------------------------------------------------
// Local Delete Object Instance (6.18)

#[test]
fn a_locally_deleted_instance_is_discovered_again_at_the_class_of_that_moment() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    scope_advisory(&b, true);
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let drink = b.subscribe(DRINK, &["NumberCups"]);
    let instance = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(instance, drink), Told::InScope(instance, set([cups]))]);
    assert_eq!(
        told(&a),
        [Told::On(instance, set([cups]), None), Told::Provide(instance, set([cups]), String::new())]
    );

    // b subscribes at Soda too. The discovered class does not change (5.1.2 n).
    b.subscribe(SODA, &["Flavor"]);
    nothing(&b);
    assert_eq!(told(&a), [Told::On(instance, set([flavor]), None)], "relevant by subscription (6.1.5)");
    assert_eq!(known_class(&b, instance), drink);

    // After the local delete the conditions of discovery hold at once, now with Soda as the
    // candidate discovery class, where b subscribes Flavor only.
    b.call_ok(local_delete(instance));
    assert_eq!(told(&b), [Told::Discover(instance, soda), Told::InScope(instance, set([flavor]))]);
    assert_eq!(known_class(&b, instance), soda);
    assert_eq!(
        told(&a),
        [Told::Provide(instance, set([flavor]), String::new())],
        "auto provide for what came into scope; the relevance of the updates did not change"
    );
    a.update(instance, &[(cups, "2"), (flavor, "cola")], "");
    let (reliable, _) = reliable_and_best_effort(&b);
    assert_eq!(told(&b), [Told::Reflect(instance, values([(flavor, "cola")]), reliable, String::new())]);
    // And again: the same class this time.
    b.call_ok(local_delete(instance));
    assert_eq!(told(&b), [Told::Discover(instance, soda), Told::InScope(instance, set([flavor]))]);
}

#[test]
fn a_locally_deleted_instance_stays_unknown_without_subscription() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    scope_advisory(&b, true);
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    b.subscribe(SODA, &["NumberCups"]);
    c.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    told(&a);
    told(&b);
    told(&c);

    // b unsubscribes and still knows the instance; the local delete makes it forget.
    unsubscribe_class(&b, SODA);
    assert_eq!(known_class(&b, instance), soda);
    b.call_ok(local_delete(instance));
    nothing(&b);
    nothing(&a);
    b.expect_exception(local_delete(instance), ExceptionKind::ObjectInstanceNotKnown);
    let class = proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) };
    b.expect_exception(class, ExceptionKind::ObjectInstanceNotKnown);
    // The instance is still in the federation execution: c knows it and reflects it.
    assert_eq!(known_class(&c, instance), soda);
    a.update(instance, &[(cups, "1")], "");
    assert_eq!(told(&c).len(), 1);
    nothing(&b);
    // A new subscription discovers it like any other instance.
    b.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::Discover(instance, soda), Told::InScope(instance, set([cups]))]);
    // The last active subscriber in scope forgets the instance: the updates turn off... and on again
    // with the rediscovery, which the owner sees as one unchanged state.
    unsubscribe_class(&c, SODA);
    told(&a);
    b.call_ok(local_delete(instance));
    assert_eq!(told(&a), [Told::Provide(instance, set([cups]), String::new())]);
}

#[test]
fn local_delete_object_instance_exceptions() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    told(&b);

    use ExceptionKind::*;
    a.expect_exception(local_delete(ObjectInstanceHandle(99)), ObjectInstanceNotKnown);
    c.expect_exception(local_delete(instance), ObjectInstanceNotKnown);
    a.expect_exception(
        proto::LocalDeleteObjectInstanceRequest { object_instance: None },
        ObjectInstanceNotKnown,
    );
    let malformed = proto::ObjectInstanceHandle { data: bytes([7]) };
    a.expect_exception(
        proto::LocalDeleteObjectInstanceRequest { object_instance: Some(malformed) },
        ObjectInstanceNotKnown,
    );
    // The owner of an attribute cannot forget the instance.
    let e = a.expect_exception(local_delete(instance), FederateOwnsAttributes);
    assert!(e.message.contains(&instance.to_string()), "{}", e.message);
    assert_eq!(known_class(&a, instance), a.object_class(SODA), "a refused local delete changes nothing");
    nothing(&b);
    // OwnershipAcquisitionPending needs the acquisition services of clause 7 and has no test yet.
}

#[test]
fn an_instance_that_nobody_knows_or_owns_is_deleted() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(WATER, &["NumberCups"]);
    let instance = a.register_named(WATER, "carafe");
    a.call_ok(release("carafe"));
    assert!(!reserve(&b, "carafe"), "the instance has the name");

    // The owner unpublishes: nothing of the instance is owned, but its former owner knows it.
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(a.object_class(WATER).to_proto()) });
    assert!(!reserve(&b, "carafe"));
    // It forgets the instance: an orphan (6.1.6), deleted without anybody to tell.
    a.call_ok(local_delete(instance));
    nothing(&a);
    nothing(&b);
    assert!(reserve(&b, "carafe"), "the name is free again");
    b.subscribe(WATER, &["NumberCups"]);
    nothing(&b);
}

// ---------------------------------------------------------------------------------------------------
// Request Attribute Value Update (6.21), Provide Attribute Value Update † (6.22), auto provide (6.1.9)

/// `A` owns the first Soda instance with both attributes, `C` owns NumberCups of the second one, of
/// which Flavor is unowned; `B` has discovered both. The callbacks of the set-up are drained.
struct Owners {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    soda: ObjectClassHandle,
    first: ObjectInstanceHandle,
    second: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
}

fn owners(rti: &TestRti) -> Owners {
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    c.publish(SODA, &["NumberCups"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let first = a.register(SODA);
    let second = c.register(SODA);
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    for federate in [&a, &b, &c] {
        told(federate);
    }
    Owners { a, b, c, soda, first, second, cups, flavor }
}

#[test]
fn a_request_for_an_instance_reaches_the_owner_with_the_tag() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Owners { a, b, c, first, second, cups, flavor, .. } = owners(&rti);
    b.call_ok(request(first, handles([cups, flavor]), "now"));
    assert_eq!(told(&a), [Told::Provide(first, set([cups, flavor]), "now".into())]);
    nothing(&b);
    nothing(&c);
    // Flavor of the second instance has no owner and is asked from nobody.
    b.call_ok(request(second, handles([cups, flavor]), "again"));
    assert_eq!(told(&c), [Told::Provide(second, set([cups]), "again".into())]);
    nothing(&a);
    b.call_ok(request(second, handles([flavor]), ""));
    nothing(&c);
    // The owner answers with an update, which is reflected as usual.
    a.update(first, &[(cups, "4"), (flavor, "cola")], "answer");
    let (reliable, _) = reliable_and_best_effort(&b);
    assert_eq!(
        told(&b),
        [Told::Reflect(first, values([(cups, "4"), (flavor, "cola")]), reliable, "answer".into())]
    );
    // A federate that owns what it asks for is not asked (6.21), and an empty set asks nothing.
    a.call_ok(request(first, handles([cups]), ""));
    b.call_ok(request(first, handles([]), ""));
    nothing(&a);
}

#[test]
fn a_request_for_a_class_reaches_the_owners_of_all_its_instances() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Owners { a, b, c, soda, first, second, cups, flavor } = owners(&rti);
    let drink = b.object_class(DRINK);
    // By a superclass: the instances registered at its subclasses, one callback per instance.
    b.call_ok(request_class(drink, handles([cups]), "all"));
    assert_eq!(told(&a), [Told::Provide(first, set([cups]), "all".into())]);
    assert_eq!(told(&c), [Told::Provide(second, set([cups]), "all".into())]);
    nothing(&b);
    // An owner that asks is not asked for its own instances.
    a.call_ok(request_class(soda, handles([cups, flavor]), "mine too"));
    nothing(&a);
    assert_eq!(told(&c), [Told::Provide(second, set([cups]), "mine too".into())]);
    // Several instances of one owner: at most one callback per instance (6.22).
    let third = a.register(SODA);
    told(&a);
    told(&b);
    b.call_ok(request_class(soda, handles([flavor]), ""));
    assert_eq!(
        told(&a),
        [
            Told::Provide(first, set([flavor]), String::new()),
            Told::Provide(third, set([flavor]), String::new())
        ]
    );
    nothing(&c);
    // The requester need not know the instances, and a class without instances asks nobody.
    let d = rti.join("F", "D");
    d.call_ok(request_class(soda, handles([cups]), "d"));
    assert_eq!(told(&c), [Told::Provide(second, set([cups]), "d".into())]);
    assert_eq!(told(&a).len(), 2);
    d.call_ok(request_class(d.object_class(WATER), handles([cups]), "d"));
    nothing(&a);
    nothing(&c);
}

#[test]
fn request_attribute_value_update_exceptions() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Owners { a, b, c, soda, first, cups, flavor, .. } = owners(&rti);
    let drink = b.object_class(DRINK);
    let no_attribute = AttributeHandle(9999);

    use ExceptionKind::*;
    // By instance (6.21.5): the object instance is not known, the attribute is not available at the
    // known class; the first one takes precedence.
    b.expect_exception(request(ObjectInstanceHandle(99), handles([cups]), ""), ObjectInstanceNotKnown);
    c.expect_exception(request(first, handles([cups]), ""), ObjectInstanceNotKnown);
    b.expect_exception(request(first, handles([no_attribute]), ""), AttributeNotDefined);
    b.expect_exception(request(first, handles([cups, no_attribute]), ""), AttributeNotDefined);
    b.expect_exception(
        request(ObjectInstanceHandle(99), handles([no_attribute]), ""),
        ObjectInstanceNotKnown,
    );
    // By class: the object class is not defined, the attribute is not available at the class.
    b.expect_exception(request_class(ObjectClassHandle(9999), handles([cups]), ""), ObjectClassNotDefined);
    b.expect_exception(request_class(drink, handles([flavor]), ""), AttributeNotDefined);
    b.expect_exception(
        request_class(ObjectClassHandle(9999), handles([no_attribute]), ""),
        ObjectClassNotDefined,
    );
    let mut missing = request_class(soda, handles([cups]), "");
    missing.object_class = None;
    b.expect_exception(missing, ObjectClassNotDefined);
    // A refused request asks nobody.
    nothing(&a);
    nothing(&c);
}

#[test]
fn auto_provide_asks_once_for_what_comes_into_scope() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    assert!(a.call_ok(proto::GetAutoProvideSwitchRequest {}).result, "enabled by the Restaurant FOM");
    relevance_advisory(&a, false);
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    // Two federates are subscribed when the instance appears: one callback for both (6.1.9).
    b.subscribe(SODA, &["NumberCups"]);
    c.subscribe(DRINK, &["NumberCups"]);
    let instance = a.register(SODA);
    assert_eq!(told(&a), [Told::Provide(instance, set([cups]), String::new())]);
    // Later changes of scope: each asks for what came into scope.
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&a), [Told::Provide(instance, set([flavor]), String::new())]);
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    nothing(&a);
    unsubscribe_class(&c, DRINK);
    nothing(&a);
    c.subscribe(DRINK, &["NumberCups"]);
    assert_eq!(told(&a), [Told::Provide(instance, set([cups]), String::new())], "in scope for c again");
    // The Attribute Scope Advisory Switch of the subscribers is disabled all along (6.1.9).
    assert!(!c.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result);
}

#[test]
fn without_auto_provide_the_owner_is_only_asked_on_request() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, &[]);
    assert!(!a.call_ok(proto::GetAutoProvideSwitchRequest {}).result);
    let car = a.publish("Vehicle.Car", &["Position"]);
    let position = a.attribute(car, "Position");
    b.subscribe("Vehicle.Car", &["Position"]);
    let instance = a.register("Vehicle.Car");
    assert_eq!(told(&b), [Told::Discover(instance, car)]);
    nothing(&a);
    b.call_ok(request(instance, handles([position]), "please"));
    assert_eq!(told(&a), [Told::Provide(instance, set([position]), "please".into())]);
}

// ---------------------------------------------------------------------------------------------------
// object instance names (6.2 to 6.8)

#[test]
fn a_reservation_outlives_the_instance_and_ends_with_the_federate() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(WATER, &["NumberCups"]);
    b.publish(WATER, &["NumberCups"]);
    let water = a.object_class(WATER);
    let named = |name: &str| proto::RegisterObjectInstanceWithNameRequest {
        object_class: Some(water.to_proto()),
        object_instance_name: name.into(),
    };
    // The reservation is kept after the registration (6.3): the name can be used again by its holder
    // once the instance is deleted, and by nobody else.
    let first = a.register_named(WATER, "jug");
    a.expect_exception(named("jug"), ExceptionKind::ObjectInstanceNameInUse);
    b.expect_exception(named("jug"), ExceptionKind::ObjectInstanceNameNotReserved);
    a.delete(first, "");
    assert!(!reserve(&b, "jug"), "a still holds the reservation");
    let second = instance_of(&a.call_ok(named("jug")).result);
    assert_ne!(second, first, "a handle is never reused (6.16)");

    // Names are case sensitive, only the prefix HLA is reserved, and the RTI names what is not named.
    assert!(reserve(&b, "Jug") && reserve(&b, "hla-jug") && reserve(&b, "xHLA"));
    for illegal in ["HLA", "HLAjug", "HLAobject-7", ""] {
        b.expect_exception(
            proto::ReserveObjectInstanceNameRequest { object_instance_name: illegal.into() },
            ExceptionKind::IllegalName,
        );
        b.expect_exception(named(illegal), ExceptionKind::ObjectInstanceNameNotReserved);
    }
    let unnamed = b.register(WATER);
    let name = b.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(unnamed.to_proto()) });
    assert!(name.result.starts_with("HLA"), "{}", name.result);

    // The reservations of a federate end when it resigns. Its instance, which it divests and which
    // nobody else knows, is an orphan and goes with it (6.1.6), so the name is free.
    a.resign(ResignAction::UnconditionallyDivestAttributes);
    assert!(reserve(&b, "jug"));
    b.resign(ResignAction::DeleteObjects);
    let c = rti.join("F", "C");
    assert!(reserve(&c, "Jug") && reserve(&c, "jug"), "the reservations of b ended");
}

// ---------------------------------------------------------------------------------------------------
// common preconditions

#[test]
fn the_services_need_a_joined_federate() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let (open, connected) = (rti.open(), rti.connect());
    let (instance, class, attribute) = (object_instance(1), object_class(1), attribute(1));
    let none = || Some(attributes([]));
    for (conn, kind) in
        [(&open, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        conn.expect_exception(
            proto::LocalDeleteObjectInstanceRequest { object_instance: Some(instance.clone()) },
            kind,
        );
        conn.expect_exception(
            proto::RequestInstanceAttributeValueUpdateRequest {
                object_instance: Some(instance.clone()),
                attributes: none(),
                user_supplied_tag: bytes(""),
            },
            kind,
        );
        conn.expect_exception(
            proto::RequestClassAttributeValueUpdateRequest {
                object_class: Some(class.clone()),
                attributes: none(),
                user_supplied_tag: bytes(""),
            },
            kind,
        );
        conn.expect_exception(
            proto::RequestAttributeTransportationTypeChangeRequest {
                object_instance: Some(instance.clone()),
                attributes: none(),
                transportation_type: Some(transportation_type(1)),
            },
            kind,
        );
        conn.expect_exception(
            proto::ChangeDefaultAttributeTransportationTypeRequest {
                object_class: Some(class.clone()),
                attributes: none(),
                transportation_type: Some(transportation_type(1)),
            },
            kind,
        );
        conn.expect_exception(
            proto::QueryAttributeTransportationTypeRequest {
                object_instance: Some(instance.clone()),
                attribute: Some(attribute.clone()),
            },
            kind,
        );
        conn.expect_exception(
            proto::RequestInteractionTransportationTypeChangeRequest {
                interaction_class: Some(interaction_class(1)),
                transportation_type: Some(transportation_type(1)),
            },
            kind,
        );
        conn.expect_exception(
            proto::QueryInteractionTransportationTypeRequest {
                federate: Some(federate(1)),
                interaction_class: Some(interaction_class(1)),
            },
            kind,
        );
    }
    nothing(&a);
}
