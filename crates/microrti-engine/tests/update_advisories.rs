//! Update relevance: Turn Updates On For Object Instance † (6.23) and Turn Updates Off For Object
//! Instance † (6.24), governed by the Attribute Relevance Advisory Switch (10.36, 10.37), with the
//! maximum subscribed update rate, and update rate reduction (6.1.13).

use crate::common;
use crate::om;

use common::*;
use om::*;

/// `A` publishes Soda with both attributes and owns one instance; nobody subscribes yet.
fn owner(rti: &TestRti) -> ([TestFederate; 4], ObjectInstanceHandle, AttributeHandle, AttributeHandle) {
    let [a, b, c, d] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    let instance = a.register(SODA);
    assert_eq!(told(&a), [], "nobody is interested yet");
    ([a, b, c, d], instance, cups, flavor)
}

fn provide(instance: ObjectInstanceHandle, attributes: BTreeSet<AttributeHandle>) -> Told {
    Told::Provide(instance, attributes, String::new())
}

#[test]
fn updates_turn_on_with_the_first_active_subscriber_and_off_with_the_last() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b, c, _], instance, cups, flavor) = owner(&rti);
    assert!(a.call_ok(proto::GetAttributeRelevanceAdvisorySwitchRequest {}).result);

    b.subscribe(SODA, &["NumberCups"]);
    // The Restaurant FOM also enables auto provide: the owner is asked for what came into scope.
    assert_eq!(told(&a), [Told::On(instance, set([cups]), None), provide(instance, set([cups]))]);
    c.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&a), [provide(instance, set([cups]))], "still on; in scope for one more federate");

    unsubscribe_class(&b, SODA);
    assert_eq!(told(&a), [], "c is still interested");
    unsubscribe(&c, SODA, &["NumberCups"]);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    // One callback with all attributes concerned.
    c.subscribe(SODA, &["NumberCups", "Flavor"]);
    assert_eq!(
        told(&a),
        [Told::On(instance, set([cups, flavor]), None), provide(instance, set([cups, flavor]))]
    );
    unsubscribe(&c, SODA, &["Flavor"]);
    assert_eq!(told(&a), [Told::Off(instance, set([flavor]))]);
    // The subscribers are told nothing of all this.
    assert_eq!(told(&b).into_iter().filter(|t| !matches!(t, Told::Discover(..))).collect::<Vec<_>>(), []);
}

#[test]
fn a_subscriber_that_leaves_turns_the_updates_off() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b, c, d], instance, cups, flavor) = owner(&rti);
    b.subscribe(SODA, &["NumberCups"]);
    c.subscribe(SODA, &["Flavor"]);
    d.subscribe(SODA, &["NumberCups", "Flavor"]);
    told(&a);
    // d resigns: b and c are still interested in one attribute each.
    d.resign(proto::ResignAction::NoAction);
    nothing(&a);
    b.resign(proto::ResignAction::NoAction);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    // A lost federate is resigned by the RTI (4.1.6), with the same effect.
    c.lose("cable cut");
    assert_eq!(told(&a), [Told::Off(instance, set([flavor]))]);
    // A deleted instance needs no advice: its former owner does not know it any more (6.24.3 d).
    let e = rti.join("F", "E");
    e.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&a), [Told::On(instance, set([cups]), None), provide(instance, set([cups]))]);
    a.delete(instance, "");
    nothing(&a);
    assert_eq!(told(&e), [Told::Discover(instance, e.object_class(SODA)), Told::Remove(instance)]);
}

#[test]
fn a_passive_subscription_does_not_turn_updates_on() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b, ..], instance, cups, _) = owner(&rti);
    subscribe_with(&b, SODA, &["NumberCups"], false, None);
    assert_eq!(told(&a), [provide(instance, set([cups]))], "in scope, but not actively subscribed");
    let discovery: Vec<Told> = told(&b);
    assert_eq!(discovery, [Told::Discover(instance, b.object_class(SODA))]);
    // The same subscription made active, and passive again (5.8).
    subscribe_with(&b, SODA, &["NumberCups"], true, None);
    assert_eq!(told(&a), [Told::On(instance, set([cups]), None)]);
    subscribe_with(&b, SODA, &["NumberCups"], false, None);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    // A passive subscriber still reflects.
    a.update(instance, &[(cups, "3")], "");
    let (reliable, _) = reliable_and_best_effort(&b);
    assert_eq!(told(&b), [Told::Reflect(instance, values([(cups, "3")]), reliable, String::new())]);
}

#[test]
fn the_switch_of_the_owner_decides_whether_it_is_told() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b, c, _], instance, cups, flavor) = owner(&rti);
    relevance_advisory(&a, false);
    b.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&a), [provide(instance, set([cups]))], "auto provide does not depend on the switch");
    // Enabling the switch does not bring what was not told (10.1.2.1).
    relevance_advisory(&a, true);
    assert_eq!(told(&a), []);
    // The next changes are told: off without ever having been told on, and on for another attribute.
    c.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&a), [Told::On(instance, set([flavor]), None), provide(instance, set([flavor]))]);
    unsubscribe_class(&b, SODA);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    relevance_advisory(&a, false);
    unsubscribe_class(&c, SODA);
    assert_eq!(told(&a), []);
}

#[test]
fn the_maximum_subscribed_update_rate_is_reported_and_followed() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let ([a, b, c, d], instance, cups, _) = owner(&rti);
    let on = |rate: Option<&str>| Told::On(instance, set([cups]), rate.map(str::to_owned));
    let asked = provide(instance, set([cups]));
    subscribe_with(&b, SODA, &["NumberCups"], true, Some("Low"));
    assert_eq!(told(&a), [on(Some("Low")), asked.clone()]);
    subscribe_with(&c, SODA, &["NumberCups"], true, Some("High"));
    assert_eq!(told(&a), [on(Some("High")), asked.clone()], "the maximum changed");
    // A passive subscription does not count, whatever its rate.
    subscribe_with(&d, SODA, &["NumberCups"], false, None);
    assert_eq!(told(&a), std::slice::from_ref(&asked));
    // An active subscription with the default rate: no designator any more.
    subscribe_with(&d, SODA, &["NumberCups"], true, None);
    assert_eq!(told(&a), [on(None)]);
    unsubscribe_class(&d, SODA);
    assert_eq!(told(&a), [on(Some("High"))]);
    subscribe_with(&c, SODA, &["NumberCups"], true, Some("Medium"));
    assert_eq!(told(&a), [on(Some("Medium"))]);
    unsubscribe_class(&c, SODA);
    assert_eq!(told(&a), [on(Some("Low"))]);
    unsubscribe_class(&b, SODA);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);

    // The owner reads the rates with the support services (10.11).
    let rate = |name: &str| {
        a.call_ok(proto::GetUpdateRateValueRequest { update_rate_designator: name.into() }).result
    };
    assert_eq!((rate("Low"), rate("Medium"), rate("High")), (0.2, 5.0, 30.0));
}

#[test]
fn without_the_known_class_switch_a_subscription_counts_without_discovery() {
    let _advisories = show_object_advisories();
    // The Restaurant FOM leaves the Advisories Use Known Class Switch disabled (6.1.5).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    assert!(!a.call_ok(proto::GetAdvisoriesUseKnownClassSwitchRequest {}).result);
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    let instance = a.register(SODA);
    // b subscribes Flavor at Soda, which nobody owns, and NumberCups at Drink: its candidate discovery
    // class is Soda, where it subscribes nothing that is owned, so it does not discover the instance.
    b.subscribe(SODA, &["Flavor"]);
    assert_eq!(told(&a), []);
    b.subscribe(DRINK, &["NumberCups"]);
    assert_eq!(told(&b), [], "no discovery");
    assert_eq!(told(&a), [Told::On(instance, set([cups]), None)], "relevant by subscription; not in scope");
    a.update(instance, &[(cups, "1")], "");
    assert_eq!(told(&b), [], "and not reflected");
    unsubscribe_class(&b, DRINK);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
}

#[test]
fn with_the_known_class_switch_only_what_is_in_scope_counts() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = vehicles(&rti, &[("Switches.xml", KNOWN_CLASS_SWITCHES_FOM)]);
    assert!(a.call_ok(proto::GetAdvisoriesUseKnownClassSwitchRequest {}).result);
    assert!(!a.call_ok(proto::GetAutoProvideSwitchRequest {}).result);
    let car = a.publish("Vehicle.Car", &["Position", "Doors"]);
    let (position, doors) = (a.attribute(car, "Position"), a.attribute(car, "Doors"));
    let instance = a.register("Vehicle.Car");

    let vehicle = b.subscribe("Vehicle", &["Position"]);
    assert_eq!(told(&b), [Told::Discover(instance, vehicle)]);
    assert_eq!(told(&a), [Told::On(instance, set([position]), None)], "no auto provide in this FOM");
    // b subscribes Doors at Car, but knows the instance as a Vehicle: Doors is not in scope for it.
    b.subscribe("Vehicle.Car", &["Doors"]);
    assert_eq!(told(&a), []);
    // After a local delete b discovers the instance as a Car, where it subscribes Doors only.
    b.call_ok(local_delete(instance));
    assert_eq!(told(&b), [Told::Discover(instance, car)]);
    assert_eq!(told(&a), [Told::Off(instance, set([position])), Told::On(instance, set([doors]), None)]);
}

#[test]
fn best_effort_updates_are_reduced_to_the_subscribed_rate() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let clock = Clock::start(&rti);
    let ([a, b, c, _], instance, cups, flavor) = owner(&rti);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    // b: NumberCups at 5 Hz ("Medium"), Flavor at the default rate. c: no reduction.
    subscribe_with(&b, SODA, &["NumberCups"], true, Some("Medium"));
    b.subscribe(SODA, &["Flavor"]);
    c.subscribe(SODA, &["NumberCups", "Flavor"]);
    told(&a);
    told(&b);
    told(&c);
    let rate = b.call_ok(proto::GetUpdateRateValueForAttributeRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(cups.to_proto()),
    });
    assert_eq!(rate.result, 5.0);
    let reflected =
        |federate: &TestFederate| -> Vec<(BTreeMap<AttributeHandle, String>, TransportationTypeHandle)> {
            told(federate)
                .into_iter()
                .map(|t| match t {
                    Told::Reflect(_, reflected, transportation, _) => (reflected, transportation),
                    other => panic!("expected a reflection, got {other:?}"),
                })
                .collect()
        };

    // Reliable transportation (the FDD of the Restaurant FOM): nothing is dropped (6.1.13 b).
    a.update(instance, &[(cups, "1")], "");
    a.update(instance, &[(cups, "2")], "");
    assert_eq!(reflected(&b), [(values([(cups, "1")]), reliable), (values([(cups, "2")]), reliable)]);
    assert_eq!(reflected(&c).len(), 2);

    // The owner changes NumberCups to best effort: the reduction applies from the next update on.
    a.call_ok(proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([cups])),
        transportation_type: Some(best_effort.to_proto()),
    });
    let _: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    a.update(instance, &[(cups, "3")], "");
    assert_eq!(reflected(&b), [], "a value was delivered less than 200 ms ago");
    assert_eq!(reflected(&c), [(values([(cups, "3")]), best_effort)], "c has no reduction");
    clock.at(&rti, 199);
    a.update(instance, &[(cups, "4")], "");
    assert_eq!(reflected(&b), [], "1 ms too early");
    clock.at(&rti, 200);
    a.update(instance, &[(cups, "5")], "");
    assert_eq!(reflected(&b), [(values([(cups, "5")]), best_effort)], "1 / rate after the last delivery");
    a.update(instance, &[(cups, "6")], "");
    assert_eq!(reflected(&b), []);

    // Two passels: the reliable one arrives, the best-effort one is dropped for b.
    clock.at(&rti, 300);
    a.update(instance, &[(cups, "7"), (flavor, "cola")], "");
    assert_eq!(reflected(&b), [(values([(flavor, "cola")]), reliable)]);
    assert_eq!(reflected(&c).len(), 5, "everything since the change, in two passels for the last update");
    // One best-effort passel with both attributes: b gets what is left of it, then all of it.
    a.call_ok(proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([flavor])),
        transportation_type: Some(best_effort.to_proto()),
    });
    a.update(instance, &[(cups, "8"), (flavor, "lime")], "");
    assert_eq!(reflected(&b), [(values([(flavor, "lime")]), best_effort)]);
    clock.at(&rti, 400);
    a.update(instance, &[(cups, "9"), (flavor, "mint")], "");
    assert_eq!(reflected(&b), [(values([(cups, "9"), (flavor, "mint")]), best_effort)]);
    assert_eq!(
        reflected(&c),
        [
            (values([(cups, "8"), (flavor, "lime")]), best_effort),
            (values([(cups, "9"), (flavor, "mint")]), best_effort)
        ]
    );

    // Back to the default rate: no reduction any more.
    b.subscribe(SODA, &["NumberCups"]);
    a.update(instance, &[(cups, "10")], "");
    a.update(instance, &[(cups, "11")], "");
    assert_eq!(reflected(&b).len(), 2);
}

#[test]
fn a_restore_brings_the_saved_advisory_state_back_and_keeps_the_wall_clock() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let clock = Clock::start(&rti);
    let [a, b] = rti.restaurant("F");
    scope_advisory(&b, true);
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    let instance = a.register(SODA);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let change = |transportation: TransportationTypeHandle| {
        a.call_ok(proto::RequestAttributeTransportationTypeChangeRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(handles([cups])),
            transportation_type: Some(transportation.to_proto()),
        });
        let _: proto::ConfirmAttributeTransportationTypeChange = a.expect();
    };
    let reflected = |value: &str, transportation| {
        [Told::Reflect(instance, values([(cups, value)]), transportation, String::new())]
    };

    // Saved: b subscribes NumberCups at 5 Hz, it is in scope for b, its updates are on for a, a sends
    // it best effort, and b got a value 500 ms before the save.
    subscribe_with(&b, SODA, &["NumberCups"], true, Some("Medium"));
    assert_eq!(told(&b), [Told::Discover(instance, soda), Told::InScope(instance, set([cups]))]);
    assert_eq!(
        told(&a),
        [
            Told::On(instance, set([cups]), Some("Medium".into())),
            Told::Provide(instance, set([cups]), String::new())
        ]
    );
    change(best_effort);
    a.update(instance, &[(cups, "1")], "");
    assert_eq!(told(&b), reflected("1", best_effort));
    clock.at(&rti, 500);
    save_federation(&[&a, &b], "S");

    // After the save everything changes, and b gets one more value at 1000 ms.
    clock.at(&rti, 1000);
    a.update(instance, &[(cups, "2")], "");
    assert_eq!(told(&b), reflected("2", best_effort));
    change(reliable);
    unsubscribe_class(&b, SODA);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    a.update(instance, &[(cups, "3")], "");
    nothing(&b);

    restore_federation(&[&a, &b], "S");
    // The subscription, scope and update relevance are the saved ones: nobody is told anything now,
    // nor when b makes the subscription it has in the restored state once more.
    nothing(&a);
    nothing(&b);
    subscribe_with(&b, SODA, &["NumberCups"], true, Some("Medium"));
    nothing(&a);
    nothing(&b);
    // The transportation type is the saved one. The wall clock is not: b got a value 100 ms ago, at
    // 1000 ms, which the restore does not undo, so the next best-effort value is 100 ms too early (the
    // saved record, a value 500 ms before the save, would let it through).
    clock.at(&rti, 1100);
    a.update(instance, &[(cups, "4")], "");
    nothing(&b);
    clock.at(&rti, 1200);
    a.update(instance, &[(cups, "5")], "");
    assert_eq!(told(&b), reflected("5", best_effort));
    // What is in scope and on after the restore ends as usual.
    unsubscribe_class(&b, SODA);
    assert_eq!(told(&a), [Told::Off(instance, set([cups]))]);
    unpublish(&a, SODA, &["NumberCups"]);
    nothing(&b);
}
