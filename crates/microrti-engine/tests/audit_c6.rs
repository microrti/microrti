//! Audit of declaration management (clause 5) and of the first half of object management (6.2 to
//! 6.18) against the service clauses: the exceptions the other test files reach only through helpers,
//! the argument rules that had no test of their own, and Local Delete Object Instance (6.18) for an
//! object instance that still has messages in the queues of the federate.
//!
//! Every test names the request message and the exception it is about. The second half of clause 6 is
//! in `audit_c6_b.rs`.

use crate::common;
use crate::om;

use common::ExceptionKind::*;
use common::*;
use om::*;

const TIME_FOM: &str = include_str!("data/TimeFOM.xml");
const TRACK: &str = "Track";

fn acquire(
    instance: ObjectInstanceHandle,
    attributes: proto::AttributeHandleSet,
) -> proto::AttributeOwnershipAcquisitionRequest {
    proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(attributes),
        user_supplied_tag: bytes("pull"),
    }
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Reserve Object Instance Name (6.2) and the result of Object Instance Name Reserved † (6.3).
#[track_caller]
fn reserve(federate: &TestFederate, name: &str) -> bool {
    federate.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: name.to_owned() });
    match federate.expect_callback() {
        Callback::ObjectInstanceNameReservationSucceeded(m) => {
            assert_eq!(m.object_instance_name, name);
            true
        }
        Callback::ObjectInstanceNameReservationFailed(m) => {
            assert_eq!(m.object_instance_name, name);
            false
        }
        other => panic!("expected the result of the reservation, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------------
// clause 5

/// 5.3.3 f, 5.3.5 a for the alternative without attribute set: the whole class cannot be unpublished
/// while the federate is acquiring an instance attribute whose class attribute it publishes there.
#[test]
fn unpublishing_the_object_class_is_refused_while_an_acquisition_is_pending() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups"]);
    b.publish(SODA, &["NumberCups"]);
    let drink = b.publish(DRINK, &["NumberCups"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    b.call_ok(acquire(instance, handles([cups])));
    let _: proto::RequestAttributeOwnershipRelease = one(&a);

    let whole = || proto::UnpublishObjectClassRequest { object_class: Some(soda.to_proto()) };
    b.expect_exception(whole(), OwnershipAcquisitionPending);
    nothing(&a);
    nothing(&b);
    // The refused invocation unpublished nothing: the class can still be registered.
    b.call_ok(proto::RegisterObjectInstanceRequest { object_class: Some(soda.to_proto()) });
    // Only what is to be unpublished counts: another object class, and an attribute of this class
    // that the federate does not publish, are not concerned by the acquisition.
    b.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(drink.to_proto()) });
    b.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(handles([flavor])),
    });
    b.expect_exception(whole(), OwnershipAcquisitionPending);

    // Once the acquisition is cancelled the class is unpublished, with its consequences (5.3.4 d).
    b.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([cups])),
    });
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = one(&b);
    b.call_ok(whole());
    b.expect_exception(
        proto::RegisterObjectInstanceRequest { object_class: Some(soda.to_proto()) },
        ObjectClassNotPublished,
    );
}

/// 5.3 and 5.9: the alternatives with an attribute set remove nothing for an empty set, where the
/// alternatives without a set remove everything.
#[test]
fn an_empty_attribute_set_unpublishes_and_unsubscribes_nothing() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);

    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(handles([])),
    });
    b.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(handles([])),
    });
    // a still owns and updates, b still reflects, and a can still register.
    a.update(instance, &[(cups, "1")], "kept");
    let reflection: proto::ReflectAttributeValues = one(&b);
    assert_eq!(values_of(&reflection.attribute_values), values([(cups, "1")]));
    a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);

    // Without the set, everything of the class goes.
    b.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(soda.to_proto()) });
    a.update(instance, &[(cups, "2")], "unsubscribed");
    nothing(&b);
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(soda.to_proto()) });
    let update = proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(cups.0, "3")])),
        user_supplied_tag: bytes("unpublished"),
    };
    a.expect_exception(update, AttributeNotOwned);
}

/// 5.8: an invocation with an empty set of attributes does not change whether the attributes
/// subscribed so far are subscribed actively or passively, whatever alternative is used.
#[test]
fn subscribing_an_empty_set_keeps_the_nature_of_the_subscriptions() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let class = || Some(soda.to_proto());
    let none = || Some(handles([]));
    let cups = || Some(b.attribute_set(soda, &["NumberCups"]));

    b.call_ok(proto::SubscribeObjectClassAttributesRequest { object_class: class(), attributes: cups() });
    assert_eq!(told(&a), [Told::StartRegistration(soda)]);
    b.call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest {
        object_class: class(),
        attributes: none(),
    });
    b.call_ok(proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
        object_class: class(),
        attributes: none(),
        update_rate_designator: "Low".to_owned(),
    });
    nothing(&a);
    // The same alternative with the attribute replaces the active subscription by a passive one.
    b.call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest {
        object_class: class(),
        attributes: cups(),
    });
    assert_eq!(told(&a), [Told::StopRegistration(soda)]);
    b.call_ok(proto::SubscribeObjectClassAttributesRequest { object_class: class(), attributes: none() });
    b.call_ok(proto::SubscribeObjectClassAttributesWithRateRequest {
        object_class: class(),
        attributes: none(),
        update_rate_designator: "Low".to_owned(),
    });
    nothing(&a);
    // An empty set subscribes nothing, but its update rate designator is still an argument (5.8.5 c).
    b.expect_exception(
        proto::SubscribeObjectClassAttributesWithRateRequest {
            object_class: class(),
            attributes: none(),
            update_rate_designator: "NoSuchRate".to_owned(),
        },
        InvalidUpdateRateDesignator,
    );
    nothing(&b);
}

// ---------------------------------------------------------------------------------------------------
// object instance names (6.2 to 6.7)

/// 6.4.5 a: the name must be reserved by the invoking federate at the moment of the invocation.
#[test]
fn release_object_instance_name_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let release = |name: &str| proto::ReleaseObjectInstanceNameRequest { object_instance_name: name.into() };

    a.expect_exception(release("never-reserved"), ObjectInstanceNameNotReserved);
    a.expect_exception(release(""), ObjectInstanceNameNotReserved);
    assert!(reserve(&a, "table"));
    // Reserved, but by another federate; and a failed reservation reserves nothing.
    b.expect_exception(release("table"), ObjectInstanceNameNotReserved);
    assert!(!reserve(&b, "table"));
    b.expect_exception(release("table"), ObjectInstanceNameNotReserved);
    // The refused invocations released nothing.
    assert!(!reserve(&b, "table"));
    a.call_ok(release("table"));
    a.expect_exception(release("table"), ObjectInstanceNameNotReserved);
    nothing(&a);
    // Released, the name is available to any federate (6.4).
    assert!(reserve(&b, "table"));
    // The name the RTI gave an object instance is not a reservation of anybody.
    a.publish(SODA, &["NumberCups"]);
    let instance = a.register(SODA);
    let name =
        a.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) }).result;
    a.expect_exception(release(&name), ObjectInstanceNameNotReserved);
}

/// 6.5.5 a and b: an empty name set, and one illegal name, which aborts the reservation of all.
#[test]
fn reserve_multiple_object_instance_names_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let reserve_all = |names: Vec<String>| proto::ReserveMultipleObjectInstanceNamesRequest {
        object_instance_names: names,
    };

    a.expect_exception(reserve_all(vec![]), NameSetWasEmpty);
    a.expect_exception(reserve_all(names(&["one", "HLAtwo", "three"])), IllegalName);
    a.expect_exception(reserve_all(names(&["HLA"])), IllegalName);
    // No result is announced for a refused invocation, and no name of the set was reserved.
    nothing(&a);
    assert!(reserve(&b, "one"));
    assert!(reserve(&b, "three"));

    // The result of a legal set comes with Multiple Object Instance Names Reserved † (6.6), also for a
    // single name, never with Object Instance Name Reserved † (6.5).
    a.call_ok(reserve_all(names(&["four"])));
    let reserved: proto::MultipleObjectInstanceNameReservationSucceeded = one(&a);
    assert_eq!(reserved.object_instance_names, names(&["four"]));
    a.call_ok(reserve_all(names(&["five", "one"])));
    let failed: proto::MultipleObjectInstanceNameReservationFailed = one(&a);
    assert_eq!(failed.object_instance_names, names(&["five", "one"]));
    // "five" was not reserved by the failed attempt; "hla" is legal: the prefix is exactly "HLA".
    assert!(reserve(&b, "five"));
    a.call_ok(reserve_all(names(&["hla", "xHLA"])));
    let _: proto::MultipleObjectInstanceNameReservationSucceeded = one(&a);
}

/// 6.7.5 a: one name the federate does not hold aborts the release of all names of the set.
#[test]
fn release_multiple_object_instance_names_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let release_all = |names: Vec<String>| proto::ReleaseMultipleObjectInstanceNamesRequest {
        object_instance_names: names,
    };
    a.call_ok(proto::ReserveMultipleObjectInstanceNamesRequest {
        object_instance_names: names(&["one", "two"]),
    });
    let _: proto::MultipleObjectInstanceNameReservationSucceeded = one(&a);
    assert!(reserve(&b, "three"));

    a.expect_exception(release_all(names(&["one", "never-reserved"])), ObjectInstanceNameNotReserved);
    a.expect_exception(release_all(names(&["one", "two", "three"])), ObjectInstanceNameNotReserved);
    b.expect_exception(release_all(names(&["one"])), ObjectInstanceNameNotReserved);
    // Nothing was released: nobody else can reserve the names.
    assert!(!reserve(&b, "one"));
    assert!(!reserve(&b, "two"));

    // A name reserved with the single service is released by the multiple one and conversely (6.4.3 d).
    assert!(reserve(&a, "four"));
    a.call_ok(release_all(names(&["one", "four"])));
    a.call_ok(proto::ReleaseObjectInstanceNameRequest { object_instance_name: "two".to_owned() });
    a.expect_exception(release_all(names(&["one"])), ObjectInstanceNameNotReserved);
    for name in ["one", "two", "four"] {
        assert!(reserve(&b, name), "{name} is available again");
    }
    nothing(&a);
}

// ---------------------------------------------------------------------------------------------------
// Update Attribute Values with timestamp (6.10)

/// 6.10.5 a to d for the alternative with timestamp, and their precedence.
#[test]
fn update_attribute_values_with_time_exceptions() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    let update = |instance: ObjectInstanceHandle, attribute: AttributeHandle, time| {
        proto::UpdateAttributeValuesWithTimeRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(attribute.0, "v")])),
            user_supplied_tag: bytes("refused"),
            time,
        }
    };
    let now = || Some(time_f64(1.0));
    let malformed = || Some(proto::LogicalTime { data: bytes("abc") });
    let unknown = ObjectInstanceHandle(99);
    let no_attribute = AttributeHandle(9999);

    a.expect_exception(update(unknown, cups, now()), ObjectInstanceNotKnown);
    c.expect_exception(update(instance, cups, now()), ObjectInstanceNotKnown);
    a.expect_exception(update(instance, no_attribute, now()), AttributeNotDefined);
    // Flavor is not published by a, so a does not own it; b owns nothing of the instance.
    a.expect_exception(update(instance, flavor, now()), AttributeNotOwned);
    b.expect_exception(update(instance, cups, now()), AttributeNotOwned);
    a.expect_exception(update(instance, cups, None), InvalidLogicalTime);
    a.expect_exception(update(instance, cups, malformed()), InvalidLogicalTime);
    a.expect_exception(update(instance, cups, Some(time_f64(f64::NAN))), InvalidLogicalTime);
    // The federation execution uses HLAfloat64Time: an HLAinteger64Time value of the same size is
    // read as a float, so only the size can be wrong.
    a.expect_exception(update(instance, cups, Some(proto::LogicalTime::default())), InvalidLogicalTime);
    // Precedence: the later an exception is listed in 6.10.5, the earlier it is found.
    a.expect_exception(update(unknown, no_attribute, malformed()), ObjectInstanceNotKnown);
    a.expect_exception(update(instance, no_attribute, malformed()), AttributeNotDefined);
    a.expect_exception(update(instance, flavor, malformed()), AttributeNotOwned);
    // A refused update reaches nobody.
    nothing(&b);
    a.call_ok(update(instance, cups, now()));
    let reflection: proto::ReflectAttributeValuesWithTime = one(&b);
    assert_eq!(reflection.user_supplied_tag, bytes("refused"));
}

// ---------------------------------------------------------------------------------------------------
// logical time: 6.10.3 i and 6.18 with queued messages

/// A federation execution `T` with the time FOM and `HLAinteger64Time`: `A` is time-regulating with
/// lookahead 1 and owns one `Track`, `B` is time-constrained, without asynchronous delivery, and has
/// discovered the track.
struct Tracks {
    a: TestFederate,
    b: TestFederate,
    track: ObjectClassHandle,
    instance: ObjectInstanceHandle,
    position: AttributeHandle,
    label: AttributeHandle,
}

fn tracks(rti: &TestRti) -> Tracks {
    rti.connect().call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
        federation_name: "T".to_owned(),
        fom_modules: Some(module_set([file_module("TimeFOM.xml", TIME_FOM)])),
        logical_time_implementation_name: TimeKind::Integer64.name().to_owned(),
    });
    let (a, b) = (rti.join("T", "A"), rti.join("T", "B"));
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = one(&a);
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = one(&b);
    let track = a.publish(TRACK, &["Position", "Label"]);
    let (position, label) = (a.attribute(track, "Position"), a.attribute(track, "Label"));
    b.subscribe(TRACK, &["Position", "Label"]);
    let instance = a.register(TRACK);
    let _: proto::DiscoverObjectInstance = one(&b);
    Tracks { a, b, track, instance, position, label }
}

fn update_at(
    instance: ObjectInstanceHandle,
    attribute: AttributeHandle,
    tag: &str,
    time: i64,
) -> proto::UpdateAttributeValuesWithTimeRequest {
    proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(attribute.0, "v")])),
        user_supplied_tag: bytes(tag),
        time: Some(time_i64(time)),
    }
}

/// Time Advance Request (8.8) to `time`; returns what the federate is told up to the grant, which must
/// be the last callback.
#[track_caller]
fn advance(federate: &TestFederate, time: i64) -> Vec<Callback> {
    federate.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(time)) });
    let mut callbacks = federate.callbacks();
    let last = callbacks.pop();
    assert!(matches!(last, Some(Callback::TimeAdvanceGrant(_))), "no grant to {time}: {last:?}");
    callbacks
}

/// The tags of the reflections and removals with timestamp among `callbacks`, in delivery order.
fn timed_tags(callbacks: &[Callback]) -> Vec<String> {
    let text = |tag: &Bytes| String::from_utf8_lossy(tag).into_owned();
    callbacks
        .iter()
        .map(|callback| match callback {
            Callback::ReflectAttributeValuesWithTime(m) => text(&m.user_supplied_tag),
            Callback::RemoveObjectInstanceWithTime(m) => text(&m.user_supplied_tag),
            other => panic!("unexpected callback {other:?}"),
        })
        .collect()
}

fn delete_at(instance: ObjectInstanceHandle, time: i64) -> proto::DeleteObjectInstanceWithTimeRequest {
    proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes("gone"),
        time: Some(time_i64(time)),
    }
}

/// 6.10.3 i, 6.16.4 c 1: once a time-regulating federate has deleted an object instance with a
/// timestamp, it can update the instance up to that timestamp and not beyond.
#[test]
fn an_update_cannot_be_stamped_after_the_scheduled_deletion() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, position, .. } = tracks(&rti);
    let deleted = a.call_ok(delete_at(instance, 5));
    assert!(deleted.result.is_some_and(|r| r.retraction_handle_is_valid), "sent in timestamp order");

    a.expect_exception(update_at(instance, position, "late", 6), InvalidLogicalTime);
    a.call_ok(update_at(instance, position, "last", 5));
    a.call_ok(update_at(instance, position, "before", 3));
    nothing(&b);
    advance(&a, 10);
    let seen = timed_tags(&advance(&b, 10));
    assert_eq!(seen.first().map(String::as_str), Some("before"));
    assert_eq!(seen.last().map(String::as_str), Some("gone"));
    // After the deletion took effect nobody knows the instance.
    a.expect_exception(update_at(instance, position, "after", 12), ObjectInstanceNotKnown);
}

// Equal timestamps. 6.10.3 i lets a federate stamp an update like the deletion it scheduled, and that is
// all it does: timestamp order prescribes nothing among messages with equal timestamps (clause 3,
// "timestamp order (TSO)"; 8.1.4), and a reflection is subject to the preconditions of Reflect Attribute
// Values † (6.10), among them that the receiver still knows the object instance (6.11.3 c), which it
// does not after a removal outside a flush (6.17.4 b). So such an update may be reflected before the
// removal or not at all: both are conformant, and the standard does not require the removal to come
// last (finding F1 of the audit of clause 6). This RTI makes that choice all the same: among the messages of one timestamp, a Remove Object Instance † is delivered
// after the others, and the others in the order of submission. An accepted update is then never lost.
// The assertions on the order state that choice; the others state what the standard requires.

/// The tags of the messages with timestamp among `callbacks`, in delivery order; every one of them must
/// carry the timestamp `time`.
fn tags_at(callbacks: &[Callback], time: i64) -> Vec<String> {
    let text = |tag: &Bytes| String::from_utf8_lossy(tag).into_owned();
    callbacks
        .iter()
        .map(|callback| {
            let (tag, stamp) = match callback {
                Callback::ReflectAttributeValuesWithTime(m) => (text(&m.user_supplied_tag), &m.time),
                Callback::ReceiveInteractionWithTime(m) => (text(&m.user_supplied_tag), &m.time),
                Callback::RemoveObjectInstanceWithTime(m) => (text(&m.user_supplied_tag), &m.time),
                other => panic!("unexpected callback {other:?}"),
            };
            assert_eq!(stamp.as_ref(), Some(&time_i64(time)), "timestamp of {tag}");
            tag
        })
        .collect()
}

fn sorted(mut tags: Vec<String>) -> Vec<String> {
    tags.sort_unstable();
    tags
}

fn known(instance: ObjectInstanceHandle) -> proto::GetKnownObjectClassHandleRequest {
    proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) }
}

/// 6.10.3 i, 6.11.3 c, 6.17.4 b, 8.1.4: an update stamped like the scheduled deletion is accepted
/// whether it is sent before or after the deletion; the removal is delivered with that timestamp and no
/// reflection follows it. Whether the update is reflected is not prescribed. This RTI delivers the
/// removal after the other messages of its timestamp, so both updates are reflected.
#[test]
fn an_update_stamped_like_the_scheduled_deletion_is_reflected_before_the_removal() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, position, .. } = tracks(&rti);
    a.call_ok(update_at(instance, position, "first", 5));
    a.call_ok(delete_at(instance, 5));
    a.call_ok(update_at(instance, position, "last", 5));
    nothing(&b);
    advance(&a, 10);
    let seen = tags_at(&advance(&b, 10), 5);
    let (removal, reflections) = seen.split_last().expect("the removal");
    assert_eq!(removal, "gone", "nothing is reflected after the removal: {seen:?}");
    assert!(reflections.iter().all(|tag| tag == "first" || tag == "last"), "{seen:?}");
    // The choice of this RTI among equal timestamps, which the standard leaves open: the removal last,
    // the rest in the order of submission.
    assert_eq!(reflections, ["first", "last"]);
    nothing(&b);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
    a.expect_exception(update_at(instance, position, "after", 12), ObjectInstanceNotKnown);
}

/// 8.8 with 6.10.3 i and 6.11.3 c: what `B` receives at the timestamp of the scheduled deletion does not
/// depend on when it asked to advance. `A`, at 4 with lookahead 1, can still send at 5 when `B` requests
/// its advance: the messages at 5 wait until `A` cannot, so the removal is behind the update `A` sends
/// afterwards and that update is reflected, as it is when `B` asks last.
#[test]
fn the_removal_follows_its_timestamp_whenever_the_receiver_asked_to_advance() {
    let received = |request_first: bool| {
        let rti = TestRti::new();
        let Tracks { a, b, instance, position, .. } = tracks(&rti);
        advance(&a, 4);
        a.call_ok(update_at(instance, position, "first", 5));
        a.call_ok(delete_at(instance, 5));
        let request = proto::TimeAdvanceRequestRequest { time: Some(time_i64(5)) };
        if request_first {
            b.call_ok(request.clone());
            nothing(&b);
        }
        a.call_ok(update_at(instance, position, "last", 5));
        if !request_first {
            b.call_ok(request);
            nothing(&b);
        }
        advance(&a, 10);
        let mut callbacks = b.callbacks();
        let grant = callbacks.pop();
        assert!(matches!(grant, Some(Callback::TimeAdvanceGrant(_))), "{grant:?}");
        b.expect_exception(known(instance), ObjectInstanceNotKnown);
        tags_at(&callbacks, 5)
    };
    assert_eq!(received(false), ["first", "last", "gone"]);
    assert_eq!(received(true), ["first", "last", "gone"]);
}

/// How the only time-regulating federate leaves while another one waits for its grant.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Departure {
    DisableTimeRegulation,
    Resign(proto::ResignAction),
    /// The connection is lost and the RTI resigns the federate with this automatic resign directive.
    Lost(proto::ResignAction),
}

impl Departure {
    /// Does the departure delete the instance of `A`?
    fn deletes(self) -> bool {
        use proto::ResignAction::DeleteObjectsThenDivest;
        matches!(self, Departure::Resign(DeleteObjectsThenDivest) | Departure::Lost(DeleteObjectsThenDivest))
    }
}

/// 8.8 and Table 1 with 8.1.6: `B` asked to advance to 5 while `A`, at 4 with lookahead 1, could still
/// send at 5, so the update `A` sent at 5 waits. When `A` then stops being time-regulating, nothing can
/// come below that update any more and `B` is due it: it is reflected, in timestamp order. The
/// Non-Regulated Grant switch is disabled, so the grant itself is held back (8.1.6). An `A` that resigns
/// deletes its instance, or leaves it behind, after that reflection: if `B` were told of the deletion
/// first, it would drop the update (6.11.3 c).
#[test]
fn the_update_due_is_reflected_when_the_only_regulating_federate_leaves() {
    use proto::ResignAction::{DeleteObjectsThenDivest, NoAction, UnconditionallyDivestAttributes};
    let departures = [
        Departure::DisableTimeRegulation,
        Departure::Resign(DeleteObjectsThenDivest),
        Departure::Resign(UnconditionallyDivestAttributes),
        Departure::Lost(DeleteObjectsThenDivest),
        Departure::Lost(NoAction),
    ];
    for departure in departures {
        let rti = TestRti::new();
        let Tracks { a, b, instance, position, .. } = tracks(&rti);
        advance(&a, 4);
        a.call_ok(update_at(instance, position, "final", 5));
        b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(5)) });
        nothing(&b);
        match departure {
            Departure::DisableTimeRegulation => {
                a.call_ok(proto::DisableTimeRegulationRequest {});
            }
            Departure::Resign(action) => a.resign(action),
            Departure::Lost(directive) => {
                a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: directive as i32 });
                a.lose("the connection broke");
            }
        }
        let callbacks = b.callbacks();
        let reflected: Vec<&Callback> = callbacks
            .iter()
            .filter(|callback| matches!(callback, Callback::ReflectAttributeValuesWithTime(_)))
            .collect();
        assert_eq!(reflected.len(), 1, "{departure:?}: {callbacks:?}");
        let Callback::ReflectAttributeValuesWithTime(reflection) = reflected[0] else { unreachable!() };
        assert_eq!(reflection.user_supplied_tag, bytes("final"), "{departure:?}");
        assert_eq!(reflection.time, Some(time_i64(5)), "{departure:?}");
        assert_eq!(reflection.received_order_type, proto::OrderType::Timestamp as i32, "{departure:?}");
        let grant = callbacks.iter().any(|callback| matches!(callback, Callback::TimeAdvanceGrant(_)));
        assert!(!grant, "{departure:?}: no grant without a time-regulating federate (8.1.6)");
        let removal =
            callbacks.iter().position(|callback| matches!(callback, Callback::RemoveObjectInstance(_)));
        let reflection = callbacks
            .iter()
            .position(|callback| matches!(callback, Callback::ReflectAttributeValuesWithTime(_)));
        assert_eq!(removal.is_some(), departure.deletes(), "{departure:?}: {callbacks:?}");
        assert!(removal.is_none_or(|removal| reflection < Some(removal)), "{departure:?}: {callbacks:?}");
    }
}

/// The limit of the test above, 4.12 with 6.11.3 c: when `B` asks to advance only after `A` resigned,
/// the deletion of the resign directive, a receive-order message, has already made `B` stop knowing the
/// instance, and the update `A` sent before it resigned is dropped. Receive-order messages are outside
/// what timestamp order makes reproducible.
#[test]
fn an_update_still_queued_when_its_sender_resigns_and_deletes_the_instance_is_dropped() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, position, .. } = tracks(&rti);
    advance(&a, 4);
    a.call_ok(update_at(instance, position, "final", 5));
    a.resign(proto::ResignAction::DeleteObjectsThenDivest);
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(5)) });
    let callbacks = b.callbacks();
    assert!(
        callbacks.iter().any(|callback| matches!(callback, Callback::RemoveObjectInstance(_))),
        "{callbacks:?}"
    );
    let reflected =
        callbacks.iter().any(|callback| matches!(callback, Callback::ReflectAttributeValuesWithTime(_)));
    assert!(!reflected, "{callbacks:?}");
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
}

/// What a federate is told, in delivery order, for the save tests below.
#[track_caller]
fn save_story(federate: &TestFederate) -> Vec<String> {
    let at = |time: &Option<proto::LogicalTime>| match time_of(TimeKind::Integer64, time.as_ref()) {
        LogicalTime::Integer64(value) => value.to_string(),
        other => other.to_string(),
    };
    let text = |tag: &Bytes| String::from_utf8_lossy(tag).into_owned();
    federate
        .callbacks()
        .into_iter()
        .map(|callback| match callback {
            Callback::ReflectAttributeValuesWithTime(m) => {
                format!("reflect {} @{}", text(&m.user_supplied_tag), at(&m.time))
            }
            Callback::RemoveObjectInstance(_) => "remove".to_owned(),
            Callback::InitiateFederateSaveWithTime(m) => format!("initiate {} @{}", m.label, at(&m.time)),
            Callback::FederationSaved(_) => "saved".to_owned(),
            Callback::TimeAdvanceGrant(m) => format!("grant @{}", at(&m.time)),
            Callback::RequestFederationRestoreSucceeded(_) => "restore accepted".to_owned(),
            Callback::FederationRestoreBegun(_) => "restore begun".to_owned(),
            Callback::InitiateFederateRestore(_) => "initiate restore".to_owned(),
            Callback::FederationRestored(_) => "restored".to_owned(),
            other => format!("{other:?}"),
        })
        .collect()
}

/// 4.19 with 4.12 and 8.8: a save at 5 is requested while `B` waits in a Time Advance Request to 10
/// and the update `A` sent at 5 is still queued for it, because `A`, at 4 with lookahead 1, could still
/// send at 5. When `A` leaves, the update is due; `B` is instructed to save only once it has received
/// it, so the reflection comes before Initiate Federate Save †, not after Federation Saved †, and it is
/// not delivered again after a restore. With `C`, time-regulating ahead of the others, GALT stays
/// defined and `B` is granted its advance after the save; without it, the Non-Regulated Grant switch is
/// disabled and the grant is held back (8.1.6).
#[test]
fn the_update_due_when_its_sender_leaves_is_received_before_the_save_is_initiated() {
    use proto::ResignAction::{DeleteObjectsThenDivest, NoAction, UnconditionallyDivestAttributes};
    let departures = [
        Departure::Resign(DeleteObjectsThenDivest),
        Departure::Resign(UnconditionallyDivestAttributes),
        Departure::Lost(DeleteObjectsThenDivest),
        Departure::Lost(NoAction),
    ];
    for (departure, ahead) in departures.into_iter().flat_map(|d| [(d, false), (d, true)]) {
        let case = format!("{departure:?}, C ahead: {ahead}");
        let rti = TestRti::new();
        let Tracks { a, b, instance, position, .. } = tracks(&rti);
        let c = ahead.then(|| {
            let c = rti.join("T", "C");
            c.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
            let _: proto::TimeRegulationEnabled = one(&c);
            advance(&c, 10);
            c
        });
        advance(&a, 4);
        a.call_ok(update_at(instance, position, "due", 5));
        b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(10)) });
        a.call_ok(proto::RequestFederationSaveWithTimeRequest { label: "S".into(), time: Some(time_i64(5)) });
        nothing(&b);
        match departure {
            Departure::DisableTimeRegulation => unreachable!(),
            Departure::Resign(action) => a.resign(action),
            Departure::Lost(directive) => {
                a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: directive as i32 });
                a.lose("the connection broke");
            }
        }
        let removal = if departure.deletes() { vec!["remove"] } else { vec![] };
        let expected: Vec<&str> =
            ["reflect due @5"].into_iter().chain(removal).chain(["initiate S @5"]).collect();
        assert_eq!(save_story(&b), expected, "{case}");
        let savers: Vec<&TestFederate> = [&b].into_iter().chain(c.as_ref()).collect();
        if let Some(c) = &c {
            assert_eq!(save_story(c), ["initiate S @5"], "{case}");
        }
        for federate in &savers {
            federate.call_ok(proto::FederateSaveBegunRequest {});
            federate.call_ok(proto::FederateSaveCompleteRequest {});
        }
        let granted: &[&str] = if ahead { &["saved", "grant @10"] } else { &["saved"] };
        assert_eq!(save_story(&b), granted, "{case}");

        // The saved state is the one after the reflection: a restore does not deliver it again.
        b.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
        for federate in &savers {
            federate.call_ok(proto::FederateRestoreCompleteRequest {});
        }
        let restored: &[&str] = &["restore accepted", "restore begun", "initiate restore", "restored"];
        let granted: Vec<&str> = restored.iter().copied().chain(ahead.then_some("grant @10")).collect();
        assert_eq!(save_story(&b), granted, "{case}");
    }
}

/// 6.12, 6.13, 8.1.4: an interaction is not about the object instance, so it is received whatever its
/// place among the messages with the timestamp of the removal.
#[test]
fn an_interaction_stamped_like_the_scheduled_deletion_is_received() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, .. } = tracks(&rti);
    let fire = a.publish_interaction("Fire");
    b.subscribe_interaction("Fire");
    let shot = |tag: &str| proto::SendInteractionWithTimeRequest {
        interaction_class: Some(fire.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        user_supplied_tag: bytes(tag),
        time: Some(time_i64(5)),
    };
    a.call_ok(shot("early"));
    a.call_ok(delete_at(instance, 5));
    a.call_ok(shot("late"));
    advance(&a, 10);
    let seen = tags_at(&advance(&b, 10), 5);
    assert_eq!(sorted(seen.clone()), ["early", "gone", "late"]);
    // The choice of this RTI: the removal after the other messages of its timestamp.
    assert_eq!(seen, ["early", "late", "gone"]);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
}

/// 8.22, 6.17.3 c: when the scheduled deletion is retracted before it is delivered, the update with its
/// timestamp is reflected, there is no removal, and the instance lives on for both federates.
#[test]
fn an_update_stamped_like_a_retracted_deletion_is_reflected() {
    let rti = TestRti::new();
    let Tracks { a, b, track, instance, position, .. } = tracks(&rti);
    let deleted = a.call_ok(delete_at(instance, 5)).result.expect("a message retraction return");
    a.call_ok(update_at(instance, position, "last", 5));
    a.call_ok(proto::RetractRequest { retraction: deleted.message_retraction_handle });
    advance(&a, 10);
    assert_eq!(tags_at(&advance(&b, 10), 5), ["last"]);
    assert_eq!(known_class(&b, instance), track);
    // The bound of 6.10.3 i went with the deletion.
    a.call_ok(update_at(instance, position, "later", 12));
    advance(&a, 20);
    assert_eq!(tags_at(&advance(&b, 20), 12), ["later"]);
}

/// 8.22: the update sent after the scheduled deletion, with its timestamp, can be retracted like any
/// other message; the removal, which is queued behind it, is delivered alone.
#[test]
fn retracting_the_update_stamped_like_the_scheduled_deletion_leaves_the_removal() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, position, .. } = tracks(&rti);
    a.call_ok(update_at(instance, position, "first", 5));
    a.call_ok(delete_at(instance, 5));
    let last = a.call_ok(update_at(instance, position, "last", 5)).result.expect("a retraction return");
    a.call_ok(proto::RetractRequest { retraction: last.message_retraction_handle });
    advance(&a, 10);
    assert_eq!(tags_at(&advance(&b, 10), 5), ["first", "gone"]);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
}

/// 8.10, 8.11: a Next Message Request (Available) delivers the messages with the smallest timestamp and
/// is granted at it. The removal is among them, after the update that was sent after the deletion.
#[test]
fn a_next_message_request_delivers_the_update_before_the_removal() {
    for available in [false, true] {
        let rti = TestRti::new();
        let Tracks { a, b, instance, position, .. } = tracks(&rti);
        a.call_ok(delete_at(instance, 5));
        a.call_ok(update_at(instance, position, "last", 5));
        advance(&a, 10);
        if available {
            b.call_ok(proto::NextMessageRequestAvailableRequest { time: Some(time_i64(10)) });
        } else {
            b.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(10)) });
        }
        let mut callbacks = b.callbacks();
        let Some(Callback::TimeAdvanceGrant(grant)) = callbacks.pop() else {
            panic!("a Time Advance Grant ends a Next Message Request")
        };
        assert_eq!(grant.time, Some(time_i64(5)), "available: {available}");
        assert_eq!(tags_at(&callbacks, 5), ["last", "gone"], "available: {available}");
        b.expect_exception(known(instance), ObjectInstanceNotKnown);
    }
}

/// 4.19 to 4.32 with 8.1.4: the queued update and removal with equal timestamps are part of the saved
/// state, and what is delivered after a restore is what was delivered after the save.
#[test]
fn equal_timestamps_are_delivered_alike_after_a_restore() {
    let rti = TestRti::new();
    let Tracks { a, b, instance, position, .. } = tracks(&rti);
    a.call_ok(update_at(instance, position, "first", 5));
    a.call_ok(delete_at(instance, 5));
    a.call_ok(update_at(instance, position, "last", 5));
    // A time-constrained federate is instructed to save in the Time Advancing state (4.20): `B`
    // waits there, below the timestamp of the messages, for `A` to advance.
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(10)) });
    nothing(&b);
    save_federation(&[&a, &b], "S");
    // What `B` gets up to the grant of the advance it requested before the save.
    let granted = || {
        let mut callbacks = b.callbacks();
        let last = callbacks.pop();
        assert!(matches!(last, Some(Callback::TimeAdvanceGrant(_))), "no grant: {last:?}");
        tags_at(&callbacks, 5)
    };
    advance(&a, 10);
    let before = granted();
    assert_eq!(before.last().map(String::as_str), Some("gone"));
    // The choice of this RTI (removal last), the same from the restored queue.
    assert_eq!(before, ["first", "last", "gone"]);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);

    restore_federation(&[&a, &b], "S");
    // Back at the saved state: nothing was delivered yet and the deletion is still only scheduled.
    b.call_ok(known(instance));
    a.expect_exception(update_at(instance, position, "late", 6), InvalidLogicalTime);
    advance(&a, 10);
    assert_eq!(granted(), before);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
}

/// 8.12 with 6.17.4 c: a removal that a Flush Queue Request delivers in timestamp order leaves the
/// instance known until the logical time of the federate reaches its timestamp. The precondition
/// 6.11.3 c therefore holds for the update with the same timestamp wherever it stands: both messages
/// are delivered, in an order that is not prescribed (8.1.4).
#[test]
fn a_flush_delivers_the_update_stamped_like_the_scheduled_deletion() {
    let rti = TestRti::new();
    let Tracks { a, b, track, instance, position, .. } = tracks(&rti);
    a.call_ok(delete_at(instance, 5));
    a.call_ok(update_at(instance, position, "last", 5));
    b.call_ok(proto::FlushQueueRequestRequest { time: Some(time_i64(10)) });
    let mut flushed = b.callbacks();
    let Some(Callback::FlushQueueGrant(grant)) = flushed.pop() else {
        panic!("a Flush Queue Grant ends a Flush Queue Request")
    };
    // `A` is at 0 with lookahead 1: the grant cannot reach the timestamp of the removal.
    assert_eq!(grant.time, Some(time_i64(1)));
    assert_eq!(sorted(tags_at(&flushed, 5)), ["gone", "last"]);
    // The choice of this RTI: the removal after the update, although it was sent first.
    assert_eq!(tags_at(&flushed, 5), ["last", "gone"]);
    assert_eq!(known_class(&b, instance), track);
    advance(&a, 10);
    assert_eq!(advance(&b, 10), []);
    b.expect_exception(known(instance), ObjectInstanceNotKnown);
}

/// What `B` does about the object instance before it advances.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Nothing,
    /// Unsubscribe Object Class (5.9): the instance stays known.
    Unsubscribe,
    /// Local Delete Object Instance (6.18), still subscribed.
    LocalDelete,
    /// Unsubscribe, then Local Delete Object Instance.
    UnsubscribeAndLocalDelete,
}

/// What `B` gets while advancing to 10 when `A` sent, before, a timestamp-order update at 5, a
/// receive-order update and, with `delete`, a deletion at 7. `C`, time-constrained like `B`, knows the
/// instance and does not advance: the instance stays in the federation execution whatever `B` does.
fn queued_then_delivered(before: Before, delete: bool) -> Vec<&'static str> {
    let rti = TestRti::new();
    let Tracks { a, b, track, instance, position, label } = tracks(&rti);
    let c = rti.join("T", "C");
    c.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = one(&c);
    c.subscribe(TRACK, &["Position", "Label"]);
    let _: proto::DiscoverObjectInstance = one(&c);
    a.call_ok(update_at(instance, position, "tso", 5));
    a.update(instance, &[(label, "l")], "ro");
    if delete {
        a.call_ok(delete_at(instance, 7));
    }
    // Nothing is delivered to a time-constrained federate that is not advancing (8.1.5).
    nothing(&b);
    if matches!(before, Before::Unsubscribe | Before::UnsubscribeAndLocalDelete) {
        b.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(track.to_proto()) });
    }
    if matches!(before, Before::LocalDelete | Before::UnsubscribeAndLocalDelete) {
        b.call_ok(proto::LocalDeleteObjectInstanceRequest { object_instance: Some(instance.to_proto()) });
        nothing(&b);
        b.expect_exception(
            proto::LocalDeleteObjectInstanceRequest { object_instance: Some(instance.to_proto()) },
            ObjectInstanceNotKnown,
        );
    }
    advance(&a, 10);
    nothing(&c);
    let mut told: Vec<&'static str> = advance(&b, 10)
        .iter()
        .map(|callback| match callback {
            Callback::ReflectAttributeValues(_) => "reflect",
            Callback::ReflectAttributeValuesWithTime(_) => "reflect with time",
            Callback::RemoveObjectInstance(_) => "remove",
            Callback::RemoveObjectInstanceWithTime(_) => "remove with time",
            other => panic!("unexpected callback {other:?}"),
        })
        .collect();
    told.sort_unstable();
    told
}

/// 6.18.4 a with 6.11.3 c and 6.17.3 c: after Local Delete Object Instance the object instance does
/// not exist for the federate, so the messages about it that were still waiting in the queues of the
/// federate (timestamp order and receive order) are not delivered.
#[test]
fn a_local_delete_drops_the_queued_messages_of_the_instance() {
    const NONE: [&str; 0] = [];
    // The control: without the local delete every queued message arrives.
    assert_eq!(queued_then_delivered(Before::Nothing, false), ["reflect", "reflect with time"]);
    assert_eq!(
        queued_then_delivered(Before::Nothing, true),
        ["reflect", "reflect with time", "remove with time"]
    );
    // Witness for the subscriptions: unsubscribing alone stops the reflections (8.1.8), not the
    // removal of an instance the federate still knows.
    assert_eq!(queued_then_delivered(Before::Unsubscribe, false), NONE);
    assert_eq!(queued_then_delivered(Before::Unsubscribe, true), ["remove with time"]);
    // The local delete is what stops the removal ...
    assert_eq!(queued_then_delivered(Before::UnsubscribeAndLocalDelete, false), NONE);
    assert_eq!(queued_then_delivered(Before::UnsubscribeAndLocalDelete, true), NONE);
    // ... and the reflections of a federate that is still subscribed: the instance, whose deletion is
    // scheduled, is not discovered again (6.16.4 c), so nothing about it may arrive.
    assert_eq!(queued_then_delivered(Before::LocalDelete, true), NONE);
}
