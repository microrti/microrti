//! Directed interactions end to end: Send Directed Interaction (6.14) and Receive Directed
//! Interaction † (6.15), routed by the directed interaction classes federates publish and subscribe per
//! object class (5.6, 5.7, 5.12, 5.13) and by the rules of 6.1.8.
//!
//! The test FOM (`data/DirectedFOM.xml`): object classes `Unit` (directed interaction `Order`) and its
//! subclass `Unit.Tank` (adds `Order.Fire`), `Depot` without any; interaction classes `Order`
//! (parameter `Priority`), `Order.Fire` (`Target`), `Order.Fire.Salvo` (`Rounds`) and `Chat` (`Text`).

use crate::common;

use common::*;

const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");
const UNIT: &str = "Unit";
const TANK: &str = "Unit.Tank";
const ORDER: &str = "Order";
const FIRE: &str = "Order.Fire";

/// The federation execution `D` with the directed FOM and `N` federates named `A`, `B`, `C`...
fn federation<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("a few federates"));
        rti.join("D", &letter.to_string())
    })
}

fn interaction_set(federate: &TestFederate, names: &[&str]) -> proto::InteractionClassHandleSet {
    convert::encode_handle_set(names.iter().map(|name| federate.interaction_class(name)))
}

#[track_caller]
fn publish_directed(federate: &TestFederate, class: &str, interactions: &[&str]) {
    federate.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(federate.object_class(class).to_proto()),
        interaction_classes: Some(interaction_set(federate, interactions)),
    });
}

/// Subscribe Object Class Directed Interactions by ownership.
#[track_caller]
fn subscribe_directed(federate: &TestFederate, class: &str, interactions: &[&str]) {
    federate.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(federate.object_class(class).to_proto()),
        interaction_classes: Some(interaction_set(federate, interactions)),
    });
}

#[track_caller]
fn subscribe_directed_universally(federate: &TestFederate, class: &str, interactions: &[&str]) {
    federate.call_ok(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
        object_class: Some(federate.object_class(class).to_proto()),
        interaction_classes: Some(interaction_set(federate, interactions)),
    });
}

fn send(
    class: InteractionClassHandle,
    target: ObjectInstanceHandle,
    values: &[(ParameterHandle, &str)],
    tag: &str,
) -> proto::SendDirectedInteractionRequest {
    proto::SendDirectedInteractionRequest {
        interaction_class: Some(class.to_proto()),
        object_instance: Some(target.to_proto()),
        parameter_values: Some(parameter_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
        user_supplied_tag: bytes(tag),
    }
}

/// What a test compares of a Receive Directed Interaction † callback.
#[derive(Debug, PartialEq, Eq)]
struct Received {
    class: InteractionClassHandle,
    target: ObjectInstanceHandle,
    parameters: BTreeMap<ParameterHandle, String>,
    tag: Bytes,
    producer: FederateHandle,
}

#[track_caller]
fn received(federate: &TestFederate) -> Received {
    let message: proto::ReceiveDirectedInteraction = federate.expect();
    Received {
        class: interaction_of(&message.interaction_class),
        target: instance_of(&message.object_instance),
        parameters: parameters_of(&message.parameter_values),
        tag: message.user_supplied_tag,
        producer: federate_of(&message.producing_federate),
    }
}

/// Three federates around one tank: A registered it and owns its attributes, B discovered it as a
/// `Unit.Tank`, C as a `Unit`. Nobody publishes or subscribes a directed interaction class yet.
struct Scene {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    tank: ObjectInstanceHandle,
    order: InteractionClassHandle,
    fire: InteractionClassHandle,
    priority: ParameterHandle,
    target: ParameterHandle,
}

impl Scene {
    #[track_caller]
    fn new(rti: &TestRti) -> Self {
        let [a, b, c] = federation(rti);
        let tank_class = b.subscribe(TANK, &["Ammunition"]);
        let unit_class = c.subscribe(UNIT, &["Position"]);
        a.publish(TANK, &["Position", "Ammunition"]);
        let tank = a.register(TANK);
        let discovery: proto::DiscoverObjectInstance = b.expect();
        assert_eq!(class_of(&discovery.object_class), tank_class);
        let discovery: proto::DiscoverObjectInstance = c.expect();
        assert_eq!(class_of(&discovery.object_class), unit_class);
        let (order, fire) = (a.interaction_class(ORDER), a.interaction_class(FIRE));
        let (priority, target) = (a.parameter(order, "Priority"), a.parameter(fire, "Target"));
        Self { a, b, c, tank, order, fire, priority, target }
    }

    /// Fire with both parameters, sent by `sender` to the tank.
    fn fire(&self, tag: &str) -> proto::SendDirectedInteractionRequest {
        send(self.fire, self.tank, &[(self.priority, "1"), (self.target, "hill")], tag)
    }

    fn expect_silence(&self) {
        for federate in [&self.a, &self.b, &self.c] {
            federate.expect_no_callbacks();
        }
    }
}

fn text(pairs: &[(ParameterHandle, &str)]) -> BTreeMap<ParameterHandle, String> {
    pairs.iter().map(|(handle, value)| (*handle, (*value).to_owned())).collect()
}

// ---------------------------------------------------------------------------------------------------
// who receives (6.1.8)

#[test]
fn a_subscription_by_ownership_reaches_the_owner_of_an_attribute_only() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    // A owns attributes of the tank; C knows it and owns nothing. Both subscribe by ownership.
    subscribe_directed(&s.a, TANK, &[FIRE]);
    subscribe_directed(&s.c, UNIT, &[ORDER]);
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(s.fire("go"));
    let message: proto::ReceiveDirectedInteraction = s.a.expect();
    assert_eq!(interaction_of(&message.interaction_class), s.fire);
    assert_eq!(instance_of(&message.object_instance), s.tank);
    assert_eq!(parameters_of(&message.parameter_values), text(&[(s.priority, "1"), (s.target, "hill")]));
    assert_eq!(message.user_supplied_tag, bytes("go"));
    assert_eq!(federate_of(&message.producing_federate), s.b.handle);
    // The transportation type is the one of the sent interaction class.
    let best_effort = s.a.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAbestEffort".into(),
    });
    assert_eq!(message.transportation_type, best_effort.result);
    s.expect_silence();
}

#[test]
fn a_universal_subscription_reaches_every_federate_that_knows_the_target() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    subscribe_directed_universally(&s.b, TANK, &[ORDER]);
    publish_directed(&s.a, TANK, &[ORDER]);
    s.a.call_ok(send(s.order, s.tank, &[(s.priority, "7")], "all"));
    for federate in [&s.b, &s.c] {
        let expected = Received {
            class: s.order,
            target: s.tank,
            parameters: text(&[(s.priority, "7")]),
            tag: bytes("all"),
            producer: s.a.handle,
        };
        assert_eq!(received(federate), expected);
    }
    s.expect_silence();
}

#[test]
fn a_federate_that_does_not_know_the_target_receives_nothing() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    b.subscribe(TANK, &["Ammunition"]);
    a.publish(TANK, &["Ammunition"]);
    let tank = a.register(TANK);
    b.callbacks();
    // C subscribes the directed interaction classes universally at both classes, but no attribute: it
    // never discovers the tank.
    subscribe_directed_universally(&c, UNIT, &[ORDER]);
    subscribe_directed_universally(&c, TANK, &[ORDER, FIRE]);
    subscribe_directed_universally(&b, TANK, &[FIRE]);
    publish_directed(&a, TANK, &[FIRE]);
    a.call_ok(send(a.interaction_class(FIRE), tank, &[], ""));
    assert_eq!(received(&b).class, b.interaction_class(FIRE));
    c.expect_no_callbacks();
}

#[test]
fn only_the_subscription_at_the_known_class_of_the_target_counts() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    // C knows the tank as a Unit and subscribes at Unit.Tank; B knows it as a Tank and subscribes at
    // Unit. Neither subscription is at the known class.
    subscribe_directed_universally(&s.c, TANK, &[ORDER, FIRE]);
    subscribe_directed_universally(&s.b, UNIT, &[ORDER]);
    publish_directed(&s.a, TANK, &[ORDER, FIRE]);
    s.a.call_ok(s.fire(""));
    s.a.call_ok(send(s.order, s.tank, &[], ""));
    s.expect_silence();
    // At the known class it does.
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    s.a.call_ok(send(s.order, s.tank, &[], ""));
    assert_eq!(received(&s.c).class, s.order);
    s.expect_silence();
}

#[test]
fn the_received_class_is_the_closest_subscribed_superclass_with_its_parameters() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    publish_directed(&s.b, TANK, &[ORDER, FIRE]);
    // Subscribed to Order only: a Fire is promoted to Order and loses the parameter of Fire.
    subscribe_directed(&s.a, TANK, &[ORDER]);
    s.b.call_ok(s.fire("promoted"));
    let message: proto::ReceiveDirectedInteraction = s.a.expect();
    assert_eq!(interaction_of(&message.interaction_class), s.order);
    assert_eq!(parameters_of(&message.parameter_values), text(&[(s.priority, "1")]));
    // The transportation type stays the one of the sent class, Fire.
    let best_effort = s.a.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAbestEffort".into(),
    });
    assert_eq!(message.transportation_type, best_effort.result);
    // Subscribed to Fire as well: received as sent, once.
    subscribe_directed(&s.a, TANK, &[FIRE]);
    s.b.call_ok(s.fire("as sent"));
    let as_sent = received(&s.a);
    assert_eq!(as_sent.class, s.fire);
    assert_eq!(as_sent.parameters, text(&[(s.priority, "1"), (s.target, "hill")]));
    // An Order is received as Order, a federate need not send every parameter.
    s.b.call_ok(send(s.order, s.tank, &[], "bare"));
    let bare = received(&s.a);
    assert_eq!((bare.class, bare.parameters.len(), bare.tag), (s.order, 0, bytes("bare")));
    s.expect_silence();
}

#[test]
fn a_universal_federate_at_the_superclass_receives_the_promoted_interaction() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    // C knows the tank as a Unit, where Fire is not an available directed interaction class.
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(s.fire("x"));
    let promoted = received(&s.c);
    assert_eq!(promoted.class, s.order);
    assert_eq!(promoted.parameters, text(&[(s.priority, "1")]));
    assert_eq!(promoted.producer, s.b.handle);
    s.expect_silence();
}

#[test]
fn the_nature_of_the_received_class_decides() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    publish_directed(&s.a, TANK, &[ORDER, FIRE]);
    // B owns nothing. Its received class of a Fire is Fire, subscribed by ownership: the universal
    // subscription to Order above it is not looked at.
    subscribe_directed(&s.b, TANK, &[FIRE]);
    subscribe_directed_universally(&s.b, TANK, &[ORDER]);
    s.a.call_ok(s.fire(""));
    s.b.expect_no_callbacks();
    s.a.call_ok(send(s.order, s.tank, &[], ""));
    assert_eq!(received(&s.b).class, s.order);
    // A new invocation replaces the nature of the classes it names, and of those only.
    subscribe_directed_universally(&s.b, TANK, &[FIRE]);
    s.a.call_ok(s.fire(""));
    assert_eq!(received(&s.b).class, s.fire);
    subscribe_directed(&s.b, TANK, &[ORDER]);
    s.a.call_ok(send(s.order, s.tank, &[], ""));
    s.b.expect_no_callbacks();
    s.a.call_ok(s.fire(""));
    assert_eq!(received(&s.b).class, s.fire);
    // An empty set changes nothing.
    subscribe_directed(&s.b, TANK, &[]);
    s.a.call_ok(s.fire(""));
    assert_eq!(received(&s.b).class, s.fire);
    s.expect_silence();
}

#[test]
fn the_sender_never_receives_its_own_directed_interaction() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    for nature in [subscribe_directed, subscribe_directed_universally] {
        nature(&s.a, TANK, &[ORDER, FIRE]);
        publish_directed(&s.a, TANK, &[FIRE]);
        s.a.call_ok(s.fire(""));
        s.expect_silence();
    }
    // Sent by somebody else it arrives.
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(s.fire(""));
    assert_eq!(received(&s.a).producer, s.b.handle);
}

#[test]
fn ownership_is_looked_at_when_the_interaction_is_sent() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    subscribe_directed(&s.a, TANK, &[FIRE]);
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(s.fire("owner"));
    assert_eq!(received(&s.a).tag, bytes("owner"));
    // A unpublishes the object class: it owns no attribute of the tank any more (5.3), and knows it.
    s.a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(s.a.object_class(TANK).to_proto()) });
    s.b.call_ok(s.fire("nobody"));
    s.expect_silence();
    // The directed interaction subscription itself is still there: universally it is served again.
    subscribe_directed_universally(&s.a, TANK, &[FIRE]);
    s.b.call_ok(s.fire("known"));
    assert_eq!(received(&s.a).tag, bytes("known"));
}

// ---------------------------------------------------------------------------------------------------
// unsubscribed and unpublished

#[test]
fn unsubscribing_ends_the_reception() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    let tank_class = s.a.object_class(TANK);
    publish_directed(&s.b, TANK, &[ORDER, FIRE]);
    subscribe_directed(&s.a, TANK, &[ORDER, FIRE]);
    // Without Fire the interaction is promoted to Order.
    s.a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&s.a, &[FIRE])),
    });
    s.b.call_ok(s.fire(""));
    assert_eq!(received(&s.a).class, s.order);
    // An empty set removes nothing; unsubscribing at another object class neither.
    s.a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&s.a, &[])),
    });
    s.a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(s.a.object_class(UNIT).to_proto()),
    });
    s.b.call_ok(s.fire(""));
    assert_eq!(received(&s.a).class, s.order);
    // Without set: every directed interaction class of the object class.
    subscribe_directed(&s.a, TANK, &[FIRE]);
    s.a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
    });
    s.b.call_ok(s.fire(""));
    s.b.call_ok(send(s.order, s.tank, &[], ""));
    s.expect_silence();
    // Unsubscribing what is not subscribed is no error.
    s.a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
    });
}

#[test]
fn only_a_class_published_at_the_known_class_of_the_target_can_be_sent() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    let not_published = ExceptionKind::InteractionClassNotPublished;
    // B knows the tank as a Tank. Publishing at Unit, another object class, does not help.
    s.b.expect_exception(send(s.order, s.tank, &[], ""), not_published);
    publish_directed(&s.b, UNIT, &[ORDER]);
    let e = s.b.expect_exception(send(s.order, s.tank, &[], ""), not_published);
    assert!(e.message.contains("Tank"), "{}", e.message);
    // Published at Tank: the exact class only, not its subclass.
    publish_directed(&s.b, TANK, &[ORDER]);
    s.b.call_ok(send(s.order, s.tank, &[], "ok"));
    assert_eq!(received(&s.c).tag, bytes("ok"));
    s.b.expect_exception(s.fire(""), not_published);
    // Publishing is additive; an empty set adds nothing.
    publish_directed(&s.b, TANK, &[]);
    s.b.expect_exception(s.fire(""), not_published);
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(s.fire("fire"));
    s.b.call_ok(send(s.order, s.tank, &[], "order"));
    let tags: Vec<Bytes> =
        s.c.take::<proto::ReceiveDirectedInteraction>().into_iter().map(|m| m.user_supplied_tag).collect();
    assert_eq!(tags, [bytes("fire"), bytes("order")]);
    // C knows the tank as a Unit: its publication at Unit is the one that counts for it.
    publish_directed(&s.c, UNIT, &[ORDER]);
    s.c.call_ok(send(s.order, s.tank, &[], ""));
    s.expect_silence();
}

#[test]
fn unpublishing_ends_the_right_to_send() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    let tank_class = s.b.object_class(TANK);
    let not_published = ExceptionKind::InteractionClassNotPublished;
    subscribe_directed(&s.a, TANK, &[ORDER, FIRE]);
    publish_directed(&s.b, TANK, &[ORDER, FIRE]);
    publish_directed(&s.b, UNIT, &[ORDER]);
    // With set: those classes only. An empty set removes nothing.
    s.b.call_ok(proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&s.b, &[])),
    });
    s.b.call_ok(proto::UnpublishObjectClassDirectedInteractionsWithSetRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&s.b, &[FIRE])),
    });
    s.b.expect_exception(s.fire(""), not_published);
    s.b.call_ok(send(s.order, s.tank, &[], "still"));
    assert_eq!(received(&s.a).tag, bytes("still"));
    // Without set: every directed interaction class of that object class, and of no other.
    publish_directed(&s.b, TANK, &[FIRE]);
    s.b.call_ok(proto::UnpublishObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
    });
    s.b.expect_exception(s.fire(""), not_published);
    s.b.expect_exception(send(s.order, s.tank, &[], ""), not_published);
    s.expect_silence();
    // Unpublishing what is not published is no error.
    s.b.call_ok(proto::UnpublishObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
    });
    // The publication at Unit is untouched: it serves for a target known as a Unit.
    let unit = s.b.publish(UNIT, &["Position"]);
    let other = instance_of(
        &s.b.call_ok(proto::RegisterObjectInstanceRequest { object_class: Some(unit.to_proto()) }).result,
    );
    s.c.callbacks();
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    s.b.call_ok(send(s.order, other, &[], "unit"));
    assert_eq!(received(&s.c).target, other);
}

#[test]
fn declarations_of_attributes_and_of_directed_interactions_are_independent() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    let tank_class = s.b.object_class(TANK);
    publish_directed(&s.a, TANK, &[FIRE]);
    subscribe_directed_universally(&s.b, TANK, &[FIRE]);
    // B unsubscribes the attributes of the class (5.9): it still knows the tank and still subscribes
    // the directed interaction class.
    s.b.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(tank_class.to_proto()) });
    s.a.call_ok(s.fire("1"));
    assert_eq!(received(&s.b).tag, bytes("1"));
    // B publishes and unpublishes attributes of the class (5.2, 5.3): the directed interaction class
    // it publishes there stays published.
    publish_directed(&s.b, TANK, &[FIRE]);
    subscribe_directed(&s.a, TANK, &[FIRE]);
    s.b.publish(TANK, &["Position"]);
    s.b.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(tank_class.to_proto()) });
    s.b.call_ok(s.fire("2"));
    assert_eq!(received(&s.a).tag, bytes("2"));
    // A plain subscription to the interaction class (5.10) is not served by a directed interaction,
    // and a directed subscription not by a plain interaction.
    s.c.subscribe_interaction(FIRE);
    s.a.publish_interaction(FIRE);
    s.a.call_ok(s.fire("directed"));
    assert_eq!(received(&s.b).tag, bytes("directed"));
    s.c.expect_no_callbacks();
    s.a.send(s.fire, &[], "plain");
    let plain: proto::ReceiveInteraction = s.c.expect();
    assert_eq!(plain.user_supplied_tag, bytes("plain"));
    s.expect_silence();
}

#[test]
fn a_deleted_or_unknown_target_cannot_be_addressed() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    publish_directed(&s.b, TANK, &[FIRE]);
    subscribe_directed(&s.a, TANK, &[FIRE]);
    s.a.delete(s.tank, "");
    s.b.callbacks();
    s.c.callbacks();
    s.b.expect_exception(s.fire(""), ExceptionKind::ObjectInstanceNotKnown);
    s.expect_silence();
}

// ---------------------------------------------------------------------------------------------------
// with timestamp (6.14, 6.15, 12.10)

#[test]
fn a_timestamp_is_delivered_with_the_order_types() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    subscribe_directed(&s.a, TANK, &[ORDER]);
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    publish_directed(&s.b, TANK, &[ORDER]);
    let response = s.b.call_ok(proto::SendDirectedInteractionWithTimeRequest {
        interaction_class: Some(s.order.to_proto()),
        object_instance: Some(s.tank.to_proto()),
        parameter_values: Some(parameter_values([(s.priority.0, "3")])),
        user_supplied_tag: bytes("timed"),
        time: Some(time_f64(12.5)),
    });
    // Nobody is time-regulating: the message is sent in receive order and cannot be retracted.
    let result = response.result.expect("a retraction return");
    assert!(!result.retraction_handle_is_valid);
    assert_eq!(result.message_retraction_handle, None);
    for federate in [&s.a, &s.c] {
        let message: proto::ReceiveDirectedInteractionWithTime = federate.expect();
        assert_eq!(interaction_of(&message.interaction_class), s.order);
        assert_eq!(instance_of(&message.object_instance), s.tank);
        assert_eq!(parameters_of(&message.parameter_values), text(&[(s.priority, "3")]));
        assert_eq!(message.user_supplied_tag, bytes("timed"));
        assert_eq!(federate_of(&message.producing_federate), s.b.handle);
        assert_eq!(time_of(TimeKind::Float64, message.time.as_ref()), LogicalTime::Float64(12.5));
        assert_eq!(message.sent_order_type, proto::OrderType::Receive as i32);
        assert_eq!(message.received_order_type, proto::OrderType::Receive as i32);
        assert_eq!(message.optional_retraction, None);
        let reliable = federate.call_ok(proto::GetTransportationTypeHandleRequest {
            transportation_type_name: "HLAreliable".into(),
        });
        assert_eq!(message.transportation_type, reliable.result);
    }
    // The alternative without timestamp gives the callback without timestamp.
    s.b.call_ok(send(s.order, s.tank, &[], "plain"));
    assert_eq!(received(&s.a).tag, bytes("plain"));
    assert_eq!(received(&s.c).tag, bytes("plain"));
    s.expect_silence();
}

// ---------------------------------------------------------------------------------------------------
// exceptions of Send Directed Interaction (6.14.5), in their precedence

#[test]
fn send_directed_interaction_exceptions() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    let salvo = s.b.interaction_class("Order.Fire.Salvo");
    let rounds = s.b.parameter(salvo, "Rounds");
    let chat_text = s.b.parameter(s.b.interaction_class("Chat"), "Text");
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    let request = |class: Option<proto::InteractionClassHandle>,
                   target: Option<proto::ObjectInstanceHandle>,
                   values: proto::ParameterHandleValueMap| {
        proto::SendDirectedInteractionRequest {
            interaction_class: class,
            object_instance: target,
            parameter_values: Some(values),
            user_supplied_tag: bytes(""),
        }
    };
    let none = || parameter_values::<&str>([]);
    let (fire, tank) = (Some(s.fire.to_proto()), Some(s.tank.to_proto()));

    // The interaction class is not defined: before everything else.
    let malformed = proto::InteractionClassHandle { data: bytes([1]) };
    for class in [Some(interaction_class(9999)), Some(malformed), None] {
        let bad = request(class, Some(object_instance(99)), parameter_values([(9999, "x")]));
        s.b.expect_exception(bad, ExceptionKind::InteractionClassNotDefined);
    }
    // A parameter that is not an available parameter of the class: before publication and target.
    let malformed = proto::ParameterHandleValueMap {
        parameter_handle_value: vec![proto::ParameterHandleValue {
            parameter_handle: Some(proto::ParameterHandle { data: bytes([0; 3]) }),
            value: bytes("x"),
        }],
    };
    for values in [
        parameter_values([(rounds.0, "x")]),
        parameter_values([(chat_text.0, "x")]),
        parameter_values([(9999, "x")]),
        malformed,
    ] {
        let bad = request(fire.clone(), Some(object_instance(99)), values);
        s.b.expect_exception(bad, ExceptionKind::InteractionParameterNotDefined);
    }
    // Published at no object class: before the target is looked at.
    for target in [tank.clone(), Some(object_instance(99)), None] {
        let bad = request(fire.clone(), target, none());
        let e = s.b.expect_exception(bad, ExceptionKind::InteractionClassNotPublished);
        assert!(e.message.contains("Order.Fire"), "{}", e.message);
    }
    // Published somewhere: now the target must be known for the publication at its known class.
    publish_directed(&s.b, TANK, &[ORDER]);
    publish_directed(&s.b, UNIT, &[ORDER]);
    let order = Some(s.order.to_proto());
    let malformed = proto::ObjectInstanceHandle { data: bytes([1, 2]) };
    for target in [Some(object_instance(99)), Some(object_instance(0)), Some(malformed), None] {
        let bad = request(order.clone(), target, none());
        s.b.expect_exception(bad, ExceptionKind::ObjectInstanceNotKnown);
    }
    // An instance that exists and that the federate does not know: B registers a depot, C sends to it.
    let depot = s.b.publish("Depot", &["Stock"]);
    let depot_instance = instance_of(
        &s.b.call_ok(proto::RegisterObjectInstanceRequest { object_class: Some(depot.to_proto()) }).result,
    );
    publish_directed(&s.c, UNIT, &[ORDER]);
    let unknown = request(order.clone(), Some(depot_instance.to_proto()), none());
    s.c.expect_exception(unknown, ExceptionKind::ObjectInstanceNotKnown);
    // Known, and the class is not published at its known class: Depot has no directed interactions.
    let at_depot = request(order.clone(), Some(depot_instance.to_proto()), none());
    s.b.expect_exception(at_depot, ExceptionKind::InteractionClassNotPublished);

    // The timestamp is checked last.
    let timed = |class: &Option<proto::InteractionClassHandle>,
                 target: Option<proto::ObjectInstanceHandle>,
                 time: Option<proto::LogicalTime>| {
        proto::SendDirectedInteractionWithTimeRequest {
            interaction_class: class.clone(),
            object_instance: target,
            parameter_values: None,
            user_supplied_tag: bytes(""),
            time,
        }
    };
    let short = proto::LogicalTime { data: bytes([0; 4]) };
    for time in [None, Some(short)] {
        let bad = timed(&order, tank.clone(), time.clone());
        s.b.expect_exception(bad, ExceptionKind::InvalidLogicalTime);
        let bad = timed(&order, Some(object_instance(99)), time.clone());
        s.b.expect_exception(bad, ExceptionKind::ObjectInstanceNotKnown);
        s.b.expect_exception(timed(&fire, tank.clone(), time), ExceptionKind::InteractionClassNotPublished);
    }
    // None of the refused invocations sent anything.
    s.expect_silence();
    s.b.call_ok(timed(&order, tank, Some(time_f64(1.0))));
    let message: proto::ReceiveDirectedInteractionWithTime = s.c.expect();
    assert_eq!(parameters_of(&message.parameter_values).len(), 0);
}

#[test]
fn directed_interactions_need_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    let (closed, connected) = (rti.open(), rti.connect());
    for (conn, kind) in
        [(&closed, ExceptionKind::NotConnected), (&connected, ExceptionKind::FederateNotExecutionMember)]
    {
        conn.expect_exception(send(InteractionClassHandle(1), ObjectInstanceHandle(1), &[], ""), kind);
        conn.expect_exception(
            proto::SendDirectedInteractionWithTimeRequest {
                interaction_class: Some(interaction_class(1)),
                object_instance: Some(object_instance(1)),
                parameter_values: None,
                user_supplied_tag: bytes(""),
                time: Some(time_f64(1.0)),
            },
            kind,
        );
    }
}

#[test]
fn declarations_end_with_the_membership() {
    let rti = TestRti::new();
    let s = Scene::new(&rti);
    subscribe_directed_universally(&s.c, UNIT, &[ORDER]);
    publish_directed(&s.b, TANK, &[ORDER]);
    s.c.resign(proto::ResignAction::NoAction);
    s.b.call_ok(send(s.order, s.tank, &[], ""));
    s.a.expect_no_callbacks();
    s.b.expect_no_callbacks();
    // A federate that joins afterwards starts without declarations.
    let late = rti.join("D", "late");
    late.subscribe(UNIT, &["Position"]);
    let discovery: proto::DiscoverObjectInstance = late.expect();
    assert_eq!(instance_of(&discovery.object_instance), s.tank);
    s.b.call_ok(send(s.order, s.tank, &[], ""));
    late.expect_no_callbacks();
    late.expect_exception(send(s.order, s.tank, &[], ""), ExceptionKind::InteractionClassNotPublished);
}
