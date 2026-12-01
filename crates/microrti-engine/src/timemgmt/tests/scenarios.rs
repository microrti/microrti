//! The classic situations of clause 8, played through step by step.

use microrti_core::ExceptionKind::*;

use super::*;

#[test]
fn two_federates_leapfrog_with_positive_lookahead() {
    let mut tm = peers(2, 1);
    // Federate 2 could still send a message at 1: federate 1 waits.
    tm.time_advance_request(f(1), t(1)).unwrap();
    quiet(&mut tm);
    assert_eq!(galt(&tm, 1), Some(t(1)));
    // With its own request federate 2 promises nothing below 2: both are granted.
    tm.time_advance_request(f(2), t(1)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @1", "2 grant @1"]);

    assert!(!may_send(&tm, 1, 1));
    tso(&mut tm, 1, &[2], 12, 2);
    tso(&mut tm, 2, &[1], 21, 3);
    tm.time_advance_request(f(1), t(2)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(2), t(2)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @2", "2 msg 12 @2 TSO>TSO", "2 grant @2"]);
    // Available: granted at GALT, with the message that is already there.
    tm.time_advance_request_available(f(1), t(3)).unwrap();
    assert_eq!(ev(&mut tm), ["1 msg 21 @3 TSO>TSO", "1 grant @3"]);
    assert_eq!((time_of(&tm, 1), time_of(&tm, 2)), (t(3), t(2)));
    assert_eq!((galt(&tm, 1), galt(&tm, 2)), (Some(t(3)), Some(t(4))));
}

#[test]
fn three_federates_leapfrog_with_positive_lookahead() {
    let mut tm = peers(3, 2);
    tso(&mut tm, 1, &[2, 3], 1, 2);
    tm.time_advance_request(f(1), t(5)).unwrap();
    quiet(&mut tm);
    // GALT of federate 2 is 2 (federate 3 is at 0 and can still send at 2): the message at 2 waits.
    tm.time_advance_request(f(2), t(3)).unwrap();
    quiet(&mut tm);
    // Federate 3 asks for little and gets it: the others promised more. Nothing can follow at 2 now.
    tm.time_advance_request(f(3), t(1)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @2 TSO>TSO", "3 grant @1"]);
    assert_eq!((galt(&tm, 1), galt(&tm, 2), galt(&tm, 3)), (Some(t(3)), Some(t(3)), Some(t(5))));
    tm.time_advance_request(f(3), t(4)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @3", "3 msg 1 @2 TSO>TSO", "3 grant @4"]);
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 grant @5"]);
    assert_eq!((time_of(&tm, 1), time_of(&tm, 2), time_of(&tm, 3)), (t(5), t(5), t(4)));
    assert_eq!((galt(&tm, 1), galt(&tm, 2), galt(&tm, 3)), (Some(t(6)), Some(t(6)), Some(t(7))));
}

#[test]
fn zero_lookahead_federates_advance_with_time_advance_request_available() {
    let mut tm = peers(2, 0);
    tm.time_advance_request_available(f(1), t(5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 grant @5"]);
    // Both may still send at 5, and receive at 5 by asking again.
    tso(&mut tm, 1, &[2], 1, 5);
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO", "2 grant @5"]);
    // Time Advance Request closes time 5: each has to give up sending at 5 first.
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 grant @5"]);
    assert!(!may_send(&tm, 1, 5) && may_send(&tm, 1, 6));
    assert!(!may_send(&tm, 2, 5) && may_send(&tm, 2, 6));
    assert_eq!((galt(&tm, 1), galt(&tm, 2)), (Some(t(6)), Some(t(6))));
}

#[test]
fn zero_lookahead_federates_advance_with_next_message_request_available() {
    let mut tm = peers(2, 0);
    tm.next_message_request_available(f(1), t(10)).unwrap();
    quiet(&mut tm);
    // Both wait for a message nobody will send before 10: no deadlock.
    tm.next_message_request_available(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @10", "2 grant @10"]);

    tso(&mut tm, 1, &[2], 1, 12);
    tso(&mut tm, 2, &[1], 2, 11);
    tm.next_message_request_available(f(1), t(20)).unwrap();
    quiet(&mut tm);
    tm.next_message_request_available(f(2), t(20)).unwrap();
    // Federate 1 is granted to its message; it may answer at 11, so federate 2 stays behind.
    assert_eq!(ev(&mut tm), ["1 msg 2 @11 TSO>TSO", "1 grant @11"]);
    assert_eq!(galt(&tm, 2), Some(t(11)));
    tm.next_message_request_available(f(1), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @12 TSO>TSO", "2 grant @12"]);
    tm.next_message_request_available(f(2), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @20", "2 grant @20"]);
}

#[test]
fn zero_lookahead_federates_advance_with_next_message_request() {
    let mut tm = peers(2, 0);
    tso(&mut tm, 1, &[2], 1, 5);
    tm.next_message_request(f(1), t(10)).unwrap();
    quiet(&mut tm);
    tm.next_message_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO", "2 grant @5"]);
    // Granted by Next Message Request with zero lookahead: nothing more at 5 (8.1.5).
    assert!(!may_send(&tm, 2, 5));
    tso(&mut tm, 2, &[1], 2, 7);
    tm.next_message_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 msg 2 @7 TSO>TSO", "1 grant @7"]);
    assert_eq!((time_of(&tm, 1), time_of(&tm, 2)), (t(7), t(5)));
    tm.next_message_request(f(1), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @10", "2 grant @10"]);
}

#[test]
fn next_message_request_is_granted_to_the_next_message() {
    // A regulating driver and a constrained receiver.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 5);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 7);
    tso(&mut tm, 1, &[2], 2, 9);
    tso(&mut tm, 1, &[2], 3, 7);
    tm.time_advance_request(f(1), t(10)).unwrap();
    tm.drain_events();
    assert_eq!((galt(&tm, 2), lits(&tm, 2)), (Some(t(15)), Some(t(7))));
    // All messages with the smallest timestamp, then the grant to that timestamp (8.10).
    tm.next_message_request(f(2), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @7 TSO>TSO", "2 msg 3 @7 TSO>TSO", "2 grant @7"]);
    tm.next_message_request(f(2), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 2 @9 TSO>TSO", "2 grant @9"]);
    // No message: granted to the requested time when GALT allows it.
    tm.next_message_request(f(2), t(12)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @12"]);
    tm.next_message_request_available(f(2), t(15)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @15"]);
    tm.next_message_request(f(2), t(20)).unwrap();
    quiet(&mut tm);
    // A message below the requested time arrives; it is the next one once GALT has passed it.
    tso(&mut tm, 1, &[2], 4, 18);
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(16)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @16", "2 msg 4 @18 TSO>TSO", "2 grant @18"]);
}

#[test]
fn federates_waiting_in_next_message_request_advance_together() {
    let mut tm = peers(2, 1);
    tm.next_message_request(f(1), t(100)).unwrap();
    quiet(&mut tm);
    tm.next_message_request(f(2), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @100", "2 grant @100"]);

    // A third federate that does not ask keeps them back: it can send at 1, they could answer at 2.
    let mut tm = peers(3, 1);
    tm.next_message_request(f(1), t(100)).unwrap();
    tm.next_message_request(f(2), t(100)).unwrap();
    quiet(&mut tm);
    assert_eq!((galt(&tm, 1), galt(&tm, 2), galt(&tm, 3)), (Some(t(1)), Some(t(1)), Some(t(2))));
    tm.next_message_request(f(3), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @100", "2 grant @100", "3 grant @100"]);
}

#[test]
fn a_constrained_observer_follows_a_regulating_driver() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tm.drain_events();
    tso(&mut tm, 1, &[2], 1, 1);
    tso(&mut tm, 1, &[2], 2, 2);
    tso(&mut tm, 1, &[2], 3, 3);
    // A message is delivered ahead of the grant once the driver cannot send at its timestamp any more.
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(1)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @1", "2 msg 1 @1 TSO>TSO"]);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 msg 2 @2 TSO>TSO", "2 msg 3 @3 TSO>TSO", "2 grant @5"]);
    // The observer cannot send in timestamp order and does not hold the driver back.
    assert!(post(&mut tm, 2, &[1], 9, Some(t(0)), Order::Timestamp).is_none());
    assert_eq!(ev(&mut tm), ["1 msg 9 @0 RO>RO"]);
    assert_eq!(galt(&tm, 1), None);
}

#[test]
fn a_regulating_driver_is_never_held_back() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 2);
    regulating(&mut tm, 2, 1);
    constrained(&mut tm, 2);
    tm.drain_events();
    tm.time_advance_request(f(1), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @100"]);
    // What federate 2 sends reaches it in receive order, even with a timestamp in its past (8.1.9).
    tso(&mut tm, 2, &[1], 1, 1);
    assert_eq!(ev(&mut tm), ["1 msg 1 @1 TSO>RO"]);
    tm.time_advance_request(f(2), t(50)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @50"]);
    tso(&mut tm, 1, &[2], 2, 102);
    // Federate 1 can still send at 102: the message waits until it cannot.
    tm.time_advance_request(f(2), t(102)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(101)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @101", "2 msg 2 @102 TSO>TSO", "2 grant @102"]);
}

#[test]
fn a_late_joiner_becomes_regulating_behind_the_constrained_federates() {
    let mut tm = peers(2, 1);
    tm.time_advance_request(f(1), t(10)).unwrap();
    tm.time_advance_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @10", "2 grant @10"]);
    // Both were promised nothing up to and including 10: time plus lookahead has to reach 11 (8.2).
    tm.add_federate(f(3)).unwrap();
    regulating(&mut tm, 3, 2);
    assert_eq!(ev(&mut tm), ["3 regulating @9"]);
    assert_eq!(time_of(&tm, 3), t(9));
    assert!(!may_send(&tm, 3, 10) && may_send(&tm, 3, 11));
    assert_eq!(galt(&tm, 1), Some(t(11)));
    tm.add_federate(f(4)).unwrap();
    regulating(&mut tm, 4, 0);
    assert_eq!(ev(&mut tm), ["4 regulating @11"]);
    assert!(may_send(&tm, 4, 11));
    // A large lookahead needs no advance at all.
    tm.add_federate(f(5)).unwrap();
    regulating(&mut tm, 5, 50);
    assert_eq!(ev(&mut tm), ["5 regulating @0"]);
    assert!(!may_send(&tm, 5, 49) && may_send(&tm, 5, 50));

    // After Time Advance Request Available the sum may equal the time of the constrained federates.
    let mut tm = peers(2, 1);
    tm.time_advance_request_available(f(1), t(10)).unwrap();
    tm.time_advance_request_available(f(2), t(10)).unwrap();
    tm.add_federate(f(3)).unwrap();
    regulating(&mut tm, 3, 0);
    assert_eq!(ev(&mut tm), ["1 grant @10", "2 grant @10", "3 regulating @10"]);
}

#[test]
fn a_constrained_federate_becomes_regulating_by_an_implicit_advance() {
    // 8.2: an implicit Time Advance Request Available; the messages before the new time come first.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 1);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 5);
    tso(&mut tm, 1, &[2], 2, 10);
    tso(&mut tm, 1, &[2], 3, 11);
    tm.time_advance_request_available(f(1), t(10)).unwrap();
    tm.drain_events();
    regulating(&mut tm, 2, 0);
    assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO", "2 msg 2 @10 TSO>TSO", "2 regulating @10"]);
    assert_eq!(time_of(&tm, 2), t(10));
    assert!(may_send(&tm, 2, 10), "no zero lookahead restriction when first enabled");
    assert_eq!(tm.status(f(2)).unwrap().timestamp_order_queue, 1);
}

#[test]
fn a_late_joiner_becomes_constrained_at_its_own_time() {
    let mut tm = federation(1);
    regulating(&mut tm, 1, 1);
    tm.time_advance_request(f(1), t(100)).unwrap();
    // The others are ahead: constrained at once, at the initial time (E.8.6).
    tm.add_federate(f(3)).unwrap();
    constrained(&mut tm, 3);
    assert_eq!(ev(&mut tm), ["1 regulating @0", "1 grant @100", "3 constrained @0"]);
    assert_eq!((galt(&tm, 3), lits(&tm, 3)), (Some(t(101)), Some(t(101))));
    tso(&mut tm, 1, &[3], 1, 101);
    tm.next_message_request(f(3), t(500)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(101)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @101", "3 msg 1 @101 TSO>TSO", "3 grant @101"]);
}

#[test]
fn flush_queue_request_delivers_everything() {
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    regulating(&mut tm, 2, 1);
    constrained(&mut tm, 2);
    constrained(&mut tm, 3);
    tm.drain_events();
    tso(&mut tm, 1, &[2], 1, 3);
    let late = tso(&mut tm, 1, &[2], 2, 8);
    ro(&mut tm, 1, &[2], 7);
    // All queued messages; logical time capped by GALT (1), optimistic logical time not (8.12, 8.13).
    tm.flush_queue_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 7 RO", "2 msg 1 @3 TSO>TSO", "2 msg 2 @8 TSO>TSO", "2 flush @1 olt 3"]);
    assert_eq!(tm.status(f(2)).unwrap().optimistic_time, Some(t(3)));
    // It may send from the optimistic logical time plus lookahead, and has to ask for at least it.
    assert!(!may_send(&tm, 2, 3) && may_send(&tm, 2, 4));
    for kind in KINDS {
        assert_eq!(exception(tm.request_advance(f(2), kind, t(2))), InvalidLogicalTime);
        assert_eq!(exception(tm.request_advance(f(2), kind, t(0))), LogicalTimeAlreadyPassed);
    }
    // The others cannot rely on the optimistic time: a message at 1 would bring it back to 1.
    assert_eq!((galt(&tm, 1), galt(&tm, 3)), (Some(t(2)), Some(t(1))));

    // A delivered message can still be retracted by its sender (8.12, 8.23).
    let retraction = tm.retract(f(1), late).unwrap();
    assert!(retraction.dequeued.is_empty());
    assert_eq!(retraction.notified, vec![f(2)]);
    assert_eq!(ev(&mut tm), ["2 retract"]);

    tm.time_advance_request(f(1), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @20"]);
    assert_eq!(galt(&tm, 3), Some(t(3)));
    tm.flush_queue_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["2 flush @10 olt 10"]);
    // Messages beyond GALT are delivered too; the grant stops at GALT, the optimistic time at them.
    tso(&mut tm, 1, &[2], 3, 25);
    tso(&mut tm, 1, &[2], 4, 22);
    tm.flush_queue_request(f(2), t(30)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 4 @22 TSO>TSO", "2 msg 3 @25 TSO>TSO", "2 flush @21 olt 22"]);
    assert!(!may_send(&tm, 2, 22) && may_send(&tm, 2, 23));
    // A later message may be older than delivered ones and lowers the optimistic time, not below the
    // logical time.
    tso(&mut tm, 1, &[2], 5, 21);
    tm.flush_queue_request(f(2), t(30)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 5 @21 TSO>TSO", "2 flush @21 olt 21"]);
    // A Time Advance Grant ends the optimistic restriction.
    tm.time_advance_request(f(1), t(40)).unwrap();
    tm.time_advance_request(f(2), t(30)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @40", "2 grant @30"]);
    assert_eq!(tm.status(f(2)).unwrap().optimistic_time, None);
    assert!(!may_send(&tm, 2, 30) && may_send(&tm, 2, 31));
}

#[test]
fn optimistic_federates_do_not_stall_each_other() {
    let mut tm = peers(2, 1);
    tm.flush_queue_request(f(1), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["1 flush @1 olt 100"]);
    // Federate 1 will not send below 100 unless federate 2 sends it something first, and federate 2
    // is asking for 100 itself.
    tm.flush_queue_request(f(2), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["2 flush @100 olt 100"]);
    assert_eq!((galt(&tm, 1), galt(&tm, 2)), (Some(t(101)), Some(t(100))));
    tm.flush_queue_request(f(1), t(100)).unwrap();
    assert_eq!(ev(&mut tm), ["1 flush @100 olt 100"]);
}

#[test]
fn a_resigning_regulating_federate_unblocks_the_others() {
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    constrained(&mut tm, 3);
    tm.drain_events();
    let old = tso(&mut tm, 1, &[2, 3], 1, 4);
    ro(&mut tm, 1, &[2], 2);
    tm.time_advance_request(f(2), t(10)).unwrap();
    tm.next_message_request(f(3), t(20)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 2 RO"]);

    let removed = tm.remove_federate(f(1)).unwrap();
    assert_eq!(removed.logical_time, t(0), "last known time position (4.1.6)");
    assert!(removed.was_regulating && !removed.was_constrained && !removed.was_time_advancing);
    assert!(removed.undelivered.is_empty());
    // The messages it sent are still delivered; nobody regulates any more.
    assert_eq!(ev(&mut tm), ["2 msg 1 @4 TSO>TSO", "2 grant @10", "3 msg 1 @4 TSO>TSO", "3 grant @4"]);
    assert_eq!(galt(&tm, 2), None);
    assert!(tm.status(f(1)).is_none());

    // The same handle joins again: a new federate, behind the constrained ones, without the old
    // retraction handles.
    tm.add_federate(f(1)).unwrap();
    regulating(&mut tm, 1, 0);
    assert_eq!(ev(&mut tm), ["1 regulating @11"]);
    assert_eq!(exception(tm.retract(f(1), old)), InvalidMessageRetractionHandle);
    tso(&mut tm, 1, &[3], 5, 11);
    ro(&mut tm, 1, &[3], 6);
    tm.time_advance_request(f(2), t(50)).unwrap();
    quiet(&mut tm);
    let removed = tm.remove_federate(f(3)).unwrap();
    assert!(!removed.was_regulating && removed.was_constrained && !removed.was_time_advancing);
    assert_eq!((removed.logical_time, removed.undelivered), (t(4), vec![6, 5]));
    let removed = tm.remove_federate(f(2)).unwrap();
    assert!(removed.was_time_advancing);
    quiet(&mut tm);
}

#[test]
fn float_time_uses_epsilon_at_zero_lookahead() {
    let mut tm = federation_with(TimeKind::Float64, true, 2);
    for n in 1..=2 {
        tm.enable_time_regulation(f(n), fi(0.0)).unwrap();
        tm.enable_time_constrained(f(n)).unwrap();
    }
    tm.drain_events();
    tm.time_advance_request(f(1), ft(1.5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(2), ft(1.5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @1.5", "2 grant @1.5"]);
    // "After 1.5" is the next representable value (12.4).
    let next = 1.5f64.next_up();
    assert_eq!(galt(&tm, 1), Some(ft(next)));
    assert_eq!(exception(tm.check_send(f(1), Some(ft(1.5)), Order::Timestamp)), InvalidLogicalTime);
    assert!(post(&mut tm, 1, &[2], 1, Some(ft(next)), Order::Timestamp).is_some());
    tm.time_advance_request_available(f(2), ft(next)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @1.5000000000000002 TSO>TSO", "2 grant @1.5000000000000002"]);

    // An epsilon lookahead is one step as well, at any magnitude.
    tm.modify_lookahead(f(1), TimeKind::Float64.epsilon()).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), TimeKind::Float64.epsilon());
    assert_eq!(galt(&tm, 2), Some(ft(next)));

    // A late joiner is placed exactly: its time plus lookahead reaches what was promised, no less.
    tm.add_federate(f(3)).unwrap();
    tm.enable_time_regulation(f(3), fi(0.5)).unwrap();
    assert_eq!(ev(&mut tm), ["3 regulating @1.0000000000000002"]);
    assert_eq!(time_of(&tm, 3), ft(1.0f64.next_up()));
    assert_eq!(exception(tm.check_send(f(3), Some(ft(1.5)), Order::Timestamp)), InvalidLogicalTime);
    assert!(tm.check_send(f(3), Some(ft(next)), Order::Timestamp).is_ok());

    // Positive lookahead in float time.
    let mut tm = federation_with(TimeKind::Float64, true, 2);
    tm.enable_time_regulation(f(1), fi(0.25)).unwrap();
    tm.enable_time_constrained(f(2)).unwrap();
    tm.time_advance_request(f(2), ft(0.25)).unwrap();
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 constrained @0"]);
    tm.time_advance_request(f(1), ft(0.1)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @0.1", "2 grant @0.25"]);
    assert_eq!(galt(&tm, 2), Some(ft(0.35)));
}

#[test]
fn the_final_time() {
    let last = t(i64::MAX);
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tm.drain_events();
    tm.time_advance_request(f(1), last).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @9223372036854775807"]);
    // Additions stop at the final time (8.1.1): federate 1 may still send with that timestamp.
    assert_eq!(galt(&tm, 2), Some(last));
    assert_eq!(tm.check_send(f(1), Some(last), Order::Timestamp).unwrap(), Order::Timestamp);
    tm.time_advance_request_available(f(2), last).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @9223372036854775807"]);
    tm.time_advance_request(f(2), last).unwrap();
    quiet(&mut tm);
    // GALT never passes the final time, so a message with the final time does not wait for it.
    assert!(post(&mut tm, 1, &[2], 1, Some(last), Order::Timestamp).is_some());
    assert_eq!(ev(&mut tm), ["2 msg 1 @9223372036854775807 TSO>TSO"]);
    tm.disable_time_regulation(f(1)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @9223372036854775807"]);

    // Federate 2 was promised that nothing follows. A new regulating federate at the final time may
    // send there; federate 2 receives it in receive order (E.8.1.1).
    regulating(&mut tm, 3, 0);
    assert_eq!(ev(&mut tm), ["3 regulating @9223372036854775807"]);
    let sent = tm.send(f(3), Some(last), Order::Timestamp).unwrap();
    assert_eq!(sent.order, Order::Timestamp);
    assert_eq!(tm.submit(f(2), 2, &sent), Some(Order::Receive));
    // With zero lookahead, Time Advance Request to the final time ends all sending.
    tm.time_advance_request(f(3), last).unwrap();
    assert_eq!(ev(&mut tm), ["3 grant @9223372036854775807"]);
    assert_eq!(exception(tm.check_send(f(3), Some(last), Order::Timestamp)), InvalidLogicalTime);
    assert_eq!(galt(&tm, 2), Some(last));
    tm.time_advance_request(f(2), last).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 2 @9223372036854775807 TSO>RO", "2 grant @9223372036854775807"]);
}

#[test]
fn equal_timestamps_keep_the_order_of_sending() {
    let mut tm = federation(4);
    regulating(&mut tm, 1, 1);
    regulating(&mut tm, 3, 1);
    constrained(&mut tm, 2);
    constrained(&mut tm, 4);
    tm.drain_events();
    tso(&mut tm, 1, &[2, 4], 1, 5);
    tso(&mut tm, 3, &[4, 2], 2, 5);
    tso(&mut tm, 1, &[2, 4], 3, 5);
    tso(&mut tm, 3, &[2, 4], 4, 4);
    tm.time_advance_request(f(1), t(9)).unwrap();
    tm.time_advance_request(f(3), t(9)).unwrap();
    tm.drain_events();
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    assert_eq!(
        ev(&mut tm),
        [
            "2 msg 4 @4 TSO>TSO",
            "2 msg 1 @5 TSO>TSO",
            "2 msg 2 @5 TSO>TSO",
            "2 msg 3 @5 TSO>TSO",
            "2 grant @5"
        ]
    );
    // The same order at every receiver.
    tm.next_message_request(f(4), t(4)).unwrap();
    tm.next_message_request(f(4), t(5)).unwrap();
    assert_eq!(
        ev(&mut tm),
        [
            "4 msg 4 @4 TSO>TSO",
            "4 grant @4",
            "4 msg 1 @5 TSO>TSO",
            "4 msg 2 @5 TSO>TSO",
            "4 msg 3 @5 TSO>TSO",
            "4 grant @5"
        ]
    );
}

#[test]
fn state_survives_a_serde_round_trip_in_the_middle_of_a_scenario() {
    let mut tm = peers(3, 1);
    tso(&mut tm, 1, &[2, 3], 1, 3);
    ro(&mut tm, 1, &[2], 2);
    tm.modify_lookahead(f(3), i(0)).unwrap();
    tm.time_advance_request(f(1), t(2)).unwrap();
    tm.next_message_request(f(2), t(9)).unwrap();
    let handle = tso(&mut tm, 3, &[1, 2], 3, 5);
    let kept = tso(&mut tm, 3, &[1, 2], 4, 6);
    // Snapshot with pending requests, queued messages, retraction records and undrained events.
    let bytes = postcard::to_stdvec(&tm).unwrap();
    let mut copy: Tm = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(postcard::to_stdvec(&copy).unwrap(), bytes);

    let play = |tm: &mut Tm| {
        let mut events = tm.drain_events();
        assert_eq!(tm.retract(f(3), handle).unwrap().dequeued, vec![(f(1), 3), (f(2), 3)]);
        tm.time_advance_request(f(3), t(2)).unwrap();
        events.extend(tm.drain_events());
        tm.flush_queue_request(f(1), t(8)).unwrap();
        tm.time_advance_request_available(f(3), t(7)).unwrap();
        tm.next_message_request_available(f(2), t(9)).unwrap();
        events.extend(tm.drain_events());
        assert_eq!(exception(tm.retract(f(3), kept)), MessageCanNoLongerBeRetracted);
        (events, [1, 2, 3].map(|n| tm.status(f(n)).unwrap()))
    };
    let (events, statuses) = play(&mut tm);
    let (copy_events, copy_statuses) = play(&mut copy);
    assert_eq!(events, copy_events);
    assert_eq!(statuses, copy_statuses);
    assert_eq!(postcard::to_stdvec(&tm).unwrap(), postcard::to_stdvec(&copy).unwrap());
    let lines: Vec<String> = events.iter().map(show).collect();
    assert_eq!(
        lines,
        [
            "2 msg 2 RO",
            "1 grant @2",
            "3 grant @2",
            "1 msg 4 @6 TSO>TSO",
            "1 flush @3 olt 6",
            "2 msg 1 @3 TSO>TSO",
            "2 grant @3",
            "3 msg 1 @3 TSO>TSO",
            "2 msg 4 @6 TSO>TSO",
            "2 grant @6"
        ]
    );
    // Federate 3 still waits for 7: federate 1 may send from its optimistic logical time 6.
    assert_eq!(statuses[2].advancing, Some((AdvanceKind::TimeAdvanceRequestAvailable, t(7))));
    assert_eq!(statuses[2].galt, Some(t(6)));
}

#[test]
fn a_large_federation_is_served_in_one_pass_per_advance() {
    // One regulating driver, many constrained observers.
    let observers = 300;
    let mut tm = federation(observers + 1);
    regulating(&mut tm, 1, 1);
    let all: Vec<u32> = (2..=observers + 1).collect();
    for n in &all {
        constrained(&mut tm, *n);
    }
    tm.drain_events();
    for step in 1..=50 {
        tso(&mut tm, 1, &all, step as u32, step);
        for n in &all {
            tm.next_message_request(f(*n), t(step)).unwrap();
        }
        quiet(&mut tm);
        tm.time_advance_request(f(1), t(step)).unwrap();
        let events = tm.drain_events();
        // The grant of the driver, then one message and one grant per observer.
        assert_eq!(events.len(), 1 + 2 * observers as usize);
        assert_eq!(show(&events[1]), format!("2 msg {step} @{step} TSO>TSO"));
        assert_eq!(show(events.last().unwrap()), format!("{} grant @{step}", observers + 1));
    }
    assert!(all.iter().all(|n| time_of(&tm, *n) == t(50)));
}
