//! Synchronization points, federation save and federation restore (4.14 to 4.35) through the public
//! API of the engine.
//!
//! The time management state is not read yet (`TIME SEAM` in `src/federation/coordination.rs`): no
//! federate is time-constrained, so a save without timestamp instructs every federate at once, and a
//! save with timestamp is refused. What depends on time-constrained federates is tested with the state
//! machines themselves (`src/coordination/tests.rs`).

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::*;
use microrti_engine::{MemorySnapshotStore, SnapshotError, SnapshotStore};
use proto::{ResignAction, RestoreStatus, SaveStatus};

// ---------------------------------------------------------------------------------------------------
// helpers

/// Advisories are the business of declaration and object management: the scenarios here do not depend
/// on whether they are sent.
fn is_advisory(callback: &Callback) -> bool {
    matches!(
        callback,
        Callback::StartRegistrationForObjectClass(_)
            | Callback::StopRegistrationForObjectClass(_)
            | Callback::TurnInteractionsOn(_)
            | Callback::TurnInteractionsOff(_)
            | Callback::TurnUpdatesOnForObjectInstance(_)
            | Callback::TurnUpdatesOnForObjectInstanceWithRate(_)
            | Callback::TurnUpdatesOffForObjectInstance(_)
            | Callback::AttributesInScope(_)
            | Callback::AttributesOutOfScope(_)
    )
}

fn text(value: &[u8]) -> String {
    String::from_utf8_lossy(value).into_owned()
}

/// A callback in a few words, with the arguments the scenarios look at.
fn brief(callback: &Callback) -> String {
    match callback {
        Callback::SynchronizationPointRegistrationSucceeded(m) => {
            format!("registered {}", m.synchronization_point_label)
        }
        Callback::SynchronizationPointRegistrationFailed(m) => {
            let reason = proto::SynchronizationPointFailureReason::try_from(m.reason).expect("a reason");
            format!("not registered {} ({})", m.synchronization_point_label, reason.as_str_name())
        }
        Callback::AnnounceSynchronizationPoint(m) => format!("announce {}", m.synchronization_point_label),
        Callback::FederationSynchronized(m) => {
            let failed: Vec<u32> = set_of(m.failed_to_sync_set.as_ref().expect("a set"))
                .into_iter()
                .map(|federate: FederateHandle| federate.0)
                .collect();
            format!("synchronized {} {failed:?}", m.synchronization_point_label)
        }
        Callback::InitiateFederateSave(m) => format!("initiate save {}", m.label),
        Callback::FederationSaved(_) => "saved".to_owned(),
        Callback::FederationNotSaved(m) => {
            let reason = proto::SaveFailureReason::try_from(m.reason).expect("a reason");
            format!("not saved ({})", reason.as_str_name())
        }
        Callback::RequestFederationRestoreSucceeded(m) => format!("restore accepted {}", m.label),
        Callback::RequestFederationRestoreFailed(m) => format!("restore refused {}", m.label),
        Callback::FederationRestoreBegun(_) => "restore begun".to_owned(),
        Callback::InitiateFederateRestore(m) => {
            let handle = federate_of(&m.post_restore_federate_handle);
            format!("initiate restore {} as {} ({handle})", m.label, m.federate_name)
        }
        Callback::FederationRestored(_) => "restored".to_owned(),
        Callback::FederationNotRestored(m) => {
            let reason = proto::RestoreFailureReason::try_from(m.reason).expect("a reason");
            format!("not restored ({})", reason.as_str_name())
        }
        Callback::DiscoverObjectInstance(m) => format!("discover {}", m.object_instance_name),
        Callback::ReflectAttributeValues(m) => format!("reflect {}", text(&m.user_supplied_tag)),
        Callback::RemoveObjectInstance(m) => format!("remove {}", instance_of(&m.object_instance)),
        Callback::ReceiveInteraction(m) => format!("receive {}", text(&m.user_supplied_tag)),
        Callback::ObjectInstanceNameReservationSucceeded(m) => format!("reserved {}", m.object_instance_name),
        Callback::ObjectInstanceNameReservationFailed(m) => {
            format!("not reserved {}", m.object_instance_name)
        }
        other => format!("{other:?}"),
    }
}

/// Drains the callbacks of a connection: what the federate has seen, without the advisories.
#[track_caller]
fn seen(federate: &TestConn) -> Vec<String> {
    federate.callbacks().iter().filter(|callback| !is_advisory(callback)).map(brief).collect()
}

fn drain(federates: &[&TestFederate]) {
    for federate in federates {
        federate.callbacks();
    }
}

fn point(label: &str) -> proto::RegisterFederationSynchronizationPointRequest {
    proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: label.to_owned(),
        user_supplied_tag: bytes("tag"),
    }
}

fn point_with_set(
    label: &str,
    set: proto::FederateHandleSet,
) -> proto::RegisterFederationSynchronizationPointWithSetRequest {
    proto::RegisterFederationSynchronizationPointWithSetRequest {
        synchronization_point_label: label.to_owned(),
        user_supplied_tag: bytes("tag"),
        synchronization_set: Some(set),
    }
}

fn achieved(label: &str, successfully: bool) -> proto::SynchronizationPointAchievedRequest {
    proto::SynchronizationPointAchievedRequest { synchronization_point_label: label.to_owned(), successfully }
}

fn save(label: &str) -> proto::RequestFederationSaveRequest {
    proto::RequestFederationSaveRequest { label: label.to_owned() }
}

fn restore(label: &str) -> proto::RequestFederationRestoreRequest {
    proto::RequestFederationRestoreRequest { label: label.to_owned() }
}

fn join(name: &str) -> proto::JoinFederationExecutionWithNameRequest {
    proto::JoinFederationExecutionWithNameRequest {
        federate_name: name.to_owned(),
        federate_type: "test".to_owned(),
        federation_name: "F".to_owned(),
    }
}

/// Federate Save Begun and Federate Save Complete (success).
#[track_caller]
fn save_own_state(federate: &TestConn) {
    federate.call_ok(proto::FederateSaveBegunRequest {});
    federate.call_ok(proto::FederateSaveCompleteRequest {});
}

/// A complete federation save by all joined federates, requested by the first one. Their callbacks
/// must have been drained before.
#[track_caller]
fn save_all(federates: &[&TestFederate], label: &str) {
    federates[0].call_ok(save(label));
    for federate in federates {
        save_own_state(federate);
    }
    for federate in federates {
        assert_eq!(seen(federate), [format!("initiate save {label}"), "saved".to_owned()]);
    }
}

/// Federate Restore Complete (success) by all joined federates, which then are told that the federation
/// is restored. Their callbacks must have been drained before.
#[track_caller]
fn restore_own_states(federates: &[&TestFederate]) {
    for federate in federates {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    for federate in federates {
        assert_eq!(seen(federate), ["restored"]);
    }
}

/// Query Federation Save Status and its response: federate handle and save status.
#[track_caller]
fn save_status(federate: &TestConn) -> Vec<(u32, SaveStatus)> {
    federate.call_ok(proto::QueryFederationSaveStatusRequest {});
    let response: proto::FederationSaveStatusResponse = federate.expect();
    let pairs = response.response.expect("the status pairs").federate_handle_save_status_pair;
    pairs
        .iter()
        .map(|pair| {
            let status = SaveStatus::try_from(pair.save_status).expect("a save status");
            (federate_of(&pair.federate_handle).0, status)
        })
        .collect()
}

/// Query Federation Restore Status and its response: pre-restore handle, post-restore handle, status.
#[track_caller]
fn restore_status(federate: &TestConn) -> Vec<(u32, Option<u32>, RestoreStatus)> {
    federate.call_ok(proto::QueryFederationRestoreStatusRequest {});
    let response: proto::FederationRestoreStatusResponse = federate.expect();
    let statuses = response.response.expect("the status descriptors").federate_restore_status;
    statuses
        .iter()
        .map(|status| {
            let post = status.post_restore_handle.as_ref().map(|h| handle_of::<FederateHandle>(Some(h)).0);
            let restore_status = RestoreStatus::try_from(status.restore_status).expect("a restore status");
            (federate_of(&status.pre_restore_handle).0, post, restore_status)
        })
        .collect()
}

fn has_snapshot(rti: &TestRti, label: &str) -> bool {
    rti.with_rti(|rti| rti.snapshot_store().exists("F", label)).expect("the store answers")
}

const NO_SAVE: SaveStatus = SaveStatus::NoSaveInProgress;
const INSTRUCTED: SaveStatus = SaveStatus::FederateInstructedToSave;
const SAVING: SaveStatus = SaveStatus::FederateSaving;
const WAITING_TO_SAVE: SaveStatus = SaveStatus::FederateWaitingForFederationToSave;
const NO_RESTORE: RestoreStatus = RestoreStatus::NoRestoreInProgress;
const RESTORING: RestoreStatus = RestoreStatus::FederateRestoring;
const WAITING_TO_RESTORE: RestoreStatus = RestoreStatus::FederateWaitingForFederationToRestore;

/// The clauses of the federate-initiated services of this file.
fn is_coordination_clause(clause: &str) -> bool {
    ["4.14", "4.17", "4.19", "4.21", "4.22", "4.24", "4.25", "4.27", "4.31", "4.33", "4.34"].contains(&clause)
}

// ---------------------------------------------------------------------------------------------------
// synchronization points (4.14 to 4.18)

#[test]
fn a_point_registered_without_a_set_synchronizes_the_whole_federation() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    b.call_ok(point("ready"));
    assert_eq!(seen(&b), ["registered ready", "announce ready"]);
    let announcement: proto::AnnounceSynchronizationPoint = a.expect();
    assert_eq!(announcement.synchronization_point_label, "ready");
    assert_eq!(announcement.user_supplied_tag, bytes("tag"));
    assert_eq!(seen(&c), ["announce ready"]);

    a.call_ok(achieved("ready", true));
    c.call_ok(achieved("ready", false));
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
    b.call_ok(achieved("ready", true));
    for federate in [&a, &b, &c] {
        let synchronized: proto::FederationSynchronized = federate.expect();
        assert_eq!(synchronized.synchronization_point_label, "ready");
        let failed = set_of(synchronized.failed_to_sync_set.as_ref().expect("the set of failed federates"));
        assert_eq!(failed, BTreeSet::from([c.handle]));
    }

    // The label is free again.
    a.call_ok(point("ready"));
    assert_eq!(seen(&a), ["registered ready", "announce ready"]);
}

#[test]
fn a_point_registered_with_a_set_synchronizes_its_members() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point_with_set("pair", federates([3, 2])));
    assert_eq!(seen(&a), ["registered pair"]);
    assert_eq!(seen(&b), ["announce pair"]);
    assert_eq!(seen(&c), ["announce pair"]);

    // The federate that registered the point is not in its set.
    a.expect_exception(achieved("pair", true), ExceptionKind::SynchronizationPointLabelNotAnnounced);
    b.call_ok(achieved("pair", true));
    c.call_ok(achieved("pair", true));
    a.expect_no_callbacks();
    assert_eq!(seen(&b), ["synchronized pair []"]);
    assert_eq!(seen(&c), ["synchronized pair []"]);

    // An empty set is the whole federation, like no set.
    c.call_ok(point_with_set("all", federates([])));
    assert_eq!(seen(&c), ["registered all", "announce all"]);
    assert_eq!(seen(&a), ["announce all"]);
    assert_eq!(seen(&b), ["announce all"]);
    let late = rti.join("F", "late");
    assert_eq!(seen(&late), ["announce all"]);
}

#[test]
fn a_registration_that_cannot_be_honoured_fails_through_its_confirmation() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point("L"));
    drain(&[&a, &b, &c]);

    // The label is in use.
    b.call_ok(point_with_set("L", federates([2])));
    assert_eq!(seen(&b), ["not registered L (SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE)"]);
    c.call_ok(point("L"));
    assert_eq!(seen(&c), ["not registered L (SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE)"]);
    a.expect_no_callbacks();

    // A member of the set has resigned.
    c.resign(ResignAction::NoAction);
    a.call_ok(point_with_set("M", federates([2, 3])));
    assert_eq!(seen(&a), ["not registered M (SYNCHRONIZATION_SET_MEMBER_NOT_JOINED)"]);
    b.expect_no_callbacks();

    // A designator that never was the one of a federate, or is not a designator at all.
    a.expect_exception(point_with_set("M", federates([2, 9])), ExceptionKind::InvalidFederateHandle);
    let malformed =
        proto::FederateHandleSet { federate_handle: vec![proto::FederateHandle { data: bytes([1u8, 2]) }] };
    a.expect_exception(point_with_set("M", malformed), ExceptionKind::InvalidFederateHandle);
    a.expect_no_callbacks();
    b.expect_no_callbacks();

    // None of the refused registrations has taken the label.
    a.call_ok(point_with_set("M", federates([2])));
    assert_eq!(seen(&a), ["registered M"]);
    assert_eq!(seen(&b), ["announce M"]);
}

#[test]
fn achieved_needs_a_label_that_was_announced_and_not_yet_achieved() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point_with_set("L", federates([1, 2])));
    drain(&[&a, &b, &c]);
    let not_announced = ExceptionKind::SynchronizationPointLabelNotAnnounced;

    a.expect_exception(achieved("unknown", true), not_announced);
    c.expect_exception(achieved("L", true), not_announced);
    a.call_ok(achieved("L", true));
    a.expect_exception(achieved("L", true), not_announced);
    a.expect_exception(achieved("L", false), not_announced);
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
    b.call_ok(achieved("L", true));
    assert_eq!(seen(&a), ["synchronized L []"]);
    assert_eq!(seen(&b), ["synchronized L []"]);
    b.expect_exception(achieved("L", true), not_announced);
}

#[test]
fn a_federate_that_joins_late_enters_the_points_of_the_whole_federation() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(point("wide"));
    a.call_ok(point_with_set("narrow", federates([1])));
    a.call_ok(achieved("wide", true));
    drain(&[&a, &b]);

    let late = rti.join("F", "late");
    assert_eq!(seen(&late), ["announce wide"], "not the point that was registered with a set");
    late.expect_exception(achieved("narrow", true), ExceptionKind::SynchronizationPointLabelNotAnnounced);
    b.call_ok(achieved("wide", true));
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    late.call_ok(achieved("wide", false));
    for federate in [&a, &b, &late] {
        assert_eq!(seen(federate), ["synchronized wide [3]"]);
    }

    // The point is gone: a federate that joins now hears nothing of it.
    let later = rti.join("F", "later");
    later.expect_no_callbacks();
    a.call_ok(achieved("narrow", true));
    assert_eq!(seen(&a), ["synchronized narrow []"]);
}

#[test]
fn a_federate_that_resigns_or_is_lost_leaves_the_synchronization_sets() {
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    a.call_ok(point("L"));
    a.call_ok(achieved("L", true));
    b.call_ok(achieved("L", false));
    d.call_ok(achieved("L", false));
    drain(&[&a, &b, &c, &d]);

    // A federate that has achieved the point resigns: it is no longer among the failed ones.
    d.resign(ResignAction::NoAction);
    a.expect_no_callbacks();
    // The last federate still moving to the point resigns: the others are synchronized.
    c.resign(ResignAction::NoAction);
    assert_eq!(seen(&a), ["synchronized L [2]"]);
    assert_eq!(seen(&b), ["synchronized L [2]"]);

    // A lost federate leaves the set like a resigned one.
    a.call_ok(point_with_set("M", federates([1, 2])));
    a.call_ok(achieved("M", true));
    drain(&[&a, &b]);
    b.lose("cable cut");
    assert_eq!(seen(&a), ["synchronized M []"]);

    // A point whose members are all gone dissolves.
    a.call_ok(point("N"));
    a.resign(ResignAction::NoAction);
    let next = rti.join("F", "next");
    next.expect_no_callbacks();
    next.call_ok(point("N"));
    assert_eq!(seen(&next), ["registered N", "announce N"]);
}

#[test]
fn several_points_with_overlapping_sets_are_pending_together() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point_with_set("ab", federates([1, 2])));
    b.call_ok(point_with_set("bc", federates([2, 3])));
    c.call_ok(point("abc"));
    assert_eq!(seen(&a), ["registered ab", "announce ab", "announce abc"]);
    assert_eq!(seen(&b), ["announce ab", "registered bc", "announce bc", "announce abc"]);
    assert_eq!(seen(&c), ["announce bc", "registered abc", "announce abc"]);

    b.call_ok(achieved("bc", true));
    b.call_ok(achieved("abc", true));
    b.call_ok(achieved("ab", false));
    a.call_ok(achieved("ab", true));
    assert_eq!(seen(&a), ["synchronized ab [2]"]);
    assert_eq!(seen(&b), ["synchronized ab [2]"]);
    c.expect_no_callbacks();
    c.call_ok(achieved("abc", true));
    c.call_ok(achieved("bc", true));
    assert_eq!(seen(&c), ["synchronized bc []"]);
    assert_eq!(seen(&b), ["synchronized bc []"]);
    a.call_ok(achieved("abc", true));
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["synchronized abc []"]);
    }
}

#[test]
fn the_services_need_a_connected_and_joined_federate() {
    let rti = TestRti::new();
    let [_a] = rti.restaurant("F");
    let connected = rti.connect();
    let session = rti.open();
    let mut alternatives = 0;
    for request in meta::default_requests() {
        if !is_coordination_clause(meta::meta_of(&request).clause) {
            continue;
        }
        alternatives += 1;
        assert_exception(&connected.call_raw(request.clone()), ExceptionKind::FederateNotExecutionMember);
        assert_exception(&session.call_raw(request), ExceptionKind::NotConnected);
    }
    assert_eq!(alternatives, 15);
    connected.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// federation save (4.19 to 4.26)

#[test]
fn two_federates_save_the_federation() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    assert_eq!(save_status(&a), [(1, NO_SAVE), (2, NO_SAVE)]);

    b.call_ok(save("S"));
    for federate in [&a, &b] {
        let initiate: proto::InitiateFederateSave = federate.expect();
        assert_eq!(initiate.label, "S");
    }
    assert_eq!(save_status(&b), [(1, INSTRUCTED), (2, INSTRUCTED)]);
    a.call_ok(proto::FederateSaveBegunRequest {});
    assert_eq!(save_status(&a), [(1, SAVING), (2, INSTRUCTED)]);
    a.call_ok(proto::FederateSaveCompleteRequest {});
    a.expect_no_callbacks();
    assert_eq!(save_status(&b), [(1, WAITING_TO_SAVE), (2, INSTRUCTED)]);
    assert!(!has_snapshot(&rti, "S"), "nothing is written before every federate has saved");

    b.call_ok(proto::FederateSaveBegunRequest {});
    assert_eq!(save_status(&a), [(1, WAITING_TO_SAVE), (2, SAVING)]);
    b.call_ok(proto::FederateSaveCompleteRequest {});
    let _: proto::FederationSaved = a.expect();
    let _: proto::FederationSaved = b.expect();
    assert_eq!(save_status(&a), [(1, NO_SAVE), (2, NO_SAVE)]);
    assert!(has_snapshot(&rti, "S"));

    // Normal activity is permitted again, and the next save may use the same label.
    a.publish("Food.Drink.Water", &["NumberCups"]);
    drain(&[&a, &b]);
    save_all(&[&b, &a], "S");
}

#[test]
fn three_federates_save_and_one_reports_a_failure() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    c.call_ok(save("S"));
    for federate in [&a, &b, &c] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
    }
    a.call_ok(proto::FederateSaveCompleteRequest {});
    b.call_ok(proto::FederateSaveNotCompleteRequest {});
    assert_eq!(seen(&a), ["initiate save S"]);
    assert_eq!(save_status(&a), [(1, WAITING_TO_SAVE), (2, WAITING_TO_SAVE), (3, SAVING)]);

    c.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(seen(&a), ["not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    assert_eq!(seen(&b), ["initiate save S", "not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    assert_eq!(seen(&c), ["initiate save S", "not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    assert!(!has_snapshot(&rti, "S"));
    assert_eq!(save_status(&c), [(1, NO_SAVE), (2, NO_SAVE), (3, NO_SAVE)]);

    // The three of them can save successfully afterwards.
    save_all(&[&a, &b, &c], "S");
    assert!(has_snapshot(&rti, "S"));
}

#[test]
fn save_services_follow_the_state_chart() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::SaveNotInitiated);
    a.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.expect_exception(proto::AbortFederationSaveRequest {}, ExceptionKind::SaveNotInProgress);

    a.call_ok(save("S"));
    drain(&[&a, &b]);
    a.expect_exception(save("X"), ExceptionKind::SaveInProgress);
    b.expect_exception(save("X"), ExceptionKind::SaveInProgress);
    let timed = proto::RequestFederationSaveWithTimeRequest { label: "X".into(), time: Some(time_f64(1.0)) };
    b.expect_exception(timed, ExceptionKind::SaveInProgress);
    // Instructed, not begun.
    a.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::SaveNotInitiated);
    a.call_ok(proto::FederateSaveCompleteRequest {});
    // Waiting for the federation to save.
    a.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    a.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::SaveNotInitiated);
    a.expect_no_callbacks();
    assert_eq!(save_status(&b), [(1, WAITING_TO_SAVE), (2, INSTRUCTED)], "the refused calls changed nothing");
}

#[test]
fn a_save_with_timestamp_needs_a_federate_that_uses_time() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let timed = |time| proto::RequestFederationSaveWithTimeRequest { label: "S".into(), time };
    a.expect_exception(timed(Some(time_f64(10.0))), ExceptionKind::FederateUnableToUseTime);
    // The exception has precedence over a timestamp that is missing or is no logical time (4.19).
    a.expect_exception(timed(None), ExceptionKind::FederateUnableToUseTime);
    let malformed = proto::LogicalTime { data: bytes([1u8, 2, 3]) };
    a.expect_exception(timed(Some(malformed)), ExceptionKind::FederateUnableToUseTime);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    assert_eq!(save_status(&a), [(1, NO_SAVE), (2, NO_SAVE)]);
    save_all(&[&a, &b], "S");
}

#[test]
fn a_saving_federate_is_refused_everything_but_the_save() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish("Food.Drink.Water", &["NumberCups"]);
    let cups = a.attribute(water, "NumberCups");
    let instance = a.register("Food.Drink.Water");
    drain(&[&a, &b]);
    a.call_ok(save("S"));
    drain(&[&a, &b]);

    // Every service that has the exception raises it, with precedence over its own exceptions.
    let (mut refused, mut allowed) = (0, 0);
    for request in meta::default_requests() {
        let row = meta::meta_of(&request);
        if row.requires_membership && row.fails_during_save {
            let response = b.call_raw(request);
            let e = assert_exception(&response, ExceptionKind::SaveInProgress);
            assert!(e.message.contains(row.name), "{}: {}", row.request, e.message);
            refused += 1;
        } else if row.clause.starts_with("10.") {
            // The look-ups, the normalizations and the reads of the switches stay available.
            let exception = exception_of(&b.call_raw(request));
            assert!(exception.is_none_or(|e| e.kind != ExceptionKind::SaveInProgress), "{}", row.request);
            allowed += 1;
        }
    }
    assert!(refused > 100 && allowed >= 29, "{refused} refused, {allowed} allowed");
    assert_eq!(save_status(&a), [(1, INSTRUCTED), (2, INSTRUCTED)], "nothing of that had an effect");

    let update = proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(cups.0, "1")])),
        user_supplied_tag: bytes("during the save"),
    };
    a.expect_exception(update, ExceptionKind::SaveInProgress);
    a.expect_exception(point("L"), ExceptionKind::SaveInProgress);
    a.expect_exception(point_with_set("L", federates([9])), ExceptionKind::SaveInProgress);
    a.expect_exception(achieved("L", true), ExceptionKind::SaveInProgress);
    a.expect_exception(restore("S"), ExceptionKind::SaveInProgress);
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::SaveInProgress);
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, ExceptionKind::SaveInProgress);
    a.expect_exception(proto::QueryFederationRestoreStatusRequest {}, ExceptionKind::SaveInProgress);
    // Abort Federation Restore does not have the exception: it answers with its own.
    a.expect_exception(proto::AbortFederationRestoreRequest {}, ExceptionKind::RestoreNotInProgress);
    assert_eq!(a.object_class("Food.Drink.Water"), water);
    let name = a.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
    assert!(!name.result.is_empty());

    // Nobody joins while federates are saving (4.11).
    let outsider = rti.connect();
    outsider.expect_exception(join("late"), ExceptionKind::SaveInProgress);

    // Resign Federation Execution is permitted (4.1.1); the save then fails for the others.
    b.resign(ResignAction::NoAction);
    a.expect_no_callbacks();
    save_own_state(&a);
    assert_eq!(seen(&a), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    assert!(!has_snapshot(&rti, "S"));
    a.update(instance, &[(cups, "2")], "after the save");
    outsider.call_ok(join("late"));
}

#[test]
fn abort_ends_the_save_at_every_stage() {
    for stage in 0..3 {
        let rti = TestRti::new();
        let [a, b, c] = rti.restaurant("F");
        c.call_ok(save("S"));
        if stage >= 1 {
            a.call_ok(proto::FederateSaveBegunRequest {});
            b.call_ok(proto::FederateSaveBegunRequest {});
        }
        if stage >= 2 {
            a.call_ok(proto::FederateSaveCompleteRequest {});
            b.call_ok(proto::FederateSaveNotCompleteRequest {});
        }
        drain(&[&a, &b, &c]);

        // By a federate that is instructed, saving or waiting; the abort decides the reason.
        a.call_ok(proto::AbortFederationSaveRequest {});
        for federate in [&a, &b, &c] {
            assert_eq!(seen(federate), ["not saved (SAVE_ABORTED)"], "stage {stage}");
        }
        assert!(!has_snapshot(&rti, "S"));
        assert_eq!(save_status(&b), [(1, NO_SAVE), (2, NO_SAVE), (3, NO_SAVE)]);
        a.expect_exception(proto::AbortFederationSaveRequest {}, ExceptionKind::SaveNotInProgress);
        b.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::SaveNotInitiated);
        c.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);

        save_all(&[&a, &b, &c], "S");
        assert!(has_snapshot(&rti, "S"));
    }
}

#[test]
fn a_federate_that_resigns_during_a_save_fails_it() {
    // While the others are still saving: they are told when they have reported.
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(save("S"));
    drain(&[&a, &b, &c]);
    b.resign(ResignAction::NoAction);
    assert_eq!(save_status(&a), [(1, INSTRUCTED), (3, INSTRUCTED)]);
    save_own_state(&a);
    a.expect_no_callbacks();
    save_own_state(&c);
    assert_eq!(seen(&a), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    assert_eq!(seen(&c), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    assert!(!has_snapshot(&rti, "S"));

    // While the others already wait: they are told at once.
    let late = rti.join("F", "late");
    a.call_ok(save("S"));
    save_own_state(&a);
    save_own_state(&c);
    drain(&[&a, &c, &late]);
    late.call_ok(proto::FederateSaveBegunRequest {});
    late.resign(ResignAction::NoAction);
    assert_eq!(seen(&a), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    assert_eq!(seen(&c), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    assert!(!has_snapshot(&rti, "S"));
    save_all(&[&a, &c], "S");
}

#[test]
fn a_federate_that_is_lost_during_a_save_fails_it() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(save("S"));
    save_own_state(&a);
    drain(&[&a, &b, &c]);
    b.lose("cable cut");
    a.expect_no_callbacks();
    c.call_ok(proto::FederateSaveBegunRequest {});
    c.close();
    assert_eq!(seen(&a), ["not saved (RTI_DETECTED_FAILURE_DURING_SAVE)"], "the first failure is the reason");
    assert!(!has_snapshot(&rti, "S"));
    assert_eq!(save_status(&a), [(1, NO_SAVE)]);
}

#[test]
fn a_save_does_not_outlive_the_last_federate() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.call_ok(save("S"));
    a.resign(ResignAction::NoAction);
    let next = rti.join("F", "next");
    next.expect_no_callbacks();
    assert_eq!(save_status(&next), [(2, NO_SAVE)]);
    next.publish("Food.Drink.Water", &["NumberCups"]);
    assert!(!has_snapshot(&rti, "S"));
}

#[test]
fn callbacks_wait_for_the_end_of_the_save_and_arrive_in_order() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    c.publish("Food.Drink.Water", &["NumberCups"]);
    a.subscribe("Food.Drink.Water", &["NumberCups"]);
    b.subscribe("Food.Drink", &["NumberCups"]);
    let first = c.register("Food.Drink.Water");
    let second = c.register("Food.Drink.Water");
    a.call_ok(point("L"));
    a.call_ok(achieved("L", true));
    b.call_ok(achieved("L", true));
    drain(&[&a, &b, &c]);
    a.call_ok(save("S"));
    drain(&[&a, &b, &c]);

    // c leaves with its object instances and was the last one moving to the point: two removals and
    // the synchronization are due to a and b, which are saving.
    c.resign(ResignAction::DeleteObjects);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    assert_eq!(save_status(&b), [(1, INSTRUCTED), (2, INSTRUCTED)]);
    save_own_state(&a);
    a.expect_no_callbacks();
    save_own_state(&b);
    let expected = [
        "not saved (FEDERATE_RESIGNED_DURING_SAVE)".to_owned(),
        format!("remove {first}"),
        format!("remove {second}"),
        "synchronized L []".to_owned(),
    ];
    assert_eq!(seen(&a), expected);
    assert_eq!(seen(&b), expected);
    a.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// federation restore (4.27 to 4.35)

#[test]
fn two_federates_restore_exactly_the_saved_state() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");

    // Before the save: a publishes and owns a named instance that b knows at a superclass, b holds a
    // name reservation, an interaction class is published and subscribed, a point is pending.
    let soda = a.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let cups = a.attribute(soda, "NumberCups");
    let drink = b.subscribe("Food.Drink", &["NumberCups"]);
    a.callbacks();
    let instance = a.register_named("Food.Drink.Soda", "soda-1");
    b.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "table-7".into() });
    let served = a.publish_interaction("CustomerTransactions.FoodServed");
    b.subscribe_interaction("CustomerTransactions");
    a.call_ok(point_with_set("P", federates([2])));
    assert_eq!(seen(&b), ["discover soda-1", "reserved table-7", "announce P"]);
    drain(&[&a, &b]);
    assert_eq!(restore_status(&a), [(1, None, NO_RESTORE), (2, None, NO_RESTORE)]);
    save_all(&[&a, &b], "S");

    // After the save everything changes.
    a.delete(instance, "gone");
    a.call_ok(proto::UnpublishObjectClassRequest { object_class: Some(soda.to_proto()) });
    b.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(drink.to_proto()) });
    b.call_ok(proto::ReleaseObjectInstanceNameRequest { object_instance_name: "table-7".into() });
    let water = b.publish("Food.Drink.Water", &["NumberCups"]);
    let other = b.register("Food.Drink.Water");
    b.call_ok(achieved("P", true));
    assert_eq!(seen(&b), [format!("remove {instance}"), "synchronized P []".to_owned()]);
    let lost = proto::GetObjectInstanceHandleRequest { object_instance_name: "soda-1".into() };
    a.expect_exception(lost.clone(), ExceptionKind::ObjectInstanceNotKnown);
    drain(&[&a, &b]);

    // The restore: confirmation to the requester, then every federate is told to restore.
    b.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore begun", "initiate restore S as A (1)"]);
    assert_eq!(seen(&b), ["restore accepted S", "restore begun", "initiate restore S as B (2)"]);
    assert_eq!(restore_status(&a), [(1, Some(1), RESTORING), (2, Some(2), RESTORING)]);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    a.expect_no_callbacks();
    assert_eq!(restore_status(&b), [(1, Some(1), WAITING_TO_RESTORE), (2, Some(2), RESTORING)]);
    b.call_ok(proto::FederateRestoreCompleteRequest {});
    let _: proto::FederationRestored = a.expect();
    let _: proto::FederationRestored = b.expect();
    assert_eq!(restore_status(&b), [(1, None, NO_RESTORE), (2, None, NO_RESTORE)]);

    // The saved state is back: the instance with its handle, its name, its owner, and b knows it.
    assert_eq!(instance_of(&a.call_ok(lost).result), instance);
    let known =
        b.call_ok(proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) });
    assert_eq!(class_of(&known.result), drink);
    a.update(instance, &[(cups, "3")], "after the restore");
    let reflected: proto::ReflectAttributeValues = b.expect();
    assert_eq!(instance_of(&reflected.object_instance), instance);
    assert_eq!(values_of(&reflected.attribute_values), BTreeMap::from([(cups, "3".to_owned())]));
    assert_eq!(federate_of(&reflected.producing_federate), a.handle);

    // What happened after the save did not: the instance of b, its publication, the released name,
    // the achieved point.
    let gone = proto::GetObjectInstanceNameRequest { object_instance: Some(other.to_proto()) };
    b.expect_exception(gone, ExceptionKind::ObjectInstanceNotKnown);
    let register = proto::RegisterObjectInstanceRequest { object_class: Some(water.to_proto()) };
    b.expect_exception(register, ExceptionKind::ObjectClassNotPublished);
    a.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "table-7".into() });
    assert_eq!(seen(&a), ["not reserved table-7"], "b holds the name again");
    a.send(served, &[], "served");
    assert_eq!(seen(&b), ["receive served"]);
    b.call_ok(achieved("P", true));
    assert_eq!(seen(&b), ["synchronized P []"]);
    // The handle counters are the saved ones too: the next instance gets the handle that was given
    // out after the save.
    assert_eq!(a.register("Food.Drink.Soda"), other);
    assert_eq!(seen(&b).len(), 1, "b discovers the new instance");
}

#[test]
fn three_other_federates_take_over_the_saved_federates() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish("Food.Drink.Soda", &["NumberCups"]);
    let cups = a.attribute(soda, "NumberCups");
    b.subscribe("Food.Drink.Soda", &["NumberCups"]);
    c.subscribe("Food.Drink", &["NumberCups"]);
    a.callbacks();
    let instance = a.register_named("Food.Drink.Soda", "soda-1");
    drain(&[&a, &b, &c]);
    save_all(&[&a, &b, &c], "S");

    // The federation execution empties and three other federates join: one of them has the name of a
    // saved federate.
    a.resign(ResignAction::DeleteObjects);
    b.resign(ResignAction::NoAction);
    c.resign(ResignAction::NoAction);
    let x = rti.join("F", "X");
    let y = rti.join("F", "B");
    let z = rti.join("F", "Z");
    assert_eq!([x.handle.0, y.handle.0, z.handle.0], [4, 5, 6]);
    let lost = proto::GetObjectInstanceHandleRequest { object_instance_name: "soda-1".into() };
    x.expect_exception(lost.clone(), ExceptionKind::ObjectInstanceNotKnown);

    x.call_ok(restore("S"));
    assert_eq!(seen(&x), ["restore accepted S", "restore begun", "initiate restore S as A (1)"]);
    assert_eq!(seen(&y), ["restore begun", "initiate restore S as B (2)"], "the name decides first");
    assert_eq!(seen(&z), ["restore begun", "initiate restore S as C (3)"]);
    let restoring = [(4, Some(1), RESTORING), (5, Some(2), RESTORING), (6, Some(3), RESTORING)];
    assert_eq!(restore_status(&y), restoring);
    restore_own_states(&[&z, &x, &y]);

    // Every connection is the saved federate now: handle, name, and what that federate owned and knew.
    let handle = |who: &TestFederate, name: &str| {
        let request = proto::GetFederateHandleRequest { federate_name: name.to_owned() };
        who.call(request).map(|response| federate_of(&response.result).0).map_err(|e| e.kind)
    };
    let name = |who: &TestFederate, handle: u32| {
        let request = proto::GetFederateNameRequest { federate: Some(federate(handle)) };
        who.call(request).map(|response| response.result).map_err(|e| e.kind)
    };
    assert_eq!(handle(&x, "A"), Ok(1));
    assert_eq!(handle(&z, "C"), Ok(3));
    assert_eq!(handle(&x, "X"), Err(ExceptionKind::NameNotFound));
    assert_eq!(name(&y, 1), Ok("A".to_owned()));
    assert_eq!(name(&y, 3), Ok("C".to_owned()));
    assert_eq!(name(&y, 4), Err(ExceptionKind::FederateHandleNotKnown), "the handle of X is a former one");
    assert_eq!(instance_of(&y.call_ok(lost).result), instance);
    x.update(instance, &[(cups, "9")], "by the new A");
    for subscriber in [&y, &z] {
        let reflected: proto::ReflectAttributeValues = subscriber.expect();
        assert_eq!(federate_of(&reflected.producing_federate), FederateHandle(1));
        assert_eq!(reflected.user_supplied_tag, bytes("by the new A"));
    }
    let update = proto::UpdateAttributeValuesRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(cups.0, "1")])),
        user_supplied_tag: bytes("not mine"),
    };
    assert!(y.call(update).is_err(), "the new B owns as little as the saved B");

    // No federate handle is given out twice.
    assert_eq!(rti.join("F", "W").handle, FederateHandle(7));
    assert_eq!(restore_status(&x).len(), 4);
}

#[test]
fn a_restore_needs_the_saved_number_of_federates_of_each_type() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let saved = a.register("Food.Drink.Water");
    drain(&[&a, &b]);
    save_all(&[&a, &b], "S");
    let after = a.register("Food.Drink.Water");
    let name_of = |instance: ObjectInstanceHandle| proto::GetObjectInstanceNameRequest {
        object_instance: Some(instance.to_proto()),
    };

    // No save with this label.
    a.call_ok(restore("other"));
    assert_eq!(seen(&a), ["restore refused other"]);
    b.expect_no_callbacks();

    // One federate more than were saved.
    let c = rti.join("F", "C");
    c.call_ok(restore("S"));
    assert_eq!(seen(&c), ["restore refused S"]);
    c.resign(ResignAction::NoAction);

    // The saved number, but one federate of another type.
    b.resign(ResignAction::NoAction);
    let other = rti.join_as("F", "B", "another type");
    other.call_ok(restore("S"));
    assert_eq!(seen(&other), ["restore refused S"]);
    other.resign(ResignAction::NoAction);

    // One federate less.
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);

    // A refused request changes nothing: nobody restores, the state is the current one.
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    assert_eq!(restore_status(&a), [(1, None, NO_RESTORE)]);
    a.call_ok(name_of(after));

    // With a second federate of the saved type the same request is accepted.
    let d = rti.join("F", "D");
    assert_eq!(d.handle, FederateHandle(5));
    d.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore begun", "initiate restore S as A (1)"]);
    assert_eq!(seen(&d), ["restore accepted S", "restore begun", "initiate restore S as B (2)"]);
    assert_eq!(restore_status(&a), [(1, Some(1), RESTORING), (5, Some(2), RESTORING)]);
    restore_own_states(&[&a, &d]);
    a.call_ok(name_of(saved));
    a.expect_exception(name_of(after), ExceptionKind::ObjectInstanceNotKnown);
}

#[test]
fn restore_services_follow_the_state_chart() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    a.expect_exception(proto::AbortFederationRestoreRequest {}, ExceptionKind::RestoreNotInProgress);

    save_all(&[&a, &b], "S");
    a.call_ok(restore("S"));
    drain(&[&a, &b]);
    a.expect_exception(restore("S"), ExceptionKind::RestoreInProgress);
    b.expect_exception(restore("other"), ExceptionKind::RestoreInProgress);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    // Waiting for the federation to restore.
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    a.expect_no_callbacks();
    assert_eq!(restore_status(&b), [(1, Some(1), WAITING_TO_RESTORE), (2, Some(2), RESTORING)]);
}

#[test]
fn a_restoring_federate_is_refused_everything_but_the_restore() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish("Food.Drink.Water", &["NumberCups"]);
    drain(&[&a, &b]);
    save_all(&[&a, &b], "S");
    a.call_ok(restore("S"));
    drain(&[&a, &b]);

    let (mut refused, mut allowed) = (0, 0);
    for request in meta::default_requests() {
        let row = meta::meta_of(&request);
        if row.requires_membership && row.fails_during_restore {
            let response = b.call_raw(request);
            let e = assert_exception(&response, ExceptionKind::RestoreInProgress);
            assert!(e.message.contains(row.name), "{}: {}", row.request, e.message);
            refused += 1;
        } else if row.clause.starts_with("10.") {
            let exception = exception_of(&b.call_raw(request));
            assert!(exception.is_none_or(|e| e.kind != ExceptionKind::RestoreInProgress), "{}", row.request);
            allowed += 1;
        }
    }
    assert!(refused > 100 && allowed >= 29, "{refused} refused, {allowed} allowed");
    assert_eq!(restore_status(&a), [(1, Some(1), RESTORING), (2, Some(2), RESTORING)]);

    a.expect_exception(save("X"), ExceptionKind::RestoreInProgress);
    a.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::RestoreInProgress);
    a.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::RestoreInProgress);
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, ExceptionKind::RestoreInProgress);
    a.expect_exception(proto::QueryFederationSaveStatusRequest {}, ExceptionKind::RestoreInProgress);
    a.expect_exception(point("L"), ExceptionKind::RestoreInProgress);
    a.expect_exception(achieved("L", true), ExceptionKind::RestoreInProgress);
    // Abort Federation Save does not have the exception: it answers with its own.
    a.expect_exception(proto::AbortFederationSaveRequest {}, ExceptionKind::SaveNotInProgress);
    assert_eq!(a.object_class("Food.Drink.Water"), water);

    // Nobody joins during a restore (4.11).
    let outsider = rti.connect();
    outsider.expect_exception(join("late"), ExceptionKind::RestoreInProgress);
    restore_own_states(&[&a, &b]);
    outsider.call_ok(join("late"));
    a.call_ok(proto::PublishObjectClassAttributesRequest {
        object_class: Some(water.to_proto()),
        attributes: Some(a.attribute_set(water, &["NumberCups"])),
    });
}

#[test]
fn abort_ends_the_restore_at_every_stage() {
    for stage in 0..2 {
        let rti = TestRti::new();
        let [a, b, c] = rti.restaurant("F");
        a.publish("Food.Drink.Water", &["NumberCups"]);
        let saved = a.register("Food.Drink.Water");
        drain(&[&a, &b, &c]);
        save_all(&[&a, &b, &c], "S");
        let after = a.register("Food.Drink.Water");
        b.call_ok(restore("S"));
        if stage == 1 {
            a.call_ok(proto::FederateRestoreCompleteRequest {});
            c.call_ok(proto::FederateRestoreNotCompleteRequest {});
        }
        drain(&[&a, &b, &c]);

        // By a federate that is restoring or waiting; the abort decides the reason.
        a.call_ok(proto::AbortFederationRestoreRequest {});
        for federate in [&a, &b, &c] {
            assert_eq!(seen(federate), ["not restored (RESTORE_ABORTED)"], "stage {stage}");
        }
        a.expect_exception(proto::AbortFederationRestoreRequest {}, ExceptionKind::RestoreNotInProgress);
        b.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::RestoreNotRequested);
        assert_eq!(restore_status(&c), [(1, None, NO_RESTORE), (2, None, NO_RESTORE), (3, None, NO_RESTORE)]);

        // The state of the RTI is the restored one: the aborted restore is not undone.
        let name_of = |instance: ObjectInstanceHandle| proto::GetObjectInstanceNameRequest {
            object_instance: Some(instance.to_proto()),
        };
        a.call_ok(name_of(saved));
        a.expect_exception(name_of(after), ExceptionKind::ObjectInstanceNotKnown);

        c.call_ok(restore("S"));
        drain(&[&a, &b, &c]);
        restore_own_states(&[&a, &b, &c]);
    }
}

#[test]
fn a_federate_that_reports_a_failure_fails_the_restore() {
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    save_all(&[&a, &b, &c], "S");
    c.call_ok(restore("S"));
    drain(&[&a, &b, &c]);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    b.call_ok(proto::FederateRestoreNotCompleteRequest {});
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    let waiting =
        [(1, Some(1), WAITING_TO_RESTORE), (2, Some(2), WAITING_TO_RESTORE), (3, Some(3), RESTORING)];
    assert_eq!(restore_status(&c), waiting);
    c.call_ok(proto::FederateRestoreCompleteRequest {});
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["not restored (FEDERATE_REPORTED_FAILURE_DURING_RESTORE)"]);
    }
    // Normal activity is permitted again, and the save can be restored once more.
    a.publish("Food.Drink.Water", &["NumberCups"]);
    drain(&[&a, &b, &c]);
    a.call_ok(restore("S"));
    drain(&[&a, &b, &c]);
    restore_own_states(&[&a, &b, &c]);
}

#[test]
fn a_federate_that_resigns_or_is_lost_during_a_restore_fails_it() {
    // Resigned while the others restore: they are told when they have reported.
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    save_all(&[&a, &b, &c], "S");
    a.call_ok(restore("S"));
    drain(&[&a, &b, &c]);
    b.resign(ResignAction::NoAction);
    assert_eq!(restore_status(&a), [(1, Some(1), RESTORING), (3, Some(3), RESTORING)]);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    a.expect_no_callbacks();
    c.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(seen(&a), ["not restored (FEDERATE_RESIGNED_DURING_RESTORE)"]);
    assert_eq!(seen(&c), ["not restored (FEDERATE_RESIGNED_DURING_RESTORE)"]);

    // Lost while the others already wait: they are told at once.
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    save_all(&[&a, &b, &c], "S");
    a.call_ok(restore("S"));
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    c.call_ok(proto::FederateRestoreCompleteRequest {});
    drain(&[&a, &b, &c]);
    b.lose("cable cut");
    assert_eq!(seen(&a), ["not restored (RTI_DETECTED_FAILURE_DURING_RESTORE)"]);
    assert_eq!(seen(&c), ["not restored (RTI_DETECTED_FAILURE_DURING_RESTORE)"]);
    assert_eq!(restore_status(&a), [(1, None, NO_RESTORE), (3, None, NO_RESTORE)]);
}

#[test]
fn a_single_federate_saves_and_restores_itself() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    a.callbacks();
    let instance = a.register_named("Food.Drink.Water", "glass");
    save_all(&[&a], "first");
    a.delete(instance, "gone");
    save_all(&[&a], "second");
    let glass = proto::GetObjectInstanceHandleRequest { object_instance_name: "glass".into() };

    a.call_ok(restore("first"));
    assert_eq!(seen(&a), ["restore accepted first", "restore begun", "initiate restore first as A (1)"]);
    restore_own_states(&[&a]);
    assert_eq!(instance_of(&a.call_ok(glass.clone()).result), instance);

    a.call_ok(restore("second"));
    drain(&[&a]);
    restore_own_states(&[&a]);
    a.expect_exception(glass, ExceptionKind::ObjectInstanceNotKnown);
}

/// A save is restored only into the FDD it was taken with (4.28): the FDD inside the saved state counts
/// too, not only the identification recorded beside it. A save file whose state holds another FDD (here
/// one name changed in place, which still decodes, and the checksum of the save computed again, as a
/// deliberate edit would) cannot be restored, like a state that cannot be read
/// (`RTI_UNABLE_TO_RESTORE`), and the federation execution goes on as it was. The same edit without a
/// new checksum is damage: the request is refused (4.28).
#[test]
fn a_save_whose_state_holds_another_fdd_is_refused() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    a.callbacks();
    save_all(&[&a], "S");
    let load = |rti: &mut Rti| rti.snapshot_store().load("F", "S");
    let mut bytes = rti.with_rti(load).expect("the store answers").expect("the save");
    let name = b"NumberCups";
    let at = bytes.windows(name.len()).position(|window| window == name).expect("the name in the save");
    bytes[at] = b'X';
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &bytes)).expect("stored");
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);

    let resealed = resealed_save(&bytes[..bytes.len() - 4]);
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &resealed)).expect("stored");
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore accepted S", "restore begun", "not restored (RTI_UNABLE_TO_RESTORE)"]);
    // Nothing changed: the class still has its attribute.
    let water = a.object_class("Food.Drink.Water");
    a.attribute(water, "NumberCups");
    assert_eq!(restore_status(&a), [(1, None, NO_RESTORE)]);
}

/// A save in which one byte changed after it was written is refused at once (4.28), wherever the byte is
/// and whatever its new value, and the reason the host logs names the check that found it: a draw with a
/// fixed seed over a real save, plus the first and last bytes. Without the checksum that ends a save
/// (snapshot format 8), part of these saves was accepted, and some restored with what the change left.
#[test]
fn a_save_with_one_byte_changed_is_refused_wherever_the_byte_is() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let water = a.publish("Food.Drink.Water", &["NumberCups"]);
    let cups = a.attribute(water, "NumberCups");
    b.subscribe("Food.Drink", &["NumberCups"]);
    let glass = a.register_named("Food.Drink.Water", "glass");
    a.update(glass, &[(cups, "3")], "poured");
    a.call_ok(point("P"));
    drain(&[&a, &b]);
    save_all(&[&a, &b], "S");
    let load = |rti: &mut Rti| rti.snapshot_store().load("F", "S");
    let good = rti.with_rti(load).expect("the store answers").expect("the save");
    let reason = || rti.with_rti(|rti| rti.restore_error(a.id()).map(str::to_owned)).expect("a reason");

    // splitmix64 with a fixed seed.
    let mut state = 0x5EED_0008_u64;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let len = good.len();
    let mut places: Vec<usize> = (0..16).chain(len - 8..len).collect();
    places.extend((0..400).map(|_| usize::try_from(next() % len as u64).expect("an index")));
    for at in places {
        let flip = u8::try_from(next() % 255).expect("a byte") + 1;
        let mut bytes = good.clone();
        bytes[at] ^= flip;
        rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &bytes)).expect("stored");
        a.call_ok(restore("S"));
        let what = format!("byte {at} of {len} changed to {:#04x}", bytes[at]);
        assert_eq!(seen(&a), ["restore refused S"], "{what}");
        let expected = match at {
            0..8 => "not a readable snapshot: the magic bytes are missing",
            8 => "not a readable snapshot: format version ",
            _ => "not a readable snapshot: the checksum does not match the content, the snapshot is damaged",
        };
        let reason = reason();
        assert!(reason.starts_with(expected), "{what}: {reason}");
    }
    b.expect_no_callbacks();

    // The intact save is restored.
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &good)).expect("stored");
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore accepted S", "restore begun", "initiate restore S as A (1)"]);
    drain(&[&b]);
    restore_own_states(&[&a, &b]);
}

/// The callbacks of a failed restore carry no reason (4.28, 4.32): the host asks the engine for it, to
/// log it, until a restore is carried out.
#[test]
fn the_host_learns_why_a_restore_failed() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let reason =
        |federate: &TestFederate| rti.with_rti(|rti| rti.restore_error(federate.id()).map(str::to_owned));
    assert_eq!(reason(&a), None, "no request yet");
    save_all(&[&a, &b], "S");

    // Refused: no such save, then a save that cannot be decoded, then a damaged save.
    b.call_ok(restore("unknown"));
    assert_eq!(seen(&b), ["restore refused unknown"]);
    assert_eq!(reason(&b).as_deref(), Some("federation execution 'F' has no save labelled 'unknown'"));
    let load = |rti: &mut Rti| rti.snapshot_store().load("F", "S");
    let saved = rti.with_rti(load).expect("the store answers").expect("the save");
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &saved[..saved.len() / 2])).expect("stored");
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);
    let refused = reason(&a).expect("a reason");
    assert!(refused.starts_with("not a readable snapshot: "), "{refused}");
    // The reason belongs to the federation execution: every joined federate sees the same.
    assert_eq!(reason(&b), Some(refused));
    let mut altered = saved.clone();
    let name = b"NumberCups";
    let at = altered.windows(name.len()).position(|window| window == name).expect("the name in the save");
    altered[at] = b'X';
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &altered)).expect("stored");
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);
    let damaged = reason(&a).expect("a reason");
    let expected =
        "not a readable snapshot: the checksum does not match the content, the snapshot is damaged";
    assert!(damaged.starts_with(expected), "{damaged}");

    // Confirmed, then not carried out (`RTI_UNABLE_TO_RESTORE`): the saved state holds another FDD, and
    // the checksum was computed again after the edit.
    let altered = resealed_save(&altered[..altered.len() - 4]);
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &altered)).expect("stored");
    a.call_ok(restore("S"));
    drain(&[&a, &b]);
    assert_eq!(
        reason(&a).as_deref(),
        Some("the saved state holds another FDD than the federation execution")
    );

    // Carried out: no reason any more.
    rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &saved)).expect("stored");
    a.call_ok(restore("S"));
    drain(&[&a, &b]);
    restore_own_states(&[&a, &b]);
    assert_eq!(reason(&a), None);
    assert_eq!(reason(&b), None);

    // A connection that is not joined has none.
    b.call_ok(restore("unknown"));
    drain(&[&b]);
    assert!(reason(&a).is_some());
    let outsider = rti.connect();
    assert!(rti.with_rti(|rti| rti.restore_error(outsider.id()).is_none()));
    b.resign(ResignAction::NoAction);
    assert_eq!(reason(&b), None);
}

#[test]
fn a_save_outlives_its_federation_execution() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    a.callbacks();
    let instance = a.register_named("Food.Drink.Water", "glass");
    drain(&[&a, &b]);
    save_all(&[&a, &b], "S");
    a.resign(ResignAction::DeleteObjects);
    b.resign(ResignAction::NoAction);
    let destroy = || proto::DestroyFederationExecutionRequest { federation_name: "F".into() };
    a.call_ok(destroy());
    assert!(has_snapshot(&rti, "S"));

    // A federation execution of this name with another FDD cannot take the save over.
    rti.create_federation("F", [restaurant_module(), restaurant_extension_module()]);
    let x = rti.join("F", "X");
    let y = rti.join("F", "Y");
    x.call_ok(restore("S"));
    assert_eq!(seen(&x), ["restore refused S"]);
    y.expect_no_callbacks();
    x.resign(ResignAction::NoAction);
    y.resign(ResignAction::NoAction);
    x.call_ok(destroy());

    // One with the FDD of the save can.
    rti.create_federation("F", [restaurant_module()]);
    let x = rti.join("F", "X");
    let y = rti.join("F", "Y");
    y.call_ok(restore("S"));
    assert_eq!(seen(&x), ["restore begun", "initiate restore S as A (1)"]);
    assert_eq!(seen(&y), ["restore accepted S", "restore begun", "initiate restore S as B (2)"]);
    restore_own_states(&[&x, &y]);
    let glass = proto::GetObjectInstanceHandleRequest { object_instance_name: "glass".into() };
    assert_eq!(instance_of(&x.call_ok(glass).result), instance);
}

/// A store of the host that can be made to fail.
struct FlakyStore {
    inner: MemorySnapshotStore,
    broken: Arc<AtomicBool>,
}

impl FlakyStore {
    fn check(&self) -> Result<(), SnapshotError> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(SnapshotError::Storage("the disk is gone".into()));
        }
        Ok(())
    }
}

impl SnapshotStore for FlakyStore {
    fn store(&mut self, federation: &str, label: &str, bytes: &[u8]) -> Result<(), SnapshotError> {
        self.check()?;
        self.inner.store(federation, label, bytes)
    }

    fn load(&self, federation: &str, label: &str) -> Result<Option<Vec<u8>>, SnapshotError> {
        self.check()?;
        self.inner.load(federation, label)
    }

    fn exists(&self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        self.inner.exists(federation, label)
    }

    fn delete(&mut self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        self.check()?;
        self.inner.delete(federation, label)
    }
}

#[test]
fn the_rti_reports_a_snapshot_store_that_fails() {
    let rti = TestRti::new();
    let broken = Arc::new(AtomicBool::new(true));
    let store = FlakyStore { inner: MemorySnapshotStore::new(), broken: Arc::clone(&broken) };
    rti.with_rti(|rti| rti.set_snapshot_store(Box::new(store)));
    let [a, b] = rti.restaurant("F");

    // The federates have saved, the RTI cannot.
    a.call_ok(save("S"));
    save_own_state(&a);
    save_own_state(&b);
    assert_eq!(seen(&a), ["initiate save S", "not saved (RTI_UNABLE_TO_SAVE)"]);
    assert_eq!(seen(&b), ["initiate save S", "not saved (RTI_UNABLE_TO_SAVE)"]);
    assert!(!has_snapshot(&rti, "S"));
    assert_eq!(save_status(&a), [(1, NO_SAVE), (2, NO_SAVE)]);

    broken.store(false, Ordering::Relaxed);
    save_all(&[&a, &b], "S");
    assert!(has_snapshot(&rti, "S"));

    // A save that cannot be read is no save to restore.
    broken.store(true, Ordering::Relaxed);
    b.call_ok(restore("S"));
    assert_eq!(seen(&b), ["restore refused S"]);
    a.expect_no_callbacks();
    broken.store(false, Ordering::Relaxed);
    b.call_ok(restore("S"));
    drain(&[&a, &b]);
    restore_own_states(&[&a, &b]);

    // The host can remove saves.
    assert_eq!(rti.with_rti(|rti| rti.snapshot_store_mut().delete("F", "S")), Ok(true));
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);
}
