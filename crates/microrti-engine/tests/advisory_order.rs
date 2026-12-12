//! The advisories of declaration management (5.14 to 5.17) and of object management (6.19, 6.20, 6.23,
//! 6.24, auto provide) together: every service tells each federate each change once, and in the order
//! the README of the crate states: discoveries, scope, update relevance, auto provide, then registration
//! and interaction relevance.

use crate::common;
use crate::om;

use common::*;
use om::*;
use proto::ResignAction;

fn provide(instance: ObjectInstanceHandle, attribute: AttributeHandle) -> Told {
    Told::Provide(instance, set([attribute]), String::new())
}

#[test]
fn every_declaration_and_object_service_tells_both_families_once_and_in_order() {
    let _classes = show_advisories();
    let _instances = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    scope_advisory(&b, true);

    // Publish (5.2, 5.4) and register (6.8) while nobody subscribes: nothing to tell.
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let cups = a.attribute(soda, "NumberCups");
    let seated = a.publish_interaction(SEATED);
    let first = a.register(SODA);
    nothing(&a);
    nothing(&b);

    // Subscribe (5.8): the discovery and what it brings into scope for the subscriber; update
    // relevance, auto provide and then the registration advisory for the owner.
    b.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::Discover(first, soda), Told::InScope(first, set([cups]))]);
    assert_eq!(
        told(&a),
        [Told::On(first, set([cups]), None), provide(first, cups), Told::StartRegistration(soda)]
    );
    // Subscribe Interaction Class (5.10): nothing about object instances.
    b.subscribe_interaction(SEATED);
    assert_eq!(told(&a), [Told::InteractionsOn(seated)]);
    nothing(&b);

    // Join (4.11): a federate that joins declares nothing, so nothing changes for anybody.
    let c = rti.join("F", "C");
    for federate in [&a, &b, &c] {
        nothing(federate);
    }

    // Register (6.8): a discovery without a change of the declarations.
    let second = a.register(SODA);
    assert_eq!(told(&b), [Told::Discover(second, soda), Told::InScope(second, set([cups]))]);
    assert_eq!(told(&a), [Told::On(second, set([cups]), None), provide(second, cups)]);

    // Unsubscribe (5.9): update relevance of every instance, then registration. The federate that
    // unsubscribes is not told what it took out of scope itself.
    unsubscribe(&b, SODA, &["NumberCups"]);
    assert_eq!(
        told(&a),
        [Told::Off(first, set([cups])), Told::Off(second, set([cups])), Told::StopRegistration(soda)]
    );
    nothing(&b);
    // And back: no discovery this time, b knows the instances.
    b.subscribe(SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::InScope(first, set([cups])), Told::InScope(second, set([cups]))]);
    assert_eq!(
        told(&a),
        [
            Told::On(first, set([cups]), None),
            Told::On(second, set([cups]), None),
            provide(first, cups),
            provide(second, cups),
            Told::StartRegistration(soda)
        ]
    );

    // Local Delete Object Instance (6.18): the rediscovery with its scope advisory; auto provide for
    // the owner, for which neither update relevance nor registration changed.
    b.call_ok(local_delete(second));
    assert_eq!(told(&b), [Told::Discover(second, soda), Told::InScope(second, set([cups]))]);
    assert_eq!(told(&a), [provide(second, cups)]);

    // Delete Object Instance (6.16): the removal, and no advisory about an instance that is gone.
    a.delete(second, "");
    assert_eq!(told(&b), [Told::Remove(second)]);
    nothing(&a);

    // Unpublish (5.3): the attribute has no owner any more, which is out of scope for b; what a still
    // publishes of the class is nothing b subscribes, so registration stops being advised.
    unpublish(&a, SODA, &["NumberCups"]);
    assert_eq!(told(&b), [Told::OutOfScope(first, set([cups]))]);
    assert_eq!(told(&a), [Told::StopRegistration(soda)]);
    // Publish (5.2): registration is advised again; the instance attribute stays without owner.
    a.publish(SODA, &["NumberCups"]);
    assert_eq!(told(&a), [Told::StartRegistration(soda)]);
    nothing(&b);
    nothing(&c);
}

#[test]
fn a_federate_that_leaves_changes_both_families_for_the_others() {
    let _classes = show_advisories();
    let _instances = show_object_advisories();
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    let seated = a.publish_interaction(SEATED);
    let instance = a.register(SODA);
    let interested = [
        Told::On(instance, set([cups]), None),
        provide(instance, cups),
        Told::StartRegistration(soda),
        Told::InteractionsOn(seated),
    ];
    let gone =
        [Told::Off(instance, set([cups])), Told::StopRegistration(soda), Told::InteractionsOff(seated)];

    // Resign Federation Execution (4.12) of the only subscriber: update relevance, then registration,
    // then interaction relevance, each once.
    b.subscribe(SODA, &["NumberCups"]);
    b.subscribe_interaction(SEATED);
    assert_eq!(told(&a), interested);
    assert_eq!(told(&b), [Told::Discover(instance, soda)]);
    b.resign(ResignAction::NoAction);
    assert_eq!(told(&a), gone);
    nothing(&c);

    // A lost federate is resigned by the RTI (4.1.6), with the same effect.
    c.subscribe(SODA, &["NumberCups"]);
    c.subscribe_interaction(SEATED);
    assert_eq!(told(&a), interested);
    assert_eq!(told(&c), [Told::Discover(instance, soda)]);
    c.lose("cable cut");
    assert_eq!(told(&a), gone);
}

#[test]
fn every_ddm_service_tells_both_families_once_and_in_order() {
    let _classes = show_advisories();
    let _instances = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = ddm_federation(&rti, &[("Switches.xml", ALL_ADVISORIES_FOM)]);
    let track = a.publish("Track", &["Position"]);
    let position = a.attribute(track, "Position");
    let event = a.publish_interaction("Event");
    let in_scope = |instance| Told::InScope(instance, set([position]));
    let out_of_scope = |instance| Told::OutOfScope(instance, set([position]));
    let on = |instance| Told::On(instance, set([position]), None);
    let off = |instance| Told::Off(instance, set([position]));

    // Register Object Instance With Regions (9.5) while nobody subscribes: nothing to tell.
    let update = new_region(&a, &[("X", 0, 10)]);
    let first = register_regions(&a, track, &[position], &[update]);
    nothing(&a);
    nothing(&b);

    // Subscribe Object Class Attributes With Regions (9.8) with a region that overlaps: like 5.8, the
    // discovery and the scope for the subscriber; update relevance, auto provide, then registration
    // for the owner.
    let wanted = new_region(&b, &[("X", 5, 15)]);
    subscribe_regions(&b, track, &[position], &[wanted], true, None);
    assert_eq!(told(&b), [Told::Discover(first, track), in_scope(first)]);
    assert_eq!(told(&a), [on(first), provide(first, position), Told::StartRegistration(track)]);
    // Register Object Instance With Regions (9.5): a discovery without a change of the declarations.
    let second = register_regions(&a, track, &[position], &[update]);
    assert_eq!(told(&b), [Told::Discover(second, track), in_scope(second)]);
    assert_eq!(told(&a), [on(second), provide(second, position)]);

    // Request Attribute Value Update With Regions (9.13): one request per instance, nothing else.
    b.call_ok(proto::RequestAttributeValueUpdateWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: region_pairs(&[position], &[wanted]),
        user_supplied_tag: bytes("again"),
    });
    let again = |instance| Told::Provide(instance, set([position]), "again".into());
    assert_eq!(told(&a), [again(first), again(second)]);
    nothing(&b);

    // Commit Region Modifications (9.3) of a subscription region: one evaluation for the federate,
    // which covers every instance; registration depends on no range bound.
    move_region(&b, wanted, &[("X", 50, 60)]);
    assert_eq!(told(&b), [out_of_scope(first), out_of_scope(second)]);
    assert_eq!(told(&a), [off(first), off(second)]);
    // Commit Region Modifications of an update region: one evaluation per instance that uses it.
    move_region(&a, update, &[("X", 55, 56)]);
    assert_eq!(told(&b), [in_scope(first), in_scope(second)]);
    assert_eq!(told(&a), [on(first), provide(first, position), on(second), provide(second, position)]);
    move_region(&b, wanted, &[("X", 80, 90)]);
    assert_eq!(told(&b), [out_of_scope(first), out_of_scope(second)]);
    assert_eq!(told(&a), [off(first), off(second)]);

    // Associate / Unassociate Regions For Updates (9.6, 9.7): one evaluation for the instance.
    let more = new_region(&a, &[("X", 85, 86)]);
    associate(&a, first, &[position], &[more]);
    assert_eq!(told(&b), [in_scope(first)]);
    assert_eq!(told(&a), [on(first), provide(first, position)]);
    unassociate(&a, first, &[position], &[more]);
    assert_eq!(told(&b), [out_of_scope(first)]);
    assert_eq!(told(&a), [off(first)]);
    // Delete Region (9.4) only takes a region nothing uses: nothing can change.
    a.call_ok(proto::DeleteRegionRequest { region: Some(more.to_proto()) });
    nothing(&a);
    nothing(&b);

    // Unsubscribe Object Class Attributes With Regions (9.9) of the last region: update relevance of
    // every instance, then registration; the federate is not told what it took out of scope itself.
    move_region(&b, wanted, &[("X", 50, 60)]);
    assert_eq!(told(&b), [in_scope(first), in_scope(second)]);
    assert_eq!(told(&a), [on(first), on(second), provide(first, position), provide(second, position)]);
    unsubscribe_regions(&b, track, &[position], &[wanted]);
    assert_eq!(told(&a), [off(first), off(second), Told::StopRegistration(track)]);
    nothing(&b);

    // Subscribe / Unsubscribe Interaction Class With Regions (9.10, 9.11): nothing about instances.
    let regions: Option<proto::RegionHandleSet> = Some(convert::encode_handle_set([wanted]));
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: regions.clone(),
    });
    assert_eq!(told(&a), [Told::InteractionsOn(event)]);
    b.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        regions,
    });
    assert_eq!(told(&a), [Told::InteractionsOff(event)]);
    nothing(&b);

    // Resign Federation Execution (4.12) of a federate that subscribes with regions: like without.
    subscribe_regions(&b, track, &[position], &[wanted], true, None);
    assert_eq!(told(&b), [in_scope(first), in_scope(second)]);
    assert_eq!(
        told(&a),
        [
            on(first),
            on(second),
            provide(first, position),
            provide(second, position),
            Told::StartRegistration(track)
        ]
    );
    b.resign(ResignAction::NoAction);
    assert_eq!(told(&a), [off(first), off(second), Told::StopRegistration(track)]);
}

#[test]
fn the_harness_hides_each_family_of_advisories_unless_the_test_asks_for_it() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    let instance = a.register(SODA);
    let subscribe = || {
        unsubscribe_class(&b, SODA);
        a.callbacks();
        b.subscribe(SODA, &["NumberCups"]);
    };
    // No guard: neither family.
    b.subscribe(SODA, &["NumberCups"]);
    nothing(&a);
    {
        let _classes = show_advisories();
        subscribe();
        assert_eq!(told(&a), [Told::StartRegistration(soda)]);
    }
    {
        let instances = show_object_advisories();
        subscribe();
        assert_eq!(told(&a), [Told::On(instance, set([cups]), None), provide(instance, cups)]);
        // A Provide Attribute Value Update † a federate asked for with a tag is no advisory.
        drop(instances);
        let request = proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(handles([cups])),
            user_supplied_tag: bytes("please"),
        };
        b.call_ok(request);
        assert_eq!(told(&a), [Told::Provide(instance, set([cups]), "please".into())]);
    }
    // The guards are gone: hidden again, and nothing is left behind.
    subscribe();
    nothing(&a);
    assert_eq!(told(&b), [Told::Discover(instance, soda)]);
}
