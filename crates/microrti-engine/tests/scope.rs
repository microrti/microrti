//! Attribute scope (6.1.2): Attributes In Scope † (6.19) and Attributes Out Of Scope † (6.20), governed
//! by the Attribute Scope Advisory Switch (10.38, 10.39).

use crate::common;
use crate::om;

use common::*;
use om::*;
use proto::ResignAction;

/// `A` publishes Soda with both attributes; `B` has the scope advisories enabled.
fn owner_and_advised(
    rti: &TestRti,
) -> ([TestFederate; 2], ObjectClassHandle, AttributeHandle, AttributeHandle) {
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    scope_advisory(&b, true);
    ([a, b], soda, cups, flavor)
}

fn switch(federate: &TestFederate) -> bool {
    federate.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result
}

#[test]
fn attributes_come_into_scope_with_the_discovery_and_with_a_subscription() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b], soda, cups, flavor) = owner_and_advised(&rti);
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(instance, soda), Told::InScope(instance, set([cups]))]);

    // One more subscribed attribute of the known class: in scope from now on.
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&b), [Told::InScope(instance, set([flavor]))]);
    // Subscribing what is subscribed already changes nothing.
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    assert_eq!(told(&b), []);

    // A second instance: one callback with all attributes that are in scope.
    let second = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(second, soda), Told::InScope(second, set([cups, flavor]))]);
    // The owner is told nothing about scope: its own attributes are never in scope for it.
    scope_advisory(&a, true);
    a.subscribe(SODA, &["NumberCups", "Flavor"]);
    let scope: Vec<Told> = told(&a).into_iter().filter(|t| matches!(t, Told::InScope(..))).collect();
    assert_eq!(scope, []);
}

#[test]
fn an_attribute_without_owner_goes_out_of_scope() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b], _, cups, flavor) = owner_and_advised(&rti);
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    told(&b);

    // The owner unpublishes Flavor: nobody owns the instance attribute any more.
    unpublish(&a, SODA, &["Flavor"]);
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([flavor]))]);
    // The rest of what the owner publishes.
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(a.object_class(SODA).to_proto()) });
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([cups]))]);
    // An update cannot come any more, and b still knows the instance.
    a.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(cups.0, "1")])),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::AttributeNotOwned,
    );
    assert_eq!(known_class(&b, instance), b.object_class(SODA));
}

#[test]
fn a_federate_is_not_told_what_its_own_unsubscription_takes_out_of_scope() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b], soda, cups, flavor) = owner_and_advised(&rti);
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    told(&b);

    // 10.1.2.1: an implicit out-of-scope situation.
    unsubscribe(&b, SODA, &["NumberCups"]);
    assert_eq!(told(&b), []);
    a.update(instance, &[(cups, "1"), (flavor, "cola")], "");
    let (reliable, _) = reliable_and_best_effort(&b);
    assert_eq!(
        told(&b),
        [Told::Reflect(instance, values([(flavor, "cola")]), reliable, String::new())],
        "only what is still in scope is reflected"
    );
    // Subscribed again: in scope again, and told.
    b.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::InScope(instance, set([cups]))]);
    // The whole class: implicit too. The instance stays known.
    unsubscribe_class(&b, SODA);
    assert_eq!(told(&b), []);
    assert_eq!(known_class(&b, instance), soda);
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&b), [Told::InScope(instance, set([flavor]))]);
}

#[test]
fn the_switch_decides_whether_changes_are_told_and_nothing_is_told_later() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    assert!(!switch(&b), "the Restaurant FOM leaves the switch disabled");
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(instance, soda)], "disabled: no scope advisory");

    // Enabling the switch does not bring what was not told (10.1.2.1).
    scope_advisory(&b, true);
    assert!(switch(&b));
    assert_eq!(told(&b), []);
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&b), [Told::InScope(instance, set([flavor]))]);

    scope_advisory(&b, false);
    unpublish(&a, SODA, &["Flavor"]);
    assert_eq!(told(&b), [], "disabled again");
    scope_advisory(&b, true);
    assert_eq!(told(&b), []);
    // NumberCups came into scope while the switch was disabled; that it goes out of scope is told.
    unpublish(&a, SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([cups]))]);
    // The switch is per federate.
    assert!(!switch(&a));
}

#[test]
fn scope_follows_the_known_class_of_each_federate() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    scope_advisory(&b, true);
    scope_advisory(&c, true);
    let drink = b.subscribe(DRINK, &["NumberCups"]);
    c.subscribe(SODA, &["Flavor"]);
    let instance = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(instance, drink), Told::InScope(instance, set([cups]))]);
    assert_eq!(told(&c), [Told::Discover(instance, soda), Told::InScope(instance, set([flavor]))]);

    // b subscribes Flavor at Soda, but knows the instance as a Drink: Flavor is not in scope for it.
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&b), []);
    assert_eq!(told(&c), [], "the subscriptions of b are nothing to c");
    a.update(instance, &[(cups, "2"), (flavor, "cola")], "t");
    let (reliable, _) = reliable_and_best_effort(&a);
    assert_eq!(told(&b), [Told::Reflect(instance, values([(cups, "2")]), reliable, "t".into())]);
    assert_eq!(told(&c), [Told::Reflect(instance, values([(flavor, "cola")]), reliable, "t".into())]);

    // The owner divests everything when it resigns: out of scope for both, each with its attributes.
    a.resign(ResignAction::UnconditionallyDivestAttributes);
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([cups]))]);
    assert_eq!(told(&c), [Told::OutOfScope(instance, set([flavor]))]);
}

#[test]
fn a_lost_owner_takes_its_attributes_out_of_scope() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    scope_advisory(&b, true);
    b.subscribe(SODA, &["NumberCups"]);
    c.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    told(&b);
    told(&c);
    // With the automatic resign directive No Action the attributes of the lost federate become unowned
    // (4.1.6). (The Restaurant FOM leaves the directive at its default, CancelThenDeleteThenDivest.)
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: ResignAction::NoAction as i32 });
    a.lose("cable cut");
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([cups]))]);
    assert_eq!(told(&c), [], "c has the switch disabled");
    // A subscriber that resigns changes nothing for the other one.
    c.resign(ResignAction::NoAction);
    assert_eq!(told(&b), []);
}

#[test]
fn a_deleted_instance_is_removed_without_scope_advisory() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b], _, cups, flavor) = owner_and_advised(&rti);
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let first = a.register(SODA);
    let second = a.register(SODA);
    told(&b);
    a.delete(first, "gone");
    assert_eq!(told(&b), [Told::Remove(first)], "b does not know the instance any more (6.20.3 c)");
    // Resigning with Delete Objects: the same for the other instance.
    a.resign(ResignAction::DeleteObjects);
    assert_eq!(told(&b), [Told::Remove(second)]);
    let _ = (cups, flavor);
}

#[test]
fn three_federates_see_scope_changes_of_several_instances() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    for federate in [&a, &b, &c] {
        scope_advisory(federate, true);
    }
    // a and b each own an instance; c subscribes NumberCups, a subscribes Flavor.
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    b.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let of_a = a.register(SODA);
    let of_b = b.register(SODA);
    c.subscribe(SODA, &["NumberCups"]);
    assert_eq!(
        told(&c),
        [
            Told::Discover(of_a, soda),
            Told::Discover(of_b, soda),
            Told::InScope(of_a, set([cups])),
            Told::InScope(of_b, set([cups])),
        ],
        "the discoveries first, then one advisory per instance"
    );
    a.subscribe(SODA, &["Flavor"]);
    let scope = |federate: &TestFederate| -> Vec<Told> {
        told(federate)
            .into_iter()
            .filter(|t| matches!(t, Told::Discover(..) | Told::InScope(..) | Told::OutOfScope(..)))
            .collect()
    };
    assert_eq!(scope(&a), [Told::Discover(of_b, soda), Told::InScope(of_b, set([flavor]))], "not its own");
    assert_eq!(scope(&b), []);

    // b gives up NumberCups: out of scope for c; Flavor of the same instance stays in scope for a.
    unpublish(&b, SODA, &["NumberCups"]);
    assert_eq!(scope(&c), [Told::OutOfScope(of_b, set([cups]))]);
    assert_eq!(scope(&a), []);
    unpublish(&b, SODA, &["Flavor"]);
    assert_eq!(scope(&a), [Told::OutOfScope(of_b, set([flavor]))]);
    assert_eq!(scope(&c), []);
}
