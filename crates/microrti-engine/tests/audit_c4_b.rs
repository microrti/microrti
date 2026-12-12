//! Audit of clause 4, second part: synchronization points, federation save and federation restore
//! (4.14 to 4.35).
//!
//! One test per federate-initiated service (and alternative). Every test names the request type and the
//! exceptions the service can raise, checked in decreasing precedence (1.6), then the normal case with
//! the RTI-initiated services that answer it.

use crate::common;

use common::ExceptionKind::*;
use common::*;
use proto::{ResignAction, RestoreStatus, SaveStatus};

// ---------------------------------------------------------------------------------------------------
// helpers

/// What a federate was told, one short text per callback, in delivery order.
#[track_caller]
fn seen(federate: &TestConn) -> Vec<String> {
    federate
        .callbacks()
        .iter()
        .map(|callback| match callback {
            Callback::SynchronizationPointRegistrationSucceeded(m) => {
                format!("registered {}", m.synchronization_point_label)
            }
            Callback::SynchronizationPointRegistrationFailed(m) => {
                let reason = proto::SynchronizationPointFailureReason::try_from(m.reason).expect("a reason");
                format!("not registered {} ({})", m.synchronization_point_label, reason.as_str_name())
            }
            Callback::AnnounceSynchronizationPoint(m) => {
                let tag = String::from_utf8_lossy(&m.user_supplied_tag);
                format!("announce {} [{tag}]", m.synchronization_point_label)
            }
            Callback::FederationSynchronized(m) => {
                let failed: Vec<u32> = set_of(m.failed_to_sync_set.as_ref().expect("a set"))
                    .into_iter()
                    .map(|federate: FederateHandle| federate.0)
                    .collect();
                format!("synchronized {} {failed:?}", m.synchronization_point_label)
            }
            Callback::InitiateFederateSave(m) => format!("initiate save {}", m.label),
            Callback::InitiateFederateSaveWithTime(m) => {
                format!("initiate save {} @{}", m.label, time_of(TimeKind::Float64, m.time.as_ref()))
            }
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
            Callback::TimeRegulationEnabled(_) => "regulating".to_owned(),
            Callback::TimeConstrainedEnabled(_) => "constrained".to_owned(),
            Callback::TimeAdvanceGrant(_) => "grant".to_owned(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn drain(federates: &[&TestFederate]) {
    for federate in federates {
        federate.callbacks();
    }
}

fn save(label: &str) -> proto::RequestFederationSaveRequest {
    proto::RequestFederationSaveRequest { label: label.to_owned() }
}

fn restore(label: &str) -> proto::RequestFederationRestoreRequest {
    proto::RequestFederationRestoreRequest { label: label.to_owned() }
}

fn resign() -> proto::ResignFederationExecutionRequest {
    proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction as i32 }
}

/// A successful federation save with the label "S" by all federates of a federation execution.
#[track_caller]
fn save_all(federates: &[&TestFederate]) {
    federates[0].call_ok(save("S"));
    for federate in federates {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in federates {
        assert_eq!(seen(federate), ["initiate save S", "saved"]);
    }
}

/// `A` and `B` in the federation execution "F" with a federation save "S", and a federation restore of
/// that save in progress (every federate is restoring).
#[track_caller]
fn restoring(rti: &TestRti) -> [TestFederate; 2] {
    let [a, b] = rti.restaurant("F");
    save_all(&[&a, &b]);
    a.call_ok(restore("S"));
    drain(&[&a, &b]);
    [a, b]
}

/// `A` and `B` in the federation execution "F" with a federation save in progress (both instructed).
#[track_caller]
fn saving(rti: &TestRti) -> [TestFederate; 2] {
    let [a, b] = rti.restaurant("F");
    a.call_ok(save("S"));
    drain(&[&a, &b]);
    [a, b]
}

#[track_caller]
fn save_status(federate: &TestConn) -> Vec<(u32, SaveStatus)> {
    federate.call_ok(proto::QueryFederationSaveStatusRequest {});
    let response: proto::FederationSaveStatusResponse = federate.expect();
    let pairs = response.response.expect("the status pairs").federate_handle_save_status_pair;
    pairs
        .iter()
        .map(|pair| {
            (federate_of(&pair.federate_handle).0, SaveStatus::try_from(pair.save_status).expect("a status"))
        })
        .collect()
}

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

// ---------------------------------------------------------------------------------------------------
// 4.14 to 4.18 synchronization points

#[test]
fn register_federation_synchronization_point() {
    let point = |label: &str| proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: label.into(),
        user_supplied_tag: bytes("why"),
    };
    // In decreasing precedence (4.14.5).
    let rti = TestRti::new();
    rti.open().expect_exception(point("P"), NotConnected);
    rti.connect().expect_exception(point("P"), FederateNotExecutionMember);
    let [a, b] = restoring(&rti);
    a.expect_exception(point("P"), RestoreInProgress);
    b.expect_exception(point("P"), RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = saving(&rti);
    a.expect_exception(point("P"), SaveInProgress);
    b.expect_exception(point("P"), SaveInProgress);
    a.call_ok(proto::AbortFederationSaveRequest {});
    assert_eq!(seen(&a), ["not saved (SAVE_ABORTED)"], "the refused registrations left no trace");

    // The normal case: the confirmation (4.15), then the announcement with the tag (4.16) at every
    // joined federate, the registering one included.
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(point("P"));
    assert_eq!(seen(&a), ["registered P", "announce P [why]"]);
    assert_eq!(seen(&b), ["announce P [why]"]);
    // A label in use is a negative confirmation without any other effect (4.15), for anybody.
    a.call_ok(point("P"));
    b.call_ok(point("P"));
    assert_eq!(seen(&a), ["not registered P (SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE)"]);
    assert_eq!(seen(&b), ["not registered P (SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE)"]);
    // Several points are pending together (4.14).
    b.call_ok(point("Q"));
    assert_eq!(seen(&b), ["registered Q", "announce Q [why]"]);
    assert_eq!(seen(&a), ["announce Q [why]"]);
    // A federate that joins is announced the points registered without a set (4.16), in its own
    // federation execution only.
    rti.create_federation("G", [restaurant_module()]);
    let other = rti.join("G", "X");
    other.expect_no_callbacks();
    let c = rti.join("F", "C");
    assert_eq!(seen(&c), ["announce P [why]", "announce Q [why]"]);
    // The label is free again once the federation has synchronized (4.18).
    for federate in [&a, &b, &c] {
        let achieved = proto::SynchronizationPointAchievedRequest {
            synchronization_point_label: "P".into(),
            successfully: true,
        };
        federate.call_ok(achieved);
    }
    drain(&[&a, &b, &c]);
    c.call_ok(point("P"));
    assert_eq!(seen(&c), ["registered P", "announce P [why]"]);
    // Nobody is announced a point that has synchronized (4.17).
    let d = rti.join("F", "D");
    assert_eq!(seen(&d), ["announce P [why]", "announce Q [why]"]);
}

#[test]
fn register_federation_synchronization_point_with_set() {
    let point = |label: &str, set| proto::RegisterFederationSynchronizationPointWithSetRequest {
        synchronization_point_label: label.into(),
        user_supplied_tag: bytes("why"),
        synchronization_set: set,
    };
    let unknown = || Some(federates([1, 99]));
    // In decreasing precedence; the set is looked at last.
    let rti = TestRti::new();
    rti.open().expect_exception(point("P", unknown()), NotConnected);
    rti.connect().expect_exception(point("P", unknown()), FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(point("P", unknown()), RestoreInProgress);
    let rti = TestRti::new();
    let [a, _b] = saving(&rti);
    a.expect_exception(point("P", unknown()), SaveInProgress);

    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    // A designator that never designated a federate of this federation execution, or is no designator.
    a.expect_exception(point("P", unknown()), InvalidFederateHandle);
    let malformed = proto::FederateHandleSet {
        federate_handle: vec![federate(1), proto::FederateHandle { data: bytes([1u8, 2]) }],
    };
    a.expect_exception(point("P", Some(malformed)), InvalidFederateHandle);
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }

    // The normal case: only the members of the set are announced the point, whoever registers it.
    c.call_ok(point("P", Some(federates([1, 2]))));
    assert_eq!(seen(&c), ["registered P"]);
    assert_eq!(seen(&a), ["announce P [why]"]);
    assert_eq!(seen(&b), ["announce P [why]"]);
    // A federate that joins does not enter a set that was given (4.16).
    let d = rti.join("F", "D");
    d.expect_no_callbacks();
    // The set synchronizes without the others (4.18).
    let achieved = |label: &str| proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: label.into(),
        successfully: true,
    };
    c.expect_exception(achieved("P"), SynchronizationPointLabelNotAnnounced);
    a.call_ok(achieved("P"));
    b.call_ok(achieved("P"));
    assert_eq!(seen(&a), ["synchronized P []"]);
    assert_eq!(seen(&b), ["synchronized P []"]);
    c.expect_no_callbacks();
    d.expect_no_callbacks();

    // A member that has resigned is a valid designator: the registration fails through its
    // confirmation and has no other effect (4.14, 4.15).
    b.call_ok(resign());
    a.call_ok(point("Q", Some(federates([1, 2]))));
    assert_eq!(seen(&a), ["not registered Q (SYNCHRONIZATION_SET_MEMBER_NOT_JOINED)"]);
    a.expect_exception(achieved("Q"), SynchronizationPointLabelNotAnnounced);
    // A label in use is reported before the members are looked at; it stays in use.
    a.call_ok(point("R", Some(federates([1]))));
    assert_eq!(seen(&a), ["registered R", "announce R [why]"]);
    c.call_ok(point("R", Some(federates([2]))));
    assert_eq!(seen(&c), ["not registered R (SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE)"]);
    // An empty set and a missing set are the whole federation, joining federates included (4.14).
    c.call_ok(point("all", Some(federates([]))));
    a.call_ok(point("everybody", None));
    assert_eq!(seen(&c), ["registered all", "announce all [why]", "announce everybody [why]"]);
    assert_eq!(seen(&d), ["announce all [why]", "announce everybody [why]"]);
    let e = rti.join("F", "E");
    assert_eq!(seen(&e), ["announce all [why]", "announce everybody [why]"]);
}

#[test]
fn synchronization_point_achieved() {
    let achieved = |label: &str, successfully| proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: label.into(),
        successfully,
    };
    let point = |label: &str| proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: label.into(),
        user_supplied_tag: bytes(""),
    };
    // In decreasing precedence (4.17.5); the label is announced nowhere.
    let rti = TestRti::new();
    rti.open().expect_exception(achieved("P", true), NotConnected);
    rti.connect().expect_exception(achieved("P", true), FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(achieved("P", true), RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = saving(&rti);
    a.expect_exception(achieved("P", true), SaveInProgress);
    b.call_ok(proto::AbortFederationSaveRequest {});
    drain(&[&a, &b]);
    a.expect_exception(achieved("P", true), SynchronizationPointLabelNotAnnounced);

    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point("P"));
    drain(&[&a, &b, &c]);
    // Labels are case sensitive.
    a.expect_exception(achieved("p", true), SynchronizationPointLabelNotAnnounced);
    // The synchronization-success indicator of every member is reported with the result (4.18).
    a.call_ok(achieved("P", true));
    b.call_ok(achieved("P", false));
    // Figure 9 has no second transition for a federate that has achieved the point.
    a.expect_exception(achieved("P", true), SynchronizationPointLabelNotAnnounced);
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
    c.call_ok(achieved("P", true));
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["synchronized P [2]"]);
    }
    // The point is no longer registered.
    c.expect_exception(achieved("P", true), SynchronizationPointLabelNotAnnounced);

    // A federate that resigns or is lost leaves the synchronization set (4.16): the others synchronize
    // without it and without its indicator.
    a.call_ok(point("Q"));
    drain(&[&a, &b, &c]);
    a.call_ok(achieved("Q", true));
    b.call_ok(achieved("Q", false));
    b.call_ok(resign());
    a.expect_no_callbacks();
    c.lose("gone");
    assert_eq!(seen(&a), ["synchronized Q []"]);

    // A save does not disturb a pending point; its callbacks wait for the end of the save (4.18.3 f).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(point("P"));
    a.call_ok(achieved("P", true));
    drain(&[&a, &b]);
    a.call_ok(save("S"));
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    b.expect_exception(achieved("P", true), SaveInProgress);
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(seen(&b), ["initiate save S", "saved"]);
    b.call_ok(achieved("P", true));
    assert_eq!(seen(&b), ["synchronized P []"]);
    assert_eq!(seen(&a), ["initiate save S", "saved", "synchronized P []"]);

    // 4.18.3 f: Federation Synchronized that becomes due while the federates are saving waits for the
    // end of their save. B, the only one that has not achieved P, resigns during the save (4.12 has
    // no save precondition): the federation is synchronized at that moment, and A and C are told
    // after Federation Not Saved.
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(point("P"));
    a.call_ok(achieved("P", true));
    c.call_ok(achieved("P", true));
    drain(&[&a, &b, &c]);
    a.call_ok(save("S"));
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["initiate save S"]);
    }
    b.call_ok(resign());
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    for federate in [&a, &c] {
        federate.expect_no_callbacks();
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&a, &c] {
        assert_eq!(seen(federate), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)", "synchronized P []"]);
    }
}

// ---------------------------------------------------------------------------------------------------
// 4.19 to 4.26 federation save

#[test]
fn request_federation_save() {
    // In decreasing precedence (4.19.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::RequestFederationSaveRequest { label: "S".into() }, NotConnected);
    rti.connect().expect_exception(
        proto::RequestFederationSaveRequest { label: "S".into() },
        FederateNotExecutionMember,
    );
    let [a, b] = restoring(&rti);
    a.expect_exception(proto::RequestFederationSaveRequest { label: "T".into() }, RestoreInProgress);
    b.expect_exception(proto::RequestFederationSaveRequest { label: "T".into() }, RestoreInProgress);

    // The normal case: every joined federate is instructed, the requesting one included (4.1.2), with
    // the label of the request (4.20).
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    b.call_ok(proto::RequestFederationSaveRequest { label: "first".into() });
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["initiate save first"]);
    }
    // No other save can be requested until Federation Saved (4.19).
    for federate in [&a, &b, &c] {
        federate
            .expect_exception(proto::RequestFederationSaveRequest { label: "second".into() }, SaveInProgress);
    }
    for federate in [&a, &b, &c] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["saved"]);
    }
    // The label may be used again: the new save replaces the stored one. Between the two saves A
    // registers an object instance; after the second save it deletes it. A restore of "first" brings
    // the instance back, so what is restored is the second save.
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let instance = a.register("Food.Drink.Water");
    let name = proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) };
    a.call_ok(proto::RequestFederationSaveRequest { label: "first".into() });
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["initiate save first"]);
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["saved"]);
    }
    a.delete(instance, "gone");
    a.expect_exception(name.clone(), ObjectInstanceNotKnown);
    a.call_ok(restore("first"));
    for federate in [&a, &b, &c] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate).last().map(String::as_str), Some("restored"));
    }
    a.call_ok(name);
}

/// A federation execution with float time: `A` is time-regulating with lookahead 1 at time 0, `B`
/// uses no time management (its GALT is 1), both have drained their callbacks.
#[track_caller]
fn regulating_and_plain(rti: &TestRti) -> [TestFederate; 2] {
    let [a, b] = rti.restaurant("F");
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    assert_eq!(seen(&a), ["regulating"]);
    b.expect_no_callbacks();
    [a, b]
}

#[test]
fn request_federation_save_with_time() {
    let timed = |label: &str, time| proto::RequestFederationSaveWithTimeRequest { label: label.into(), time };
    let malformed = || Some(proto::LogicalTime { data: bytes([1u8, 2, 3]) });
    // In decreasing precedence (4.19.5), with a timestamp that is no logical time.
    let rti = TestRti::new();
    rti.open().expect_exception(timed("S", malformed()), NotConnected);
    rti.connect().expect_exception(timed("S", malformed()), FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(timed("S", malformed()), RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = saving(&rti);
    a.expect_exception(timed("S", malformed()), SaveInProgress);
    b.call_ok(proto::AbortFederationSaveRequest {});
    drain(&[&a, &b]);
    // Nobody is time-regulating: no federate may use the timestamp argument.
    a.expect_exception(timed("S", malformed()), FederateUnableToUseTime);
    a.expect_exception(timed("S", None), FederateUnableToUseTime);
    a.expect_exception(timed("S", Some(time_f64(5.0))), FederateUnableToUseTime);

    let rti = TestRti::new();
    let [a, b] = regulating_and_plain(&rti);
    for federate in [&a, &b] {
        federate.expect_exception(timed("S", malformed()), InvalidLogicalTime);
        federate.expect_exception(timed("S", None), InvalidLogicalTime);
    }
    // A time-regulating federate: a timestamp it may send in a timestamp-order message (4.19.3 d 1).
    a.expect_exception(timed("S", Some(time_f64(0.5))), LogicalTimeAlreadyPassed);
    // A federate with a GALT: a timestamp greater than it (4.19.3 d 2).
    b.expect_exception(timed("S", Some(time_f64(1.0))), LogicalTimeAlreadyPassed);
    for federate in [&a, &b] {
        federate.expect_no_callbacks();
    }
    assert_eq!(save_status(&a), [(1, SaveStatus::NoSaveInProgress), (2, SaveStatus::NoSaveInProgress)]);

    // The normal case. No federate is time-constrained: everybody is instructed at once (4.19), and
    // the timestamp of the request comes with the instruction (4.20).
    b.call_ok(timed("S", Some(time_f64(2.5))));
    assert_eq!(seen(&a), ["initiate save S @2.5"]);
    assert_eq!(seen(&b), ["initiate save S @2.5"]);
    a.expect_exception(timed("T", Some(time_f64(9.0))), SaveInProgress);
}

#[test]
fn a_new_save_request_replaces_the_outstanding_one() {
    // 4.19: at most one requested save is outstanding. A time-constrained federate is instructed in the
    // Time Advancing state only (4.20), so a request can be outstanding while it is not advancing.
    let timed = |label: &str, time: f64| proto::RequestFederationSaveWithTimeRequest {
        label: label.into(),
        time: Some(time_f64(time)),
    };
    let rti = TestRti::new();
    let [a, b] = regulating_and_plain(&rti);
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    assert_eq!(seen(&b), ["constrained"]);
    a.call_ok(timed("first", 3.0));
    b.call_ok(timed("second", 4.0));
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    assert_eq!(save_status(&a), [(1, SaveStatus::NoSaveInProgress), (2, SaveStatus::NoSaveInProgress)]);
    // b asks for 4: it has received everything up to the save time once a promises nothing below 5.
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(4.0)) });
    b.expect_no_callbacks();
    a.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(4.0)) });
    assert_eq!(seen(&b), ["initiate save second @4"]);
    assert_eq!(seen(&a), ["grant", "initiate save second @4"]);
}

/// 4.23, failure reason "the timestamp supplied with the save request cannot be honored": a federate
/// that becomes time-constrained beyond the save time after the request can never be instructed at
/// that time. The save fails instead of instructing it at a logical time it has left behind.
#[test]
fn a_save_time_behind_a_federate_that_became_time_constrained_cannot_be_honored() {
    let timed = |label: &str, time: f64| proto::RequestFederationSaveWithTimeRequest {
        label: label.into(),
        time: Some(time_f64(time)),
    };
    let advance = |time: f64| proto::TimeAdvanceRequestRequest { time: Some(time_f64(time)) };
    for late in [false, true] {
        let rti = TestRti::new();
        let [a, b, c] = rti.restaurant("F");
        a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
        c.call_ok(proto::EnableTimeConstrainedRequest {});
        // B, which uses no time management yet, is at 50.
        b.call_ok(advance(50.0));
        assert_eq!(seen(&a), ["regulating"]);
        assert_eq!(seen(&b), ["grant"]);
        assert_eq!(seen(&c), ["constrained"]);
        // The save at 10 waits for C, the only time-constrained federate, to get there.
        a.call_ok(timed("S", 10.0));
        if late {
            // B asks to be time-constrained; it is when A, at 100, promises nothing below 101.
            b.call_ok(proto::EnableTimeConstrainedRequest {});
            b.expect_no_callbacks();
            a.call_ok(advance(100.0));
            assert_eq!(seen(&b), ["constrained"]);
            // B is time-constrained at 50: it cannot save at 10. The requester is told (4.23); nobody
            // was instructed, nobody else is told, and nobody is instructed later.
            assert_eq!(seen(&a), ["grant", "not saved (SAVE_TIME_CANNOT_BE_HONORED)"]);
            c.call_ok(advance(20.0));
            b.call_ok(advance(60.0));
            a.expect_no_callbacks();
            assert_eq!(seen(&b), ["grant"]);
            assert_eq!(seen(&c), ["grant"]);
            assert!(save_status(&a).iter().all(|(_, status)| *status == SaveStatus::NoSaveInProgress));
            // A save can be requested again.
            a.call_ok(timed("T", 200.0));
        } else {
            // Witness: B stays outside time management and the save happens at 10.
            a.call_ok(advance(100.0));
            assert_eq!(seen(&a), ["grant"]);
            c.call_ok(advance(20.0));
            for federate in [&a, &b, &c] {
                assert_eq!(seen(federate), ["initiate save S @10"]);
            }
        }
    }
}

/// The same failure when a federate was already instructed: it is told, with the requester, once it has
/// reported the end of its own save, like for the other failures (4.23).
#[test]
fn a_save_time_that_cannot_be_honored_ends_the_save_of_the_instructed_federates() {
    let advance = |time: f64| proto::TimeAdvanceRequestRequest { time: Some(time_f64(time)) };
    let rti = TestRti::new();
    let [a, b, c, d] = rti.restaurant("F");
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    c.call_ok(proto::EnableTimeConstrainedRequest {});
    d.call_ok(proto::EnableTimeConstrainedRequest {});
    b.call_ok(advance(50.0));
    drain(&[&a, &b, &c, &d]);
    a.call_ok(proto::RequestFederationSaveWithTimeRequest { label: "S".into(), time: Some(time_f64(10.0)) });
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    // C reaches the save time and is instructed; D is not advancing, B is not time-constrained yet.
    c.call_ok(advance(20.0));
    a.call_ok(advance(10.0));
    assert_eq!(seen(&c), ["initiate save S @10"]);
    assert_eq!(seen(&a), ["grant"]);
    // B becomes time-constrained at 50.
    a.call_ok(advance(100.0));
    assert_eq!(seen(&b), ["constrained"]);
    assert_eq!(seen(&a), ["grant"]);
    c.expect_no_callbacks();
    c.call_ok(proto::FederateSaveBegunRequest {});
    c.call_ok(proto::FederateSaveCompleteRequest {});
    let told = seen(&c);
    assert_eq!(told.first().map(String::as_str), Some("not saved (SAVE_TIME_CANNOT_BE_HONORED)"), "{told:?}");
    assert_eq!(seen(&a), ["not saved (SAVE_TIME_CANNOT_BE_HONORED)"]);
    b.expect_no_callbacks();
    d.expect_no_callbacks();
}

#[test]
fn federate_save_begun() {
    // In decreasing precedence (4.21.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::FederateSaveBegunRequest {}, NotConnected);
    rti.connect().expect_exception(proto::FederateSaveBegunRequest {}, FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(proto::FederateSaveBegunRequest {}, RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::FederateSaveBegunRequest {}, SaveNotInitiated);

    a.call_ok(save("S"));
    drain(&[&a, &b]);
    assert_eq!(
        save_status(&b),
        [(1, SaveStatus::FederateInstructedToSave), (2, SaveStatus::FederateInstructedToSave)]
    );
    a.call_ok(proto::FederateSaveBegunRequest {});
    assert_eq!(save_status(&b), [(1, SaveStatus::FederateSaving), (2, SaveStatus::FederateInstructedToSave)]);
    // Only once per save, and not after the save of the federate.
    a.expect_exception(proto::FederateSaveBegunRequest {}, SaveNotInitiated);
    a.call_ok(proto::FederateSaveCompleteRequest {});
    a.expect_exception(proto::FederateSaveBegunRequest {}, SaveNotInitiated);
    a.expect_no_callbacks();
}

#[test]
fn federate_save_complete() {
    // In decreasing precedence (4.22.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::FederateSaveCompleteRequest {}, NotConnected);
    rti.connect().expect_exception(proto::FederateSaveCompleteRequest {}, FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(proto::FederateSaveCompleteRequest {}, RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::FederateSaveCompleteRequest {}, FederateHasNotBegunSave);
    a.call_ok(save("S"));
    a.expect_exception(proto::FederateSaveCompleteRequest {}, FederateHasNotBegunSave);
    assert_eq!(seen(&a), ["initiate save S"]);
    assert_eq!(seen(&b), ["initiate save S"]);

    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    a.expect_exception(proto::FederateSaveCompleteRequest {}, FederateHasNotBegunSave);
    assert_eq!(
        save_status(&b),
        [(1, SaveStatus::FederateWaitingForFederationToSave), (2, SaveStatus::FederateInstructedToSave)]
    );
    // Federation Saved comes when every instructed federate has reported success (4.23), not before.
    b.call_ok(proto::FederateSaveBegunRequest {});
    a.expect_no_callbacks();
    b.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(seen(&a), ["saved"]);
    assert_eq!(seen(&b), ["saved"]);
    assert_eq!(save_status(&a), [(1, SaveStatus::NoSaveInProgress), (2, SaveStatus::NoSaveInProgress)]);
    // The federates may provide new information again (4.23.4 b).
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "P".into(),
        user_supplied_tag: bytes(""),
    });
}

#[test]
fn federate_save_not_complete() {
    // In decreasing precedence (4.22.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::FederateSaveNotCompleteRequest {}, NotConnected);
    rti.connect().expect_exception(proto::FederateSaveNotCompleteRequest {}, FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, FederateHasNotBegunSave);
    a.call_ok(save("S"));
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, FederateHasNotBegunSave);
    drain(&[&a, &b]);

    // One federate that reports a failure fails the federation save (4.23), for every instructed one.
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveNotCompleteRequest {});
    a.expect_exception(proto::FederateSaveNotCompleteRequest {}, FederateHasNotBegunSave);
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(seen(&a), ["not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    assert_eq!(seen(&b), ["not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    // Nothing was stored under the label.
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);
}

#[test]
fn abort_federation_save() {
    // In decreasing precedence (4.24.5). The service lists neither save nor restore in progress.
    let rti = TestRti::new();
    rti.open().expect_exception(proto::AbortFederationSaveRequest {}, NotConnected);
    rti.connect().expect_exception(proto::AbortFederationSaveRequest {}, FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(proto::AbortFederationSaveRequest {}, SaveNotInProgress);
    let rti = TestRti::new();
    let [a, b, c] = rti.restaurant("F");
    a.expect_exception(proto::AbortFederationSaveRequest {}, SaveNotInProgress);

    // Every federate in the save state is told, whatever its substate (4.24).
    a.call_ok(save("S"));
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    b.call_ok(proto::FederateSaveBegunRequest {});
    drain(&[&a, &b, &c]);
    c.call_ok(proto::AbortFederationSaveRequest {});
    for federate in [&a, &b, &c] {
        assert_eq!(seen(federate), ["not saved (SAVE_ABORTED)"]);
    }
    assert_eq!(
        save_status(&a).iter().filter(|(_, status)| *status != SaveStatus::NoSaveInProgress).count(),
        0
    );
    // The save is over: nothing to abort, nothing to report, nothing stored.
    b.expect_exception(proto::AbortFederationSaveRequest {}, SaveNotInProgress);
    b.expect_exception(proto::FederateSaveCompleteRequest {}, FederateHasNotBegunSave);
    a.call_ok(restore("S"));
    assert_eq!(seen(&a), ["restore refused S"]);
    // A new save can be requested.
    save_all(&[&a, &b, &c]);
}

#[test]
fn query_federation_save_status() {
    // In decreasing precedence (4.25.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::QueryFederationSaveStatusRequest {}, NotConnected);
    rti.connect().expect_exception(proto::QueryFederationSaveStatusRequest {}, FederateNotExecutionMember);
    let [a, _b] = restoring(&rti);
    a.expect_exception(proto::QueryFederationSaveStatusRequest {}, RestoreInProgress);

    // One pair per joined federate (4.26), answered to the caller only, also during the save.
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    assert_eq!(save_status(&a), [(1, SaveStatus::NoSaveInProgress), (2, SaveStatus::NoSaveInProgress)]);
    b.expect_no_callbacks();
    a.call_ok(save("S"));
    drain(&[&a, &b]);
    b.call_ok(proto::FederateSaveBegunRequest {});
    let expected = [(1, SaveStatus::FederateInstructedToSave), (2, SaveStatus::FederateSaving)];
    assert_eq!(save_status(&a), expected);
    assert_eq!(save_status(&b), expected);
    b.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(save_status(&a)[1], (2, SaveStatus::FederateWaitingForFederationToSave));
    // A federate that resigned is not listed.
    b.call_ok(resign());
    assert_eq!(save_status(&a), [(1, SaveStatus::FederateInstructedToSave)]);
}

#[test]
fn federation_not_saved_reasons() {
    // 4.23: an instructed federate resigned.
    let rti = TestRti::new();
    let [a, b, c] = saving_three(&rti);
    c.call_ok(resign());
    for federate in [&a, &b] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&a, &b] {
        assert_eq!(seen(federate), ["not saved (FEDERATE_RESIGNED_DURING_SAVE)"]);
    }
    // 4.23: the RTI detected a failure at an instructed federate (it was lost, 4.1.6).
    let rti = TestRti::new();
    let [a, b, c] = saving_three(&rti);
    c.lose("gone");
    for federate in [&a, &b] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&a, &b] {
        assert_eq!(seen(federate), ["not saved (RTI_DETECTED_FAILURE_DURING_SAVE)"]);
    }
    // The first reason is the one that is reported.
    let rti = TestRti::new();
    let [a, b, c] = saving_three(&rti);
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveNotCompleteRequest {});
    c.call_ok(resign());
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(seen(&a), ["not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
    assert_eq!(seen(&b), ["not saved (FEDERATE_REPORTED_FAILURE_DURING_SAVE)"]);
}

#[track_caller]
fn saving_three(rti: &TestRti) -> [TestFederate; 3] {
    let [a, b, c] = rti.restaurant("F");
    a.call_ok(save("S"));
    drain(&[&a, &b, &c]);
    [a, b, c]
}

// ---------------------------------------------------------------------------------------------------
// 4.27 to 4.35 federation restore

#[test]
fn request_federation_restore() {
    // In decreasing precedence (4.27.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::RequestFederationRestoreRequest { label: "S".into() }, NotConnected);
    rti.connect().expect_exception(
        proto::RequestFederationRestoreRequest { label: "S".into() },
        FederateNotExecutionMember,
    );
    let [a, b] = restoring(&rti);
    a.expect_exception(proto::RequestFederationRestoreRequest { label: "S".into() }, RestoreInProgress);
    b.expect_exception(proto::RequestFederationRestoreRequest { label: "S".into() }, RestoreInProgress);
    let rti = TestRti::new();
    let [a, b] = saving(&rti);
    a.expect_exception(proto::RequestFederationRestoreRequest { label: "S".into() }, SaveInProgress);
    b.expect_exception(proto::RequestFederationRestoreRequest { label: "S".into() }, SaveInProgress);

    // A request that cannot be honoured is a negative confirmation without any other effect (4.28).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    save_all(&[&a, &b]);
    b.call_ok(proto::RequestFederationRestoreRequest { label: "no such save".into() });
    assert_eq!(seen(&b), ["restore refused no such save"]);
    // Labels are case sensitive.
    b.call_ok(proto::RequestFederationRestoreRequest { label: "s".into() });
    assert_eq!(seen(&b), ["restore refused s"]);
    // The census of the joined federates must match the saved one in number and type (4.27.3 e).
    let c = rti.join("F", "C");
    c.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(seen(&c), ["restore refused S"]);
    c.call_ok(resign());
    b.call_ok(resign());
    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(seen(&a), ["restore refused S"]);
    let other_type = rti.join_as("F", "B", "other");
    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(seen(&a), ["restore refused S"]);
    other_type.call_ok(resign());
    a.expect_no_callbacks();
    assert_eq!(restore_status(&a), [(1, None, RestoreStatus::NoRestoreInProgress)]);

    // The normal case, with another federate of the saved type in place of B: the confirmation (4.28)
    // for the requesting federate, then Federation Restore Begun (4.29) and Initiate Federate Restore
    // (4.30) for every federate, with the saved name and designator it takes over.
    let d = rti.join("F", "D");
    assert_eq!(d.handle, FederateHandle(5));
    d.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(seen(&d), ["restore accepted S", "restore begun", "initiate restore S as B (2)"]);
    assert_eq!(seen(&a), ["restore begun", "initiate restore S as A (1)"]);
    for federate in [&a, &d] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    assert_eq!(seen(&a), ["restored"]);
    assert_eq!(seen(&d), ["restored"]);
    // The designator and the name of the federate changed (4.30.4 b).
    let name = d.call_ok(proto::GetFederateNameRequest { federate: Some(federate(2)) }).result;
    assert_eq!(name, "B");
    let own = d.call_ok(proto::GetFederateHandleRequest { federate_name: "B".into() }).result;
    assert_eq!(federate_of(&own), FederateHandle(2));
    d.expect_exception(proto::GetFederateHandleRequest { federate_name: "D".into() }, NameNotFound);
}

#[test]
fn a_restore_needs_the_saved_fdd() {
    // 4.28: the saved state belongs to the federation execution name and the FDD it was saved with.
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    save_all(&[&a]);
    a.call_ok(resign());
    let conn = rti.connect();
    let joined = conn.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "A".into(),
        federate_type: "test".into(),
        federation_name: "F".into(),
        additional_fom_modules: Some(module_set([restaurant_extension_module()])),
    });
    assert!(joined.result.is_some());
    conn.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    match conn.expect_callback() {
        Callback::RequestFederationRestoreFailed(refusal) => assert_eq!(refusal.label, "S"),
        other => panic!("the restore was not refused: {other:?}"),
    }
    // Another federation execution does not see the save.
    rti.create_federation("G", [restaurant_module()]);
    let other = rti.join("G", "A");
    other.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(seen(&other), ["restore refused S"]);
}

#[test]
fn federate_restore_complete() {
    // In decreasing precedence (4.31.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::FederateRestoreCompleteRequest {}, NotConnected);
    rti.connect().expect_exception(proto::FederateRestoreCompleteRequest {}, FederateNotExecutionMember);
    let [a, b] = saving(&rti);
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, SaveInProgress);
    b.call_ok(proto::AbortFederationSaveRequest {});
    drain(&[&a, &b]);
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, RestoreNotRequested);

    let rti = TestRti::new();
    let [a, b] = restoring(&rti);
    assert_eq!(
        restore_status(&a),
        [(1, Some(1), RestoreStatus::FederateRestoring), (2, Some(2), RestoreStatus::FederateRestoring)]
    );
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    // Only once per restore.
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, RestoreNotRequested);
    assert_eq!(restore_status(&b)[0], (1, Some(1), RestoreStatus::FederateWaitingForFederationToRestore));
    // Federation Restored comes when every federate has reported success (4.32), not before.
    a.expect_no_callbacks();
    b.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(seen(&a), ["restored"]);
    assert_eq!(seen(&b), ["restored"]);
    a.expect_exception(proto::FederateRestoreCompleteRequest {}, RestoreNotRequested);
    // The federates may provide new information again (4.32.4 b), and join is possible again.
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "P".into(),
        user_supplied_tag: bytes(""),
    });
    rti.join("F", "C");
}

#[test]
fn federate_restore_not_complete() {
    // In decreasing precedence (4.31.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::FederateRestoreNotCompleteRequest {}, NotConnected);
    rti.connect().expect_exception(proto::FederateRestoreNotCompleteRequest {}, FederateNotExecutionMember);
    let [a, b] = saving(&rti);
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, SaveInProgress);
    b.call_ok(proto::AbortFederationSaveRequest {});
    drain(&[&a, &b]);
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, RestoreNotRequested);

    // One federate that reports a failure fails the federation restore (4.32), for every federate.
    let rti = TestRti::new();
    let [a, b] = restoring(&rti);
    a.call_ok(proto::FederateRestoreNotCompleteRequest {});
    a.expect_exception(proto::FederateRestoreNotCompleteRequest {}, RestoreNotRequested);
    a.expect_no_callbacks();
    b.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(seen(&a), ["not restored (FEDERATE_REPORTED_FAILURE_DURING_RESTORE)"]);
    assert_eq!(seen(&b), ["not restored (FEDERATE_REPORTED_FAILURE_DURING_RESTORE)"]);
    // The restore is over (4.32.4): a new one can be requested.
    b.call_ok(restore("S"));
    assert_eq!(seen(&b)[0], "restore accepted S");
}

#[test]
fn abort_federation_restore() {
    // In decreasing precedence (4.33.5). The service lists neither save nor restore in progress.
    let rti = TestRti::new();
    rti.open().expect_exception(proto::AbortFederationRestoreRequest {}, NotConnected);
    rti.connect().expect_exception(proto::AbortFederationRestoreRequest {}, FederateNotExecutionMember);
    let [a, _b] = saving(&rti);
    a.expect_exception(proto::AbortFederationRestoreRequest {}, RestoreNotInProgress);
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::AbortFederationRestoreRequest {}, RestoreNotInProgress);
    save_all(&[&a, &b]);
    a.expect_exception(proto::AbortFederationRestoreRequest {}, RestoreNotInProgress);

    // Every federate in the restore state is told, whatever its substate (4.33).
    a.call_ok(restore("S"));
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    drain(&[&a, &b]);
    a.call_ok(proto::AbortFederationRestoreRequest {});
    assert_eq!(seen(&a), ["not restored (RESTORE_ABORTED)"]);
    assert_eq!(seen(&b), ["not restored (RESTORE_ABORTED)"]);
    b.expect_exception(proto::AbortFederationRestoreRequest {}, RestoreNotInProgress);
    b.expect_exception(proto::FederateRestoreCompleteRequest {}, RestoreNotRequested);
    assert_eq!(
        restore_status(&a),
        [(1, None, RestoreStatus::NoRestoreInProgress), (2, None, RestoreStatus::NoRestoreInProgress)]
    );
}

#[test]
fn query_federation_restore_status() {
    // In decreasing precedence (4.34.5).
    let rti = TestRti::new();
    rti.open().expect_exception(proto::QueryFederationRestoreStatusRequest {}, NotConnected);
    rti.connect().expect_exception(proto::QueryFederationRestoreStatusRequest {}, FederateNotExecutionMember);
    let [a, _b] = saving(&rti);
    a.expect_exception(proto::QueryFederationRestoreStatusRequest {}, SaveInProgress);

    // Without a restore: one descriptor per joined federate, without post-restore designator (4.35).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    assert_eq!(
        restore_status(&a),
        [(1, None, RestoreStatus::NoRestoreInProgress), (2, None, RestoreStatus::NoRestoreInProgress)]
    );
    b.expect_no_callbacks();
    // With a restore in which other federates take over: pre-restore and post-restore designators.
    save_all(&[&a, &b]);
    a.call_ok(resign());
    b.call_ok(resign());
    let c = rti.join("F", "C");
    let d = rti.join("F", "D");
    c.call_ok(restore("S"));
    drain(&[&c, &d]);
    let expected =
        [(3, Some(1), RestoreStatus::FederateRestoring), (4, Some(2), RestoreStatus::FederateRestoring)];
    assert_eq!(restore_status(&c), expected);
    assert_eq!(restore_status(&d), expected);
    d.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(restore_status(&c)[1], (4, Some(2), RestoreStatus::FederateWaitingForFederationToRestore));
}

#[test]
fn federation_not_restored_reasons() {
    // 4.32: a federate that received Federation Restore Begun resigned.
    let rti = TestRti::new();
    let [a, b] = restoring(&rti);
    b.call_ok(resign());
    a.expect_no_callbacks();
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(seen(&a), ["not restored (FEDERATE_RESIGNED_DURING_RESTORE)"]);
    // 4.32: the RTI detected a failure at a federate (it was lost, 4.1.6).
    let rti = TestRti::new();
    let [a, b] = restoring(&rti);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    a.expect_no_callbacks();
    b.lose("gone");
    assert_eq!(seen(&a), ["not restored (RTI_DETECTED_FAILURE_DURING_RESTORE)"]);
    // Nobody joins while the restore is in progress, anybody afterwards (4.11).
    let rti = TestRti::new();
    let [a, b] = restoring(&rti);
    let conn = rti.connect();
    let join = || proto::JoinFederationExecutionRequest {
        federate_type: "test".into(),
        federation_name: "F".into(),
    };
    conn.expect_exception(join(), RestoreInProgress);
    a.call_ok(proto::AbortFederationRestoreRequest {});
    drain(&[&a, &b]);
    conn.call_ok(join());
}
