//! Declaration management (clause 5): publish and unpublish object class attributes (5.2, 5.3) and
//! interaction classes (5.4, 5.5), subscribe and unsubscribe object class attributes (5.8, 5.9) and
//! interaction classes (5.10, 5.11), with their effects on discovery, reflection and reception.

use crate::common;

use common::*;

const WATER: &str = "Food.Drink.Water";
const SODA: &str = "Food.Drink.Soda";
const DRINK: &str = "Food.Drink";
const SERVED: &str = "CustomerTransactions.FoodServed";
const MAIN_COURSE: &str = "CustomerTransactions.FoodServed.MainCourseServed";

/// An object class handle of the wrong length.
fn malformed_class() -> proto::ObjectClassHandle {
    proto::ObjectClassHandle { data: bytes([1, 2, 3]) }
}

/// An attribute handle set with one handle of the wrong length.
fn malformed_attributes() -> proto::AttributeHandleSet {
    proto::AttributeHandleSet { attribute_handle: vec![proto::AttributeHandle { data: bytes([0; 9]) }] }
}

/// An interaction class handle of the wrong length.
fn malformed_interaction() -> proto::InteractionClassHandle {
    proto::InteractionClassHandle { data: bytes([7]) }
}

#[track_caller]
fn known_class(federate: &TestFederate, instance: ObjectInstanceHandle) -> ObjectClassHandle {
    let request = proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) };
    class_of(&federate.call_ok(request).result)
}

fn register(class: ObjectClassHandle) -> proto::RegisterObjectInstanceRequest {
    proto::RegisterObjectInstanceRequest { object_class: Some(class.to_proto()) }
}

fn update(instance: ObjectInstanceHandle, attribute: AttributeHandle) -> proto::UpdateAttributeValuesRequest {
    proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(attribute.0, "v")])),
        user_supplied_tag: bytes(""),
    }
}

fn delete(instance: ObjectInstanceHandle) -> proto::DeleteObjectInstanceRequest {
    proto::DeleteObjectInstanceRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes(""),
    }
}

fn send(class: InteractionClassHandle) -> proto::SendInteractionRequest {
    proto::SendInteractionRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        user_supplied_tag: bytes(""),
    }
}

// ---------------------------------------------------------------------------------------------------
// Publish and Unpublish Object Class Attributes (5.2, 5.3)

#[test]
fn published_attributes_are_owned_at_registration() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let first = a.register(SODA);
    a.call_ok(update(first, cups));
    a.expect_exception(update(first, flavor), ExceptionKind::AttributeNotOwned);
    // Publishing is additive, and takes effect for the instances registered from then on.
    a.publish(SODA, &["Flavor"]);
    let second = a.register(SODA);
    a.call_ok(update(second, cups));
    a.call_ok(update(second, flavor));
    a.expect_exception(update(first, flavor), ExceptionKind::AttributeNotOwned);
    a.expect_no_callbacks();
}

#[test]
fn publication_is_per_object_class() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let drink = a.publish(DRINK, &["NumberCups"]);
    let water = a.object_class(WATER);
    let e = a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
    assert!(e.message.contains("Water"), "{}", e.message);
    a.call_ok(register(drink));
    a.expect_exception(register(a.object_class("Food")), ExceptionKind::ObjectClassNotPublished);
}

#[test]
fn publishing_an_empty_set_publishes_nothing() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.publish(WATER, &[]);
    a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
    // Also when the set is missing in the message.
    a.call_ok(proto::PublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: None,
    });
    a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
}

#[test]
fn publish_object_class_attributes_exceptions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.object_class(WATER);
    let flavor = a.attribute(a.object_class(SODA), "Flavor");
    let publish = |class: Option<proto::ObjectClassHandle>, attributes: proto::AttributeHandleSet| {
        proto::PublishObjectClassAttributesRequest { object_class: class, attributes: Some(attributes) }
    };
    for class in [Some(object_class(9999)), Some(malformed_class()), None] {
        a.expect_exception(publish(class.clone(), attributes([])), ExceptionKind::ObjectClassNotDefined);
        // The object class is checked before the attributes.
        a.expect_exception(publish(class, attributes([9999])), ExceptionKind::ObjectClassNotDefined);
    }
    // An attribute of another class, an attribute that does not exist, a malformed handle.
    let e = a.expect_exception(
        publish(Some(water.to_proto()), attributes([flavor.0])),
        ExceptionKind::AttributeNotDefined,
    );
    assert!(e.message.contains("Water"), "{}", e.message);
    a.expect_exception(
        publish(Some(water.to_proto()), attributes([9999])),
        ExceptionKind::AttributeNotDefined,
    );
    a.expect_exception(
        publish(Some(water.to_proto()), malformed_attributes()),
        ExceptionKind::AttributeNotDefined,
    );
    // One bad attribute refuses the whole set.
    let cups = a.attribute(water, "NumberCups");
    a.expect_exception(
        publish(Some(water.to_proto()), attributes([cups.0, flavor.0])),
        ExceptionKind::AttributeNotDefined,
    );
    a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
}

#[test]
fn unpublishing_the_class_ends_ownership_and_registration() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(WATER, &["NumberCups"]);
    let water = a.publish(WATER, &["NumberCups"]);
    let cups = a.attribute(water, "NumberCups");
    let instance = a.register(WATER);
    let _: proto::DiscoverObjectInstance = b.expect();

    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(water.to_proto()) });
    a.expect_exception(update(instance, cups), ExceptionKind::AttributeNotOwned);
    a.expect_exception(delete(instance), ExceptionKind::DeletePrivilegeNotHeld);
    a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
    // Both still know the instance; nobody was told anything.
    assert_eq!(known_class(&a, instance), water);
    assert_eq!(known_class(&b, instance), water);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
}

#[test]
fn unpublishing_some_attributes_keeps_the_others() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let instance = a.register(SODA);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(attributes([flavor.0])),
    });
    a.expect_exception(update(instance, flavor), ExceptionKind::AttributeNotOwned);
    a.call_ok(update(instance, cups));
    // The class is still published, and the privilege to delete is still held.
    let second = a.register(SODA);
    a.expect_exception(update(second, flavor), ExceptionKind::AttributeNotOwned);
    a.call_ok(delete(instance));
    a.call_ok(delete(second));
}

#[test]
fn unpublishing_the_last_attribute_unpublishes_the_class() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let instance = a.register(WATER);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(a.attribute_set(water, &["NumberCups"])),
    });
    a.expect_exception(register(water), ExceptionKind::ObjectClassNotPublished);
    // With the publication of the class the implicit publication of the privilege to delete ended.
    a.expect_exception(delete(instance), ExceptionKind::DeletePrivilegeNotHeld);
}

#[test]
fn the_privilege_to_delete_is_published_implicitly_until_it_is_unpublished() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let privilege = a.attribute_set(water, &["HLAprivilegeToDeleteObject"]);
    let first = a.register(WATER);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(privilege.clone()),
    });
    a.expect_exception(delete(first), ExceptionKind::DeletePrivilegeNotHeld);
    // The class is still published, without the privilege.
    let second = a.register(WATER);
    a.expect_exception(delete(second), ExceptionKind::DeletePrivilegeNotHeld);
    a.call_ok(update(second, a.attribute(water, "NumberCups")));
    // Published explicitly, it is owned for the instances registered from then on.
    a.call_ok(proto::PublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(privilege),
    });
    let third = a.register(WATER);
    a.call_ok(delete(third));
}

#[test]
fn unpublishing_affects_the_instances_known_at_that_class_only() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let drink = a.publish(DRINK, &["NumberCups"]);
    let water = a.publish(WATER, &["NumberCups"]);
    let cups = a.attribute(drink, "NumberCups");
    let a_drink = a.register(DRINK);
    let a_water = a.register(WATER);
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(drink.to_proto()) });
    a.expect_exception(update(a_drink, cups), ExceptionKind::AttributeNotOwned);
    a.call_ok(update(a_water, cups));
    a.call_ok(register(water));
}

#[test]
fn unpublish_object_class_exceptions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.object_class(WATER);
    let flavor = a.attribute(a.object_class(SODA), "Flavor");
    for class in [Some(object_class(9999)), Some(malformed_class()), None] {
        a.expect_exception(
            proto::UnpublishObjectClassRequest { object_class: class.clone() },
            ExceptionKind::ObjectClassNotDefined,
        );
        a.expect_exception(
            proto::UnpublishObjectClassAttributesRequest {
                object_class: class,
                attributes: Some(attributes([9999])),
            },
            ExceptionKind::ObjectClassNotDefined,
        );
    }
    for set in [attributes([flavor.0]), attributes([9999]), malformed_attributes()] {
        a.expect_exception(
            proto::UnpublishObjectClassAttributesRequest {
                object_class: Some(water.to_proto()),
                attributes: Some(set),
            },
            ExceptionKind::AttributeNotDefined,
        );
    }
    // Unpublishing what is not published has no effect and is no error.
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(water.to_proto()) });
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(a.attribute_set(water, &["NumberCups"])),
    });
    a.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// Publish and Unpublish Interaction Class (5.4, 5.5)

#[test]
fn only_a_published_interaction_class_can_be_sent() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe_interaction(SERVED);
    let served = a.interaction_class(SERVED);
    let e = a.expect_exception(send(served), ExceptionKind::InteractionClassNotPublished);
    assert!(e.message.contains("FoodServed"), "{}", e.message);
    b.expect_no_callbacks();
    a.publish_interaction(SERVED);
    a.call_ok(send(served));
    let _: proto::ReceiveInteraction = b.expect();
    // Publishing twice changes nothing; unpublishing once ends the publication.
    a.publish_interaction(SERVED);
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(served.to_proto()) });
    a.expect_exception(send(served), ExceptionKind::InteractionClassNotPublished);
    b.expect_no_callbacks();
}

#[test]
fn interaction_publication_is_per_class() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish_interaction("CustomerTransactions");
    a.expect_exception(send(a.interaction_class(SERVED)), ExceptionKind::InteractionClassNotPublished);
    a.publish_interaction(MAIN_COURSE);
    a.expect_exception(send(a.interaction_class(SERVED)), ExceptionKind::InteractionClassNotPublished);
    a.call_ok(send(a.interaction_class(MAIN_COURSE)));
    a.call_ok(send(a.interaction_class("CustomerTransactions")));
}

#[test]
fn interaction_class_not_defined() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let kind = ExceptionKind::InteractionClassNotDefined;
    for class in [Some(interaction_class(9999)), Some(malformed_interaction()), None] {
        a.expect_exception(proto::PublishInteractionClassRequest { interaction_class: class.clone() }, kind);
        a.expect_exception(
            proto::UnpublishInteractionClassRequest { interaction_class: class.clone() },
            kind,
        );
        a.expect_exception(
            proto::SubscribeInteractionClassRequest { interaction_class: class.clone() },
            kind,
        );
        a.expect_exception(
            proto::SubscribeInteractionClassPassivelyRequest { interaction_class: class.clone() },
            kind,
        );
        a.expect_exception(proto::UnsubscribeInteractionClassRequest { interaction_class: class }, kind);
    }
    // Ending what was never declared has no effect and is no error.
    let served = a.interaction_class(SERVED);
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(served.to_proto()) });
    a.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(served.to_proto()) });
    a.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// Subscribe and Unsubscribe Object Class Attributes (5.8, 5.9)

#[test]
fn subscriber_discovers_a_new_instance() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let water = b.subscribe(WATER, &["NumberCups"]);
    b.expect_no_callbacks();
    a.publish(WATER, &["NumberCups"]);
    let instance = a.register_named(WATER, "glass");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    assert_eq!(class_of(&discovery.object_class), water);
    assert_eq!(discovery.object_instance_name, "glass");
    assert_eq!(federate_of(&discovery.producing_federate), a.handle);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    assert_eq!(rti.ready(), Vec::<u64>::new(), "nothing else is queued");
}

#[test]
fn late_subscriber_discovers_the_existing_instances() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    a.publish(SODA, &["NumberCups", "Flavor"]);
    let first = a.register(WATER);
    let second = a.register(SODA);
    let third = a.register(WATER);
    a.delete(third, "");

    let drink = b.subscribe(DRINK, &["NumberCups"]);
    let discoveries: Vec<proto::DiscoverObjectInstance> = b.take();
    let instances: Vec<_> = discoveries.iter().map(|d| instance_of(&d.object_instance)).collect();
    assert_eq!(instances, [first, second], "in the order of registration, without the deleted one");
    assert!(
        discoveries.iter().all(|d| class_of(&d.object_class) == drink),
        "discovered at the subscribed class"
    );
    // The known class differs per federate (10.6).
    assert_eq!(known_class(&b, first), drink);
    assert_eq!(known_class(&a, first), water);
    // Subscribing again discovers nothing twice.
    b.subscribe(DRINK, &["NumberCups"]);
    b.subscribe(WATER, &["NumberCups"]);
    b.expect_no_callbacks();
    assert_eq!(known_class(&b, first), drink, "the known class never changes");
}

#[test]
fn reflection_follows_the_subscription_at_the_known_class() {
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(DRINK, &["NumberCups"]);
    c.subscribe(SODA, &["Flavor"]);
    d.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    for federate in [&b, &c, &d] {
        let _: proto::DiscoverObjectInstance = federate.expect();
    }

    a.update(instance, &[(cups, "2"), (flavor, "cola")], "tag");
    let at_b: proto::ReflectAttributeValues = b.expect();
    assert_eq!(values_of(&at_b.attribute_values), BTreeMap::from([(cups, "2".to_owned())]));
    let at_c: proto::ReflectAttributeValues = c.expect();
    assert_eq!(values_of(&at_c.attribute_values), BTreeMap::from([(flavor, "cola".to_owned())]));
    let at_d: proto::ReflectAttributeValues = d.expect();
    assert_eq!(values_of(&at_d.attribute_values).len(), 2);
    a.expect_no_callbacks();

    // An update without anything a federate subscribes does not reach it.
    a.update(instance, &[(flavor, "lemon")], "");
    b.expect_no_callbacks();
    let _: proto::ReflectAttributeValues = c.expect();
    let _: proto::ReflectAttributeValues = d.expect();
}

#[test]
fn the_closest_subscribed_superclass_is_the_discovered_class() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let light = a.publish("Food.Drink.Soda.Light", &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(light, "NumberCups"), a.attribute(light, "Flavor"));
    b.subscribe(DRINK, &["NumberCups"]);
    let soda = b.subscribe(SODA, &["Flavor"]);
    let instance = a.register("Food.Drink.Soda.Light");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(class_of(&discovery.object_class), soda);
    assert_eq!(known_class(&b, instance), soda);
    // Only the subscription at the known class counts: NumberCups is subscribed at Drink, not at Soda.
    a.update(instance, &[(cups, "1"), (flavor, "cola")], "");
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(values_of(&reflection.attribute_values), BTreeMap::from([(flavor, "cola".to_owned())]));
    a.update(instance, &[(cups, "2")], "");
    b.expect_no_callbacks();
}

#[test]
fn an_instance_is_discovered_only_for_an_owned_subscribed_attribute() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.publish(SODA, &["Flavor"]);
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    b.expect_no_callbacks(); // nobody owns NumberCups of the instance
    b.subscribe(SODA, &["Flavor"]);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    // The privilege to delete is an attribute like the others, owned by the registering federate.
    c.subscribe(SODA, &["HLAprivilegeToDeleteObject"]);
    let _: proto::DiscoverObjectInstance = c.expect();
}

#[test]
fn a_federate_does_not_discover_or_reflect_its_own_instances() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    for federate in [&a, &b] {
        federate.subscribe(WATER, &["NumberCups"]);
        federate.publish(WATER, &["NumberCups"]);
    }
    let water = a.object_class(WATER);
    let cups = a.attribute(water, "NumberCups");
    let of_a = a.register(WATER);
    let of_b = b.register(WATER);
    assert_eq!(instance_of(&a.expect::<proto::DiscoverObjectInstance>().object_instance), of_b);
    assert_eq!(instance_of(&b.expect::<proto::DiscoverObjectInstance>().object_instance), of_a);
    a.update(of_a, &[(cups, "1")], "");
    a.expect_no_callbacks();
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(instance_of(&reflection.object_instance), of_a);
    // b knows the instance of a but does not own its attributes.
    b.expect_exception(update(of_a, cups), ExceptionKind::AttributeNotOwned);
}

#[test]
fn unsubscribing_the_class_stops_discovery_and_reflection() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = b.subscribe(WATER, &["NumberCups"]);
    a.publish(WATER, &["NumberCups"]);
    let cups = a.attribute(water, "NumberCups");
    let first = a.register(WATER);
    let _: proto::DiscoverObjectInstance = b.expect();

    b.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(water.to_proto()) });
    a.update(first, &[(cups, "1")], "");
    a.register(WATER);
    b.expect_no_callbacks();
    // The instance it discovered stays known to it, and it is told when the instance is deleted.
    assert_eq!(known_class(&b, first), water);
    a.delete(first, "bye");
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), first);
    // Subscribing again discovers the instance it never knew.
    b.subscribe(WATER, &["NumberCups"]);
    let _: proto::DiscoverObjectInstance = b.expect();
    b.expect_no_callbacks();
}

#[test]
fn unsubscribing_attributes_one_by_one() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    // Subscriptions add up.
    b.subscribe(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let both = [(cups, "1"), (flavor, "cola")];
    a.update(instance, &both, "");
    assert_eq!(values_of(&b.expect::<proto::ReflectAttributeValues>().attribute_values).len(), 2);

    let unsubscribe = |attribute: AttributeHandle| proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(attributes([attribute.0])),
    };
    b.call_ok(unsubscribe(flavor));
    a.update(instance, &both, "");
    let reflection: proto::ReflectAttributeValues = b.expect();
    assert_eq!(values_of(&reflection.attribute_values), BTreeMap::from([(cups, "1".to_owned())]));
    // Without its last attribute the class is not subscribed any more.
    b.call_ok(unsubscribe(cups));
    a.update(instance, &both, "");
    a.register(SODA);
    b.expect_no_callbacks();
}

#[test]
fn every_subscription_alternative_subscribes() {
    let rti = TestRti::new();
    let [a, b, c, d, e] = rti.restaurant("F");
    let water = a.publish(WATER, &["NumberCups"]);
    let cups = a.attribute(water, "NumberCups");
    let (class, set) = (Some(water.to_proto()), Some(attributes([cups.0])));
    b.call_ok(proto::SubscribeObjectClassAttributesRequest {
        object_class: class.clone(),
        attributes: set.clone(),
    });
    c.call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest {
        object_class: class.clone(),
        attributes: set.clone(),
    });
    d.call_ok(proto::SubscribeObjectClassAttributesWithRateRequest {
        object_class: class.clone(),
        attributes: set.clone(),
        update_rate_designator: "High".into(),
    });
    e.call_ok(proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
        object_class: class,
        attributes: set,
        update_rate_designator: "Low".into(),
    });
    let instance = a.register(WATER);
    a.update(instance, &[(cups, "3")], "");
    for federate in [&b, &c, &d, &e] {
        let callbacks = federate.callbacks();
        assert!(matches!(
            callbacks[..],
            [Callback::DiscoverObjectInstance(_), Callback::ReflectAttributeValues(_)]
        ));
    }
    // The update rate of the subscription is stored per attribute (10.12).
    let rate = |federate: &TestFederate| {
        let request = proto::GetUpdateRateValueForAttributeRequest {
            object_instance: Some(instance.to_proto()),
            attribute: Some(cups.to_proto()),
        };
        federate.call_ok(request).result
    };
    assert_eq!((rate(&b), rate(&c), rate(&d), rate(&e)), (0.0, 0.0, 30.0, 0.2));
    // A new subscription replaces the update rate.
    d.subscribe(WATER, &["NumberCups"]);
    assert_eq!(rate(&d), 0.0);
}

#[test]
fn subscribe_object_class_attributes_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = b.object_class(WATER);
    let cups = b.attribute(water, "NumberCups");
    let flavor = b.attribute(b.object_class(SODA), "Flavor");
    let with_rate = |class: proto::ObjectClassHandle, set: proto::AttributeHandleSet, rate: &str| {
        proto::SubscribeObjectClassAttributesWithRateRequest {
            object_class: Some(class),
            attributes: Some(set),
            update_rate_designator: rate.into(),
        }
    };
    // The update rate designator has precedence over the class, the class over the attributes.
    let e = b.expect_exception(
        with_rate(object_class(9999), attributes([9999]), "Fast"),
        ExceptionKind::InvalidUpdateRateDesignator,
    );
    assert!(e.message.contains("Fast"), "{}", e.message);
    b.expect_exception(
        with_rate(water.to_proto(), attributes([cups.0]), "high"),
        ExceptionKind::InvalidUpdateRateDesignator,
    );
    b.expect_exception(
        proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
            object_class: Some(water.to_proto()),
            attributes: Some(attributes([cups.0])),
            update_rate_designator: String::new(),
        },
        ExceptionKind::InvalidUpdateRateDesignator,
    );
    b.expect_exception(
        with_rate(object_class(9999), attributes([9999]), "High"),
        ExceptionKind::ObjectClassNotDefined,
    );
    b.expect_exception(
        with_rate(water.to_proto(), attributes([flavor.0]), "High"),
        ExceptionKind::AttributeNotDefined,
    );

    for class in [Some(object_class(9999)), Some(malformed_class()), None] {
        b.expect_exception(
            proto::SubscribeObjectClassAttributesRequest {
                object_class: class.clone(),
                attributes: Some(attributes([9999])),
            },
            ExceptionKind::ObjectClassNotDefined,
        );
        b.expect_exception(
            proto::SubscribeObjectClassAttributesPassivelyRequest { object_class: class, attributes: None },
            ExceptionKind::ObjectClassNotDefined,
        );
    }
    for set in [attributes([flavor.0]), attributes([cups.0, 9999]), malformed_attributes()] {
        b.expect_exception(
            proto::SubscribeObjectClassAttributesRequest {
                object_class: Some(water.to_proto()),
                attributes: Some(set.clone()),
            },
            ExceptionKind::AttributeNotDefined,
        );
        b.expect_exception(
            proto::SubscribeObjectClassAttributesPassivelyRequest {
                object_class: Some(water.to_proto()),
                attributes: Some(set),
            },
            ExceptionKind::AttributeNotDefined,
        );
    }
    // None of the refused calls subscribed anything.
    a.publish(WATER, &["NumberCups"]);
    a.register(WATER);
    b.expect_no_callbacks();
}

#[test]
fn unsubscribe_object_class_attributes_exceptions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    let water = a.object_class(WATER);
    let flavor = a.attribute(a.object_class(SODA), "Flavor");
    for class in [Some(object_class(9999)), Some(malformed_class()), None] {
        a.expect_exception(
            proto::UnsubscribeObjectClassRequest { object_class: class.clone() },
            ExceptionKind::ObjectClassNotDefined,
        );
        a.expect_exception(
            proto::UnsubscribeObjectClassAttributesRequest {
                object_class: class,
                attributes: Some(attributes([9999])),
            },
            ExceptionKind::ObjectClassNotDefined,
        );
    }
    for set in [attributes([flavor.0]), attributes([9999]), malformed_attributes()] {
        a.expect_exception(
            proto::UnsubscribeObjectClassAttributesRequest {
                object_class: Some(water.to_proto()),
                attributes: Some(set),
            },
            ExceptionKind::AttributeNotDefined,
        );
    }
    // Unsubscribing what is not subscribed has no effect and is no error.
    a.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(water.to_proto()) });
    a.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(a.attribute_set(water, &["NumberCups"])),
    });
}

#[test]
fn subscribing_an_empty_set_subscribes_nothing() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(WATER, &[]);
    a.publish(WATER, &["NumberCups"]);
    a.register(WATER);
    b.expect_no_callbacks();
    // An empty set does not end a subscription either.
    b.subscribe(WATER, &["NumberCups"]);
    let _: proto::DiscoverObjectInstance = b.expect();
    b.subscribe(WATER, &[]);
    a.register(WATER);
    let _: proto::DiscoverObjectInstance = b.expect();
}

// ---------------------------------------------------------------------------------------------------
// Subscribe and Unsubscribe Interaction Class (5.10, 5.11)

#[test]
fn subscriber_receives_the_interaction() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let main_course = b.subscribe_interaction(MAIN_COURSE);
    a.subscribe_interaction(MAIN_COURSE);
    a.publish_interaction(MAIN_COURSE);
    let (temperature, accuracy) =
        (a.parameter(main_course, "TemperatureOk"), a.parameter(main_course, "AccuracyOk"));
    a.send(main_course, &[(temperature, "yes"), (accuracy, "no")], "table 4");

    let received: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&received.interaction_class), main_course);
    let expected = BTreeMap::from([(temperature, "yes".to_owned()), (accuracy, "no".to_owned())]);
    assert_eq!(parameters_of(&received.parameter_values), expected);
    assert_eq!(received.user_supplied_tag, bytes("table 4"));
    assert_eq!(federate_of(&received.producing_federate), a.handle);
    assert_eq!(received.optional_sent_regions, None);
    // The transportation type of the class in the FDD.
    let reliable = b.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAreliable".into(),
    });
    assert_eq!(received.transportation_type, reliable.result);
    a.expect_no_callbacks(); // the sender does not receive its own interaction
    c.expect_no_callbacks();
}

#[test]
fn an_interaction_is_received_as_the_closest_subscribed_superclass() {
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    let main_course = a.publish_interaction(MAIN_COURSE);
    let temperature = a.parameter(main_course, "TemperatureOk");
    let served = b.subscribe_interaction(SERVED);
    c.subscribe_interaction("CustomerTransactions");
    c.subscribe_interaction(MAIN_COURSE);
    let root = d.subscribe_interaction("HLAinteractionRoot");
    d.subscribe_interaction("CustomerTransactions.FoodServed.DrinkServed"); // a sibling does not match

    a.send(main_course, &[(temperature, "yes")], "");
    // b receives it as FoodServed, which has no parameters.
    let at_b: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&at_b.interaction_class), served);
    assert_eq!(parameters_of(&at_b.parameter_values), BTreeMap::new());
    // c is subscribed to the sent class itself, and receives the interaction once.
    let at_c: proto::ReceiveInteraction = c.expect();
    assert_eq!(interaction_of(&at_c.interaction_class), main_course);
    assert_eq!(parameters_of(&at_c.parameter_values).len(), 1);
    let at_d: proto::ReceiveInteraction = d.expect();
    assert_eq!(interaction_of(&at_d.interaction_class), root);

    // An interaction of a superclass is not received by a subscriber of a subclass only.
    a.publish_interaction("CustomerTransactions");
    c.call_ok(proto::UnsubscribeInteractionClassRequest {
        interaction_class: Some(c.interaction_class("CustomerTransactions").to_proto()),
    });
    a.send(a.interaction_class("CustomerTransactions"), &[], "");
    b.expect_no_callbacks();
    c.expect_no_callbacks();
    let _: proto::ReceiveInteraction = d.expect();
}

#[test]
fn unsubscribing_an_interaction_class() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let main_course = a.publish_interaction(MAIN_COURSE);
    let served = b.subscribe_interaction(SERVED);
    b.subscribe_interaction(MAIN_COURSE);
    let unsubscribe = |class: InteractionClassHandle| proto::UnsubscribeInteractionClassRequest {
        interaction_class: Some(class.to_proto()),
    };
    b.call_ok(unsubscribe(main_course));
    a.send(main_course, &[], "");
    assert_eq!(interaction_of(&b.expect::<proto::ReceiveInteraction>().interaction_class), served);
    b.call_ok(unsubscribe(served));
    a.send(main_course, &[], "");
    b.expect_no_callbacks();
}

#[test]
fn passive_subscription_receives_like_an_active_one() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    b.call_ok(proto::SubscribeInteractionClassPassivelyRequest {
        interaction_class: Some(served.to_proto()),
    });
    a.send(served, &[], "one");
    // Subscribing again, actively, does not double the subscription.
    b.subscribe_interaction(SERVED);
    a.send(served, &[], "two");
    let tags: Vec<Bytes> =
        b.take::<proto::ReceiveInteraction>().into_iter().map(|r| r.user_supplied_tag).collect();
    assert_eq!(tags, [bytes("one"), bytes("two")]);
}

#[test]
fn a_federate_whose_services_are_reported_cannot_subscribe_to_the_reports() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let reports = a.interaction_class("HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation");
    let subscribe =
        || proto::SubscribeInteractionClassRequest { interaction_class: Some(reports.to_proto()) };
    a.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    a.expect_exception(subscribe(), ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM);
    a.expect_exception(
        proto::SubscribeInteractionClassPassivelyRequest { interaction_class: Some(reports.to_proto()) },
        ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM,
    );
    // Its other subscriptions, and the same subscription of another federate, are not concerned.
    a.subscribe_interaction("HLAmanager.HLAfederate.HLAreport");
    b.call_ok(subscribe());
    a.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    a.call_ok(subscribe());
}

// ---------------------------------------------------------------------------------------------------
// common

#[test]
fn declaration_management_needs_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let (closed, connected) = (rti.open(), rti.connect());
    for (conn, kind) in
        [(&closed, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        let class = Some(object_class(1));
        let interaction = Some(interaction_class(1));
        conn.expect_exception(
            proto::PublishObjectClassAttributesRequest { object_class: class.clone(), attributes: None },
            kind,
        );
        conn.expect_exception(proto::UnpublishObjectClassRequest { object_class: class.clone() }, kind);
        conn.expect_exception(
            proto::SubscribeObjectClassAttributesRequest { object_class: class.clone(), attributes: None },
            kind,
        );
        conn.expect_exception(proto::UnsubscribeObjectClassRequest { object_class: class }, kind);
        conn.expect_exception(
            proto::PublishInteractionClassRequest { interaction_class: interaction.clone() },
            kind,
        );
        conn.expect_exception(
            proto::UnpublishInteractionClassRequest { interaction_class: interaction.clone() },
            kind,
        );
        conn.expect_exception(
            proto::SubscribeInteractionClassRequest { interaction_class: interaction.clone() },
            kind,
        );
        conn.expect_exception(
            proto::UnsubscribeInteractionClassRequest { interaction_class: interaction },
            kind,
        );
    }
}

#[test]
fn declarations_end_with_the_membership() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(WATER, &["NumberCups"]);
    b.subscribe_interaction(SERVED);
    b.resign(proto::ResignAction::NoAction);
    // b joins again as a new federate, without the declarations of its former membership.
    let response = b.call_ok(proto::JoinFederationExecutionRequest {
        federate_type: "t".into(),
        federation_name: "F".into(),
    });
    assert_eq!(federate_of(&response.result.unwrap().federate_handle), FederateHandle(3));
    a.publish(WATER, &["NumberCups"]);
    a.register(WATER);
    let served = a.publish_interaction(SERVED);
    a.send(served, &[], "");
    b.expect_no_callbacks();
}
