//! Audit of clause 7 (ownership management) against the standard, through the public RTI API: for
//! every federate-initiated service the normal case, each exception of its exception list and the
//! precedence between them (1.5: the exception listed later wins); for every callback its arguments
//! and the grouping rules of 7.4, 7.5, 7.11 and 7.16.

use crate::common;
use crate::om;

use std::fmt::Debug;

use common::*;

const SODA: &str = "Food.Drink.Soda";
const BOTH: &[&str] = &["NumberCups", "Flavor"];

/// A request of clause 7: object instance designator, set of attribute designators and, for the
/// services that have one, the user-supplied tag.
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

/// A owns NumberCups and Flavor of a Soda; B knows it at Soda and publishes both attributes; C is
/// joined and does not know it; D knows it at Drink, where Flavor is not available, and publishes
/// nothing.
struct Scene {
    rti: TestRti,
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    d: TestFederate,
    instance: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
    /// An attribute of another class: not available at any known class of the instance.
    foreign: AttributeHandle,
}

fn scene() -> Scene {
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    let class = a.publish(SODA, BOTH);
    b.publish(SODA, BOTH);
    b.subscribe(SODA, BOTH);
    d.subscribe("Food.Drink", &["NumberCups"]);
    let cups = a.attribute(class, "NumberCups");
    let flavor = a.attribute(class, "Flavor");
    let foreign = a.attribute(a.object_class("Employee"), "PayRate");
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let _: proto::DiscoverObjectInstance = d.expect();
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    Scene { rti, a, b, c, d, instance, cups, flavor, foreign }
}

impl Scene {
    fn all(&self) -> [&TestFederate; 4] {
        [&self.a, &self.b, &self.c, &self.d]
    }

    #[track_caller]
    fn quiet(&self) {
        for federate in self.all() {
            federate.expect_no_callbacks();
        }
    }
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

/// The exceptions every service of clause 7 has, with their precedence: the object instance is not
/// known (it does not exist, the designator is malformed, the caller does not know it), an attribute
/// is not available at the known class of the caller, and the membership and save / restore states.
/// `not_known` and `not_defined` are the exceptions the caller expects for the first two.
#[track_caller]
fn common_exceptions<R>(
    make: impl Fn(proto::ObjectInstanceHandle, proto::AttributeHandleSet) -> R,
    not_known: ExceptionKind,
    not_defined: ExceptionKind,
) where
    R: ServiceRequest,
    R::Response: Debug,
{
    let s = scene();
    let instance = s.instance.to_proto();
    let set = |attributes: &[AttributeHandle]| -> proto::AttributeHandleSet {
        convert::encode_handle_set(attributes.iter().copied())
    };
    // The object instance does not exist, or its designator is not one.
    s.a.expect_exception(make(object_instance(424_242), set(&[s.cups])), not_known);
    let malformed = proto::ObjectInstanceHandle { data: bytes([1u8, 2, 3]) };
    s.a.expect_exception(make(malformed, set(&[s.cups])), not_known);
    // It exists, and the caller does not know it; that outranks an attribute that is not available.
    s.c.expect_exception(make(instance.clone(), set(&[s.cups])), not_known);
    s.c.expect_exception(make(instance.clone(), set(&[s.foreign])), not_known);
    // The attribute is not available at the known class of the caller: another class, no attribute
    // at all, a malformed designator, an attribute of a subclass of the known class.
    s.a.expect_exception(make(instance.clone(), set(&[s.foreign])), not_defined);
    s.a.expect_exception(make(instance.clone(), set(&[s.cups, s.foreign])), not_defined);
    s.a.expect_exception(make(instance.clone(), set(&[AttributeHandle(u32::MAX)])), not_defined);
    let mut bad = set(&[s.cups]);
    bad.attribute_handle[0].data = bytes([7u8]);
    s.a.expect_exception(make(instance.clone(), bad), not_defined);
    s.d.expect_exception(make(instance.clone(), set(&[s.flavor])), not_defined);
    // It outranks the exceptions about the ownership state, whoever calls.
    s.b.expect_exception(make(instance.clone(), set(&[s.cups, s.foreign])), not_defined);
    s.d.expect_exception(make(instance.clone(), set(&[s.cups, s.flavor])), not_defined);
    // An exception leaves no effect behind (7.1.5).
    assert!(owns(&s.a, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
    s.quiet();

    // Not connected, not joined.
    let unknown = || make(object_instance(424_242), set(&[s.foreign]));
    s.rti.open().expect_exception(unknown(), ExceptionKind::NotConnected);
    s.rti.connect().expect_exception(unknown(), ExceptionKind::FederateNotExecutionMember);
    // A save in progress outranks everything about the arguments.
    s.a.call_ok(proto::RequestFederationSaveRequest { label: "S".to_owned() });
    s.b.expect_exception(unknown(), ExceptionKind::SaveInProgress);
    s.a.expect_exception(make(instance.clone(), set(&[s.cups])), ExceptionKind::SaveInProgress);
    for federate in s.all() {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    // And so does a restore in progress.
    s.a.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
    s.b.expect_exception(unknown(), ExceptionKind::RestoreInProgress);
    s.a.expect_exception(make(instance, set(&[s.cups])), ExceptionKind::RestoreInProgress);
}

// ---------------------------------------------------------------------------------------------------
// 7.2 Unconditional Attribute Ownership Divestiture, 7.4 Request Attribute Ownership Assumption †

#[test]
fn unconditional_divestiture_exceptions_7_2() {
    common_exceptions(
        |object_instance, attributes| proto::UnconditionalAttributeOwnershipDivestitureRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    // B knows the instance and does not own the attribute.
    s.b.expect_exception(
        req!(UnconditionalAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.cups], "t"),
        ExceptionKind::AttributeNotOwned,
    );
    // 7.1.5: one attribute of the set violates the precondition, nothing is divested.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        "first"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.a.expect_exception(
        req!(
            UnconditionalAttributeOwnershipDivestitureRequest,
            s.instance,
            attributes = [s.cups, s.flavor],
            "again"
        ),
        ExceptionKind::AttributeNotOwned,
    );
    assert!(owns(&s.a, s.instance, s.cups));
    s.quiet();
}

#[test]
fn unconditional_divestiture_releases_at_once_and_offers_until_owned_7_2_7_4() {
    let s = scene();
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "who wants it"
    ));
    // 7.2.4: the caller owns nothing of the set any more, and nobody else does.
    assert!(!owns(&s.a, s.instance, s.cups) && !owns(&s.a, s.instance, s.flavor));
    s.a.call_ok(req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups, s.flavor]));
    let unowned: proto::AttributeIsNotOwned = s.a.expect();
    assert_eq!(unowned.attributes, hs([s.cups, s.flavor]));
    // 7.4: one invocation with all qualifying attributes and the tag of 7.2 (7.1.4) at the federate
    // that publishes them at its known class; not at the divesting federate, not at a federate that
    // does not publish (D) or does not know the instance (C).
    let offer: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    assert_eq!(offer.object_instance, Some(s.instance.to_proto()));
    assert_eq!(offer.offered_attributes, hs([s.cups, s.flavor]));
    assert_eq!(offer.user_supplied_tag, bytes("who wants it"));
    s.quiet();

    // 7.2: as long as the attribute is unowned the RTI goes on looking: a federate that becomes
    // eligible is asked, once, for what its known class has and it publishes.
    s.d.publish("Food.Drink", &["NumberCups"]);
    let offer: proto::RequestAttributeOwnershipAssumption = s.d.expect();
    assert_eq!(offer.offered_attributes, hs([s.cups]));
    assert_eq!(offer.user_supplied_tag, bytes("who wants it"));
    om::unpublish(&s.d, "Food.Drink", &["NumberCups"]);
    s.d.publish("Food.Drink", &["NumberCups"]);
    s.d.expect_no_callbacks();
    // 7.4: the divesting federate is never asked to assume what it divested.
    om::unpublish(&s.a, SODA, BOTH);
    s.a.publish(SODA, BOTH);
    s.a.expect_no_callbacks();

    // The offer is accepted with 7.8 or 7.9: the attribute is unowned, so it is granted at once.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups],
        "mine"
    ));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.secured_attributes, hs([s.cups]));
    assert!(owns(&s.b, s.instance, s.cups));
    // 7.2: once owned, nobody else is asked for it; Flavor is still on offer.
    s.c.publish(SODA, BOTH);
    s.c.subscribe(SODA, BOTH);
    let callbacks = s.c.callbacks();
    let [Callback::DiscoverObjectInstance(_), Callback::RequestAttributeOwnershipAssumption(offer)] =
        callbacks.as_slice()
    else {
        panic!("expected the discovery, then the offer: {callbacks:?}");
    };
    assert_eq!(offer.offered_attributes, hs([s.flavor]));
    s.quiet();
}

#[test]
fn unconditional_divestiture_goes_to_a_federate_that_is_already_acquiring_7_2() {
    let s = scene();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups],
        "please"
    ));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "bye"
    ));
    let callbacks = s.b.callbacks();
    let [
        Callback::AttributeOwnershipAcquisitionNotification(acquired),
        Callback::RequestAttributeOwnershipAssumption(offer),
    ] = callbacks.as_slice()
    else {
        panic!("expected a notification and an offer, got {callbacks:?}");
    };
    assert_eq!(acquired.secured_attributes, hs([s.cups]));
    // 7.4: a federate is not asked for an attribute it is acquiring; Flavor is offered.
    assert_eq!(offer.offered_attributes, hs([s.flavor]));
    assert_eq!(offer.user_supplied_tag, bytes("bye"));
    assert!(owns(&s.b, s.instance, s.cups) && !owns(&s.a, s.instance, s.cups));
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.3 Negotiated Attribute Ownership Divestiture, 7.5 Request Divestiture Confirmation †

#[test]
fn negotiated_divestiture_exceptions_7_3() {
    common_exceptions(
        |object_instance, attributes| proto::NegotiatedAttributeOwnershipDivestitureRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    s.b.expect_exception(
        req!(NegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.cups], "t"),
        ExceptionKind::AttributeNotOwned,
    );
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        "first"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    // A second negotiated divestiture of the same attribute, alone or in a set (7.1.5).
    for attributes in [vec![s.cups], vec![s.cups, s.flavor]] {
        s.a.expect_exception(
            req!(NegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = attributes, "x"),
            ExceptionKind::AttributeAlreadyBeingDivested,
        );
    }
    // Flavor did not enter the negotiated divestiture with the refused set.
    s.a.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.flavor]),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    // Precedence: an attribute the caller does not own outranks one that is already being divested.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        ""
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.a.expect_exception(
        req!(
            NegotiatedAttributeOwnershipDivestitureRequest,
            s.instance,
            attributes = [s.cups, s.flavor],
            "x"
        ),
        ExceptionKind::AttributeNotOwned,
    );
    s.quiet();
}

#[test]
fn negotiated_divestiture_keeps_ownership_and_offers_once_7_3_7_4() {
    let s = scene();
    s.c.publish(SODA, &["Flavor"]);
    s.c.subscribe(SODA, BOTH);
    let _: proto::DiscoverObjectInstance = s.c.expect();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "for sale"
    ));
    // 7.3.4 a: no change of ownership; the owner keeps its update responsibility.
    assert!(owns(&s.a, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
    // 7.4: at most one invocation per federate and divestiture, with all its qualifying attributes.
    let offer: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    assert_eq!(offer.offered_attributes, hs([s.cups, s.flavor]));
    assert_eq!(offer.user_supplied_tag, bytes("for sale"));
    let offer: proto::RequestAttributeOwnershipAssumption = s.c.expect();
    assert_eq!(offer.offered_attributes, hs([s.flavor]), "C publishes Flavor only");
    assert_eq!(offer.user_supplied_tag, bytes("for sale"));
    s.quiet();
    s.a.update(s.instance, &[(s.cups, "3")], "still mine");
    let reflected: proto::ReflectAttributeValues = s.b.expect();
    assert_eq!(reflected.producing_federate, Some(s.a.handle.to_proto()));
}

#[test]
fn negotiated_divestiture_asks_for_confirmation_when_an_acquirer_exists_7_3_7_5() {
    let s = scene();
    // B is acquiring NumberCups before the divestiture: A is asked to confirm at once, with the tag
    // of the acquisition (7.1.4), and B is not asked to assume what it is acquiring (7.4.3 f).
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups],
        "want cups"
    ));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "both"
    ));
    let confirmation: proto::RequestDivestitureConfirmation = s.a.expect();
    assert_eq!(confirmation.object_instance, Some(s.instance.to_proto()));
    assert_eq!(confirmation.released_attributes, hs([s.cups]));
    assert_eq!(confirmation.user_supplied_tag, bytes("want cups"));
    let offer: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    assert_eq!(offer.offered_attributes, hs([s.flavor]));
    // 7.5: ownership is not lost by the request for confirmation.
    assert!(owns(&s.a, s.instance, s.cups));
    // 7.5: B accepts the rest with one invocation of 7.9: one more confirmation request, with all
    // qualifying attributes of that invocation and its tag.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.flavor],
        "flavor too"
    ));
    let confirmation: proto::RequestDivestitureConfirmation = s.a.expect();
    assert_eq!(confirmation.released_attributes, hs([s.flavor]));
    assert_eq!(confirmation.user_supplied_tag, bytes("flavor too"));
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.6 Confirm Divestiture, 7.7 Attribute Ownership Acquisition Notification †

#[test]
fn confirm_divestiture_exceptions_7_6() {
    common_exceptions(
        |object_instance, attributes| proto::ConfirmDivestitureRequest {
            object_instance: Some(object_instance),
            confirmed_attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    let confirm = |attributes: Vec<AttributeHandle>| {
        req!(ConfirmDivestitureRequest, s.instance, confirmed_attributes = attributes, "confirm")
    };
    s.b.expect_exception(confirm(vec![s.cups]), ExceptionKind::AttributeNotOwned);
    // Not Divesting: the caller was never asked to confirm.
    s.a.expect_exception(confirm(vec![s.cups]), ExceptionKind::AttributeDivestitureWasNotRequested);
    // Waiting for a New Owner to be Found: not asked to confirm yet.
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.a.expect_exception(confirm(vec![s.cups]), ExceptionKind::AttributeDivestitureWasNotRequested);
    // Completing Divestiture, then the only acquirer withdraws.
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "ok"));
    let _: proto::RequestDivestitureConfirmation = s.a.expect();
    s.b.call_ok(req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]));
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
    // Precedence: "not asked to confirm" (Flavor) outranks "nobody is acquiring" (NumberCups), and
    // the refused invocation leaves NumberCups in Completing Divestiture.
    s.a.expect_exception(confirm(vec![s.cups, s.flavor]), ExceptionKind::AttributeDivestitureWasNotRequested);
    s.a.expect_exception(confirm(vec![s.cups]), ExceptionKind::NoAcquisitionPending);
    assert!(owns(&s.a, s.instance, s.cups), "nothing is divested by the failure");
    // 7.6: the failure puts the caller back into Waiting for a New Owner to be Found: it is not
    // asked to confirm any more, and the next acquisition asks it again.
    s.a.expect_exception(confirm(vec![s.cups]), ExceptionKind::AttributeDivestitureWasNotRequested);
    s.quiet();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups],
        "again"
    ));
    let confirmation: proto::RequestDivestitureConfirmation = s.a.expect();
    assert_eq!(confirmation.user_supplied_tag, bytes("again"));
    s.a.call_ok(confirm(vec![s.cups]));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.user_supplied_tag, bytes("confirm"));
    assert!(owns(&s.b, s.instance, s.cups));
}

#[test]
fn confirm_divestiture_transfers_with_its_tag_in_one_notification_7_6_7_7() {
    let s = scene();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups, s.flavor],
        "accept"
    ));
    // 7.5: a single confirmation request for the acquisition, with all qualifying attributes.
    let confirmation: proto::RequestDivestitureConfirmation = s.a.expect();
    assert_eq!(confirmation.released_attributes, hs([s.cups, s.flavor]));
    assert_eq!(confirmation.user_supplied_tag, bytes("accept"));
    s.a.call_ok(req!(
        ConfirmDivestitureRequest,
        s.instance,
        confirmed_attributes = [s.cups, s.flavor],
        "yours"
    ));
    // 7.7: at most one notification per Confirm Divestiture and acquiring federate; tag of 7.6.
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.object_instance, Some(s.instance.to_proto()));
    assert_eq!(acquired.secured_attributes, hs([s.cups, s.flavor]));
    assert_eq!(acquired.user_supplied_tag, bytes("yours"));
    // 7.6.4: the caller owns none of them; the new owner may update (7.7).
    assert!(!owns(&s.a, s.instance, s.cups) && !owns(&s.a, s.instance, s.flavor));
    s.b.update(s.instance, &[(s.cups, "1"), (s.flavor, "cola")], "new owner");
    let update = proto::UpdateAttributeValuesRequest {
        object_instance: Some(s.instance.to_proto()),
        attribute_values: Some(attribute_values([(s.cups.0, "2")])),
        user_supplied_tag: bytes("old owner"),
    };
    s.a.expect_exception(update, ExceptionKind::AttributeNotOwned);
    // 7.7.4 b: nothing is pending for B any more, it may stop publishing.
    om::unpublish(&s.b, SODA, &["Flavor"]);
    assert!(!owns(&s.b, s.instance, s.flavor), "7.1.1 b: unpublishing releases the attribute");
}

// ---------------------------------------------------------------------------------------------------
// 7.8 Attribute Ownership Acquisition, 7.11 Request Attribute Ownership Release †

#[test]
fn acquisition_exceptions_7_8() {
    common_exceptions(
        |object_instance, attributes| proto::AttributeOwnershipAcquisitionRequest {
            object_instance: Some(object_instance),
            desired_attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    let acquire = |attributes: Vec<AttributeHandle>| {
        req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = attributes, "t")
    };
    s.a.expect_exception(acquire(vec![s.cups]), ExceptionKind::FederateOwnsAttributes);
    // D knows the instance and publishes nothing at its known class.
    s.d.expect_exception(acquire(vec![s.cups]), ExceptionKind::ObjectClassNotPublished);
    // C publishes the class, but not this attribute; the whole set is refused (7.1.5).
    s.c.publish(SODA, &["Flavor"]);
    s.c.subscribe(SODA, BOTH);
    let _: proto::DiscoverObjectInstance = s.c.expect();
    s.c.expect_exception(acquire(vec![s.cups]), ExceptionKind::AttributeNotPublished);
    s.c.expect_exception(acquire(vec![s.cups, s.flavor]), ExceptionKind::AttributeNotPublished);
    s.quiet();
    assert!(owns(&s.a, s.instance, s.flavor));
    // Nothing of the refused set is pending: C may stop publishing (5.3.3).
    om::unpublish(&s.c, SODA, &["Flavor"]);
}

#[test]
fn acquisition_asks_the_owner_to_release_once_per_invocation_7_8_7_11() {
    let s = scene();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups, s.flavor],
        "give"
    ));
    // 7.11: a single invocation for the acquisition, with all qualifying attributes and its tag.
    let release: proto::RequestAttributeOwnershipRelease = s.a.expect();
    assert_eq!(release.object_instance, Some(s.instance.to_proto()));
    assert_eq!(release.candidate_attributes, hs([s.cups, s.flavor]));
    assert_eq!(release.user_supplied_tag, bytes("give"));
    // 7.8.4 a: no change of ownership by the request alone.
    assert!(owns(&s.a, s.instance, s.cups) && !owns(&s.b, s.instance, s.cups));
    // 7.8: repeating the request for an attribute in Acquisition Pending changes nothing and the
    // owner is not asked again.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups],
        "give now"
    ));
    s.quiet();
    // 7.8.4 b: the acquiring federate cannot stop publishing while the request is pending.
    let unpublish = proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(s.b.object_class(SODA).to_proto()),
        attributes: Some(s.b.attribute_set(s.b.object_class(SODA), &["NumberCups"])),
    };
    s.b.expect_exception(unpublish, ExceptionKind::OwnershipAcquisitionPending);
    // The owner answers with 7.13 for one attribute: B is notified with the tag of 7.13 (7.1.4).
    let divested = s.a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        s.instance,
        attributes = [s.cups],
        "take it"
    ));
    assert_eq!(divested.result, hs([s.cups]));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.secured_attributes, hs([s.cups]));
    assert_eq!(acquired.user_supplied_tag, bytes("take it"));
    assert!(owns(&s.b, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
}

#[test]
fn acquisition_of_an_unowned_attribute_is_granted_at_once_7_8() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    // A publishes NumberCups only: Flavor is unowned from the registration on (7.1).
    let class = a.publish(SODA, &["NumberCups"]);
    b.publish(SODA, BOTH);
    b.subscribe(SODA, BOTH);
    let flavor = a.attribute(class, "Flavor");
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    // Nobody divested Flavor: the RTI is not required to look for an owner (7.1), nothing is offered.
    b.expect_no_callbacks();
    b.call_ok(req!(AttributeOwnershipAcquisitionRequest, instance, desired_attributes = [flavor], "t"));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, hs([flavor]));
    assert!(owns(&b, instance, flavor));
    a.expect_no_callbacks();
}

#[test]
fn acquisition_overrides_acquisition_if_available_7_8() {
    let s = scene();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups],
        "if available"
    ));
    let _: proto::RequestDivestitureConfirmation = s.a.expect();
    // Willing to Acquire cannot be cancelled explicitly (7.15) ...
    s.b.expect_exception(
        req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::AttributeAcquisitionWasNotRequested,
    );
    // ... but 7.8 overrides it (7.1.2.2): B is in Acquisition Pending, the owner is not asked again.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups],
        "really"
    ));
    s.quiet();
    s.b.expect_exception(
        req!(AttributeOwnershipAcquisitionIfAvailableRequest, s.instance, desired_attributes = [s.cups], "x"),
        ExceptionKind::AttributeAlreadyBeingAcquired,
    );
    s.b.call_ok(req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]));
    let cancelled: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
    assert_eq!(cancelled.attributes, hs([s.cups]));
}

// ---------------------------------------------------------------------------------------------------
// 7.9 Attribute Ownership Acquisition If Available, 7.10 Attribute Ownership Unavailable †

#[test]
fn acquisition_if_available_exceptions_7_9() {
    common_exceptions(
        |object_instance, attributes| proto::AttributeOwnershipAcquisitionIfAvailableRequest {
            object_instance: Some(object_instance),
            desired_attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    let if_available = |attributes: Vec<AttributeHandle>| {
        req!(
            AttributeOwnershipAcquisitionIfAvailableRequest,
            s.instance,
            desired_attributes = attributes,
            "t"
        )
    };
    s.a.expect_exception(if_available(vec![s.cups]), ExceptionKind::FederateOwnsAttributes);
    s.d.expect_exception(if_available(vec![s.cups]), ExceptionKind::ObjectClassNotPublished);
    s.c.publish(SODA, &["Flavor"]);
    s.c.subscribe(SODA, BOTH);
    let _: proto::DiscoverObjectInstance = s.c.expect();
    s.c.expect_exception(if_available(vec![s.cups, s.flavor]), ExceptionKind::AttributeNotPublished);
    // 7.9.3 h: a request made with 7.8 is pending for one attribute of the set.
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "t"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.b.expect_exception(if_available(vec![s.cups, s.flavor]), ExceptionKind::AttributeAlreadyBeingAcquired);
    // The refused set left no trace: no answer for Flavor, the owner was not told anything.
    s.quiet();
}

#[test]
fn acquisition_if_available_is_answered_per_attribute_7_9_7_10() {
    let s = scene();
    // Flavor is unowned, NumberCups has an owner in Not Divesting.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        "left"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups, s.flavor],
        "if you can"
    ));
    // 7.9: for each attribute either a notification or "unavailable"; the owner hears nothing.
    let mut granted = None;
    let mut refused = None;
    for callback in s.b.callbacks() {
        match callback {
            Callback::AttributeOwnershipAcquisitionNotification(m) => granted = Some(m),
            Callback::AttributeOwnershipUnavailable(m) => refused = Some(m),
            other => panic!("unexpected callback {other:?}"),
        }
    }
    let (granted, refused) = (granted.expect("a notification"), refused.expect("an unavailable"));
    assert_eq!(granted.secured_attributes, hs([s.flavor]));
    assert_eq!(refused.object_instance, Some(s.instance.to_proto()));
    assert_eq!(refused.attributes, hs([s.cups]));
    s.a.expect_no_callbacks();
    assert!(owns(&s.b, s.instance, s.flavor) && owns(&s.a, s.instance, s.cups));
    // 7.10.4 b: nothing is pending, B may stop publishing NumberCups.
    om::unpublish(&s.b, SODA, &["NumberCups"]);
}

#[test]
fn acquisition_if_available_waits_for_a_divesting_owner_7_9() {
    let s = scene();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups],
        "willing"
    ));
    // 7.1.4: the tag of 7.9 comes with the request for confirmation; never a request to release.
    let confirmation: proto::RequestDivestitureConfirmation = s.a.expect();
    assert_eq!(confirmation.user_supplied_tag, bytes("willing"));
    // 7.9: repeated in Willing to Acquire, the state stays and nobody is told anything.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups],
        "still willing"
    ));
    s.quiet();
    // 7.9.4 b: no unpublishing while willing to acquire.
    let class = s.b.object_class(SODA);
    let unpublish = proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(s.b.attribute_set(class, &["NumberCups"])),
    };
    s.b.expect_exception(unpublish, ExceptionKind::OwnershipAcquisitionPending);
    // The owner changes its mind: the federate that was willing to acquire is told "unavailable".
    s.a.call_ok(req!(
        CancelNegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups]
    ));
    let refused: proto::AttributeOwnershipUnavailable = s.b.expect();
    assert_eq!(refused.attributes, hs([s.cups]));
    assert!(owns(&s.a, s.instance, s.cups));
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.12 Attribute Ownership Release Denied

#[test]
fn release_denied_exceptions_7_12() {
    common_exceptions(
        |object_instance, attributes| proto::AttributeOwnershipReleaseDeniedRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    s.b.expect_exception(
        req!(AttributeOwnershipReleaseDeniedRequest, s.instance, attributes = [s.cups], "no"),
        ExceptionKind::AttributeNotOwned,
    );
    // 7.1.5: the acquisition of NumberCups survives a denial that is refused because of Flavor.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        ""
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "t"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.a.expect_exception(
        req!(AttributeOwnershipReleaseDeniedRequest, s.instance, attributes = [s.cups, s.flavor], "no"),
        ExceptionKind::AttributeNotOwned,
    );
    s.quiet();
    s.b.call_ok(req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]));
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
}

#[test]
fn release_denied_ends_the_pending_acquisitions_with_its_tag_7_12_7_10() {
    let s = scene();
    s.c.publish(SODA, BOTH);
    s.c.subscribe(SODA, BOTH);
    let _: proto::DiscoverObjectInstance = s.c.expect();
    // Without a pending acquisition the service has no effect.
    s.a.call_ok(req!(
        AttributeOwnershipReleaseDeniedRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "nobody asked"
    ));
    s.quiet();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups, s.flavor],
        "b"
    ));
    s.c.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "c"));
    assert_eq!(s.a.take::<proto::RequestAttributeOwnershipRelease>().len(), 2);
    s.a.call_ok(req!(AttributeOwnershipReleaseDeniedRequest, s.instance, attributes = [s.cups], "keep it"));
    // 7.12: every pending acquisition of the attribute ends with "unavailable" and the tag (7.1.4).
    for federate in [&s.b, &s.c] {
        let refused: proto::AttributeOwnershipUnavailable = federate.expect();
        assert_eq!(refused.object_instance, Some(s.instance.to_proto()));
        assert_eq!(refused.attributes, hs([s.cups]));
        assert_eq!(refused.user_supplied_tag, bytes("keep it"));
    }
    // 7.12.4 a: no change of ownership; the acquisition of Flavor, not denied, is still pending.
    assert!(owns(&s.a, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
    s.b.expect_exception(
        req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::AttributeAcquisitionWasNotRequested,
    );
    s.b.call_ok(req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.flavor]));
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
    // 7.10.4 b: C has nothing pending any more.
    om::unpublish(&s.c, SODA, BOTH);
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.13 Attribute Ownership Divestiture If Wanted

#[test]
fn divestiture_if_wanted_exceptions_7_13() {
    common_exceptions(
        |object_instance, attributes| proto::AttributeOwnershipDivestitureIfWantedRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    s.b.expect_exception(
        req!(AttributeOwnershipDivestitureIfWantedRequest, s.instance, attributes = [s.cups], "t"),
        ExceptionKind::AttributeNotOwned,
    );
    // 7.1.5: NumberCups is wanted, but the set holds an attribute the caller does not own.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        ""
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "t"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.a.expect_exception(
        req!(AttributeOwnershipDivestitureIfWantedRequest, s.instance, attributes = [s.cups, s.flavor], "t"),
        ExceptionKind::AttributeNotOwned,
    );
    assert!(owns(&s.a, s.instance, s.cups));
    s.quiet();
}

#[test]
fn divestiture_if_wanted_returns_what_was_divested_7_13() {
    let s = scene();
    // Nobody is acquiring: nothing is divested, nothing changes, nobody is told.
    let divested = s.a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "anyone"
    ));
    assert_eq!(divested.result, hs([]));
    s.quiet();
    // 7.13: this was the conclusion of the attempt: a later acquisition asks the owner to release.
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "b"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    let divested = s.a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "wanted"
    ));
    // The returned set is the subset that was divested (7.13.2); the rest stays with the caller.
    assert_eq!(divested.result, hs([s.cups]));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.secured_attributes, hs([s.cups]));
    assert_eq!(acquired.user_supplied_tag, bytes("wanted"));
    assert!(owns(&s.b, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
    s.quiet();
}

#[test]
fn divestiture_if_wanted_leaves_a_negotiated_divestiture_pending_7_13() {
    let s = scene();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.cups],
        "willing"
    ));
    let _: proto::RequestDivestitureConfirmation = s.a.expect();
    // 7.3: the negotiated divestiture may be completed by other means, here 7.13 for NumberCups; for
    // Flavor (kept) the history state of Figure 16 applies: still Waiting for a New Owner to be Found.
    let divested = s.a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "direct"
    ));
    assert_eq!(divested.result, hs([s.cups]));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    assert_eq!(acquired.user_supplied_tag, bytes("direct"));
    s.a.expect_exception(
        req!(NegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.flavor], "x"),
        ExceptionKind::AttributeAlreadyBeingDivested,
    );
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.14 Cancel Negotiated Attribute Ownership Divestiture

#[test]
fn cancel_negotiated_divestiture_exceptions_7_14() {
    common_exceptions(
        |object_instance, attributes| proto::CancelNegotiatedAttributeOwnershipDivestitureRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    let cancel = |attributes: Vec<AttributeHandle>| {
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = attributes)
    };
    // Precedence: the caller does not own the attribute (and never tried to divest it).
    s.b.expect_exception(cancel(vec![s.cups]), ExceptionKind::AttributeNotOwned);
    s.a.expect_exception(cancel(vec![s.cups]), ExceptionKind::AttributeDivestitureWasNotRequested);
    // 7.1.5: one attribute of the set is not a candidate; the divestiture of the other one stays.
    s.a.call_ok(req!(NegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.cups], "o"));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.a.expect_exception(cancel(vec![s.cups, s.flavor]), ExceptionKind::AttributeDivestitureWasNotRequested);
    s.a.expect_exception(
        req!(NegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.cups], "x"),
        ExceptionKind::AttributeAlreadyBeingDivested,
    );
    s.quiet();
}

#[test]
fn cancel_negotiated_divestiture_returns_to_not_divesting_7_14() {
    let s = scene();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "offer"
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    // From Waiting for a New Owner to be Found (Flavor) and from Completing Divestiture (NumberCups).
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "b"));
    let _: proto::RequestDivestitureConfirmation = s.a.expect();
    s.a.call_ok(req!(
        CancelNegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups, s.flavor]
    ));
    // 7.14.4: not available for divestiture any more; cancelling is guaranteed to succeed (7.1.2.1).
    assert!(owns(&s.a, s.instance, s.cups) && owns(&s.a, s.instance, s.flavor));
    s.a.expect_exception(
        req!(ConfirmDivestitureRequest, s.instance, confirmed_attributes = [s.cups], "late"),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    s.a.expect_exception(
        req!(CancelNegotiatedAttributeOwnershipDivestitureRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    // The acquisition of B (7.8) stays pending (7.8: until granted, denied or cancelled). The owner,
    // now in Not Divesting, is asked to release, as 7.8 requires for an owner in that state.
    let release: proto::RequestAttributeOwnershipRelease = s.a.expect();
    assert_eq!(release.candidate_attributes, hs([s.cups]));
    assert_eq!(release.user_supplied_tag, bytes("b"));
    s.b.expect_no_callbacks();
    // Not Divesting again: 7.9 is refused at once, and a new negotiated divestiture is possible.
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.flavor],
        "t"
    ));
    let _: proto::AttributeOwnershipUnavailable = s.b.expect();
    s.a.call_ok(req!(
        NegotiatedAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        "2"
    ));
    s.a.expect_no_callbacks();
    // B was asked for Flavor by the first divestiture; the second one is another invocation (7.4).
    let offer: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    assert_eq!(offer.user_supplied_tag, bytes("2"));
}

// ---------------------------------------------------------------------------------------------------
// 7.15 Cancel Attribute Ownership Acquisition, 7.16 Confirm Attribute Ownership Acquisition
// Cancellation †

#[test]
fn cancel_acquisition_exceptions_7_15() {
    common_exceptions(
        |object_instance, attributes| proto::CancelAttributeOwnershipAcquisitionRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
    let s = scene();
    let cancel = |attributes: Vec<AttributeHandle>| {
        req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = attributes)
    };
    s.a.expect_exception(cancel(vec![s.cups]), ExceptionKind::AttributeAlreadyOwned);
    s.b.expect_exception(cancel(vec![s.cups]), ExceptionKind::AttributeAcquisitionWasNotRequested);
    // 7.1.5: Flavor was not requested; the acquisition of NumberCups stays pending.
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.cups], "t"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.b.expect_exception(cancel(vec![s.cups, s.flavor]), ExceptionKind::AttributeAcquisitionWasNotRequested);
    s.quiet();
    // Precedence: B comes to own Flavor; "already owned" outranks "was not requested".
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.flavor],
        ""
    ));
    let _: proto::RequestAttributeOwnershipAssumption = s.b.expect();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionIfAvailableRequest,
        s.instance,
        desired_attributes = [s.flavor],
        "t"
    ));
    let _: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    s.b.expect_exception(cancel(vec![s.cups, s.flavor]), ExceptionKind::AttributeAlreadyOwned);
    // NumberCups is still pending and can be cancelled.
    s.b.call_ok(cancel(vec![s.cups]));
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
}

#[test]
fn cancel_acquisition_is_confirmed_in_one_callback_7_15_7_16() {
    let s = scene();
    s.b.call_ok(req!(
        AttributeOwnershipAcquisitionRequest,
        s.instance,
        desired_attributes = [s.cups, s.flavor],
        "b"
    ));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.b.call_ok(req!(
        CancelAttributeOwnershipAcquisitionRequest,
        s.instance,
        attributes = [s.cups, s.flavor]
    ));
    // 7.16: at most one confirmation per cancellation, with all qualifying attributes.
    let cancelled: proto::ConfirmAttributeOwnershipAcquisitionCancellation = s.b.expect();
    assert_eq!(cancelled.object_instance, Some(s.instance.to_proto()));
    assert_eq!(cancelled.attributes, hs([s.cups, s.flavor]));
    assert!(!owns(&s.b, s.instance, s.cups) && owns(&s.a, s.instance, s.cups));
    // The request is gone: a later divestiture if wanted finds nobody (7.13), and B may stop
    // publishing (7.16.4 b) and acquire again later.
    let divested = s.a.call_ok(req!(
        AttributeOwnershipDivestitureIfWantedRequest,
        s.instance,
        attributes = [s.cups, s.flavor],
        "t"
    ));
    assert_eq!(divested.result, hs([]));
    s.b.expect_exception(
        req!(CancelAttributeOwnershipAcquisitionRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::AttributeAcquisitionWasNotRequested,
    );
    om::unpublish(&s.b, SODA, &["Flavor"]);
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.17 Query Attribute Ownership, 7.18 Inform Attribute Ownership †

#[test]
fn query_ownership_exceptions_7_17() {
    common_exceptions(
        |object_instance, attributes| proto::QueryAttributeOwnershipRequest {
            object_instance: Some(object_instance),
            attributes: Some(attributes),
        },
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
    );
}

#[test]
fn query_ownership_informs_once_per_owner_7_17_7_18() {
    let s = scene();
    let privilege = s.a.attribute(s.a.object_class(SODA), "HLAprivilegeToDeleteObject");
    // B takes Flavor, so that the instance has two owning federates.
    s.b.call_ok(req!(AttributeOwnershipAcquisitionRequest, s.instance, desired_attributes = [s.flavor], "t"));
    let _: proto::RequestAttributeOwnershipRelease = s.a.expect();
    s.a.call_ok(req!(AttributeOwnershipDivestitureIfWantedRequest, s.instance, attributes = [s.flavor], "t"));
    let _: proto::AttributeOwnershipAcquisitionNotification = s.b.expect();
    // Any federate that knows the instance may ask, also about attributes it cannot own (D).
    s.d.call_ok(req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups, privilege]));
    let inform: proto::InformAttributeOwnership = s.d.expect();
    assert_eq!(inform.object_instance, Some(s.instance.to_proto()));
    assert_eq!(inform.attributes, hs([s.cups, privilege]));
    assert_eq!(inform.federate, Some(s.a.handle.to_proto()));
    // 7.17: one invocation per owner of queried attributes, one more for the unowned ones.
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        ""
    ));
    s.b.callbacks();
    s.b.call_ok(req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups, s.flavor, privilege]));
    let callbacks = s.b.callbacks();
    assert_eq!(callbacks.len(), 3, "{callbacks:?}");
    let mut seen = BTreeMap::new();
    for callback in callbacks {
        match callback {
            Callback::InformAttributeOwnership(m) => {
                assert_eq!(m.object_instance, Some(s.instance.to_proto()));
                seen.insert(Some(federate_of(&m.federate)), m.attributes);
            }
            Callback::AttributeIsNotOwned(m) => {
                assert_eq!(m.object_instance, Some(s.instance.to_proto()));
                seen.insert(None, m.attributes);
            }
            other => panic!("unexpected callback {other:?}"),
        }
    }
    assert_eq!(seen[&Some(s.a.handle)], hs([privilege]));
    assert_eq!(seen[&Some(s.b.handle)], hs([s.flavor]));
    assert_eq!(seen[&None], hs([s.cups]));
    // 7.17.4: the query changes nothing.
    assert!(owns(&s.b, s.instance, s.flavor) && owns(&s.a, s.instance, privilege));
}

#[test]
fn inform_ownership_never_follows_the_removal_of_the_instance_7_18() {
    let s = scene();
    s.b.call_ok(req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups, s.flavor]));
    s.a.delete(s.instance, "gone");
    // 7.18: no answer is invoked on a federate after Remove Object Instance † for the instance. The
    // answer was issued while B knew the instance (7.18.3 c) and callbacks keep their order, so it
    // precedes the removal; nothing about the instance follows it.
    let callbacks = s.b.callbacks();
    let [Callback::InformAttributeOwnership(inform), Callback::RemoveObjectInstance(removed)] =
        callbacks.as_slice()
    else {
        panic!("expected the answer, then the removal: {callbacks:?}");
    };
    assert_eq!(inform.attributes, hs([s.cups, s.flavor]));
    assert_eq!(removed.object_instance, Some(s.instance.to_proto()));
    let _: proto::RemoveObjectInstance = s.d.expect();
    s.b.expect_exception(
        req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    s.quiet();
}

/// 7.17.3 c, 7.18.3 c with 6.17.4: the revealing case of the rule above. After a deletion sent in
/// timestamp order the object instance still exists and its deleter still knows it, but a federate
/// that was told to remove it does not: its query is refused and it gets no answer.
#[test]
fn a_federate_told_to_remove_the_instance_in_timestamp_order_gets_no_answer_7_18() {
    let s = scene();
    s.a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    let _: proto::TimeRegulationEnabled = s.a.expect();
    let deleted = s.a.call_ok(proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(s.instance.to_proto()),
        user_supplied_tag: bytes("later"),
        time: Some(time_f64(5.0)),
    });
    assert!(deleted.result.expect("a retraction return").retraction_handle_is_valid);
    let _: proto::RemoveObjectInstanceWithTime = s.b.expect();
    let _: proto::RemoveObjectInstanceWithTime = s.d.expect();
    // Witness: the instance is still there for A, whose query is answered.
    s.a.call_ok(req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups, s.flavor]));
    let inform: proto::InformAttributeOwnership = s.a.expect();
    assert_eq!(inform.federate, Some(s.a.handle.to_proto()));
    // B does not know it any more: no query, no answer.
    s.b.expect_exception(
        req!(QueryAttributeOwnershipRequest, s.instance, attributes = [s.cups]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    s.b.expect_exception(
        proto::IsAttributeOwnedByFederateRequest {
            object_instance: Some(s.instance.to_proto()),
            attribute: Some(s.cups.to_proto()),
        },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    s.quiet();
}

// ---------------------------------------------------------------------------------------------------
// 7.19 Is Attribute Owned By Federate

#[test]
fn is_attribute_owned_by_federate_7_19() {
    let s = scene();
    let ask = |object_instance: proto::ObjectInstanceHandle, attribute: proto::AttributeHandle| {
        proto::IsAttributeOwnedByFederateRequest {
            object_instance: Some(object_instance),
            attribute: Some(attribute),
        }
    };
    let instance = s.instance.to_proto();
    // The indicator is about the caller, for owned, foreign-owned and unowned attributes alike.
    assert!(s.a.call_ok(ask(instance.clone(), s.cups.to_proto())).result);
    assert!(!s.b.call_ok(ask(instance.clone(), s.cups.to_proto())).result);
    assert!(!s.d.call_ok(ask(instance.clone(), s.cups.to_proto())).result);
    s.a.call_ok(req!(
        UnconditionalAttributeOwnershipDivestitureRequest,
        s.instance,
        attributes = [s.cups],
        ""
    ));
    assert!(!s.a.call_ok(ask(instance.clone(), s.cups.to_proto())).result);
    s.b.callbacks();

    s.a.expect_exception(
        ask(object_instance(424_242), s.cups.to_proto()),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    let malformed = proto::ObjectInstanceHandle { data: bytes([1u8]) };
    s.a.expect_exception(ask(malformed, s.cups.to_proto()), ExceptionKind::ObjectInstanceNotKnown);
    // Precedence: the instance is not known and the attribute is not available.
    s.c.expect_exception(ask(instance.clone(), s.foreign.to_proto()), ExceptionKind::ObjectInstanceNotKnown);
    s.a.expect_exception(ask(instance.clone(), s.foreign.to_proto()), ExceptionKind::AttributeNotDefined);
    s.d.expect_exception(ask(instance.clone(), s.flavor.to_proto()), ExceptionKind::AttributeNotDefined);
    let bad = proto::AttributeHandle { data: bytes([1u8, 2]) };
    s.a.expect_exception(ask(instance.clone(), bad), ExceptionKind::AttributeNotDefined);
    let no_attribute =
        proto::IsAttributeOwnedByFederateRequest { object_instance: Some(instance.clone()), attribute: None };
    s.a.expect_exception(no_attribute, ExceptionKind::AttributeNotDefined);
    s.quiet();

    let unknown = || ask(object_instance(424_242), s.foreign.to_proto());
    s.rti.open().expect_exception(unknown(), ExceptionKind::NotConnected);
    s.rti.connect().expect_exception(unknown(), ExceptionKind::FederateNotExecutionMember);
    s.a.call_ok(proto::RequestFederationSaveRequest { label: "S".to_owned() });
    s.b.expect_exception(unknown(), ExceptionKind::SaveInProgress);
    for federate in s.all() {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    s.a.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
    s.b.expect_exception(unknown(), ExceptionKind::RestoreInProgress);
}
