//! Audit of clause 7 (ownership management), second part: the places where ownership meets the other
//! service groups. FOM modules that add attributes (7.1), deletions in timestamp order while a
//! negotiation is pending (6.16.4 c, 6.17.4), update region associations across a transfer (9.1.3.2),
//! resignation (4.12, 7.1), publication (7.1.1), the privilege to delete (7.1.3) and save / restore.

use crate::common;
use crate::om;

use common::*;

const SODA: &str = "Food.Drink.Soda";
const BOTH: &[&str] = &["NumberCups", "Flavor"];

macro_rules! req {
    ($ty:ident, $instance:expr, $field:ident = $attributes:expr) => {
        proto::$ty {
            object_instance: Some($instance.to_proto()),
            $field: Some(convert::encode_handle_set($attributes)),
        }
    };
    ($ty:ident, $instance:expr, $field:ident = $attributes:expr, $tag:expr) => {
        proto::$ty {
            object_instance: Some($instance.to_proto()),
            $field: Some(convert::encode_handle_set($attributes)),
            user_supplied_tag: bytes($tag),
        }
    };
}

fn hs<const N: usize>(attributes: [AttributeHandle; N]) -> Option<proto::AttributeHandleSet> {
    Some(convert::encode_handle_set(attributes))
}

fn owns(f: &TestFederate, instance: ObjectInstanceHandle, attribute: AttributeHandle) -> bool {
    f.call_ok(proto::IsAttributeOwnedByFederateRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    })
    .result
}

/// A owns NumberCups and Flavor of a Soda that B and C know; all three publish and subscribe both.
/// D is joined and declares nothing.
fn quad() -> ([TestFederate; 4], ObjectInstanceHandle, [AttributeHandle; 3]) {
    let [a, b, c, d] = TestRti::new().restaurant("F");
    let class = a.publish(SODA, BOTH);
    for federate in [&b, &c] {
        federate.publish(SODA, BOTH);
        federate.subscribe(SODA, BOTH);
    }
    let attributes = [
        a.attribute(class, "NumberCups"),
        a.attribute(class, "Flavor"),
        a.attribute(class, "HLAprivilegeToDeleteObject"),
    ];
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let _: proto::DiscoverObjectInstance = c.expect();
    ([a, b, c, d], instance, attributes)
}

/// [`quad`] without D.
fn trio() -> ([TestFederate; 3], ObjectInstanceHandle, [AttributeHandle; 3]) {
    let ([a, b, c, d], instance, attributes) = quad();
    d.resign(proto::ResignAction::NoAction);
    ([a, b, c], instance, attributes)
}

/// Delete Object Instance (6.16) in timestamp order; the caller is time-regulating.
#[track_caller]
fn delete_at(f: &TestFederate, instance: ObjectInstanceHandle, time: f64) -> proto::MessageRetractionHandle {
    let response = f.call_ok(proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes("timed"),
        time: Some(time_f64(time)),
    });
    let result = response.result.expect("a message retraction return");
    assert!(result.retraction_handle_is_valid, "the deletion is sent in timestamp order");
    result.message_retraction_handle.expect("a retraction designator")
}

#[track_caller]
fn regulate(f: &TestFederate) {
    f.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    let _: proto::TimeRegulationEnabled = f.expect();
}

// ---------------------------------------------------------------------------------------------------
// 7.1: instance attributes created by a FOM module

#[test]
fn an_attribute_added_by_a_fom_module_is_an_unowned_instance_attribute_7_1() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let class = a.publish(SODA, BOTH);
    b.subscribe(SODA, BOTH);
    let cups = a.attribute(class, "NumberCups");
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    // C joins with a module that adds the attribute Organic to the class Soda.
    let c = rti.connect();
    c.call_ok(proto::JoinFederationExecutionWithModulesRequest {
        federate_type: "test".into(),
        federation_name: "F".into(),
        additional_fom_modules: Some(module_set([restaurant_extension_module()])),
    });
    let organic = a.attribute(class, "Organic");
    // 7.1: the existing object instance has the new instance attribute, unowned by everybody, the
    // registering federate included.
    assert!(!owns(&a, instance, organic) && !owns(&b, instance, organic));
    b.call_ok(req!(QueryAttributeOwnershipRequest, instance, attributes = [cups, organic]));
    let callbacks = b.callbacks();
    let [Callback::InformAttributeOwnership(owned), Callback::AttributeIsNotOwned(unowned)] =
        callbacks.as_slice()
    else {
        panic!("expected one answer for A and one for the unowned attribute: {callbacks:?}");
    };
    assert_eq!(owned.attributes, hs([cups]));
    assert_eq!(unowned.attributes, hs([organic]));
    // It is an instance attribute like the others: it cannot be acquired without publication ...
    b.expect_exception(
        req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [organic], "t"),
        ExceptionKind::ObjectClassNotPublished,
    );
    a.expect_exception(
        req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [organic], "t"),
        ExceptionKind::AttributeNotPublished,
    );
    // ... and it is granted at once to a federate that publishes it, which can then update it.
    b.publish(SODA, &["Organic"]);
    b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        instance,
        desired_attributes = [organic],
        "t"
    ));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, hs([organic]));
    assert!(owns(&b, instance, organic));
    b.update(instance, &[(organic, "yes")], "organic");
    // An instance registered after the merge has it from the start.
    a.publish(SODA, &["NumberCups", "Flavor", "Organic"]);
    let later = a.register(SODA);
    assert!(owns(&a, later, organic));
}

// ---------------------------------------------------------------------------------------------------
// 6.16.4 c, 6.17.4: a deletion sent in timestamp order while ownership is being negotiated

#[test]
fn a_federate_that_was_told_to_remove_the_instance_is_not_acquiring_any_more() {
    let ([a, b, c, d], instance, [cups, flavor, _]) = quad();
    d.publish(SODA, BOTH);
    d.subscribe(SODA, BOTH);
    let _: proto::DiscoverObjectInstance = d.expect();
    regulate(&a);
    constrain(&d);
    // B is acquiring NumberCups; D, time-constrained, and C are waiting behind it.
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "b"));
    d.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "d"));
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups, flavor], "c"));
    assert_eq!(a.take::<proto::RequestAttributeOwnershipRelease>().len(), 3);
    // A deletes the instance at time 5: B and C, not time-constrained, are told at once and do not
    // know the instance any more (6.17.4 b); A knows and owns it until it reaches time 5 (6.16.4 c),
    // and D knows it until it receives the removal.
    delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    let _: proto::RemoveObjectInstanceWithTime = c.expect();
    d.expect_no_callbacks();
    assert!(owns(&a, instance, cups));
    b.expect_exception(
        req!(CancelAttributeOwnershipAcquisitionRequest, instance, attributes = [cups]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    // The acquisitions of B and C ended with the removal, and only theirs: Flavor, which C alone
    // wanted, is divested to nobody; NumberCups goes to D, not to B, which had asked first. No
    // callback about an instance a federate does not know reaches it (7.7.3 c, 7.10.3 c).
    let divested = a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        instance,
        attributes = [cups, flavor],
        "anyone"
    ));
    assert_eq!(divested.result, hs([cups]));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = d.expect();
    assert_eq!(acquired.secured_attributes, hs([cups]));
    assert_eq!(acquired.user_supplied_tag, bytes("anyone"));
    a.call_ok(req!(AttributeOwnershipReleaseDeniedRequest, instance, attributes = [flavor], "no"));
    a.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "offer"));
    let offer: proto::RequestAttributeOwnershipAssumption = d.expect();
    assert_eq!(offer.offered_attributes, hs([flavor]));
    b.expect_no_callbacks();
    c.expect_no_callbacks();
    a.expect_no_callbacks();
    d.expect_no_callbacks();
    // Nothing is pending for them: they may stop publishing (5.3) and resign without cancelling (4.12).
    om::unpublish(&b, SODA, BOTH);
    b.resign(proto::ResignAction::NoAction);
    c.resign(proto::ResignAction::NoAction);
}

#[test]
fn an_owner_that_was_told_to_remove_the_instance_leaves_nothing_pending() {
    let ([a, b, c], instance, [cups, flavor, privilege]) = trio();
    // B owns Flavor and is divesting it; A keeps the privilege to delete and NumberCups.
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "b"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    b.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "offer"));
    let _: proto::RequestAttributeOwnershipAssumption = a.expect();
    let _: proto::RequestAttributeOwnershipAssumption = c.expect();
    regulate(&a);
    let retraction = delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    let _: proto::RemoveObjectInstanceWithTime = c.expect();
    // B does not know the instance: it owns nothing of it, Flavor is unowned and the negotiated
    // divestiture of B is over. A, which still knows the instance, sees it so.
    a.call_ok(req!(QueryAttributeOwnershipRequest, instance, attributes = [cups, flavor, privilege]));
    let callbacks = a.callbacks();
    let [Callback::InformAttributeOwnership(owned), Callback::AttributeIsNotOwned(unowned)] =
        callbacks.as_slice()
    else {
        panic!("expected A as the owner and one unowned attribute: {callbacks:?}");
    };
    assert_eq!(owned.attributes, hs([cups, privilege]));
    assert_eq!(unowned.attributes, hs([flavor]));
    // A takes the unowned attribute: an ordinary acquisition, no divestiture of B is left on it.
    a.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "a"));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = a.expect();
    assert_eq!(acquired.secured_attributes, hs([flavor]));
    a.expect_exception(
        req!(ConfirmDivestitureRequest, instance, confirmed_attributes = [flavor], "t"),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    a.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor]),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    // 8.22: the deletion is retracted, B and C know the instance again. Flavor went to A in the
    // meantime: B does not get back what somebody else has acquired.
    // Until then nothing about the instance reached them, and now they are told to retract the
    // removal and nothing else: Flavor has an owner that is not divesting, so there is no offer.
    b.expect_no_callbacks();
    c.expect_no_callbacks();
    a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    for federate in [&b, &c] {
        let callbacks = federate.callbacks();
        assert!(matches!(callbacks.as_slice(), [Callback::RequestRetraction(_)]), "{callbacks:?}");
    }
    a.expect_no_callbacks();
    assert!(owns(&a, instance, flavor) && !owns(&b, instance, flavor));
    b.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor]),
        ExceptionKind::AttributeNotOwned,
    );
    b.resign(proto::ResignAction::NoAction);
}

#[test]
fn a_retraction_does_not_revive_the_negotiated_divestiture_of_the_owner() {
    let ([a, b, c], instance, [_, flavor, _]) = trio();
    // B owns Flavor and is divesting it: A and C were asked.
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "b"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    b.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "offer"));
    let _: proto::RequestAttributeOwnershipAssumption = a.expect();
    let _: proto::RequestAttributeOwnershipAssumption = c.expect();
    regulate(&a);
    let retraction = delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    let _: proto::RemoveObjectInstanceWithTime = c.expect();
    a.expect_no_callbacks();
    // 8.22: B and C know the instance again and B owns Flavor again, in Not Divesting: its divestiture
    // ended with the removal. Nobody is offered anything, B is not asked to confirm anything.
    a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    for federate in [&b, &c] {
        let callbacks = federate.callbacks();
        assert!(matches!(callbacks.as_slice(), [Callback::RequestRetraction(_)]), "{callbacks:?}");
    }
    a.expect_no_callbacks();
    assert!(owns(&b, instance, flavor));
    b.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor]),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    // Witness: a new negotiated divestiture is offered to A and C like the first one.
    b.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "again"));
    for federate in [&a, &c] {
        let offer: proto::RequestAttributeOwnershipAssumption = federate.expect();
        assert_eq!(offer.user_supplied_tag, bytes("again"));
    }
}

#[test]
fn a_retracted_deletion_gives_ownership_back_only_to_a_federate_that_still_publishes() {
    let ([a, b, c], instance, [cups, flavor, _]) = trio();
    for (federate, attribute) in [(&b, flavor), (&c, cups)] {
        federate.call_ok(req!(
            AttributeOwnershipAcquisitionRequest,
            instance,
            desired_attributes = [attribute],
            "t"
        ));
        let _: proto::RequestAttributeOwnershipRelease = a.expect();
        a.call_ok(req!(
            AttributeOwnershipDivestitureIfWantedRequest,
            instance,
            attributes = [attribute],
            "t"
        ));
        let _: proto::AttributeOwnershipAcquisitionNotification = federate.expect();
    }
    regulate(&a);
    let retraction = delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    let _: proto::RemoveObjectInstanceWithTime = c.expect();
    // B stops publishing Flavor while it does not know the instance; C keeps publishing.
    om::unpublish(&b, SODA, &["Flavor"]);
    a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    // They are told to retract the removal, and nothing else: what comes back is not announced, and
    // the RTI does not look for an owner of the Flavor B cannot have back.
    for federate in [&b, &c] {
        let callbacks = federate.callbacks();
        assert!(matches!(callbacks.as_slice(), [Callback::RequestRetraction(_)]), "{callbacks:?}");
    }
    a.expect_no_callbacks();
    // 8.22: the instance is back. C owns NumberCups again; B cannot own Flavor, which it does not
    // publish at its known class (7.1.1): the attribute is unowned.
    assert!(owns(&c, instance, cups));
    assert!(!owns(&b, instance, flavor));
    a.call_ok(req!(QueryAttributeOwnershipRequest, instance, attributes = [flavor]));
    let unowned: proto::AttributeIsNotOwned = a.expect();
    assert_eq!(unowned.attributes, hs([flavor]));
}

#[track_caller]
fn constrain(f: &TestFederate) {
    f.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = f.expect();
}

#[track_caller]
fn advance(f: &TestFederate, time: f64) {
    f.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(time)) });
}

#[test]
fn the_request_of_a_federate_that_still_knows_the_instance_outlives_the_knowledge_of_the_owner() {
    let ([a, b, c], instance, [cups, flavor, privilege]) = trio();
    regulate(&a);
    constrain(&c);
    // C, time-constrained, and B, which is not, are both acquiring NumberCups; C asked first.
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "c"));
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "b"));
    assert_eq!(a.take::<proto::RequestAttributeOwnershipRelease>().len(), 2);
    // A deletes at time 5. B is told at once; the removal waits in the timestamp-order queue of C.
    delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    c.expect_no_callbacks();
    // 6.16.4 c 2: A passes time 5 and does not know the instance any more. C still knows it and its
    // request is still there: with the owner gone, it is served (7.7), like after 5.3 or 4.12.
    advance(&a, 6.0);
    let _: proto::TimeAdvanceGrant = a.expect();
    a.expect_exception(
        req!(QueryAttributeOwnershipRequest, instance, attributes = [cups]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    let acquired: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    assert_eq!(acquired.object_instance, Some(instance.to_proto()));
    assert_eq!(acquired.secured_attributes, hs([cups]));
    assert_eq!(acquired.user_supplied_tag, bytes(""));
    c.expect_no_callbacks();
    assert!(owns(&c, instance, cups));
    c.update(instance, &[(cups, "3")], "mine now");
    // What nobody asked for is unowned; the request of B ended with its removal, not that of C.
    c.call_ok(req!(QueryAttributeOwnershipRequest, instance, attributes = [cups, flavor, privilege]));
    let callbacks = c.callbacks();
    let [Callback::InformAttributeOwnership(owned), Callback::AttributeIsNotOwned(unowned)] =
        callbacks.as_slice()
    else {
        panic!("expected C as the owner and two unowned attributes: {callbacks:?}");
    };
    assert_eq!(owned.attributes, hs([cups]));
    assert_eq!(owned.federate, Some(c.handle.to_proto()));
    assert_eq!(unowned.attributes, hs([flavor, privilege]));
    c.expect_exception(
        req!(CancelAttributeOwnershipAcquisitionRequest, instance, attributes = [cups]),
        ExceptionKind::AttributeAlreadyOwned,
    );
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    // C reaches the timestamp: it is told to remove the instance, which then leaves the federation.
    advance(&c, 6.0);
    let callbacks = c.callbacks();
    let [Callback::RemoveObjectInstanceWithTime(removed), Callback::TimeAdvanceGrant(_)] =
        callbacks.as_slice()
    else {
        panic!("expected the removal, then the grant: {callbacks:?}");
    };
    assert_eq!(removed.object_instance, Some(instance.to_proto()));
    c.expect_exception(
        req!(QueryAttributeOwnershipRequest, instance, attributes = [cups]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    b.resign(proto::ResignAction::NoAction);
    c.resign(proto::ResignAction::NoAction);
}

/// C owns Flavor, A does not publish it any more, B publishes it. With `deleted`, A schedules the
/// deletion of the instance, so that B does not know it while C divests Flavor unconditionally, and
/// then retracts the deletion. Returns the callbacks of B from the divestiture on.
fn search_for_an_owner_of_flavor(deleted: bool) -> Vec<Callback> {
    let ([a, b, c], instance, [_, flavor, _]) = trio();
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "c"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    om::unpublish(&a, SODA, &["Flavor"]);
    regulate(&a);
    constrain(&c);
    let retraction = deleted.then(|| {
        let retraction = delete_at(&a, instance, 5.0);
        let _: proto::RemoveObjectInstanceWithTime = b.expect();
        retraction
    });
    c.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        instance,
        attributes = [flavor],
        "left"
    ));
    if let Some(retraction) = retraction {
        // Nobody could be asked: A does not publish Flavor, B does not know the instance.
        a.expect_no_callbacks();
        b.expect_no_callbacks();
        a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    }
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    let callbacks = b.callbacks();
    // The search goes on until the attribute is owned (7.1): B takes it.
    b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        instance,
        desired_attributes = [flavor],
        "b"
    ));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, hs([flavor]));
    assert_eq!(acquired.user_supplied_tag, bytes("left"));
    callbacks
}

#[test]
fn a_federate_that_knows_the_instance_again_after_a_retraction_is_asked_to_assume_ownership_7_4() {
    // Witness: without a deletion B is asked at the divestiture.
    let callbacks = search_for_an_owner_of_flavor(false);
    let [Callback::RequestAttributeOwnershipAssumption(witness)] = callbacks.as_slice() else {
        panic!("expected the offer: {callbacks:?}");
    };
    assert_eq!(witness.user_supplied_tag, bytes("left"));
    // 8.22, 7.1: the retraction makes B know the instance again while the RTI is still seeking an
    // owner of Flavor: B is told to retract the removal and gets the same offer.
    let callbacks = search_for_an_owner_of_flavor(true);
    let [Callback::RequestRetraction(_), Callback::RequestAttributeOwnershipAssumption(offer)] =
        callbacks.as_slice()
    else {
        panic!("expected Request Retraction, then the offer: {callbacks:?}");
    };
    assert_eq!(offer, witness);
}

#[test]
fn ownership_given_back_by_a_retraction_closes_the_search_for_an_owner() {
    let ([a, b, c], instance, [_, flavor, _]) = trio();
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "b"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    regulate(&a);
    constrain(&c);
    // B, the owner of Flavor, is told to remove the instance; C still knows it, takes the unowned
    // Flavor and divests it: the RTI seeks an owner and asks A.
    let retraction = delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "c"));
    let _: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    c.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        instance,
        attributes = [flavor],
        "left"
    ));
    let asked: proto::RequestAttributeOwnershipAssumption = a.expect();
    assert_eq!(asked.user_supplied_tag, bytes("left"));
    // 8.22: B gets back the unowned Flavor. The attribute has an owner: nothing is on offer.
    a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    let callbacks = b.callbacks();
    assert!(matches!(callbacks.as_slice(), [Callback::RequestRetraction(_)]), "{callbacks:?}");
    assert!(owns(&b, instance, flavor));
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    // The search is over: a new negotiated divestiture asks everybody again, A, asked during the
    // search, and C, whose divestiture started it, included.
    b.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "again"));
    for federate in [&a, &c] {
        let offer: proto::RequestAttributeOwnershipAssumption = federate.expect();
        assert_eq!(offer.offered_attributes, hs([flavor]));
        assert_eq!(offer.user_supplied_tag, bytes("again"));
        federate.expect_no_callbacks();
    }
}

#[test]
fn a_federate_told_to_remove_the_instance_counts_as_never_asked_to_assume_ownership() {
    let ([a, b, c], instance, [_, flavor, _]) = trio();
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "c"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    regulate(&a);
    constrain(&c);
    // C offers Flavor: A and B are asked.
    c.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [flavor], "offer"));
    let _: proto::RequestAttributeOwnershipAssumption = a.expect();
    let first: proto::RequestAttributeOwnershipAssumption = b.expect();
    // B is told to remove the instance, then the deletion is retracted: B knows the instance again
    // and is asked again; A, which knew it all along, is not.
    let retraction = delete_at(&a, instance, 5.0);
    let _: proto::RemoveObjectInstanceWithTime = b.expect();
    a.call_ok(proto::RetractRequest { retraction: Some(retraction) });
    let callbacks = b.callbacks();
    let [Callback::RequestRetraction(_), Callback::RequestAttributeOwnershipAssumption(second)] =
        callbacks.as_slice()
    else {
        panic!("expected Request Retraction, then the offer: {callbacks:?}");
    };
    assert_eq!(second, &first);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.1.3.2: update region associations do not survive a loss of ownership

#[test]
fn an_update_region_association_is_lost_for_good_with_the_ownership() {
    let rti = TestRti::new();
    let [a, b, c] = om::ddm_federation(&rti, &[]);
    let class = a.publish("Track", &["Position"]);
    b.publish("Track", &["Position"]);
    b.subscribe("Track", &["Position"]);
    let position = a.attribute(class, "Position");
    let region = om::new_region(&a, &[("X", 0, 10)]);
    let subscribed = om::new_region(&c, &[("X", 4, 8)]);
    om::subscribe_regions(&c, class, &[position], &[subscribed], true, None);
    let instance = om::register_regions(&a, class, &[position], &[region]);
    let _: proto::DiscoverObjectInstance = b.expect();
    let _: proto::DiscoverObjectInstance = c.expect();
    // Witness: while A owns the attribute with its association, the region decides. Outside the
    // subscription region of C nothing is reflected there (B, subscribed without regions, reflects);
    // back inside, C reflects.
    om::move_region(&a, region, &[("X", 50, 60)]);
    a.update(instance, &[(position, "p")], "outside");
    c.expect_no_callbacks();
    let witness: proto::ReflectAttributeValues = b.expect();
    assert_eq!(witness.user_supplied_tag, bytes("outside"));
    om::move_region(&a, region, &[("X", 0, 10)]);
    a.update(instance, &[(position, "p")], "inside");
    let witness: proto::ReflectAttributeValues = c.expect();
    assert_eq!(witness.user_supplied_tag, bytes("inside"));
    let _: proto::ReflectAttributeValues = b.expect();
    // A divests, B takes the attribute and gives it back: A owns it again.
    a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        instance,
        attributes = [position],
        "t"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = b.expect();
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [position], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    a.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [position], "t"));
    let _: proto::RequestAttributeOwnershipRelease = b.expect();
    b.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [position], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = a.expect();
    b.callbacks();
    c.callbacks();
    // The region of A now lies outside the subscription of C. Were it still associated with the
    // attribute, C would not reflect; the association was lost, so the default region is used.
    om::move_region(&a, region, &[("X", 50, 60)]);
    a.update(instance, &[(position, "p")], "after regaining");
    let reflected: proto::ReflectAttributeValues = c.expect();
    assert_eq!(reflected.producing_federate, Some(a.handle.to_proto()));
    assert_eq!(reflected.user_supplied_tag, bytes("after regaining"));
    // The region itself is still there and can be associated again (9.6): it filters once more.
    om::associate(&a, instance, &[position], &[region]);
    a.update(instance, &[(position, "p")], "associated again");
    c.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 4.12, 7.1: resignation

#[test]
fn attributes_left_by_a_resigning_federate_are_offered_until_owned_7_1() {
    let ([a, b, c, d], instance, [cups, flavor, privilege]) = quad();
    // C holds Flavor, so that the instance stays discoverable when A is gone.
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "t"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    a.resign(proto::ResignAction::UnconditionallyDivestAttributes);
    // 7.1: the RTI looks for an owner of what the resignation left unowned: one offer per eligible
    // federate with all qualifying attributes, the privilege to delete included (7.1.3).
    for federate in [&b, &c] {
        let offer: proto::RequestAttributeOwnershipAssumption = federate.expect();
        assert_eq!(offer.object_instance, Some(instance.to_proto()));
        assert_eq!(offer.offered_attributes, hs([cups, privilege]));
        assert_eq!(offer.user_supplied_tag, bytes(""));
    }
    b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        instance,
        desired_attributes = [cups],
        "t"
    ));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    // A federate that becomes eligible later is asked for what is still unowned, and only for that.
    d.publish(SODA, BOTH);
    d.subscribe(SODA, BOTH);
    let callbacks = d.callbacks();
    let [Callback::DiscoverObjectInstance(_), Callback::RequestAttributeOwnershipAssumption(offer)] =
        callbacks.as_slice()
    else {
        panic!("expected the discovery, then the offer: {callbacks:?}");
    };
    assert_eq!(offer.offered_attributes, hs([privilege]));
    // 7.1.3: whoever takes the privilege may delete the object instance.
    d.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [privilege], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = d.expect();
    b.expect_exception(
        proto::DeleteObjectInstanceRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes("no"),
        },
        ExceptionKind::DeletePrivilegeNotHeld,
    );
    d.delete(instance, "mine to delete");
    let _: proto::RemoveObjectInstance = b.expect();
    let _: proto::RemoveObjectInstance = c.expect();
}

#[test]
fn a_lost_federate_is_not_acquiring_any_more_4_1_6() {
    let ([a, b, c], instance, [cups, _, _]) = trio();
    // B owns nothing of the instance and is acquiring NumberCups when its connection is lost: it
    // resigns with the automatic resign directive (no action), which cancels nothing by itself.
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "b"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    b.lose("gone");
    a.callbacks();
    // 4.12.4 b: a federate that is not joined acquires nothing: A has nobody to divest to.
    let divested =
        a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [cups], "t"));
    assert_eq!(divested.result, hs([]));
    assert!(owns(&a, instance, cups));
    // Witness: with C acquiring, the same call divests.
    c.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "c"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    let divested =
        a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, instance, attributes = [cups], "t"));
    assert_eq!(divested.result, hs([cups]));
    let _: proto::AttributeOwnershipAcquisitionNotification = c.expect();
}

#[test]
fn a_pending_search_for_an_owner_survives_save_and_restore() {
    let ([a, b, c], instance, [cups, flavor, _]) = trio();
    om::unpublish(&c, SODA, BOTH);
    a.call_ok(req!(UnconditionalAttributeOwnershipDivestitureRequest, instance, attributes = [cups], "left"));
    let _: proto::RequestAttributeOwnershipAssumption = b.expect();
    om::save_federation(&[&a, &b, &c], "searching");
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    om::restore_federation(&[&a, &b, &c], "searching");
    // Restored: NumberCups is unowned again and still on offer, with the tag of the divestiture, to
    // a federate that becomes eligible; B, asked before the save, is not asked twice.
    assert!(!owns(&b, instance, cups) && owns(&a, instance, flavor));
    c.publish(SODA, BOTH);
    let offer: proto::RequestAttributeOwnershipAssumption = c.expect();
    assert_eq!(offer.offered_attributes, hs([cups]));
    assert_eq!(offer.user_supplied_tag, bytes("left"));
    om::unpublish(&b, SODA, &["NumberCups"]);
    b.publish(SODA, BOTH);
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 7.1.1: ownership and publication

#[test]
fn unpublishing_releases_at_once_and_serves_a_pending_acquisition_7_1_1() {
    let ([a, b, c], instance, [cups, flavor, _]) = trio();
    // NumberCups: A is negotiating its divestiture and nobody answered. Flavor: B is acquiring it.
    a.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [cups], "offer"));
    let _: proto::RequestAttributeOwnershipAssumption = b.expect();
    let _: proto::RequestAttributeOwnershipAssumption = c.expect();
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "b"));
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    om::unpublish(&a, SODA, BOTH);
    // 7.1.1 b: both are unowned by A at once; the pending acquisition is served.
    assert!(!owns(&a, instance, cups) && !owns(&a, instance, flavor));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, hs([flavor]));
    // 7.3: the negotiated divestiture ended with the ownership.
    a.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, instance, attributes = [cups]),
        ExceptionKind::AttributeNotOwned,
    );
    // 7.1.1 a: A cannot acquire what it does not publish.
    a.expect_exception(
        req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [cups], "t"),
        ExceptionKind::ObjectClassNotPublished,
    );
    c.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        instance,
        desired_attributes = [cups],
        "c"
    ));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = c.expect();
    assert_eq!(acquired.secured_attributes, hs([cups]));
    a.expect_no_callbacks();
    b.expect_no_callbacks();
}
