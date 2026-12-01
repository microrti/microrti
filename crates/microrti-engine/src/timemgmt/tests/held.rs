//! Messages with timestamp order that wait in the queue of a federate in the Time Advancing state:
//! those stamped with its GALT, which the federate GALT comes from can still add to, and what becomes of
//! them when that federate leaves, when a save or a retraction comes in between, and when the request
//! is one that takes them.

use microrti_core::ExceptionKind::MessageCanNoLongerBeRetracted;

use super::*;

/// Federate 1 is time-regulating with lookahead 1 and at 4, federate 2 is time-constrained; the
/// Non-Regulated Grant switch is as given.
fn driver_at_four(non_regulated_grant: bool) -> Tm {
    let mut tm = federation_with(TimeKind::Integer64, non_regulated_grant, 3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tm.time_advance_request(f(1), t(4)).unwrap();
    tm.drain_events();
    tm
}

/// How the only time-regulating federate stops being one.
#[derive(Clone, Copy, Debug)]
enum Leave {
    DisableTimeRegulation,
    /// Resign Federation Execution, or the federate is lost (4.1.6): the same for time management.
    Remove,
}

fn leave(tm: &mut Tm, how: Leave) {
    match how {
        Leave::DisableTimeRegulation => tm.disable_time_regulation(f(1)).unwrap(),
        Leave::Remove => {
            tm.remove_federate(f(1)).unwrap();
        }
    }
}

const LEAVES: [Leave; 2] = [Leave::DisableTimeRegulation, Leave::Remove];

/// 8.8, 8.9, Table 1 with 8.1.6: when the last other time-regulating federate leaves while the request
/// waits, the messages up to the requested time are delivered: nothing can come below them any more.
/// With the Non-Regulated Grant switch disabled only the grant is held back.
#[test]
fn what_a_time_advance_request_is_due_is_delivered_when_the_last_regulating_federate_leaves() {
    for kind in [AdvanceKind::TimeAdvanceRequest, AdvanceKind::TimeAdvanceRequestAvailable] {
        for how in LEAVES {
            let mut tm = driver_at_four(false);
            // GALT of federate 2 is 5: one message stamped GALT, one beyond it, one beyond the request.
            tso(&mut tm, 1, &[2], 1, 5);
            tso(&mut tm, 1, &[2], 2, 7);
            tso(&mut tm, 1, &[2], 3, 12);
            tm.request_advance(f(2), kind, t(9)).unwrap();
            quiet(&mut tm);
            leave(&mut tm, how);
            assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO", "2 msg 2 @7 TSO>TSO"], "{kind:?} {how:?}");
            assert_eq!(galt(&tm, 2), None);
            assert_eq!(tm.status(f(2)).unwrap().advancing, Some((kind, t(9))), "no grant (8.1.6)");
            assert_eq!(tm.status(f(2)).unwrap().timestamp_order_queue, 1);
        }
    }
}

/// The same when the request comes after the departure.
#[test]
fn what_a_time_advance_request_is_due_is_delivered_without_a_regulating_federate() {
    for how in LEAVES {
        let mut tm = driver_at_four(false);
        tso(&mut tm, 1, &[2], 1, 5);
        tso(&mut tm, 1, &[2], 2, 7);
        leave(&mut tm, how);
        quiet(&mut tm);
        tm.time_advance_request(f(2), t(6)).unwrap();
        assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO"], "{how:?}");
        assert_eq!(tm.status(f(2)).unwrap().advancing, Some((AdvanceKind::TimeAdvanceRequest, t(6))));
    }
}

/// 8.10, 8.11 with 8.1.6: the message a Next Message Request (Available) is about is delivered when no
/// time-regulating federate is left; the grant at its timestamp is held back.
#[test]
fn the_next_message_is_delivered_when_the_last_regulating_federate_leaves() {
    for kind in [AdvanceKind::NextMessageRequest, AdvanceKind::NextMessageRequestAvailable] {
        for how in LEAVES {
            let mut tm = driver_at_four(false);
            tso(&mut tm, 1, &[2], 1, 7);
            tso(&mut tm, 1, &[2], 2, 7);
            tso(&mut tm, 1, &[2], 3, 8);
            tm.request_advance(f(2), kind, t(9)).unwrap();
            quiet(&mut tm);
            leave(&mut tm, how);
            assert_eq!(ev(&mut tm), ["2 msg 1 @7 TSO>TSO", "2 msg 2 @7 TSO>TSO"], "{kind:?} {how:?}");
            assert_eq!(tm.status(f(2)).unwrap().advancing, Some((kind, t(9))), "no grant (8.1.6)");
            // A federate that becomes time-regulating later starts where it cannot send below what
            // was delivered (8.2), and the request is granted at the message once it has moved on.
            regulating(&mut tm, 3, 1);
            let mut events = ev(&mut tm);
            if kind == AdvanceKind::NextMessageRequest {
                // GALT is 7 and federate 3 can send at 7: not yet (8.10).
                assert_eq!(events, ["3 regulating @6"], "{how:?}");
                tm.time_advance_request(f(3), t(7)).unwrap();
                events = ev(&mut tm);
                assert_eq!(events, ["2 grant @7", "3 grant @7"], "{how:?}");
            } else {
                assert_eq!(events, ["3 regulating @6", "2 grant @7"], "{how:?}");
            }
        }
    }
}

/// With the Non-Regulated Grant switch enabled the departure also allows the grant (8.1.6).
#[test]
fn the_departure_of_the_last_regulating_federate_grants_with_non_regulated_grant() {
    for how in LEAVES {
        let mut tm = driver_at_four(true);
        tso(&mut tm, 1, &[2], 1, 5);
        tm.time_advance_request(f(2), t(5)).unwrap();
        quiet(&mut tm);
        leave(&mut tm, how);
        assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO", "2 grant @5"], "{how:?}");
    }
}

/// Whatever the sender does next to advance, the message stamped GALT is delivered and the request
/// granted: the wait ends with the next request of the federate GALT comes from.
#[test]
fn the_next_request_of_the_sender_releases_the_message_stamped_galt() {
    for kind in KINDS {
        let mut tm = driver_at_four(false);
        tso(&mut tm, 1, &[2], 1, 5);
        tm.time_advance_request(f(2), t(5)).unwrap();
        quiet(&mut tm);
        tm.request_advance(f(1), kind, t(5)).unwrap();
        let events = ev(&mut tm);
        let position = |line: &str| events.iter().position(|event| event == line);
        let (message, grant) = (position("2 msg 1 @5 TSO>TSO"), position("2 grant @5"));
        assert!(message.is_some() && message < grant, "{kind:?}: {events:?}");
    }
}

/// 8.9: a Time Advance Request Available beyond GALT waits like a Time Advance Request; it is granted
/// when GALT reaches the requested time, with the messages stamped GALT that are there.
#[test]
fn time_advance_request_available_beyond_galt_takes_the_messages_at_galt_with_its_grant() {
    let mut tm = driver_at_four(false);
    tso(&mut tm, 1, &[2], 2, 5);
    tso(&mut tm, 1, &[2], 3, 6);
    tm.time_advance_request_available(f(2), t(6)).unwrap();
    // GALT 5: the message at 5 waits, federate 1 can add to it.
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(5)).unwrap();
    // GALT 6, the requested time: granted, with the message at 6 although federate 1 can add to it.
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 msg 2 @5 TSO>TSO", "2 msg 3 @6 TSO>TSO", "2 grant @6"]);
    tso(&mut tm, 1, &[2], 4, 6);
    tm.time_advance_request_available(f(2), t(6)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 4 @6 TSO>TSO", "2 grant @6"]);
}

/// 4.19, 4.20: with a save scheduled at the timestamp that is also GALT, the message with that
/// timestamp waits like any other and is delivered before the grant that reaches the save.
#[test]
fn a_save_barrier_at_galt_does_not_keep_the_message_back() {
    let mut tm = driver_at_four(false);
    tm.set_save_barrier(Some(t(5)));
    tso(&mut tm, 1, &[2], 1, 5);
    tm.time_advance_request_available(f(2), t(8)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request_available(f(1), t(5)).unwrap();
    let events = ev(&mut tm);
    assert!(events.contains(&"2 msg 1 @5 TSO>TSO".to_owned()), "{events:?}");
    assert_eq!(tm.status(f(2)).unwrap().timestamp_order_queue, 0);
    tm.set_save_barrier(None);
    tm.time_advance_request(f(1), t(8)).unwrap();
    let events = ev(&mut tm);
    assert!(events.contains(&"2 grant @8".to_owned()), "{events:?}");
}

/// 4.19: a message that the departure of its sender makes due has not been received while the event
/// that delivers it has not been taken. The federation evaluates the save in the same service as the
/// departure, before its commit hands the message over: the receiver is not ready for a save at the
/// timestamp of the message until then. Without the Non-Regulated Grant switch its grant cannot reach
/// the save (8.1.6), so `save_ready` is only looked at with the switch.
#[test]
fn a_message_on_its_way_has_not_been_received() {
    for non_regulated_grant in [false, true] {
        for how in LEAVES {
            let case = format!("{how:?}, non-regulated grant {non_regulated_grant}");
            let mut tm = driver_at_four(non_regulated_grant);
            tm.set_save_barrier(Some(t(5)));
            tso(&mut tm, 1, &[2], 1, 5);
            tm.time_advance_request(f(2), t(10)).unwrap();
            quiet(&mut tm);
            assert!(!tm.has_received_through(f(2), t(5)), "{case}: federate 1 can still send at 5");
            leave(&mut tm, how);
            assert!(!tm.has_received_through(f(2), t(5)), "{case}: on its way");
            assert!(tm.has_received_through(f(2), t(4)), "{case}: nothing up to 4");
            assert!(!tm.save_ready(f(2)), "{case}: on its way");
            assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO"], "{case}");
            assert!(tm.has_received_through(f(2), t(5)), "{case}: received");
            assert_eq!(tm.save_ready(f(2)), non_regulated_grant, "{case}");
        }
    }
}

/// 4.19 to 4.32: a message that waits is part of the saved state; the restored time manager delivers
/// it at the same point.
#[test]
fn a_waiting_message_survives_save_and_restore() {
    let mut tm = driver_at_four(false);
    tso(&mut tm, 1, &[2], 1, 5);
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    let bytes = postcard::to_stdvec(&tm).unwrap();
    tm.time_advance_request(f(1), t(5)).unwrap();
    let expected = ["1 grant @5", "2 msg 1 @5 TSO>TSO", "2 grant @5"];
    assert_eq!(ev(&mut tm), expected);
    let mut restored: Tm = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(restored.status(f(2)).unwrap().timestamp_order_queue, 1);
    restored.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut restored), expected);
}

/// 8.22, 8.23: a message that waits has not been delivered; retracting it takes it out of the queue
/// and no Request Retraction is needed.
#[test]
fn a_waiting_message_is_retracted_from_the_queue() {
    let mut tm = driver_at_four(false);
    // The sender of a message that waits must still be able to retract it: a second driver, federate 3.
    regulating(&mut tm, 3, 2);
    tm.drain_events();
    tm.time_advance_request(f(3), t(2)).unwrap();
    tm.drain_events();
    // Promises: federate 1 at 4 + 1 = 5, federate 3 at 2 + 2 = 4. GALT of federate 2 is 4.
    assert_eq!(galt(&tm, 2), Some(t(4)));
    let waiting = tso(&mut tm, 3, &[2], 1, 4);
    let later = tso(&mut tm, 3, &[2], 2, 5);
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    // The one at 4 is at the bound of federate 3 and cannot be retracted (8.22); the one at 5 can.
    assert_eq!(exception(tm.retract(f(3), waiting)), MessageCanNoLongerBeRetracted);
    assert_eq!(tm.retract(f(3), later).unwrap().dequeued, vec![(f(2), 2)]);
    quiet(&mut tm);
    tm.time_advance_request(f(3), t(9)).unwrap();
    tm.time_advance_request(f(1), t(9)).unwrap();
    let events = ev(&mut tm);
    assert!(events.contains(&"2 msg 1 @4 TSO>TSO".to_owned()), "{events:?}");
    assert!(events.contains(&"2 grant @5".to_owned()), "{events:?}");
    assert!(!events.iter().any(|event| event.contains("msg 2") || event.contains("retract")), "{events:?}");
}

/// 8.15: asynchronous delivery is about receive-order messages; they reach the federate in the Time
/// Advancing state as before, and the timestamp-order message stamped GALT still waits.
#[test]
fn receive_order_messages_pass_a_waiting_message() {
    let mut tm = driver_at_four(false);
    tm.enable_asynchronous_delivery(f(2)).unwrap();
    tso(&mut tm, 1, &[2], 1, 5);
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    ro(&mut tm, 1, &[2], 2);
    assert_eq!(ev(&mut tm), ["2 msg 2 RO"]);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 msg 1 @5 TSO>TSO", "2 grant @5"]);
}

/// 8.2: a federate that becomes time-regulating while another one is advancing starts where it cannot
/// send below what that one has received, and may send with the very timestamp of a message already
/// delivered. The messages of that timestamp then arrive in two parts: what the documentation says
/// about one timestamp holds for federates that were time-regulating before the first message.
#[test]
fn a_late_regulating_federate_can_add_to_a_timestamp_already_delivered() {
    let mut tm = driver_at_four(false);
    tso(&mut tm, 1, &[2], 1, 5);
    tm.time_advance_request(f(2), t(9)).unwrap();
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 msg 1 @5 TSO>TSO"]);
    regulating(&mut tm, 3, 0);
    assert_eq!(ev(&mut tm), ["3 regulating @5"]);
    tso(&mut tm, 3, &[2], 2, 5);
    quiet(&mut tm);
    tm.time_advance_request(f(3), t(9)).unwrap();
    tm.time_advance_request(f(1), t(9)).unwrap();
    let events = ev(&mut tm);
    assert!(events.contains(&"2 msg 2 @5 TSO>TSO".to_owned()), "{events:?}");
    assert!(events.contains(&"2 grant @9".to_owned()), "{events:?}");
}

/// 8.8 to 8.11: two federates that wait for the answer of each other before they answer again keep
/// advancing, whatever request they use. A message stamped GALT waits for the next request of its
/// sender, and that request comes: a time-constrained federate receives the answer it waits for only
/// through a request of its own. Federate 1 opens at 1; at each grant, a federate that received a
/// message since its last grant answers with its logical time plus lookahead, then asks to advance.
#[test]
fn two_federates_that_wait_for_the_answer_of_each_other_keep_advancing() {
    const END: i64 = 20;
    let int = |time: LogicalTime| match time {
        LogicalTime::Integer64(value) => value,
        other => panic!("not an integer time: {other:?}"),
    };
    for kind in [
        AdvanceKind::TimeAdvanceRequest,
        AdvanceKind::TimeAdvanceRequestAvailable,
        AdvanceKind::NextMessageRequest,
        AdvanceKind::NextMessageRequestAvailable,
    ] {
        // Next Message Request (Available) asks far ahead and is granted at the next message.
        let next = matches!(kind, AdvanceKind::NextMessageRequest | AdvanceKind::NextMessageRequestAvailable);
        let target = |time: i64| t(if next { time + 10 } else { time + 1 });
        let mut tm = peers(2, 1);
        tso(&mut tm, 1, &[2], 1, 1);
        for n in [1, 2] {
            tm.request_advance(f(n), kind, target(0)).unwrap();
        }
        let (mut time, mut received) = ([0_i64; 3], [false; 3]);
        let mut answers = Vec::new();
        while time[1] < END || time[2] < END {
            let events = tm.drain_events();
            assert!(!events.is_empty(), "{kind:?}: the federates wait for each other at {time:?}");
            for event in events {
                match event {
                    TimeEvent::Deliver(delivery) => received[delivery.receiver.0 as usize] = true,
                    TimeEvent::TimeAdvanceGrant { federate, time: granted } => {
                        let (n, granted) = (federate.0, int(granted));
                        time[n as usize] = granted;
                        if std::mem::take(&mut received[n as usize]) {
                            let payload = u32::try_from(granted + 1).unwrap();
                            tso(&mut tm, n, &[3 - n], payload, granted + 1);
                            answers.push((n, granted + 1));
                        }
                        tm.request_advance(federate, kind, target(granted)).unwrap();
                    }
                    other => panic!("{kind:?}: {}", show(&other)),
                }
            }
        }
        // The federates answer in turn up to the end. Time Advance Request Available may be granted at
        // a timestamp before the message with that timestamp arrives (8.9): the answer then comes one
        // grant later, and a timestamp is skipped.
        let senders: Vec<u32> = answers.iter().map(|(n, _)| *n).collect();
        let in_turn: Vec<u32> = (0..answers.len()).map(|k| if k % 2 == 0 { 2 } else { 1 }).collect();
        assert_eq!(senders, in_turn, "{kind:?}: {answers:?}");
        assert!(answers.last().is_some_and(|(_, timestamp)| *timestamp >= END), "{kind:?}: {answers:?}");
        let timestamps: Vec<i64> = answers.iter().map(|(_, timestamp)| *timestamp).collect();
        if kind == AdvanceKind::TimeAdvanceRequestAvailable {
            assert!(timestamps.windows(2).all(|pair| pair[0] < pair[1]), "{kind:?}: {answers:?}");
        } else {
            let every: Vec<i64> = (2..2 + timestamps.len() as i64).collect();
            assert_eq!(timestamps, every, "{kind:?}: an answer at every timestamp");
        }
    }
}
