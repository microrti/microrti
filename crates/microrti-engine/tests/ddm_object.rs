//! Object management with regions (clause 6 with 9.1, 9.3, 9.5 to 9.9, 9.12, 9.13): attribute scope
//! (6.19, 6.20) and update relevance (6.23, 6.24) follow the overlap of update and subscription regions,
//! Request Attribute Value Update With Regions and auto provide ask the owners through the one Provide
//! Attribute Value Update † machinery, update rate reduction and the transportation types apply to
//! what is routed through regions, Local Delete Object Instance rediscovers by regions, and a federation
//! restore brings the state established through regions back.

use crate::common;
use crate::om;

use common::*;
use om::*;
use proto::ResignAction;

/// A FOM module that only has a switches table: every federate starts with the Attribute Scope and the
/// Attribute Relevance Advisory Switch enabled. Auto provide stays disabled.
const ADVISORIES_FOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <switches>
    <attributeScopeAdvisory isEnabled="true"/>
    <attributeRelevanceAdvisory isEnabled="true"/>
  </switches>
</objectModel>
"#;

const TRACK: &str = "Track";
const FAR: Ranges<'static> = &[("X", 80, 90)];

/// Get Update Rate Value For Attribute (10.12).
#[track_caller]
fn rate(federate: &TestFederate, instance: ObjectInstanceHandle, attribute: AttributeHandle) -> f64 {
    let request = proto::GetUpdateRateValueForAttributeRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    };
    federate.call_ok(request).result
}

#[test]
fn a_commit_that_makes_regions_overlap_brings_attributes_into_scope_and_back_out() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = ddm_federation(&rti, &[("Switches.xml", ADVISORIES_FOM)]);
    let track = a.publish(TRACK, &["Position", "Speed"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let (reliable, _) = reliable_and_best_effort(&a);
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position, speed], &[update]);
    let in_scope = [Told::InScope(instance, set([position]))];
    let out_of_scope = [Told::OutOfScope(instance, set([position]))];
    let on = [Told::On(instance, set([position]), None)];
    let off = [Told::Off(instance, set([position]))];

    // Subscribed with a region that does not overlap: the instance is not even discovered.
    let wanted = new_region(&b, &[("X", 50, 60)]);
    subscribe_regions(&b, track, &[position], &[wanted], true, None);
    nothing(&a);
    nothing(&b);

    // The subscriber commits bounds that overlap: discovery, scope, and update relevance for the owner.
    // Speed is not subscribed and never comes into scope.
    move_region(&b, wanted, &[("X", 5, 15)]);
    assert_eq!(told(&b), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), on);
    a.update(instance, &[(position, "p1"), (speed, "s1")], "");
    assert_eq!(told(&b), [Told::Reflect(instance, values([(position, "p1")]), reliable, String::new())]);

    // The owner commits bounds that do not overlap any more: out of scope, updates off, and no value.
    move_region(&a, update, FAR);
    assert_eq!(told(&b), out_of_scope);
    assert_eq!(told(&a), off);
    a.update(instance, &[(position, "p2")], "");
    nothing(&b);
    // And back: b knows the instance, so there is no second discovery.
    move_region(&a, update, &[("X", 0, 10)]);
    assert_eq!(told(&b), in_scope);
    assert_eq!(told(&a), on);

    // The subscriber is told as well when its own commit ends the overlap: it cannot know (10.1.2.1).
    move_region(&b, wanted, &[("X", 50, 60)]);
    assert_eq!(told(&b), out_of_scope);
    assert_eq!(told(&a), off);
    // Committing the same bounds again changes nothing.
    move_region(&b, wanted, &[("X", 50, 60)]);
    nothing(&a);
    nothing(&b);

    // With the switch disabled the change is not told and not kept for later (10.1.2.1).
    scope_advisory(&b, false);
    move_region(&b, wanted, &[("X", 5, 15)]);
    nothing(&b);
    assert_eq!(told(&a), on);
    scope_advisory(&b, true);
    nothing(&b);

    // Unsubscribing the last region is an implicit out-of-scope situation: only the owner is told.
    unsubscribe_regions(&b, track, &[position], &[wanted]);
    nothing(&b);
    assert_eq!(told(&a), off);
}

#[test]
fn only_active_regions_that_overlap_turn_the_updates_on_and_their_rate_is_reported() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = ddm_federation(&rti, &[("Switches.xml", ADVISORIES_FOM)]);
    let track = a.publish(TRACK, &["Position"]);
    let position = a.attribute(track, "Position");
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position], &[update]);
    let in_scope = [Told::InScope(instance, set([position]))];
    let out_of_scope = [Told::OutOfScope(instance, set([position]))];
    let on = |rate: Option<&str>| [Told::On(instance, set([position]), rate.map(str::to_owned))];
    let off = [Told::Off(instance, set([position]))];

    // b: a passive region that overlaps. In scope for b; the owner is not asked for updates (9.8).
    let passive = new_region(&b, &[("X", 0, 5)]);
    subscribe_regions(&b, track, &[position], &[passive], false, None);
    assert_eq!(told(&b), [Told::Discover(instance, track), in_scope[0].clone()]);
    nothing(&a);
    // c: an active region with an update rate that does not overlap: nothing either.
    let active = new_region(&c, &[("X", 20, 30)]);
    subscribe_regions(&c, track, &[position], &[active], true, Some("Slow"));
    nothing(&a);
    nothing(&c);

    // c commits bounds that overlap: the updates are on, at the rate of the only active subscription.
    move_region(&c, active, &[("X", 5, 30)]);
    assert_eq!(told(&c), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), on(Some("Slow")));
    nothing(&b);

    // b adds an active region that overlaps, with the default rate: the maximum is the default now.
    let second = new_region(&b, &[("X", 8, 9)]);
    subscribe_regions(&b, track, &[position], &[second], true, None);
    assert_eq!(told(&a), on(None));
    nothing(&b);
    // Its bounds stop overlapping: b is still in scope through the passive region, which does not count
    // for the owner, so the maximum is the rate of c again.
    move_region(&b, second, &[("X", 50, 60)]);
    assert_eq!(told(&a), on(Some("Slow")));
    nothing(&b);
    nothing(&c);

    // The owner commits bounds only the passive region overlaps: out of scope for c, updates off.
    move_region(&a, update, &[("X", 0, 3)]);
    assert_eq!(told(&c), out_of_scope);
    assert_eq!(told(&a), off);
    nothing(&b);

    // Associate Regions For Updates (9.6) adds a region that c overlaps; Unassociate (9.7) takes it away.
    let more = new_region(&a, &[("X", 10, 20)]);
    associate(&a, instance, &[position], &[more]);
    assert_eq!(told(&c), in_scope);
    assert_eq!(told(&a), on(Some("Slow")));
    unassociate(&a, instance, &[position], &[more]);
    assert_eq!(told(&c), out_of_scope);
    assert_eq!(told(&a), off);
    nothing(&b);

    // A federate that resigns takes its subscriptions with regions along.
    associate(&a, instance, &[position], &[more]);
    assert_eq!(told(&c), in_scope);
    assert_eq!(told(&a), on(Some("Slow")));
    c.resign(ResignAction::NoAction);
    assert_eq!(told(&a), off);
    nothing(&b);
}

#[test]
fn a_request_with_regions_asks_each_owner_once_per_instance_whose_regions_overlap() {
    let rti = TestRti::new();
    let [a, b, c] = ddm_federation(&rti, &[]);
    let track = a.publish(TRACK, &["Position", "Speed"]);
    c.publish(TRACK, &["Position"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let low = new_region(&a, &[("X", 0, 10)]);
    let high = new_region(&a, &[("X", 50, 60)]);
    // first: both attributes in the low region. second: Position in the high region, Speed in the
    // default region. third: owned by c, which publishes Position only, so Speed has no owner.
    let first = register_regions(&a, track, &[position, speed], &[low]);
    let second = register_regions(&a, track, &[position], &[high]);
    let other = new_region(&c, &[("X", 5, 6)]);
    let third = register_regions(&c, track, &[position], &[other]);
    let request = |federate: &TestFederate, attributes: &[AttributeHandle], ranges: Ranges, tag: &str| {
        let region = new_region(federate, ranges);
        federate.call_ok(proto::RequestAttributeValueUpdateWithRegionsRequest {
            object_class: Some(track.to_proto()),
            attributes_and_regions: region_pairs(attributes, &[region]),
            user_supplied_tag: bytes(tag),
        });
    };
    let provide = |instance, attributes: BTreeSet<AttributeHandle>, tag: &str| {
        Told::Provide(instance, attributes, tag.to_owned())
    };

    // b neither subscribes nor knows any instance: the request goes by the regions alone (9.13).
    request(&b, &[position, speed], &[("X", 0, 20)], "now");
    assert_eq!(
        told(&a),
        [provide(first, set([position, speed]), "now"), provide(second, set([speed]), "now")]
    );
    assert_eq!(told(&c), [provide(third, set([position]), "now")]);
    nothing(&b);

    // A federate is not asked for what it owns itself (6.21).
    request(&c, &[position], &[("X", 0, 20)], "mine too");
    assert_eq!(told(&a), [provide(first, set([position]), "mine too")]);
    nothing(&c);
    request(&a, &[position, speed], &[("X", 0, 100)], "all");
    assert_eq!(told(&c), [provide(third, set([position]), "all")]);
    nothing(&a);

    // Regions that overlap no update region: only the default region of Speed of the second instance.
    request(&b, &[position, speed], &[("X", 90, 100)], "far");
    assert_eq!(told(&a), [provide(second, set([speed]), "far")]);
    nothing(&c);
    request(&b, &[position], &[("X", 90, 100)], "nobody");
    nothing(&a);
    nothing(&c);
}

#[test]
fn auto_provide_asks_the_owner_whenever_regions_bring_attributes_into_scope() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = ddm_federation(&rti, &[("Switches.xml", ALL_ADVISORIES_FOM)]);
    let track = a.publish(TRACK, &["Position"]);
    let position = a.attribute(track, "Position");
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position], &[update]);
    let in_scope = [Told::InScope(instance, set([position]))];
    let out_of_scope = [Told::OutOfScope(instance, set([position]))];
    let on = Told::On(instance, set([position]), None);
    let off = [Told::Off(instance, set([position]))];
    let provide = Told::Provide(instance, set([position]), String::new());

    let wanted = new_region(&b, &[("X", 50, 60)]);
    subscribe_regions(&b, track, &[position], &[wanted], true, None);
    nothing(&a);
    // The commit of the subscriber brings the attribute into scope: the RTI asks for its value.
    move_region(&b, wanted, &[("X", 5, 15)]);
    assert_eq!(told(&b), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), [on.clone(), provide.clone()]);
    // Out of scope and in again by a commit of the owner: asked again.
    move_region(&a, update, FAR);
    assert_eq!(told(&b), out_of_scope);
    assert_eq!(told(&a), off);
    move_region(&a, update, &[("X", 0, 10)]);
    assert_eq!(told(&b), in_scope);
    assert_eq!(told(&a), [on.clone(), provide.clone()]);

    // A second federate for which the attribute comes into scope: the updates are on already, and
    // the owner is asked once more, for the newcomer. A passive subscription is enough (6.1.9).
    let passive = new_region(&c, &[("X", 9, 10)]);
    subscribe_regions(&c, track, &[position], &[passive], false, None);
    assert_eq!(told(&c), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), std::slice::from_ref(&provide));
    nothing(&b);
    // Nothing comes into scope for anybody: nobody is asked.
    move_region(&c, passive, &[("X", 8, 10)]);
    nothing(&a);
}

#[test]
fn local_delete_rediscovers_by_the_regions() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = ddm_federation(&rti, &[("Switches.xml", ALL_ADVISORIES_FOM)]);
    let track = a.publish(TRACK, &["Position"]);
    let position = a.attribute(track, "Position");
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position], &[update]);
    let wanted = new_region(&b, &[("X", 5, 15)]);
    subscribe_regions(&b, track, &[position], &[wanted], true, None);
    let discovered = [Told::Discover(instance, track), Told::InScope(instance, set([position]))];
    let on = Told::On(instance, set([position]), None);
    let provide = Told::Provide(instance, set([position]), String::new());
    assert_eq!(told(&b), discovered);
    assert_eq!(told(&a), [on.clone(), provide.clone()]);

    // The regions overlap: the instance is discovered again at once (6.18), and what came into scope
    // again is asked for. Update relevance did not change for the owner.
    b.call_ok(local_delete(instance));
    assert_eq!(told(&b), discovered);
    assert_eq!(told(&a), std::slice::from_ref(&provide));

    // The regions do not overlap: the federate forgets the instance until they do again.
    move_region(&a, update, FAR);
    assert_eq!(told(&b), [Told::OutOfScope(instance, set([position]))]);
    assert_eq!(told(&a), [Told::Off(instance, set([position]))]);
    b.call_ok(local_delete(instance));
    nothing(&b);
    nothing(&a);
    b.expect_exception(
        proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    a.update(instance, &[(position, "unseen")], "");
    nothing(&b);
    move_region(&a, update, &[("X", 10, 20)]);
    assert_eq!(told(&b), discovered);
    assert_eq!(told(&a), [on, provide]);
    assert_eq!(known_class(&b, instance), track);
}

#[test]
fn update_rate_reduction_and_transportation_types_apply_to_updates_routed_by_regions() {
    let rti = TestRti::new();
    let clock = Clock::start(&rti);
    let [a, b, c] = ddm_federation(&rti, &[]);
    let track = a.publish(TRACK, &["Position", "Speed"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    // The FOM sends both attributes reliably; a sends Position best effort from now on (6.27).
    a.call_ok(proto::ChangeDefaultAttributeTransportationTypeRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(handles([position])),
        transportation_type: Some(best_effort.to_proto()),
    });
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position, speed], &[update]);
    // b: both attributes with regions at 0.5 Hz. c: both with regions at the default rate.
    let slow = new_region(&b, &[("X", 5, 15)]);
    subscribe_regions(&b, track, &[position, speed], &[slow], true, Some("Slow"));
    let all = new_region(&c, &[("X", 0, 100)]);
    subscribe_regions(&c, track, &[position, speed], &[all], true, None);
    let _: proto::DiscoverObjectInstance = one(&b);
    let _: proto::DiscoverObjectInstance = one(&c);
    assert_eq!((rate(&b, instance, position), rate(&c, instance, position)), (0.5, 0.0));
    let send = |n: u32| {
        let (p, s) = (format!("p{n}"), format!("s{n}"));
        a.update(instance, &[(position, p.as_str()), (speed, s.as_str())], "");
    };
    // One passel per transportation type (6.1.12), the reliable one first.
    let reflected = |n: u32, best_effort_too: bool| {
        let (p, s) = (format!("p{n}"), format!("s{n}"));
        let mut passels =
            vec![Told::Reflect(instance, values([(speed, s.as_str())]), reliable, String::new())];
        if best_effort_too {
            let passel =
                Told::Reflect(instance, values([(position, p.as_str())]), best_effort, String::new());
            passels.push(passel);
        }
        passels
    };

    // The first values reach everybody.
    send(1);
    assert_eq!(told(&b), reflected(1, true));
    assert_eq!(told(&c), reflected(1, true));
    // One second later, less than the two seconds of 0.5 Hz: the best-effort value is not delivered
    // to b, the reliable one is (6.1.13). c has no reduced rate.
    clock.at(&rti, 1000);
    send(2);
    assert_eq!(told(&b), reflected(2, false));
    assert_eq!(told(&c), reflected(2, true));
    clock.at(&rti, 2000);
    send(3);
    assert_eq!(told(&b), reflected(3, true));
    assert_eq!(told(&c), reflected(3, true));

    // The regions of b stop overlapping: no value, and no subscription in effect to report a rate for.
    move_region(&b, slow, FAR);
    clock.at(&rti, 5000);
    send(4);
    nothing(&b);
    assert_eq!(told(&c), reflected(4, true));
    assert_eq!(rate(&b, instance, position), 0.0);
    // They overlap again: reduced as before, counted from the last value b really got (at 2 s).
    move_region(&b, slow, &[("X", 5, 15)]);
    assert_eq!(rate(&b, instance, position), 0.5);
    send(5);
    assert_eq!(told(&b), reflected(5, true));
    clock.at(&rti, 5500);
    send(6);
    assert_eq!(told(&b), reflected(6, false));

    // A subscription without regions at the default rate next to it: no reduction any more (5.1.7).
    b.subscribe(TRACK, &["Position"]);
    assert_eq!(rate(&b, instance, position), 0.0);
    send(7);
    assert_eq!(told(&b), reflected(7, true));
    assert_eq!(told(&c).len(), 6, "c got both passels of the updates 5 to 7");
    // The owner changes the transportation type of the instance attribute (6.25): one passel.
    a.call_ok(proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([position])),
        transportation_type: Some(reliable.to_proto()),
    });
    let _: proto::ConfirmAttributeTransportationTypeChange = a.expect();
    send(8);
    let both = [Told::Reflect(instance, values([(position, "p8"), (speed, "s8")]), reliable, String::new())];
    assert_eq!(told(&b), both);
    assert_eq!(told(&c), both);
}

#[test]
fn an_interaction_sent_with_regions_has_the_transportation_type_of_its_sender() {
    let rti = TestRti::new();
    let [a, b, c] = ddm_federation(&rti, &[]);
    let event = a.publish_interaction("Event");
    c.publish_interaction("Event");
    let text = a.parameter(event, "Text");
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let wanted = new_region(&b, &[("X", 0, 10)]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: Some(convert::encode_handle_set([wanted])),
    });
    let send = |sender: &TestFederate, ranges: Ranges, value: &str| {
        let region = new_region(sender, ranges);
        sender.call_ok(proto::SendInteractionWithRegionsRequest {
            interaction_class: Some(event.to_proto()),
            parameter_values: Some(convert::encode_parameter_values([(text, bytes(value))])),
            regions: Some(convert::encode_handle_set([region])),
            user_supplied_tag: bytes("tag"),
        });
    };
    let received = |value: &str| {
        let interaction: proto::ReceiveInteraction = one(&b);
        assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, value.to_owned())]));
        (federate_of(&interaction.producing_federate), transportation_of(&interaction.transportation_type))
    };
    let (a_handle, c_handle) = (a.handle, c.handle);

    send(&a, &[("X", 5, 6)], "one");
    assert_eq!(received("one"), (a_handle, reliable));
    // Request Interaction Transportation Type Change (6.30) of a: its interactions only.
    a.call_ok(proto::RequestInteractionTransportationTypeChangeRequest {
        interaction_class: Some(event.to_proto()),
        transportation_type: Some(best_effort.to_proto()),
    });
    let _: proto::ConfirmInteractionTransportationTypeChange = a.expect();
    send(&a, &[("X", 5, 6)], "two");
    assert_eq!(received("two"), (a_handle, best_effort));
    send(&c, &[("X", 0, 1)], "three");
    assert_eq!(received("three"), (c_handle, reliable));
    // Regions that do not overlap the subscription: not received, whatever the transportation type.
    send(&a, &[("X", 50, 60)], "four");
    b.expect_no_callbacks();
}

#[test]
fn a_restore_brings_back_the_scope_and_the_update_relevance_established_through_regions() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = ddm_federation(&rti, &[("Switches.xml", ADVISORIES_FOM)]);
    let track = a.publish(TRACK, &["Position"]);
    let position = a.attribute(track, "Position");
    let update = new_region(&a, &[("X", 0, 10)]);
    let instance = register_regions(&a, track, &[position], &[update]);
    let in_scope = [Told::InScope(instance, set([position]))];
    let out_of_scope = [Told::OutOfScope(instance, set([position]))];
    let on = |rate: Option<&str>| [Told::On(instance, set([position]), rate.map(str::to_owned))];
    let off = [Told::Off(instance, set([position]))];

    // Saved: the regions of b overlap, at 0.5 Hz; the region of c does not, and c knows nothing.
    let wanted = new_region(&b, &[("X", 5, 15)]);
    subscribe_regions(&b, track, &[position], &[wanted], true, Some("Slow"));
    assert_eq!(told(&b), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), on(Some("Slow")));
    let outside = new_region(&c, &[("X", 40, 50)]);
    subscribe_regions(&c, track, &[position], &[outside], true, None);
    nothing(&c);
    save_federation(&[&a, &b, &c], "S");

    // After the save everything is turned around: b is out, c is in.
    move_region(&b, wanted, FAR);
    assert_eq!(told(&b), out_of_scope);
    assert_eq!(told(&a), off);
    move_region(&c, outside, &[("X", 0, 50)]);
    assert_eq!(told(&c), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), on(None));

    restore_federation(&[&a, &b, &c], "S");
    // Regions, known instances, scope and update relevance are the saved ones, and nobody is told
    // anything: not now, and not when the saved bounds are committed once more.
    for federate in [&a, &b, &c] {
        nothing(federate);
    }
    move_region(&b, wanted, &[("X", 5, 15)]);
    move_region(&c, outside, &[("X", 40, 50)]);
    for federate in [&a, &b, &c] {
        nothing(federate);
    }
    assert_eq!(rate(&b, instance, position), 0.5);
    c.expect_exception(
        proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    a.update(instance, &[(position, "p")], "");
    assert_eq!(told(&b).len(), 1, "b reflects again");
    nothing(&c);

    // From the restored state every change is told once, as if nothing had happened after the save.
    move_region(&c, outside, &[("X", 0, 50)]);
    assert_eq!(told(&c), [Told::Discover(instance, track), in_scope[0].clone()]);
    assert_eq!(told(&a), on(None));
    move_region(&b, wanted, FAR);
    assert_eq!(told(&b), out_of_scope);
    nothing(&a);
    move_region(&c, outside, &[("X", 40, 50)]);
    assert_eq!(told(&c), out_of_scope);
    assert_eq!(told(&a), off);
}
