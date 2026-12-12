//! The relevance advisories of declaration management: Start / Stop Registration For Object Class †
//! (5.14, 5.15) and Turn Interactions On / Off † (5.16, 5.17), every transition in both directions,
//! with two and three federates, passive subscriptions, the class hierarchy, the advisory switches
//! (10.35, 10.41, 10.1.2.1), resignation and a lost federate.
//!
//! The Restaurant FOM enables both advisory switches for every federate that joins.

use crate::common;

use common::*;

const DRINK: &str = "Food.Drink";
const WATER: &str = "Food.Drink.Water";
const SODA: &str = "Food.Drink.Soda";
const PRIVILEGE: &str = "HLAprivilegeToDeleteObject";
const TRANSACTIONS: &str = "CustomerTransactions";
const SERVED: &str = "CustomerTransactions.FoodServed";
const MAIN_COURSE: &str = "CustomerTransactions.FoodServed.MainCourseServed";
const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");

#[track_caller]
fn expect_start(federate: &TestFederate, class: ObjectClassHandle) {
    let advisory: proto::StartRegistrationForObjectClass = federate.expect();
    assert_eq!(class_of(&advisory.object_class), class);
}

#[track_caller]
fn expect_stop(federate: &TestFederate, class: ObjectClassHandle) {
    let advisory: proto::StopRegistrationForObjectClass = federate.expect();
    assert_eq!(class_of(&advisory.object_class), class);
}

#[track_caller]
fn expect_on(federate: &TestFederate, class: InteractionClassHandle) {
    let advisory: proto::TurnInteractionsOn = federate.expect();
    assert_eq!(interaction_of(&advisory.interaction_class), class);
}

#[track_caller]
fn expect_off(federate: &TestFederate, class: InteractionClassHandle) {
    let advisory: proto::TurnInteractionsOff = federate.expect();
    assert_eq!(interaction_of(&advisory.interaction_class), class);
}

#[track_caller]
fn subscribe_passively(federate: &TestFederate, class_name: &str, names: &[&str]) -> ObjectClassHandle {
    let class = federate.object_class(class_name);
    federate.call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(federate.attribute_set(class, names)),
    });
    class
}

#[track_caller]
fn unsubscribe(federate: &TestFederate, class: ObjectClassHandle) {
    federate.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(class.to_proto()) });
}

#[track_caller]
fn unsubscribe_attributes(federate: &TestFederate, class: ObjectClassHandle, names: &[&str]) {
    federate.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(federate.attribute_set(class, names)),
    });
}

#[track_caller]
fn unpublish(federate: &TestFederate, class: ObjectClassHandle) {
    federate.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(class.to_proto()) });
}

#[track_caller]
fn unpublish_attributes(federate: &TestFederate, class: ObjectClassHandle, names: &[&str]) {
    federate.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(federate.attribute_set(class, names)),
    });
}

#[track_caller]
fn subscribe_interaction_passively(federate: &TestFederate, class_name: &str) -> InteractionClassHandle {
    let class = federate.interaction_class(class_name);
    federate.call_ok(proto::SubscribeInteractionClassPassivelyRequest {
        interaction_class: Some(class.to_proto()),
    });
    class
}

#[track_caller]
fn unsubscribe_interaction(federate: &TestFederate, class: InteractionClassHandle) {
    federate.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(class.to_proto()) });
}

#[track_caller]
fn unpublish_interaction(federate: &TestFederate, class: InteractionClassHandle) {
    federate.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(class.to_proto()) });
}

#[track_caller]
fn registration_switch(federate: &TestFederate, value: bool) {
    federate.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value });
}

#[track_caller]
fn interaction_switch(federate: &TestFederate, value: bool) {
    federate.call_ok(proto::SetInteractionRelevanceAdvisorySwitchRequest { value });
}

// ---------------------------------------------------------------------------------------------------
// Start / Stop Registration For Object Class (5.14, 5.15)

#[test]
fn registration_is_advised_while_another_federate_actively_subscribes() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    a.expect_no_callbacks();
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    b.expect_no_callbacks();
    // The condition holds already: subscribing again, or more, tells nothing.
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    a.expect_no_callbacks();
    // One of two subscribed attributes goes, the published one stays.
    unsubscribe_attributes(&b, soda, &["Flavor"]);
    a.expect_no_callbacks();
    unsubscribe_attributes(&b, soda, &["NumberCups"]);
    expect_stop(&a, soda);
    unsubscribe(&b, soda);
    a.expect_no_callbacks();
    // And again, this time ended by unsubscribing the whole class.
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    unsubscribe(&b, soda);
    expect_stop(&a, soda);
    b.expect_no_callbacks();
}

#[test]
fn a_refused_service_tells_nothing() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let water = b.object_class(WATER);
    let flavor = b.attribute(soda, "Flavor");
    b.expect_exception(
        proto::SubscribeObjectClassAttributesRequest {
            object_class: Some(water.to_proto()),
            attributes: Some(attributes([flavor.0])),
        },
        ExceptionKind::AttributeNotDefined,
    );
    b.expect_exception(
        proto::SubscribeObjectClassAttributesWithRateRequest {
            object_class: Some(soda.to_proto()),
            attributes: Some(b.attribute_set(soda, &["NumberCups"])),
            update_rate_designator: "Never".into(),
        },
        ExceptionKind::InvalidUpdateRateDesignator,
    );
    a.expect_no_callbacks();
}

#[test]
fn publishing_a_class_somebody_subscribes_is_advised_at_once() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(SODA, &["NumberCups"]);
    let soda = a.publish(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // More published attributes change nothing; an empty set neither.
    a.publish(SODA, &["Flavor"]);
    a.publish(SODA, &[]);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
}

#[test]
fn the_end_of_a_publication_is_not_reported() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(SODA, &["NumberCups"]);
    let soda = a.publish(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // Stop Registration needs a federate that publishes the class (5.15.3 c).
    unpublish(&a, soda);
    a.expect_no_callbacks();
    // A new publication starts from "not advised" (10.1.2.1 a) and is told again.
    a.publish(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // The publication also ends with its last explicitly published attribute.
    unpublish_attributes(&a, soda, &["NumberCups"]);
    a.expect_no_callbacks();
    a.publish(SODA, &["NumberCups"]);
    expect_start(&a, soda);
}

#[test]
fn the_subscribed_attribute_must_be_one_the_federate_publishes() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["Flavor"]);
    a.expect_no_callbacks();
    a.publish(SODA, &["Flavor"]);
    expect_start(&a, soda);
    // Unpublishing the one attribute somebody wants ends the relevance of a class that stays published.
    unpublish_attributes(&a, soda, &["Flavor"]);
    expect_stop(&a, soda);
    unpublish_attributes(&a, soda, &["Flavor"]);
    a.expect_no_callbacks();
}

#[test]
fn the_implicitly_published_privilege_to_delete_counts() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe(SODA, &[PRIVILEGE]);
    // Publishing any attribute publishes the privilege implicitly (5.1.2 f).
    let soda = a.publish(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // Explicitly unpublished it is not published any more, though the class is.
    unpublish_attributes(&a, soda, &[PRIVILEGE]);
    expect_stop(&a, soda);
    a.publish(SODA, &[PRIVILEGE]);
    expect_start(&a, soda);
}

#[test]
fn a_passive_subscription_advises_nothing() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    subscribe_passively(&b, SODA, &["NumberCups"]);
    a.expect_no_callbacks();
    // Replaced by an active subscription.
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // Replaced by a passive one: registration is not advised any more (5.8).
    subscribe_passively(&b, SODA, &["NumberCups"]);
    expect_stop(&a, soda);
    // The alternatives with an update rate designator are active and passive in the same way.
    let cups = b.attribute_set(soda, &["NumberCups"]);
    b.call_ok(proto::SubscribeObjectClassAttributesWithRateRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(cups.clone()),
        update_rate_designator: "Low".into(),
    });
    expect_start(&a, soda);
    b.call_ok(proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(cups),
        update_rate_designator: "High".into(),
    });
    expect_stop(&a, soda);
    // The nature is per attribute: another attribute subscribed actively is not the published one.
    b.subscribe(SODA, &["Flavor"]);
    a.expect_no_callbacks();
    // The passive subscriber still discovers what a registers.
    a.register(SODA);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(class_of(&discovery.object_class), soda);
}

#[test]
fn a_subscription_at_a_superclass_advises_the_publishers_of_its_subclasses() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let water = a.publish(WATER, &["NumberCups"]);
    let drink = c.publish(DRINK, &["NumberCups"]);
    let classes = |advisories: Vec<Option<proto::ObjectClassHandle>>| -> BTreeSet<ObjectClassHandle> {
        advisories.iter().map(class_of).collect()
    };
    // Subscribed at Drink: instances of Drink, Water and Soda would all be discovered there.
    b.subscribe(DRINK, &["NumberCups"]);
    let started: Vec<proto::StartRegistrationForObjectClass> = a.take();
    assert_eq!(started.len(), 2);
    assert_eq!(classes(started.into_iter().map(|m| m.object_class).collect()), BTreeSet::from([soda, water]));
    expect_start(&c, drink);
    unsubscribe(&b, drink);
    let stopped: Vec<proto::StopRegistrationForObjectClass> = a.take();
    assert_eq!(stopped.len(), 2);
    assert_eq!(classes(stopped.into_iter().map(|m| m.object_class).collect()), BTreeSet::from([soda, water]));
    expect_stop(&c, drink);
    // Subscribed at Soda: an instance of Drink or of Water would not be discovered.
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    c.expect_no_callbacks();
    b.expect_no_callbacks();
}

#[test]
fn the_candidate_discovery_class_of_the_subscriber_is_the_one_that_counts() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    // An instance of Soda would be discovered by b at Soda, where its subscription is passive. The
    // active subscription at the superclass is not at the candidate discovery class (5.14.3 c).
    subscribe_passively(&b, SODA, &["NumberCups"]);
    let drink = b.subscribe(DRINK, &["NumberCups"]);
    a.expect_no_callbacks();
    // Without the subscription at Soda the candidate discovery class is Drink.
    unsubscribe(&b, soda);
    expect_start(&a, soda);
    // A subscription at Soda to an attribute a does not publish takes the candidate class back.
    b.subscribe(SODA, &["Flavor"]);
    expect_stop(&a, soda);
    unsubscribe_attributes(&b, soda, &["Flavor"]);
    expect_start(&a, soda);
    unsubscribe(&b, drink);
    expect_stop(&a, soda);
}

#[test]
fn the_own_subscription_of_the_publisher_does_not_count() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    a.subscribe(SODA, &["NumberCups"]);
    a.expect_no_callbacks();
    // b publishes the same class: now each has another federate that subscribes... only a does.
    b.publish(SODA, &["NumberCups"]);
    expect_start(&b, soda);
    a.expect_no_callbacks();
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    b.expect_no_callbacks();
}

#[test]
fn registration_is_advised_until_the_last_active_subscriber_is_gone() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    c.subscribe(DRINK, &["NumberCups"]);
    a.expect_no_callbacks();
    unsubscribe(&b, soda);
    a.expect_no_callbacks();
    // A federate that joins has no declarations: nothing changes.
    let late = rti.join("F", "late");
    a.expect_no_callbacks();
    // The last subscriber resigns.
    c.resign(proto::ResignAction::NoAction);
    expect_stop(&a, soda);
    // A subscriber that is lost counts as resigned (4.1.6).
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    late.subscribe(SODA, &["NumberCups"]);
    b.lose("cable cut");
    a.expect_no_callbacks();
    late.lose("power cut");
    expect_stop(&a, soda);
}

#[test]
fn every_publisher_is_advised_for_itself() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    c.publish(SODA, &["Flavor"]);
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    c.expect_no_callbacks();
    b.subscribe(SODA, &["Flavor"]);
    expect_start(&c, soda);
    a.expect_no_callbacks();
    // c subscribes what a publishes: for a nothing changes, and c is not its own subscriber.
    c.subscribe(SODA, &["NumberCups", "Flavor"]);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    // b leaves: a still has c, c has nobody.
    b.resign(proto::ResignAction::NoAction);
    expect_stop(&c, soda);
    a.expect_no_callbacks();
    // A resigning publisher is told nothing; the remaining federates are evaluated.
    c.resign(proto::ResignAction::NoAction);
    c.expect_no_callbacks();
    expect_stop(&a, soda);
}

#[test]
fn the_object_class_relevance_advisory_switch_decides_whether_a_change_is_told() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    registration_switch(&a, false);
    let soda = a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["NumberCups"]);
    a.expect_no_callbacks();
    // Enabling the switch while registration is advised: what was not told is lost (10.1.2.1).
    registration_switch(&a, true);
    a.expect_no_callbacks();
    // The next change of the condition is told, although its start never was.
    unsubscribe(&b, soda);
    expect_stop(&a, soda);
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // Disabling the switch while registration is advised tells nothing either.
    registration_switch(&a, false);
    a.expect_no_callbacks();
    unsubscribe(&b, soda);
    b.subscribe(SODA, &["NumberCups"]);
    unsubscribe(&b, soda);
    a.expect_no_callbacks();
    // Enabled again with the condition off: a start is the next thing to tell.
    registration_switch(&a, true);
    registration_switch(&a, true);
    a.expect_no_callbacks();
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    // The switch of the subscriber plays no part, and the interaction switch neither.
    registration_switch(&b, false);
    interaction_switch(&a, false);
    unsubscribe(&b, soda);
    expect_stop(&a, soda);
}

#[test]
fn a_fom_without_switches_table_starts_with_the_advisories_disabled() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    rti.create_federation("D", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    let (a, b) = (rti.join("D", "A"), rti.join("D", "B"));
    let unit = a.publish("Unit", &["Position"]);
    let order = a.publish_interaction("Order");
    b.subscribe("Unit", &["Position"]);
    b.subscribe_interaction("Order");
    a.expect_no_callbacks();
    registration_switch(&a, true);
    interaction_switch(&a, true);
    a.expect_no_callbacks();
    unsubscribe(&b, unit);
    expect_stop(&a, unit);
    unsubscribe_interaction(&b, order);
    expect_off(&a, order);
}

// ---------------------------------------------------------------------------------------------------
// Turn Interactions On / Off (5.16, 5.17)

#[test]
fn interactions_are_turned_on_while_another_federate_actively_subscribes() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    a.expect_no_callbacks();
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    b.subscribe_interaction(SERVED);
    a.expect_no_callbacks();
    unsubscribe_interaction(&b, served);
    expect_off(&a, served);
    unsubscribe_interaction(&b, served);
    a.expect_no_callbacks();
    // A subscription to a superclass makes the class relevant, one to a subclass does not.
    let transactions = b.subscribe_interaction(TRANSACTIONS);
    expect_on(&a, served);
    b.subscribe_interaction(SERVED);
    a.expect_no_callbacks();
    unsubscribe_interaction(&b, transactions);
    a.expect_no_callbacks();
    unsubscribe_interaction(&b, served);
    expect_off(&a, served);
    b.subscribe_interaction(MAIN_COURSE);
    b.subscribe_interaction("ServerAction");
    a.expect_no_callbacks();
    b.expect_no_callbacks();
}

#[test]
fn publishing_an_interaction_class_somebody_subscribes_is_turned_on_at_once() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    b.subscribe_interaction(TRANSACTIONS);
    let served = a.publish_interaction(SERVED);
    expect_on(&a, served);
    a.publish_interaction(SERVED);
    a.expect_no_callbacks();
    // The end of the publication is not reported (5.17.3 c); a new one starts from "off".
    unpublish_interaction(&a, served);
    a.expect_no_callbacks();
    a.publish_interaction(SERVED);
    expect_on(&a, served);
    // Every published class has its own advisory.
    let main_course = a.publish_interaction(MAIN_COURSE);
    expect_on(&a, main_course);
    let action = a.publish_interaction("ServerAction");
    a.expect_no_callbacks();
    b.subscribe_interaction("ServerAction");
    expect_on(&a, action);
}

#[test]
fn a_passive_interaction_subscription_turns_nothing_on() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    subscribe_interaction_passively(&b, SERVED);
    a.expect_no_callbacks();
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    // Replaced by a passive subscription: turned off (5.10).
    subscribe_interaction_passively(&b, SERVED);
    expect_off(&a, served);
    // The passive subscriber still receives.
    a.send(served, &[], "tag");
    let received: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&received.interaction_class), served);
    a.expect_no_callbacks();
}

#[test]
fn an_active_subscription_to_a_superclass_counts_above_a_passive_one() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    // 5.16.3 d asks for an active subscription to the class or to a superclass, wherever the
    // interaction would be received: the passive subscription to the class itself hides nothing.
    subscribe_interaction_passively(&b, SERVED);
    let transactions = b.subscribe_interaction(TRANSACTIONS);
    expect_on(&a, served);
    unsubscribe_interaction(&b, transactions);
    expect_off(&a, served);
}

#[test]
fn interactions_stay_on_until_the_last_active_subscriber_is_gone() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    c.publish_interaction(SERVED);
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    expect_on(&c, served);
    // c subscribes too: it is a second subscriber for a, and none for itself.
    c.subscribe_interaction(TRANSACTIONS);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    b.resign(proto::ResignAction::NoAction);
    expect_off(&c, served);
    a.expect_no_callbacks();
    // A federate that joins changes nothing; when it subscribes, c has a subscriber again.
    let late = rti.join("F", "late");
    a.expect_no_callbacks();
    late.subscribe_interaction(SERVED);
    expect_on(&c, served);
    // The lost federate counts as resigned (4.1.6); a still has c.
    late.lose("cable cut");
    expect_off(&c, served);
    a.expect_no_callbacks();
    c.lose("power cut");
    expect_off(&a, served);
}

#[test]
fn the_own_interaction_subscription_of_the_publisher_does_not_count() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let served = a.publish_interaction(SERVED);
    a.subscribe_interaction(TRANSACTIONS);
    a.expect_no_callbacks();
    b.publish_interaction(SERVED);
    expect_on(&b, served);
    a.expect_no_callbacks();
}

#[test]
fn the_interaction_relevance_advisory_switch_decides_whether_a_change_is_told() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    interaction_switch(&a, false);
    let served = a.publish_interaction(SERVED);
    b.subscribe_interaction(SERVED);
    a.expect_no_callbacks();
    // Enabling the switch while the class is relevant: its relevance is unknown to the federate
    // (figure 13), nothing is told until the condition changes.
    interaction_switch(&a, true);
    a.expect_no_callbacks();
    unsubscribe_interaction(&b, served);
    expect_off(&a, served);
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    // Disabled: the changes are lost.
    interaction_switch(&a, false);
    a.expect_no_callbacks();
    unsubscribe_interaction(&b, served);
    b.subscribe_interaction(SERVED);
    unsubscribe_interaction(&b, served);
    a.expect_no_callbacks();
    interaction_switch(&a, true);
    a.expect_no_callbacks();
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    // The object class switch plays no part.
    registration_switch(&a, false);
    unsubscribe_interaction(&b, served);
    expect_off(&a, served);
}

#[test]
fn both_kinds_of_advisory_are_independent() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let served = a.publish_interaction(SERVED);
    b.subscribe(SODA, &["NumberCups"]);
    expect_start(&a, soda);
    b.subscribe_interaction(SERVED);
    expect_on(&a, served);
    // The resignation of the only subscriber ends both, the object class advisory first.
    b.resign(proto::ResignAction::NoAction);
    let callbacks = a.callbacks();
    assert_eq!(callbacks.len(), 2, "{callbacks:#?}");
    let Callback::StopRegistrationForObjectClass(stop) = &callbacks[0] else { panic!("{callbacks:#?}") };
    let Callback::TurnInteractionsOff(off) = &callbacks[1] else { panic!("{callbacks:#?}") };
    assert_eq!(class_of(&stop.object_class), soda);
    assert_eq!(interaction_of(&off.interaction_class), served);
}

#[test]
fn the_harness_hides_the_advisories_unless_a_test_asks_for_them() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["NumberCups"]);
    a.expect_no_callbacks();
    {
        let _advisories = show_advisories();
        unsubscribe(&b, soda);
        expect_stop(&a, soda);
        b.subscribe(SODA, &["NumberCups"]);
    }
    a.expect_no_callbacks();
}
