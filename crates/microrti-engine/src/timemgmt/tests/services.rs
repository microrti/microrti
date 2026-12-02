//! Every service of 8.2 to 8.23: the normal case and each exception, in the precedence of its list.

use microrti_core::ExceptionKind::*;

use super::*;
use crate::timemgmt::{Delivery, Horizon, SentMessage};

#[test]
fn a_joined_federate_starts_at_the_initial_time() {
    let mut tm = federation(1);
    let status = tm.status(f(1)).unwrap();
    assert_eq!(status.logical_time, t(0));
    assert!(!status.regulating && !status.regulation_pending);
    assert!(!status.constrained && !status.constrained_pending);
    assert!(!status.asynchronous_delivery);
    assert_eq!(status.advancing, None);
    assert_eq!(status.lookahead, None);
    assert_eq!((status.galt, status.lits, status.optimistic_time), (None, None, None));
    assert_eq!((status.receive_order_queue, status.timestamp_order_queue), (0, 0));
    assert_eq!(time_of(&tm, 1), t(0));
    assert_eq!(tm.logical_time(f(1)), Some(t(0)));
    assert!(!tm.is_time_advancing(f(1)) && !tm.is_time_regulating(f(1)) && !tm.is_time_constrained(f(1)));
    assert_eq!(tm.kind(), TimeKind::Integer64);
    assert!(tm.non_regulated_grant());
    quiet(&mut tm);

    let float = federation_with(TimeKind::Float64, false, 1);
    assert_eq!(time_of(&float, 1), ft(0.0));
    assert!(!float.non_regulated_grant());
}

#[test]
fn unknown_federates_are_internal_errors() {
    let mut tm = federation(1);
    assert_eq!(exception(tm.add_federate(f(1))), RTIinternalError);
    assert_eq!(exception(tm.query_logical_time(f(9))), RTIinternalError);
    assert_eq!(exception(tm.query_galt(f(9))), RTIinternalError);
    assert_eq!(exception(tm.time_advance_request(f(9), t(1))), RTIinternalError);
    assert_eq!(exception(tm.enable_time_regulation(f(9), i(1))), RTIinternalError);
    assert_eq!(exception(tm.send(f(9), None, Order::Receive)), RTIinternalError);
    assert_eq!(exception(tm.set_suspended(f(9), true)), RTIinternalError);
    assert!(tm.remove_federate(f(9)).is_none());
    assert_eq!(tm.submit(f(9), 1, &SentMessage::receive_order(None, None)), None);
    assert_eq!(tm.logical_time(f(9)), None);
    assert!(tm.status(f(9)).is_none());
    assert!(!tm.is_time_advancing(f(9)));
    quiet(&mut tm);
}

// ------------------------------------------------------------------------------------------------
// 8.2 to 8.4 time regulation
// ------------------------------------------------------------------------------------------------

#[test]
fn enable_time_regulation() {
    let mut tm = federation(2);
    tm.enable_time_regulation(f(1), i(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 regulating @0"]);
    assert!(tm.is_time_regulating(f(1)));
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(5));
    assert_eq!(tm.status(f(1)).unwrap().lookahead, Some(i(5)));
    // It constrains the other federate, not itself.
    assert_eq!(galt(&tm, 2), Some(t(5)));
    assert_eq!(galt(&tm, 1), None);
}

#[test]
fn enable_time_regulation_exceptions() {
    let mut tm = federation(2);
    assert_eq!(exception(tm.enable_time_regulation(f(1), i(-1))), InvalidLookahead);
    assert_eq!(exception(tm.enable_time_regulation(f(1), fi(1.0))), InvalidLookahead);
    assert!(!tm.status(f(1)).unwrap().regulation_pending);

    regulating(&mut tm, 1, 1);
    assert_eq!(exception(tm.enable_time_regulation(f(1), i(1))), TimeRegulationAlreadyEnabled);
    assert_eq!(exception(tm.enable_time_regulation(f(1), i(-1))), TimeRegulationAlreadyEnabled);

    // Federate 2 waits behind federate 1 in the Time Advancing state.
    constrained(&mut tm, 2);
    tm.time_advance_request(f(2), t(5)).unwrap();
    assert!(tm.is_time_advancing(f(2)));
    assert_eq!(exception(tm.enable_time_regulation(f(2), i(1))), InTimeAdvancingState);
    assert_eq!(exception(tm.enable_time_regulation(f(2), i(-1))), InTimeAdvancingState);
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 constrained @0"]);

    let mut float = federation_with(TimeKind::Float64, true, 1);
    assert_eq!(exception(float.enable_time_regulation(f(1), fi(f64::INFINITY))), InvalidLookahead);
    assert_eq!(exception(float.enable_time_regulation(f(1), i(1))), InvalidLookahead);
    float.enable_time_regulation(f(1), fi(0.0)).unwrap();
}

#[test]
fn a_pending_request_for_time_regulation() {
    let mut tm = pending_regulation();
    assert_eq!(exception(tm.enable_time_regulation(f(1), i(0))), RequestForTimeRegulationPending);
    assert_eq!(exception(tm.enable_time_regulation(f(1), i(-1))), RequestForTimeRegulationPending);
    assert_eq!(exception(tm.disable_time_regulation(f(1))), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.query_lookahead(f(1))), TimeRegulationIsNotEnabled);
    for kind in KINDS {
        assert_eq!(exception(tm.request_advance(f(1), kind, t(1))), RequestForTimeRegulationPending);
    }
    // The request is an implicit Time Advance Request Available (8.2): receive-order messages arrive.
    ro(&mut tm, 2, &[1], 7);
    assert_eq!(ev(&mut tm), ["1 msg 7 RO"]);
    // Honoured as soon as the advance is possible: no message at or below 10 may reach federate 2.
    tm.set_non_regulated_grant(true);
    assert_eq!(ev(&mut tm), ["1 regulating @11"]);
    assert_eq!(time_of(&tm, 1), t(11));
    assert!(!tm.status(f(1)).unwrap().regulation_pending);
}

/// 8.2: the request is honoured as soon as the time-constrained federate that held it back stops being
/// one, at the logical time of the federate, the smallest time allowed then; the same when it leaves.
#[test]
fn a_pending_request_for_time_regulation_follows_the_constrained_federates() {
    for resign in [false, true] {
        let mut tm = pending_regulation();
        if resign {
            tm.remove_federate(f(2)).unwrap();
        } else {
            tm.disable_time_constrained(f(2)).unwrap();
        }
        assert_eq!(ev(&mut tm), ["1 regulating @0"], "resign: {resign}");
        assert!(!tm.status(f(1)).unwrap().regulation_pending, "resign: {resign}");
    }
}

#[test]
fn both_enable_requests_can_be_pending_together() {
    // Figure 17: Becoming Constrained, then Enable Time Regulation.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    tm.time_advance_request(f(2), t(10)).unwrap();
    constrained(&mut tm, 2);
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 grant @10"]);
    assert!(tm.status(f(2)).unwrap().constrained_pending);
    regulating(&mut tm, 2, 3);
    assert_eq!(ev(&mut tm), ["2 regulating @10"]);
    assert!(tm.status(f(2)).unwrap().constrained_pending);
    assert_eq!(galt(&tm, 1), Some(t(13)));
    // A suspended federate keeps both requests; the constrained one has precedence in 8.8 to 8.12.
    let mut tm = federation(1);
    tm.set_suspended(f(1), true).unwrap();
    constrained(&mut tm, 1);
    regulating(&mut tm, 1, 0);
    quiet(&mut tm);
    for kind in KINDS {
        assert_eq!(exception(tm.request_advance(f(1), kind, t(1))), RequestForTimeConstrainedPending);
    }
    tm.set_suspended(f(1), false).unwrap();
    assert_eq!(ev(&mut tm), ["1 constrained @0", "1 regulating @0"]);
}

#[test]
fn disable_time_regulation() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 5);
    constrained(&mut tm, 2);
    tm.time_advance_request(f(2), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 constrained @0"]);
    tm.disable_time_regulation(f(1)).unwrap();
    // Nobody regulates any more and the Non-Regulated Grant switch is enabled.
    assert_eq!(ev(&mut tm), ["2 grant @10"]);
    assert!(!tm.is_time_regulating(f(1)));
    assert_eq!(galt(&tm, 2), None);
    // Its messages are receive-order messages from now on.
    let sent = tm.send(f(1), Some(t(50)), Order::Timestamp).unwrap();
    assert_eq!((sent.order, sent.retraction), (Order::Receive, None));
    assert_eq!(exception(tm.disable_time_regulation(f(1))), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.query_lookahead(f(1))), TimeRegulationIsNotEnabled);
    // It can become regulating again, with a new lookahead, behind the constrained federate.
    regulating(&mut tm, 1, 2);
    assert_eq!(ev(&mut tm), ["1 regulating @9"]);
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(2));
}

// ------------------------------------------------------------------------------------------------
// 8.5 to 8.7 time constrained
// ------------------------------------------------------------------------------------------------

#[test]
fn enable_time_constrained() {
    let mut tm = federation(3);
    constrained(&mut tm, 1);
    assert_eq!(ev(&mut tm), ["1 constrained @0"]);
    assert!(tm.is_time_constrained(f(1)));
    assert_eq!(exception(tm.enable_time_constrained(f(1))), TimeConstrainedAlreadyEnabled);

    // Federate 2 is ahead of its GALT: the request stays pending (8.6).
    tm.time_advance_request(f(2), t(10)).unwrap();
    regulating(&mut tm, 3, 1);
    constrained(&mut tm, 2);
    assert_eq!(ev(&mut tm), ["2 grant @10", "3 regulating @0"]);
    assert!(tm.status(f(2)).unwrap().constrained_pending);
    assert!(!tm.is_time_constrained(f(2)));
    assert_eq!(exception(tm.enable_time_constrained(f(2))), RequestForTimeConstrainedPending);
    assert_eq!(exception(tm.disable_time_constrained(f(2))), TimeConstrainedIsNotEnabled);
    // Until then it receives timestamp-order messages in receive order (Figure 17).
    tso(&mut tm, 3, &[2], 1, 4);
    assert_eq!(ev(&mut tm), ["2 msg 1 @4 TSO>RO"]);
    // The promise of federate 3 reaches 10 with its request; the logical time of 2 is unchanged (E.8.6).
    tm.time_advance_request_available(f(3), t(9)).unwrap();
    assert_eq!(ev(&mut tm), ["2 constrained @10", "3 grant @9"]);
    assert_eq!(time_of(&tm, 2), t(10));
}

#[test]
fn enable_time_constrained_in_the_time_advancing_state() {
    let mut tm = federation(1);
    tm.set_suspended(f(1), true).unwrap();
    tm.time_advance_request(f(1), t(5)).unwrap();
    quiet(&mut tm);
    assert!(tm.is_time_advancing(f(1)));
    assert_eq!(exception(tm.enable_time_constrained(f(1))), InTimeAdvancingState);
    tm.set_suspended(f(1), false).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5"]);
}

#[test]
fn disable_time_constrained() {
    let mut tm = federation(2);
    assert_eq!(exception(tm.disable_time_constrained(f(2))), TimeConstrainedIsNotEnabled);
    regulating(&mut tm, 1, 0);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 13, 3);
    tso(&mut tm, 1, &[2], 11, 1);
    ro(&mut tm, 1, &[2], 30);
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 constrained @0"]);
    let status = tm.status(f(2)).unwrap();
    assert_eq!((status.receive_order_queue, status.timestamp_order_queue), (1, 2));
    // Everything queued is delivered in receive order (8.7).
    tm.disable_time_constrained(f(2)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 30 RO", "2 msg 11 @1 TSO>RO", "2 msg 13 @3 TSO>RO"]);
    assert!(!tm.is_time_constrained(f(2)));
    tso(&mut tm, 1, &[2], 14, 4);
    assert_eq!(ev(&mut tm), ["2 msg 14 @4 TSO>RO"]);
    assert_eq!(exception(tm.disable_time_constrained(f(2))), TimeConstrainedIsNotEnabled);
}

#[test]
fn disabling_while_advancing_completes_the_request() {
    let mut tm = peers(2, 1);
    tso(&mut tm, 2, &[1], 1, 4);
    tm.next_message_request(f(1), t(9)).unwrap();
    quiet(&mut tm);
    // No longer constrained: nothing to wait for, and the queued message arrives in receive order.
    tm.disable_time_constrained(f(1)).unwrap();
    assert_eq!(ev(&mut tm), ["1 msg 1 @4 TSO>RO", "1 grant @9"]);
    // Federate 2 waits behind federate 1 until that one stops regulating.
    tm.time_advance_request(f(2), t(50)).unwrap();
    quiet(&mut tm);
    tm.disable_time_regulation(f(1)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @50"]);
}

// ------------------------------------------------------------------------------------------------
// 8.8 to 8.14 time advance
// ------------------------------------------------------------------------------------------------

#[test]
fn requests_of_a_federate_that_is_not_constrained_are_granted_at_once() {
    let mut tm = federation(1);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5"]);
    tm.time_advance_request_available(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5"]);
    tm.next_message_request(f(1), t(8)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @8"]);
    tm.next_message_request_available(f(1), t(9)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @9"]);
    tm.flush_queue_request(f(1), t(12)).unwrap();
    assert_eq!(ev(&mut tm), ["1 flush @12 olt 12"]);
    assert_eq!(time_of(&tm, 1), t(12));
    assert_eq!(tm.status(f(1)).unwrap().optimistic_time, Some(t(12)));
    assert!(!tm.is_time_advancing(f(1)));
}

#[test]
fn advance_request_exceptions() {
    for kind in KINDS {
        let mut tm = federation(2);
        tm.request_advance(f(1), kind, t(5)).unwrap();
        assert_eq!(exception(tm.request_advance(f(1), kind, t(4))), LogicalTimeAlreadyPassed);
        assert_eq!(exception(tm.request_advance(f(1), kind, ft(9.0))), InvalidLogicalTime);
        assert_eq!(time_of(&tm, 1), t(5));
        assert!(!tm.is_time_advancing(f(1)));
        tm.request_advance(f(1), kind, t(5)).unwrap();

        // Ahead of its GALT, the request to become constrained stays pending.
        regulating(&mut tm, 2, 1);
        constrained(&mut tm, 1);
        assert!(tm.status(f(1)).unwrap().constrained_pending);
        assert_eq!(exception(tm.request_advance(f(1), kind, t(9))), RequestForTimeConstrainedPending);
        assert_eq!(exception(tm.request_advance(f(1), kind, t(1))), RequestForTimeConstrainedPending);
        assert_eq!(exception(tm.request_advance(f(1), kind, ft(9.0))), RequestForTimeConstrainedPending);
        tm.time_advance_request(f(2), t(4)).unwrap();
        assert!(tm.is_time_constrained(f(1)));

        tm.set_suspended(f(1), true).unwrap();
        tm.request_advance(f(1), kind, t(9)).unwrap();
        assert_eq!(tm.status(f(1)).unwrap().advancing, Some((kind, t(9))));
        for other in KINDS {
            assert_eq!(exception(tm.request_advance(f(1), other, t(9))), InTimeAdvancingState);
            assert_eq!(exception(tm.request_advance(f(1), other, t(0))), InTimeAdvancingState);
            assert_eq!(exception(tm.request_advance(f(1), other, ft(9.0))), InTimeAdvancingState);
        }
    }
    let mut float = federation_with(TimeKind::Float64, true, 1);
    assert_eq!(exception(float.time_advance_request(f(1), ft(f64::INFINITY))), InvalidLogicalTime);
    assert_eq!(exception(float.time_advance_request(f(1), ft(-1.0))), LogicalTimeAlreadyPassed);
    assert_eq!(exception(float.time_advance_request(f(1), t(1))), InvalidLogicalTime);
}

#[test]
fn time_advance_request_waits_for_galt_to_pass() {
    // 8.8: granted when the requested time is below GALT; messages up to it are delivered before.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 2);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 4);
    tso(&mut tm, 1, &[2], 2, 5);
    tso(&mut tm, 1, &[2], 3, 6);
    tm.drain_events();
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    assert_eq!(tm.status(f(2)).unwrap().advancing, Some((AdvanceKind::TimeAdvanceRequest, t(5))));
    tm.time_advance_request(f(1), t(3)).unwrap();
    // GALT is 5: the message at 4 is final. Federate 1 can still send at 5, so the message at 5 waits
    // for the others of its timestamp, and the grant is not possible yet.
    assert_eq!(ev(&mut tm), ["1 grant @3", "2 msg 1 @4 TSO>TSO"]);
    assert_eq!(galt(&tm, 2), Some(t(5)));
    tm.time_advance_request(f(1), t(4)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @4", "2 msg 2 @5 TSO>TSO", "2 grant @5"]);
    assert_eq!(time_of(&tm, 2), t(5));
    assert_eq!(tm.status(f(2)).unwrap().timestamp_order_queue, 1);
}

#[test]
fn messages_of_one_timestamp_are_delivered_together_whenever_the_advance_was_requested() {
    // 8.8 with 8.1.4: federate 1, at 3 with lookahead 2, sends two messages at 5. Whether federate 2
    // asks to advance before, between or after them, it receives both in the order of submission, once
    // federate 1 cannot send at 5 any more.
    for requested_after in 0..3 {
        let mut tm = federation(2);
        regulating(&mut tm, 1, 2);
        constrained(&mut tm, 2);
        tm.time_advance_request(f(1), t(3)).unwrap();
        tm.drain_events();
        let mut seen = Vec::new();
        for sent in 0..3 {
            if sent == requested_after {
                tm.time_advance_request(f(2), t(5)).unwrap();
                seen.extend(ev(&mut tm));
            }
            if sent < 2 {
                tso(&mut tm, 1, &[2], sent + 1, 5);
                seen.extend(ev(&mut tm));
            }
        }
        assert_eq!(seen, Vec::<String>::new(), "requested after {requested_after} messages");
        tm.time_advance_request(f(1), t(4)).unwrap();
        assert_eq!(
            ev(&mut tm),
            ["1 grant @4", "2 msg 1 @5 TSO>TSO", "2 msg 2 @5 TSO>TSO", "2 grant @5"],
            "requested after {requested_after} messages"
        );
    }
}

#[test]
fn time_advance_request_available_is_granted_at_galt() {
    // 8.9: granted when the requested time does not exceed GALT; messages at that time may follow.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 2);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 5);
    tm.drain_events();
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(3)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @3", "2 msg 1 @5 TSO>TSO", "2 grant @5"]);
    // Another message with the timestamp of the grant is still possible and is delivered next time.
    tso(&mut tm, 1, &[2], 2, 5);
    tm.time_advance_request_available(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 2 @5 TSO>TSO", "2 grant @5"]);
    // Time Advance Request to the same time has to exclude that.
    tm.time_advance_request(f(2), t(5)).unwrap();
    quiet(&mut tm);
    tm.time_advance_request(f(1), t(4)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @4", "2 grant @5"]);
}

// ------------------------------------------------------------------------------------------------
// 8.15 and 8.16 asynchronous delivery
// ------------------------------------------------------------------------------------------------

#[test]
fn asynchronous_delivery() {
    let mut tm = federation(2);
    constrained(&mut tm, 1);
    assert_eq!(ev(&mut tm), ["1 constrained @0"]);
    // Constrained, Time Granted, asynchronous delivery disabled: receive-order messages wait.
    ro(&mut tm, 2, &[1], 1);
    quiet(&mut tm);
    assert_eq!(tm.status(f(1)).unwrap().receive_order_queue, 1);
    tm.enable_asynchronous_delivery(f(1)).unwrap();
    assert_eq!(ev(&mut tm), ["1 msg 1 RO"]);
    assert!(tm.status(f(1)).unwrap().asynchronous_delivery);
    assert_eq!(exception(tm.enable_asynchronous_delivery(f(1))), AsynchronousDeliveryAlreadyEnabled);
    ro(&mut tm, 2, &[1], 2);
    assert_eq!(ev(&mut tm), ["1 msg 2 RO"]);

    tm.disable_asynchronous_delivery(f(1)).unwrap();
    assert_eq!(exception(tm.disable_asynchronous_delivery(f(1))), AsynchronousDeliveryAlreadyDisabled);
    ro(&mut tm, 2, &[1], 3);
    assert!(post(&mut tm, 2, &[1], 4, Some(t(9)), Order::Receive).is_none());
    quiet(&mut tm);
    // They are delivered with the next request, before the grant.
    tm.time_advance_request(f(1), t(0)).unwrap();
    assert_eq!(ev(&mut tm), ["1 msg 3 RO", "1 msg 4 @9 RO>RO", "1 grant @0"]);

    // A federate that is not constrained receives at once, whatever the switch says.
    assert_eq!(exception(tm.disable_asynchronous_delivery(f(2))), AsynchronousDeliveryAlreadyDisabled);
    ro(&mut tm, 1, &[2], 5);
    assert_eq!(ev(&mut tm), ["2 msg 5 RO"]);

    // In the Time Advancing state a constrained federate receives at once as well.
    regulating(&mut tm, 2, 1);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["2 regulating @0"]);
    ro(&mut tm, 2, &[1], 6);
    assert_eq!(ev(&mut tm), ["1 msg 6 RO"]);
}

// ------------------------------------------------------------------------------------------------
// 8.17 to 8.21 queries and lookahead
// ------------------------------------------------------------------------------------------------

#[test]
fn query_galt_lits_and_logical_time() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 2);
    constrained(&mut tm, 2);
    assert_eq!((galt(&tm, 2), lits(&tm, 2)), (Some(t(2)), Some(t(2))));
    tso(&mut tm, 1, &[2], 1, 5);
    assert_eq!((galt(&tm, 2), lits(&tm, 2)), (Some(t(2)), Some(t(2))));
    tm.time_advance_request(f(1), t(10)).unwrap();
    assert_eq!(time_of(&tm, 1), t(10));
    // GALT follows the regulating federate, LITS stops at the queued message (8.1.6).
    assert_eq!((galt(&tm, 2), lits(&tm, 2)), (Some(t(12)), Some(t(5))));
    // Without another regulating federate both are undefined.
    assert_eq!((galt(&tm, 1), lits(&tm, 1)), (None, None));
    tm.disable_time_regulation(f(1)).unwrap();
    assert_eq!((galt(&tm, 2), lits(&tm, 2)), (None, Some(t(5))));
    let status = tm.status(f(2)).unwrap();
    assert_eq!((status.galt, status.lits, status.timestamp_order_queue), (None, Some(t(5)), 1));
}

#[test]
fn modify_lookahead_grows_at_once_and_shrinks_with_the_advance() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 10);
    constrained(&mut tm, 2);
    tm.modify_lookahead(f(1), i(15)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(15));
    assert_eq!(galt(&tm, 2), Some(t(15)));

    tm.modify_lookahead(f(1), i(4)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(15));
    assert_eq!(galt(&tm, 2), Some(t(15)));
    assert!(!may_send(&tm, 1, 14) && may_send(&tm, 1, 15));
    // One unit of lookahead goes with each unit of logical time (8.20, 8.14.4 a).
    tm.time_advance_request_available(f(1), t(3)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(12));
    assert_eq!(galt(&tm, 2), Some(t(15)));
    assert!(!may_send(&tm, 1, 14) && may_send(&tm, 1, 15));
    tm.time_advance_request(f(1), t(11)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(4));
    assert_eq!(galt(&tm, 2), Some(t(15)));
    tm.time_advance_request(f(1), t(20)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(4));
    assert_eq!(galt(&tm, 2), Some(t(24)));

    // A reduction is replaced by a request that is not below the actual lookahead.
    tm.modify_lookahead(f(1), i(0)).unwrap();
    tm.modify_lookahead(f(1), i(4)).unwrap();
    tm.time_advance_request(f(1), t(30)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(4));
    // And reaches the requested value exactly, also through a Flush Queue Grant (8.13.4 a).
    tm.modify_lookahead(f(1), i(1)).unwrap();
    tm.flush_queue_request(f(1), t(32)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(2));
    tm.next_message_request(f(1), t(40)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(1));
    tm.time_advance_request(f(1), t(50)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(1));
    assert_eq!(galt(&tm, 2), Some(t(51)));
}

#[test]
fn a_pending_request_counts_with_the_lookahead_it_will_have() {
    // Table 1: in the Time Advancing state the lookahead is the one the federate has when granted.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 12);
    constrained(&mut tm, 1);
    regulating(&mut tm, 2, 1);
    tm.modify_lookahead(f(1), i(4)).unwrap();
    tm.time_advance_request(f(1), t(8)).unwrap();
    assert!(tm.is_time_advancing(f(1)));
    assert!(!may_send(&tm, 1, 11) && may_send(&tm, 1, 12));
    assert_eq!(galt(&tm, 2), Some(t(12)));
    tm.time_advance_request(f(2), t(8)).unwrap();
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(4));
    assert!(!may_send(&tm, 1, 11) && may_send(&tm, 1, 12));
}

#[test]
fn modify_and_query_lookahead_exceptions() {
    let mut tm = federation(2);
    assert_eq!(exception(tm.modify_lookahead(f(1), i(1))), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.modify_lookahead(f(1), i(-1))), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.query_lookahead(f(1))), TimeRegulationIsNotEnabled);
    regulating(&mut tm, 1, 3);
    assert_eq!(exception(tm.modify_lookahead(f(1), i(-1))), InvalidLookahead);
    assert_eq!(exception(tm.modify_lookahead(f(1), fi(1.0))), InvalidLookahead);
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(3));
    tm.set_suspended(f(1), true).unwrap();
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(exception(tm.modify_lookahead(f(1), i(4))), InTimeAdvancingState);
    assert_eq!(exception(tm.modify_lookahead(f(1), i(-1))), InTimeAdvancingState);
    assert_eq!(tm.query_lookahead(f(1)).unwrap(), i(3));
}

// ------------------------------------------------------------------------------------------------
// Messages: 8.1.4, 8.1.5, 8.1.7, Table 1, Table 2, Table 3
// ------------------------------------------------------------------------------------------------

#[test]
fn order_type_of_a_sent_message() {
    // Table 2: sender (1 is regulating, 2 is not), preferred order, timestamp, sent order.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    let rows = [
        (2, Order::Receive, None, Order::Receive),
        (2, Order::Receive, Some(5), Order::Receive),
        (1, Order::Receive, None, Order::Receive),
        (1, Order::Receive, Some(5), Order::Receive),
        (2, Order::Timestamp, None, Order::Receive),
        (2, Order::Timestamp, Some(5), Order::Receive),
        (1, Order::Timestamp, None, Order::Receive),
        (1, Order::Timestamp, Some(5), Order::Timestamp),
    ];
    for (sender, preferred, timestamp, expected) in rows {
        let timestamp = timestamp.map(t);
        assert_eq!(tm.check_send(f(sender), timestamp, preferred).unwrap(), expected);
        let sent = tm.send(f(sender), timestamp, preferred).unwrap();
        assert_eq!(sent.order, expected, "{sender} {preferred:?} {timestamp:?}");
        // A retraction handle is returned exactly for a message sent in timestamp order.
        assert_eq!(sent.retraction.is_some(), expected == Order::Timestamp);
        assert_eq!((sent.sender, sent.timestamp), (Some(f(sender)), timestamp));
    }
    // Handles are unique in the federation execution.
    regulating(&mut tm, 2, 1);
    let handles = [tso(&mut tm, 1, &[], 1, 5), tso(&mut tm, 2, &[], 2, 5), tso(&mut tm, 1, &[], 3, 5)];
    assert!(handles[0] != handles[1] && handles[0] != handles[2] && handles[1] != handles[2]);
}

#[test]
fn order_type_of_a_received_message() {
    // Table 3: federate 2 is constrained, federate 3 is not.
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tm.drain_events();
    ro(&mut tm, 1, &[2, 3], 1);
    let handle = tso(&mut tm, 1, &[2, 3], 2, 4);
    let delivery = |receiver, payload, timestamp, sent_order, received_order, retraction| {
        TimeEvent::Deliver(Delivery {
            receiver: f(receiver),
            payload,
            timestamp,
            sent_order,
            received_order,
            retraction,
            sender: Some(f(1)),
            flush: false,
        })
    };
    assert_eq!(
        tm.drain_events(),
        vec![
            delivery(3, 1, None, Order::Receive, Order::Receive, None),
            delivery(3, 2, Some(t(4)), Order::Timestamp, Order::Receive, Some(handle)),
        ]
    );
    tm.time_advance_request(f(1), t(9)).unwrap();
    tm.drain_events();
    tm.time_advance_request(f(2), t(9)).unwrap();
    assert_eq!(
        tm.drain_events(),
        vec![
            delivery(2, 1, None, Order::Receive, Order::Receive, None),
            delivery(2, 2, Some(t(4)), Order::Timestamp, Order::Timestamp, Some(handle)),
            TimeEvent::TimeAdvanceGrant { federate: f(2), time: t(9) },
        ]
    );
    // A receive-order message keeps its timestamp but has no retraction handle.
    assert!(post(&mut tm, 1, &[3], 3, Some(t(2)), Order::Receive).is_none());
    assert_eq!(tm.drain_events(), vec![delivery(3, 3, Some(t(2)), Order::Receive, Order::Receive, None)]);
    // Messages of the RTI itself have no sender.
    assert_eq!(tm.submit(f(3), 4, &SentMessage::receive_order(None, None)), Some(Order::Receive));
    assert_eq!(ev(&mut tm), ["3 msg 4 RO"]);
}

#[test]
fn timestamps_a_federate_may_send_in_the_time_granted_state() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 3);
    assert!(!may_send(&tm, 1, 2) && may_send(&tm, 1, 3));
    assert_eq!(exception(tm.send(f(1), Some(t(2)), Order::Timestamp)), InvalidLogicalTime);
    // Receive-order messages and federates that are not regulating are not restricted (8.1).
    assert_eq!(tm.check_send(f(1), Some(t(-7)), Order::Receive).unwrap(), Order::Receive);
    assert_eq!(tm.check_send(f(2), Some(t(-7)), Order::Timestamp).unwrap(), Order::Receive);
    // But a timestamp has to be a time of the federation execution.
    assert_eq!(exception(tm.check_send(f(2), Some(ft(1.0)), Order::Receive)), InvalidLogicalTime);
    assert_eq!(exception(tm.send(f(1), Some(ft(9.0)), Order::Timestamp)), InvalidLogicalTime);
    tm.time_advance_request(f(1), t(10)).unwrap();
    assert!(!may_send(&tm, 1, 12) && may_send(&tm, 1, 13));
}

#[test]
fn zero_lookahead_restriction() {
    // 8.1.5, 8.2, 8.14.4 c.
    let mut tm = federation(1);
    regulating(&mut tm, 1, 0);
    assert!(may_send(&tm, 1, 0), "not restricted when time regulation is first enabled");
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert!(!may_send(&tm, 1, 5) && may_send(&tm, 1, 6));
    tm.time_advance_request_available(f(1), t(5)).unwrap();
    assert!(!may_send(&tm, 1, 5), "an advance that does not move keeps the restriction");
    tm.time_advance_request_available(f(1), t(6)).unwrap();
    assert!(!may_send(&tm, 1, 5) && may_send(&tm, 1, 6));
    tm.next_message_request(f(1), t(8)).unwrap();
    assert!(!may_send(&tm, 1, 8) && may_send(&tm, 1, 9));
    tm.next_message_request_available(f(1), t(9)).unwrap();
    assert!(may_send(&tm, 1, 9));
    tm.next_message_request_available(f(1), t(9)).unwrap();
    assert!(may_send(&tm, 1, 9));
    tm.time_advance_request(f(1), t(9)).unwrap();
    assert!(!may_send(&tm, 1, 9) && may_send(&tm, 1, 10));
    tm.flush_queue_request(f(1), t(9)).unwrap();
    assert!(!may_send(&tm, 1, 9));
    tm.flush_queue_request(f(1), t(10)).unwrap();
    assert!(!may_send(&tm, 1, 9) && may_send(&tm, 1, 10));
}

#[test]
fn timestamps_a_federate_may_send_in_the_time_advancing_state() {
    // Table 1, second column, for a request to 5: (lookahead, service, lowest timestamp allowed).
    let rows = [
        (0, AdvanceKind::TimeAdvanceRequest, 6),
        (0, AdvanceKind::TimeAdvanceRequestAvailable, 5),
        (0, AdvanceKind::NextMessageRequest, 6),
        (0, AdvanceKind::NextMessageRequestAvailable, 5),
        (0, AdvanceKind::FlushQueueRequest, 5),
        (2, AdvanceKind::TimeAdvanceRequest, 7),
        (2, AdvanceKind::TimeAdvanceRequestAvailable, 7),
        (2, AdvanceKind::NextMessageRequest, 7),
        (2, AdvanceKind::NextMessageRequestAvailable, 7),
        (2, AdvanceKind::FlushQueueRequest, 7),
    ];
    for (lookahead, kind, lowest) in rows {
        let mut tm = federation(1);
        regulating(&mut tm, 1, lookahead);
        tm.set_suspended(f(1), true).unwrap();
        tm.request_advance(f(1), kind, t(5)).unwrap();
        assert!(tm.is_time_advancing(f(1)));
        assert!(!may_send(&tm, 1, lowest - 1), "{lookahead} {kind:?}");
        assert!(may_send(&tm, 1, lowest), "{lookahead} {kind:?}");
    }
}

// ------------------------------------------------------------------------------------------------
// 8.22 and 8.23 retraction
// ------------------------------------------------------------------------------------------------

#[test]
fn retract_before_and_after_delivery() {
    let mut tm = federation(4);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    regulating(&mut tm, 4, 1);
    tm.drain_events();
    // Federate 2 queues the message, federate 3 (not constrained) receives it at once.
    let handle = tso(&mut tm, 1, &[2, 3], 1, 5);
    assert_eq!(ev(&mut tm), ["3 msg 1 @5 TSO>RO"]);

    assert_eq!(exception(tm.retract(f(2), handle)), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.retract(f(2), MessageRetractionHandle(77))), TimeRegulationIsNotEnabled);
    assert_eq!(exception(tm.retract(f(4), handle)), InvalidMessageRetractionHandle);
    assert_eq!(exception(tm.retract(f(1), MessageRetractionHandle(77))), InvalidMessageRetractionHandle);
    assert_eq!(
        exception(tm.retract(f(1), MessageRetractionHandle(handle.0 + 1))),
        InvalidMessageRetractionHandle
    );
    quiet(&mut tm);

    let retraction = tm.retract(f(1), handle).unwrap();
    assert_eq!((retraction.handle, retraction.timestamp), (handle, t(5)));
    assert_eq!(retraction.dequeued, vec![(f(2), 1)]);
    assert_eq!(retraction.notified, vec![f(3)]);
    assert_eq!(tm.drain_events(), vec![TimeEvent::RequestRetraction { federate: f(3), retraction: handle }]);
    assert_eq!(exception(tm.retract(f(1), handle)), MessageCanNoLongerBeRetracted);

    // The dequeued copy is never delivered.
    tm.time_advance_request(f(1), t(10)).unwrap();
    tm.time_advance_request(f(4), t(10)).unwrap();
    tm.drain_events();
    tm.time_advance_request(f(2), t(9)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @9"]);
}

#[test]
fn a_message_can_be_retracted_only_while_its_timestamp_is_ahead() {
    // 8.22 c: larger than logical time (or requested time) plus actual lookahead.
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    let at_the_bound = tso(&mut tm, 1, &[2], 1, 1);
    assert_eq!(exception(tm.retract(f(1), at_the_bound)), MessageCanNoLongerBeRetracted);
    let later = tso(&mut tm, 1, &[2], 2, 5);
    tm.time_advance_request(f(1), t(4)).unwrap();
    assert_eq!(exception(tm.retract(f(1), later)), MessageCanNoLongerBeRetracted);

    let far = tso(&mut tm, 1, &[2], 3, 20);
    let farther = tso(&mut tm, 1, &[2], 4, 21);
    tm.set_suspended(f(1), true).unwrap();
    tm.time_advance_request(f(1), t(19)).unwrap();
    assert!(tm.is_time_advancing(f(1)));
    assert_eq!(exception(tm.retract(f(1), far)), MessageCanNoLongerBeRetracted);
    assert_eq!(tm.retract(f(1), farther).unwrap().dequeued, vec![(f(2), 4)]);
    assert_eq!(tm.status(f(2)).unwrap().timestamp_order_queue, 3);

    // Not regulating any more: no retraction.
    tm.set_suspended(f(1), false).unwrap();
    let last = tso(&mut tm, 1, &[2], 5, 40);
    tm.disable_time_regulation(f(1)).unwrap();
    assert_eq!(exception(tm.retract(f(1), last)), TimeRegulationIsNotEnabled);
}

#[test]
fn retraction_covers_every_copy_wherever_it_waits() {
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    constrained(&mut tm, 3);
    tm.drain_events();
    // One service invocation can result in several messages with the same handle (8.1.3).
    let sent = tm.send(f(1), Some(t(5)), Order::Timestamp).unwrap();
    tm.submit(f(2), 1, &sent).unwrap();
    tm.submit(f(2), 2, &sent).unwrap();
    tm.submit(f(3), 3, &sent).unwrap();
    let other = tso(&mut tm, 1, &[2, 3], 4, 5);
    // Federate 3 is saving and stops being constrained: its copies wait in the receive-order queue.
    tm.set_suspended(f(3), true).unwrap();
    tm.disable_time_constrained(f(3)).unwrap();
    quiet(&mut tm);
    let retraction = tm.retract(f(1), sent.retraction.unwrap()).unwrap();
    assert_eq!(retraction.dequeued, vec![(f(2), 1), (f(2), 2), (f(3), 3)]);
    assert!(retraction.notified.is_empty());
    quiet(&mut tm);
    tm.set_suspended(f(3), false).unwrap();
    assert_eq!(ev(&mut tm), ["3 msg 4 @5 TSO>RO"]);
    // Federate 3 has received the other message, federate 2 has not.
    let retraction = tm.retract(f(1), other).unwrap();
    assert_eq!(retraction.dequeued, vec![(f(2), 4)]);
    assert_eq!(retraction.notified, vec![f(3)]);
    assert_eq!(ev(&mut tm), ["3 retract"]);
}

// ------------------------------------------------------------------------------------------------
// Federation save support (4.19) and the Non-Regulated Grant switch (8.1.6)
// ------------------------------------------------------------------------------------------------

#[test]
fn timestamp_of_a_scheduled_save() {
    let mut alone = federation(1);
    assert_eq!(exception(alone.check_scheduled_time(f(1), t(5))), FederateUnableToUseTime);
    assert_eq!(exception(alone.check_scheduled_time(f(1), ft(5.0))), FederateUnableToUseTime);

    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    // Regulating: a timestamp it may send. Not regulating: beyond its GALT.
    tm.check_scheduled_time(f(1), t(1)).unwrap();
    assert_eq!(exception(tm.check_scheduled_time(f(1), t(0))), InvalidLogicalTime);
    assert_eq!(exception(tm.check_scheduled_time(f(1), ft(5.0))), InvalidLogicalTime);
    tm.check_scheduled_time(f(2), t(2)).unwrap();
    assert_eq!(exception(tm.check_scheduled_time(f(2), t(1))), InvalidLogicalTime);
    tm.time_advance_request(f(1), t(9)).unwrap();
    tm.time_advance_request(f(2), t(9)).unwrap();
    assert_eq!(exception(tm.check_scheduled_time(f(1), t(8))), LogicalTimeAlreadyPassed);
    assert_eq!(exception(tm.check_scheduled_time(f(2), t(8))), LogicalTimeAlreadyPassed);
    assert_eq!(exception(tm.check_scheduled_time(f(2), t(10))), InvalidLogicalTime);
    tm.check_scheduled_time(f(2), t(11)).unwrap();
    alone.enable_time_regulation(f(1), i(0)).unwrap();
    alone.check_scheduled_time(f(1), t(5)).unwrap();
}

#[test]
fn a_scheduled_save_holds_constrained_federates_at_its_timestamp() {
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 3);
    tso(&mut tm, 1, &[2], 2, 6);
    tm.drain_events();
    assert!(!tm.save_ready(f(3)), "no save is scheduled");
    tm.set_save_barrier(Some(t(5)));
    assert_eq!(tm.save_barrier(), Some(t(5)));
    assert!(!tm.save_ready(f(2)), "not in the Time Advancing state");
    assert!(tm.save_ready(f(3)), "not constrained");
    assert!(!tm.save_ready(f(9)));
    tm.time_advance_request(f(2), t(10)).unwrap();
    quiet(&mut tm);
    assert!(!tm.save_ready(f(2)), "messages up to 5 can still arrive");
    tm.time_advance_request(f(1), t(10)).unwrap();
    // Everything up to the save has arrived, the grant would pass it: held (4.19).
    assert_eq!(ev(&mut tm), ["1 grant @10", "2 msg 1 @3 TSO>TSO"]);
    assert!(tm.save_ready(f(2)));
    assert!(tm.is_time_advancing(f(2)));

    // Initiate Federate Save † at federate 2: nothing reaches it until the save is over.
    tm.set_suspended(f(2), true).unwrap();
    ro(&mut tm, 1, &[2], 9);
    tm.set_save_barrier(None);
    quiet(&mut tm);
    tm.set_suspended(f(2), false).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 9 RO", "2 msg 2 @6 TSO>TSO", "2 grant @10"]);
}

#[test]
fn a_save_without_timestamp_holds_the_advance_of_constrained_federates() {
    let mut tm = federation(3);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 1);
    tm.time_advance_request(f(1), t(10)).unwrap();
    tm.drain_events();
    tm.set_advance_hold(true);
    assert!(tm.advance_hold());
    // A federate that is not constrained is granted as ever.
    tm.time_advance_request(f(3), t(4)).unwrap();
    assert_eq!(ev(&mut tm), ["3 grant @4"]);
    // A constrained federate stays in the Time Advancing state, with receive-order messages only (4.20).
    ro(&mut tm, 1, &[2], 9);
    quiet(&mut tm);
    tm.time_advance_request(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 9 RO"]);
    let pending = (crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(5), t(5));
    assert_eq!(tm.pending_advance(f(2)), Some(pending));
    // Initiate Federate Save † at federate 2; the hold goes when nobody is left to instruct.
    tm.set_suspended(f(2), true).unwrap();
    tm.set_advance_hold(false);
    quiet(&mut tm);
    tm.set_suspended(f(2), false).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @1 TSO>TSO", "2 grant @5"]);
    assert!(!tm.advance_hold());
}

#[test]
fn a_scheduled_save_and_the_other_requests() {
    let mut tm = federation(2);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    tso(&mut tm, 1, &[2], 1, 5);
    tso(&mut tm, 1, &[2], 2, 8);
    tm.time_advance_request(f(1), t(20)).unwrap();
    tm.drain_events();

    // Next Message Request to the timestamp of the save: the message arrives, the grant waits.
    tm.set_save_barrier(Some(t(5)));
    tm.next_message_request(f(2), t(30)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 1 @5 TSO>TSO"]);
    assert!(tm.save_ready(f(2)));
    tm.set_save_barrier(None);
    assert_eq!(ev(&mut tm), ["2 grant @5"]);

    // The Available services may be granted to the timestamp of the save itself.
    tm.set_save_barrier(Some(t(8)));
    tm.next_message_request_available(f(2), t(30)).unwrap();
    assert_eq!(ev(&mut tm), ["2 msg 2 @8 TSO>TSO", "2 grant @8"]);
    assert!(!tm.save_ready(f(2)));
    tm.time_advance_request_available(f(2), t(8)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @8"]);
    tm.time_advance_request_available(f(2), t(9)).unwrap();
    quiet(&mut tm);
    assert!(tm.save_ready(f(2)));
    tm.set_save_barrier(None);
    assert_eq!(ev(&mut tm), ["2 grant @9"]);

    // Flush Queue Request is held too when its grant would pass the save.
    tm.set_save_barrier(Some(t(12)));
    tm.flush_queue_request(f(2), t(15)).unwrap();
    quiet(&mut tm);
    assert!(tm.save_ready(f(2)));
    tm.set_save_barrier(None);
    assert_eq!(ev(&mut tm), ["2 flush @15 olt 15"]);
    tm.set_save_barrier(Some(t(40)));
    tm.flush_queue_request(f(2), t(18)).unwrap();
    assert_eq!(ev(&mut tm), ["2 flush @18 olt 18"]);
    assert!(!tm.save_ready(f(2)));
}

#[test]
fn an_instruction_to_save_closes_its_time_for_a_constrained_federate() {
    // 4.19: federate 2, constrained at 0, is instructed to save at 5; federate 3 is not constrained.
    let mut tm = federation(6);
    constrained(&mut tm, 2);
    assert_eq!(ev(&mut tm), ["2 constrained @0"]);
    tm.set_save_barrier(Some(t(5)));
    tm.close_through(f(2), t(5));
    tm.close_through(f(3), t(9));
    quiet(&mut tm);
    // 8.2: a federate that becomes regulating starts where it cannot send up to 5 (federate 2), and
    // not later (federate 3 was promised nothing).
    regulating(&mut tm, 1, 2);
    regulating(&mut tm, 3, 0);
    assert_eq!(ev(&mut tm), ["1 regulating @4", "3 regulating @6"]);
    assert!(!may_send(&tm, 1, 5) && may_send(&tm, 1, 6));
    // It stays so once the save is over.
    tm.set_save_barrier(None);
    regulating(&mut tm, 5, 1);
    assert_eq!(ev(&mut tm), ["5 regulating @5"]);

    // A constrained federate has to go beyond the save time too. While a barrier is set (here at 5
    // again) its implicit Time Advance Request Available waits, and tells where it goes.
    constrained(&mut tm, 4);
    assert_eq!(ev(&mut tm), ["4 constrained @0"]);
    tm.set_save_barrier(Some(t(5)));
    assert_eq!(tm.implicit_advance(f(4)), None, "no request");
    regulating(&mut tm, 4, 0);
    quiet(&mut tm);
    assert_eq!(tm.implicit_advance(f(4)), Some(t(6)));
    assert_eq!((tm.implicit_advance(f(2)), tm.implicit_advance(f(1))), (None, None));
    regulating(&mut tm, 6, 0);
    assert_eq!(ev(&mut tm), ["6 regulating @6"]);
    assert_eq!(tm.implicit_advance(f(6)), None, "not constrained: honoured at once");
    tm.set_save_barrier(None);
    assert_eq!(ev(&mut tm), ["4 regulating @6"]);
}

#[test]
fn an_implicit_advance_held_by_a_save_gets_the_messages_up_to_it_and_is_never_granted_below_them() {
    let mut tm = federation(4);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 2);
    constrained(&mut tm, 3);
    tso(&mut tm, 1, &[3], 1, 4);
    tm.time_advance_request(f(1), t(10)).unwrap();
    assert_eq!(ev(&mut tm), ["1 regulating @0", "2 constrained @0", "3 constrained @0", "1 grant @10"]);
    // Federate 2 is instructed to save at 5: federate 3, with zero lookahead, has to start at 6.
    tm.set_save_barrier(Some(t(5)));
    tm.close_through(f(2), t(5));
    regulating(&mut tm, 3, 0);
    // The save holds the implicit advance; the message at 4 is final (GALT 11) and delivered.
    assert_eq!(ev(&mut tm), ["3 msg 1 @4 TSO>TSO"]);
    assert_eq!(tm.implicit_advance(f(3)), Some(t(6)));
    assert!(tm.has_received_through(f(3), t(5)));
    // Federate 2 leaves: the time of the implicit advance goes down, but not below 4 (Table 1).
    tm.remove_federate(f(2)).unwrap();
    assert_eq!(ev(&mut tm), ["3 regulating @4"]);
}

#[test]
fn the_non_regulated_grant_switch_would_release_an_implicit_advance_that_8_1_6_holds() {
    // GALT undefined, switch disabled: federate 2 was instructed to save at 5; federate 3, constrained
    // with lookahead 1, has to start at 5, beyond its logical time, which 8.1.6 does not grant.
    let mut tm = federation_with(TimeKind::Integer64, false, 3);
    constrained(&mut tm, 2);
    constrained(&mut tm, 3);
    assert_eq!(ev(&mut tm), ["2 constrained @0", "3 constrained @0"]);
    tm.set_save_barrier(Some(t(5)));
    tm.close_through(f(2), t(5));
    regulating(&mut tm, 3, 1);
    quiet(&mut tm);
    assert_eq!(tm.implicit_advance(f(3)), Some(t(5)));
    // The component honours it once the switch is enabled; the engine offers no way to change the
    // switch during an execution (only Get Non Regulated Grant Switch exists, 10.56).
    tm.set_non_regulated_grant(true);
    assert_eq!(ev(&mut tm), ["3 regulating @5"]);
}

#[test]
fn non_regulated_grant_switch() {
    // 8.1.6: GALT undefined. Disabled: no grant beyond the current logical time.
    let mut tm = federation_with(TimeKind::Integer64, false, 2);
    constrained(&mut tm, 1);
    tm.time_advance_request(f(1), t(0)).unwrap();
    assert_eq!(ev(&mut tm), ["1 constrained @0", "1 grant @0"]);
    for kind in [AdvanceKind::TimeAdvanceRequestAvailable, AdvanceKind::NextMessageRequest] {
        tm.request_advance(f(1), kind, t(0)).unwrap();
        assert_eq!(ev(&mut tm), ["1 grant @0"]);
    }
    tm.flush_queue_request(f(1), t(7)).unwrap();
    assert_eq!(ev(&mut tm), ["1 flush @0 olt 7"]);
    tm.time_advance_request(f(1), t(7)).unwrap();
    quiet(&mut tm);
    assert_eq!(galt(&tm, 1), None);
    // A federate that is not constrained is not concerned.
    tm.time_advance_request(f(2), t(3)).unwrap();
    assert_eq!(ev(&mut tm), ["2 grant @3"]);
    // Enabled: any advance is granted.
    tm.set_non_regulated_grant(true);
    assert_eq!(ev(&mut tm), ["1 grant @7"]);

    // The degenerate case of 8.1.6: a single regulating and constrained federate cannot advance
    // while the switch is disabled, until another federate regulates.
    let mut tm = federation_with(TimeKind::Integer64, false, 2);
    regulating(&mut tm, 1, 1);
    constrained(&mut tm, 1);
    tm.time_advance_request(f(1), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 regulating @0", "1 constrained @0"]);
    regulating(&mut tm, 2, 1);
    assert_eq!(ev(&mut tm), ["2 regulating @0"]);
    tm.time_advance_request(f(2), t(5)).unwrap();
    assert_eq!(ev(&mut tm), ["1 grant @5", "2 grant @5"]);
}

#[test]
fn horizon_orders_times_before_never() {
    assert!(Horizon::At(t(5)) < Horizon::At(t(6)));
    assert!(Horizon::At(t(i64::MAX)) < Horizon::Never);
    assert_eq!(Horizon::after(t(5)), Horizon::At(t(6)));
    assert_eq!(Horizon::after(t(i64::MAX)), Horizon::Never);
    assert_eq!(Horizon::after(ft(1.0)), Horizon::At(ft(1.0f64.next_up())));
    assert_eq!(Horizon::after(ft(f64::MAX)), Horizon::Never);
    assert_eq!(Horizon::Never.time_or_final(TimeKind::Integer64), t(i64::MAX));
    assert_eq!(Order::from(microrti_proto::OrderType::Timestamp), Order::Timestamp);
    assert_eq!(microrti_proto::OrderType::from(Order::Receive), microrti_proto::OrderType::Receive);
}
