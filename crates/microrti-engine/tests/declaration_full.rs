//! Declaration management (clause 5) beyond the basic cases of `declaration.rs`: the object class
//! hierarchy example of the rationale (E.5.1.2), when an unsubscription takes effect on object instances
//! that exist already (5.9, 6.1.1), the FOM column `sharing`, and the declaration services of directed
//! interaction classes (5.6, 5.7, 5.12, 5.13) with every exception. What the directed declarations do to
//! Send Directed Interaction is in `directed.rs`, the advisories are in `advisories.rs`.

use crate::common;

use common::*;

const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");
const DRINK: &str = "Food.Drink";
const SODA: &str = "Food.Drink.Soda";
const PRIVILEGE: &str = "HLAprivilegeToDeleteObject";

#[track_caller]
fn known_class(federate: &TestFederate, instance: ObjectInstanceHandle) -> ObjectClassHandle {
    let request = proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) };
    class_of(&federate.call_ok(request).result)
}

fn unsubscribe_class(federate: &TestFederate, class: ObjectClassHandle) {
    federate.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(class.to_proto()) });
}

// ---------------------------------------------------------------------------------------------------
// the class hierarchy (5.1.2, 5.8, 6.1.1, E.5.1.2)

/// The example of E.5.1.2 on the Restaurant FOM: `HLAobjectRoot` (with the privilege to delete) plays
/// class A, `Food.Drink` (NumberCups) class C and `Food.Drink.Soda` (Flavor) class E.
#[test]
fn the_example_of_the_rationale() {
    let rti = TestRti::new();
    let [f, h, g] = rti.restaurant("F");
    let root = f.object_class("HLAobjectRoot");
    // F subscribes C(z) and A(x); H subscribes C(x, z).
    let drink = f.subscribe(DRINK, &["NumberCups"]);
    f.subscribe("HLAobjectRoot", &[PRIVILEGE]);
    h.subscribe(DRINK, &[PRIVILEGE, "NumberCups"]);
    // G publishes C(z) and E(u) and registers an instance of E: it owns u and the implicitly
    // published privilege, not z, which it publishes at another class than the registered one.
    g.publish(DRINK, &["NumberCups"]);
    let soda = g.publish(SODA, &["Flavor"]);
    let (cups, flavor) = (g.attribute(soda, "NumberCups"), g.attribute(soda, "Flavor"));
    let privilege = g.attribute(soda, PRIVILEGE);
    let instance = g.register(SODA);
    g.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(cups.0, "1")])),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::AttributeNotOwned,
    );
    // F does not discover the instance: its candidate discovery class is C, where it subscribes only
    // z, which nobody owns. Its subscription to x at A does not count.
    f.expect_no_callbacks();
    // H discovers it at C, promoted from E, because it subscribes x at C and x is owned.
    let discovery: proto::DiscoverObjectInstance = h.expect();
    assert_eq!(class_of(&discovery.object_class), drink);
    assert_eq!(federate_of(&discovery.producing_federate), g.handle);
    assert_eq!(known_class(&h, instance), drink);
    // An update of x is reflected by H, an update of u is not: u is not subscribed at C.
    g.update(instance, &[(privilege, "x"), (flavor, "u")], "tag");
    let reflection: proto::ReflectAttributeValues = h.expect();
    assert_eq!(values_of(&reflection.attribute_values), BTreeMap::from([(privilege, "x".to_owned())]));
    g.update(instance, &[(flavor, "u")], "tag");
    h.expect_no_callbacks();
    f.expect_no_callbacks();

    // When F stops subscribing C, its candidate discovery class of the instance is A, where it
    // subscribes x: it discovers the instance now, promoted to the root.
    unsubscribe_class(&f, drink);
    let discovery: proto::DiscoverObjectInstance = f.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    assert_eq!(class_of(&discovery.object_class), root);
    assert_eq!(known_class(&f, instance), root);
    g.update(instance, &[(privilege, "y"), (flavor, "v")], "");
    let reflection: proto::ReflectAttributeValues = f.expect();
    assert_eq!(values_of(&reflection.attribute_values), BTreeMap::from([(privilege, "y".to_owned())]));
    h.callbacks();
}

#[test]
fn unsubscribing_the_last_attribute_of_the_closer_class_discovers_at_the_superclass() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(SODA, &["NumberCups"]);
    let first = a.register(SODA);
    let second = a.register(SODA);
    // Flavor is unowned: b has a candidate discovery class, Soda, and nothing to discover there.
    let soda = b.subscribe(SODA, &["Flavor"]);
    let drink = b.subscribe(DRINK, &["NumberCups"]);
    b.expect_no_callbacks();
    // An empty set and an attribute that is not subscribed leave the class subscribed.
    b.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(b.attribute_set(soda, &[])),
    });
    b.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(b.attribute_set(soda, &["NumberCups"])),
    });
    b.expect_no_callbacks();
    // The last subscribed attribute: Soda is not subscribed any more, Drink is the candidate class.
    b.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(b.attribute_set(soda, &["Flavor"])),
    });
    let discoveries: Vec<proto::DiscoverObjectInstance> = b.take();
    let discovered: Vec<_> =
        discoveries.iter().map(|d| (instance_of(&d.object_instance), class_of(&d.object_class))).collect();
    assert_eq!(discovered, [(first, drink), (second, drink)]);
    // Each instance is discovered once: subscribing Soda again changes nothing for them.
    b.subscribe(SODA, &["NumberCups"]);
    b.expect_no_callbacks();
    assert_eq!(known_class(&b, first), drink);
    // An instance registered now is discovered at Soda.
    let third = a.register(SODA);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!((instance_of(&discovery.object_instance), class_of(&discovery.object_class)), (third, soda));
}

#[test]
fn unsubscribing_does_not_discover_without_a_subscribed_superclass() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(SODA, &["NumberCups"]);
    a.register(SODA);
    let soda = b.subscribe(SODA, &["Flavor"]);
    unsubscribe_class(&b, soda);
    b.expect_no_callbacks();
    // A subscription at a sibling class is no superclass.
    b.subscribe("Food.Drink.Water", &["NumberCups"]);
    let soda = b.subscribe(SODA, &["Flavor"]);
    unsubscribe_class(&b, soda);
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// the FOM column `sharing`

/// No service of clause 5 has a precondition or an exception about `sharing`: a class or an attribute
/// is usable as soon as the FDD defines it (5.2.3, 5.4.3, 5.8.3, 5.10.3).
#[test]
fn the_sharing_column_of_the_fom_is_not_enforced() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    // Employee is `Neither`: it can be published, registered, subscribed and discovered.
    let employee = b.subscribe("Employee", &["PayRate"]);
    a.publish("Employee", &["PayRate"]);
    let instance = a.register("Employee");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(class_of(&discovery.object_class), employee);
    a.update(instance, &[(a.attribute(employee, "PayRate"), "12")], "");
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(instance_of(&reflection.object_instance), instance);
    // Food is `Subscribe` only: it can be published.
    a.publish("Food", &[PRIVILEGE]);
    a.register("Food");
    // ServerAction is `Publish` only: it can be subscribed, and received.
    let action = b.subscribe_interaction("ServerAction");
    a.publish_interaction("ServerAction");
    a.send(action, &[], "tag");
    let received: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&received.interaction_class), action);
}

// ---------------------------------------------------------------------------------------------------
// Publish / Unpublish / Subscribe / Unsubscribe Object Class Directed Interactions (5.6, 5.7, 5.12, 5.13)

/// The directed FOM: `Unit` declares `Order`, its subclass `Unit.Tank` adds `Order.Fire`, `Depot`
/// declares nothing; `Order.Fire.Salvo` and `Chat` are directed at no object class.
fn directed_federation<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("a few federates"));
        rti.join("D", &letter.to_string())
    })
}

fn interaction_set(federate: &TestFederate, names: &[&str]) -> proto::InteractionClassHandleSet {
    convert::encode_handle_set(names.iter().map(|name| federate.interaction_class(name)))
}

/// The seven alternatives of the four services, called with the same arguments. The alternatives
/// without set ignore `interaction_classes`. Returns the exception of each, in the order 5.6, 5.7
/// (whole class, set), 5.12 (by ownership, universally), 5.13 (whole class, set).
fn call_all(
    conn: &TestConn,
    object_class: Option<proto::ObjectClassHandle>,
    interaction_classes: Option<proto::InteractionClassHandleSet>,
) -> [Option<ExceptionKind>; 7] {
    let kind = |result: Result<(), RtiError>| result.err().map(|e| e.kind);
    let (class, set) = (object_class, interaction_classes);
    [
        kind(
            conn.call(proto::PublishObjectClassDirectedInteractionsRequest {
                object_class: class.clone(),
                interaction_classes: set.clone(),
            })
            .map(drop),
        ),
        kind(
            conn.call(proto::UnpublishObjectClassDirectedInteractionsRequest { object_class: class.clone() })
                .map(drop),
        ),
        kind(
            conn.call(proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
                object_class: class.clone(),
                interaction_classes: set.clone(),
            })
            .map(drop),
        ),
        kind(
            conn.call(proto::SubscribeObjectClassDirectedInteractionsRequest {
                object_class: class.clone(),
                interaction_classes: set.clone(),
            })
            .map(drop),
        ),
        kind(
            conn.call(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
                object_class: class.clone(),
                interaction_classes: set.clone(),
            })
            .map(drop),
        ),
        kind(
            conn.call(proto::UnsubscribeObjectClassDirectedInteractionsRequest {
                object_class: class.clone(),
            })
            .map(drop),
        ),
        kind(
            conn.call(proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
                object_class: class,
                interaction_classes: set,
            })
            .map(drop),
        ),
    ]
}

/// Which of the seven alternatives take a set of interaction classes.
const WITH_SET: [bool; 7] = [true, false, true, true, true, false, true];

#[test]
fn every_alternative_accepts_the_available_directed_interaction_classes() {
    let rti = TestRti::new();
    let [a] = directed_federation(&rti);
    let unit = Some(a.object_class("Unit").to_proto());
    let tank = Some(a.object_class("Unit.Tank").to_proto());
    let depot = Some(a.object_class("Depot").to_proto());
    // Declared at the class, inherited from the superclass, an empty set, a missing set.
    for (class, names) in [
        (&unit, &["Order"][..]),
        (&tank, &["Order.Fire"][..]),
        (&tank, &["Order"][..]),
        (&tank, &["Order", "Order.Fire"][..]),
        (&tank, &[][..]),
        (&depot, &[][..]),
    ] {
        let set = Some(interaction_set(&a, names));
        assert_eq!(call_all(&a, class.clone(), set), [None; 7], "{names:?}");
    }
    assert_eq!(call_all(&a, depot, None), [None; 7]);
    a.expect_no_callbacks();
}

#[test]
fn an_undefined_object_class_is_refused_first() {
    let rti = TestRti::new();
    let [a] = directed_federation(&rti);
    let malformed = proto::ObjectClassHandle { data: bytes([1, 2, 3]) };
    let chat = interaction_set(&a, &["Chat"]);
    for class in [Some(object_class(9999)), Some(malformed), None] {
        // Also with a set that is not acceptable for any object class.
        for set in [Some(interaction_set(&a, &[])), Some(chat.clone()), Some(interaction_classes([9999]))] {
            let expected = [Some(ExceptionKind::ObjectClassNotDefined); 7];
            assert_eq!(call_all(&a, class.clone(), set), expected);
        }
    }
    // The exception is one the services have in the API.
    a.expect_exception(
        proto::PublishObjectClassDirectedInteractionsRequest {
            object_class: None,
            interaction_classes: None,
        },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::UnpublishObjectClassDirectedInteractionsRequest { object_class: None },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
            object_class: None,
            interaction_classes: None,
        },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::SubscribeObjectClassDirectedInteractionsRequest {
            object_class: None,
            interaction_classes: None,
        },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
            object_class: None,
            interaction_classes: None,
        },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::UnsubscribeObjectClassDirectedInteractionsRequest { object_class: None },
        ExceptionKind::ObjectClassNotDefined,
    );
    a.expect_exception(
        proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
            object_class: None,
            interaction_classes: None,
        },
        ExceptionKind::ObjectClassNotDefined,
    );
}

#[test]
fn an_interaction_class_that_is_not_available_at_the_object_class_is_refused() {
    let rti = TestRti::new();
    let [a] = directed_federation(&rti);
    let unit = Some(a.object_class("Unit").to_proto());
    let tank = Some(a.object_class("Unit.Tank").to_proto());
    let depot = Some(a.object_class("Depot").to_proto());
    let root = Some(a.object_class("HLAobjectRoot").to_proto());
    let malformed = proto::InteractionClassHandleSet {
        interaction_class_handle: vec![proto::InteractionClassHandle { data: bytes([0; 5]) }],
    };
    let cases = [
        // Declared for the subclass only.
        (&unit, interaction_set(&a, &["Order.Fire"])),
        // Not directed at any object class; a subclass of a declared class is not declared itself.
        (&tank, interaction_set(&a, &["Chat"])),
        (&tank, interaction_set(&a, &["Order.Fire.Salvo"])),
        (&tank, interaction_set(&a, &["HLAinteractionRoot"])),
        // One bad class spoils the set.
        (&tank, interaction_set(&a, &["Order", "Order.Fire", "Chat"])),
        // An object class without directed interactions, and a superclass of the declaring class.
        (&depot, interaction_set(&a, &["Order"])),
        (&root, interaction_set(&a, &["Order"])),
        // No such interaction class, a malformed handle.
        (&tank, interaction_classes([9999])),
        (&tank, malformed),
    ];
    for (class, set) in cases {
        let expected = WITH_SET.map(|with_set| with_set.then_some(ExceptionKind::InteractionClassNotDefined));
        assert_eq!(call_all(&a, class.clone(), Some(set.clone())), expected, "{set:?}");
    }
    // The exception is one the services have in the API, and its text names the classes.
    let bad = Some(interaction_set(&a, &["Chat"]));
    let e = a.expect_exception(
        proto::PublishObjectClassDirectedInteractionsRequest {
            object_class: tank.clone(),
            interaction_classes: bad.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    assert!(e.message.contains("Chat") && e.message.contains("Tank"), "{}", e.message);
    a.expect_exception(
        proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
            object_class: tank.clone(),
            interaction_classes: bad.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.expect_exception(
        proto::SubscribeObjectClassDirectedInteractionsRequest {
            object_class: tank.clone(),
            interaction_classes: bad.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.expect_exception(
        proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
            object_class: tank.clone(),
            interaction_classes: bad.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.expect_exception(
        proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
            object_class: tank,
            interaction_classes: bad,
        },
        ExceptionKind::InteractionClassNotDefined,
    );
}

#[test]
fn a_refused_invocation_declares_nothing() {
    let rti = TestRti::new();
    let [a, b] = directed_federation(&rti);
    b.subscribe("Unit.Tank", &["Ammunition"]);
    let tank_class = a.publish("Unit.Tank", &["Ammunition"]);
    let tank = a.register("Unit.Tank");
    b.callbacks();
    let (order, fire) = (a.interaction_class("Order"), a.interaction_class("Order.Fire"));
    let send = |class: InteractionClassHandle| proto::SendDirectedInteractionRequest {
        interaction_class: Some(class.to_proto()),
        object_instance: Some(tank.to_proto()),
        parameter_values: None,
        user_supplied_tag: bytes(""),
    };
    let mixed = Some(interaction_set(&a, &["Order", "Order.Fire", "Chat"]));
    // Publishing a set with one bad class publishes none of its classes.
    a.expect_exception(
        proto::PublishObjectClassDirectedInteractionsRequest {
            object_class: Some(tank_class.to_proto()),
            interaction_classes: mixed.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.expect_exception(send(order), ExceptionKind::InteractionClassNotPublished);
    // Subscribing such a set subscribes none of its classes.
    b.expect_exception(
        proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
            object_class: Some(tank_class.to_proto()),
            interaction_classes: mixed.clone(),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&a, &["Order", "Order.Fire"])),
    });
    a.call_ok(send(fire));
    b.expect_no_callbacks();
    // Unsubscribing and unpublishing such a set remove none of its classes.
    b.call_ok(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&b, &["Order.Fire"])),
    });
    b.expect_exception(
        proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
            object_class: Some(tank_class.to_proto()),
            interaction_classes: Some(interaction_set(&b, &["Order.Fire", "Chat"])),
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.expect_exception(
        proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
            object_class: Some(tank_class.to_proto()),
            interaction_classes: mixed,
        },
        ExceptionKind::InteractionClassNotDefined,
    );
    a.call_ok(send(fire));
    let received: proto::ReceiveDirectedInteraction = b.expect();
    assert_eq!(interaction_of(&received.interaction_class), fire);
}

#[test]
fn the_directed_declaration_services_need_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    let (closed, connected) = (rti.open(), rti.connect());
    for (conn, kind) in
        [(&closed, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        let outcome = call_all(conn, Some(object_class(1)), Some(interaction_classes([1])));
        assert_eq!(outcome, [Some(kind); 7]);
    }
    // After resigning as well.
    let a = rti.join("D", "A");
    a.resign(proto::ResignAction::NoAction);
    let outcome = call_all(&a, Some(object_class(1)), None);
    assert_eq!(outcome, [Some(ExceptionKind::FederateNotExecutionMember); 7]);
}
