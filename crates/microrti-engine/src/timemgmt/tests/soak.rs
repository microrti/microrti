//! A long pseudo-random run over all services. After every step the events are checked against the
//! guarantees of clause 8, whatever the federates did:
//!
//! * a message received in timestamp order is never older than what the receiver was promised by its
//!   last grant (8.8 to 8.14), and timestamps do not go back except after Flush Queue Request (8.1.4);
//! * such messages, and receive-order messages of a constrained federate without asynchronous delivery,
//!   arrive only in the Time Advancing state (Figure 17);
//! * grants complete the pending request with a time the service allows;
//! * logical times only advance, GALT of a constrained federate is never below its promise, and GALT
//!   never decreases unless a federate becomes regulating;
//! * a suspended federate (save in progress) gets nothing, and no constrained federate passes the
//!   timestamp of a scheduled save (4.19);
//! * a refused service changes nothing, and the state survives serialization at any point.
//!
//! At the end every federate asks for the same far time and gets there: nothing was left in a deadlock.

use std::collections::BTreeMap;

use super::*;
use crate::timemgmt::Horizon;

struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound
    }
}

/// What the test knows about a federate from the calls it made and the events it saw.
#[derive(Clone, Default)]
struct Seen {
    time: i64,
    constrained: bool,
    asynchronous: bool,
    suspended: bool,
    regulation_requested: bool,
    request: Option<(AdvanceKind, i64)>,
    /// Lowest timestamp that may still be received in timestamp order.
    promise: Option<Horizon>,
    /// Last timestamp received in timestamp order since the last flush.
    last_ordered: Option<i64>,
}

/// How often each exception and each kind of event was seen.
type Outcomes = BTreeMap<&'static str, usize>;

struct Soak {
    tm: Tm,
    random: Random,
    /// Whether the run plays with the Non-Regulated Grant switch.
    switching: bool,
    seen: BTreeMap<u32, Seen>,
    barrier: Option<i64>,
    /// A save without timestamp waits for the constrained federates.
    hold: bool,
    /// Last GALT seen for each federate since a federate last became regulating.
    galts: BTreeMap<u32, i64>,
    handles: Vec<(u32, MessageRetractionHandle)>,
    payload: u32,
    /// Serialized state before the current step.
    before: Vec<u8>,
    outcomes: Outcomes,
}

const FEDERATES: u32 = 5;

fn value(time: LogicalTime) -> i64 {
    time.as_i64().unwrap()
}

impl Soak {
    fn new(seed: u64, non_regulated_grant: bool) -> Self {
        Soak {
            tm: federation_with(TimeKind::Integer64, non_regulated_grant, FEDERATES),
            random: Random(seed),
            switching: non_regulated_grant,
            seen: (1..=FEDERATES).map(|n| (n, Seen::default())).collect(),
            barrier: None,
            hold: false,
            galts: BTreeMap::new(),
            handles: Vec::new(),
            payload: 0,
            before: Vec::new(),
            outcomes: Outcomes::new(),
        }
    }

    fn count(&mut self, outcome: &'static str) {
        *self.outcomes.entry(outcome).or_default() += 1;
    }

    /// An exception is fine when it leaves no trace; an internal error is not.
    fn accepted<T>(&mut self, result: RtiResult<T>) -> bool {
        match result {
            Ok(_) => true,
            Err(error) => {
                assert_ne!(error.kind, ExceptionKind::RTIinternalError, "{error}");
                assert!(postcard::to_stdvec(&self.tm).unwrap() == self.before, "partial effect of {error}");
                self.count(error.kind.name());
                false
            }
        }
    }

    fn promise(seen: &mut Seen, at_least: Horizon) {
        seen.promise = Some(seen.promise.map_or(at_least, |promise| promise.max(at_least)));
    }

    fn check(&mut self) {
        let (barrier, hold) = (self.barrier, self.hold);
        let mut implicit = BTreeMap::new();
        for event in self.tm.drain_events() {
            match event {
                TimeEvent::Deliver(delivery) => {
                    let seen = self.seen.get_mut(&delivery.receiver.0).unwrap();
                    assert!(!seen.suspended, "{delivery:?}");
                    let advancing = seen.request.is_some() || seen.regulation_requested;
                    if delivery.received_order == Order::Timestamp {
                        let timestamp = value(delivery.timestamp.unwrap());
                        assert!(seen.constrained && advancing, "{delivery:?}");
                        // A save without timestamp holds the advance, not the implicit one of 8.2.
                        assert!(!hold || seen.regulation_requested, "{delivery:?}");
                        assert_eq!(delivery.sent_order, Order::Timestamp);
                        assert!(delivery.retraction.is_some());
                        assert!(Horizon::At(t(timestamp)) >= seen.promise.unwrap(), "{delivery:?}");
                        if !matches!(seen.request, Some((AdvanceKind::FlushQueueRequest, _))) {
                            assert!(seen.last_ordered.is_none_or(|last| timestamp >= last), "{delivery:?}");
                            assert!(barrier.is_none_or(|barrier| timestamp <= barrier), "{delivery:?}");
                            seen.last_ordered = Some(timestamp);
                        }
                        if seen.regulation_requested {
                            implicit.insert(delivery.receiver.0, timestamp);
                        }
                        let implicit = seen.regulation_requested;
                        self.count(if implicit { "message TSO>TSO, 8.2" } else { "message TSO>TSO" });
                    } else {
                        assert!(!seen.constrained || seen.asynchronous || advancing, "{delivery:?}");
                        let timestamp_order = delivery.sent_order == Order::Timestamp;
                        assert_eq!(delivery.retraction.is_some(), timestamp_order);
                        self.count(if timestamp_order { "message TSO>RO" } else { "message RO>RO" });
                    }
                }
                TimeEvent::TimeRegulationEnabled { federate, time } => {
                    let seen = self.seen.get_mut(&federate.0).unwrap();
                    assert!(!seen.suspended && seen.regulation_requested && value(time) >= seen.time);
                    // A new regulating federate is the one thing that may lower GALT.
                    self.galts.clear();
                    let moved = value(time) > seen.time;
                    // Table 1 for the implicit Time Advance Request Available: nothing it delivered
                    // lies beyond the time it is granted at.
                    assert!(seen.last_ordered.is_none_or(|last| value(time) >= last), "federate {federate}");
                    seen.regulation_requested = false;
                    seen.time = value(time);
                    if seen.constrained {
                        assert!(barrier.is_none_or(|barrier| value(time) <= barrier));
                        Self::promise(seen, Horizon::At(time));
                    }
                    self.count(if moved {
                        "Time Regulation Enabled, later"
                    } else {
                        "Time Regulation Enabled"
                    });
                }
                TimeEvent::TimeConstrainedEnabled { federate, time } => {
                    let seen = self.seen.get_mut(&federate.0).unwrap();
                    assert!(!seen.suspended && !seen.constrained && value(time) == seen.time);
                    seen.constrained = true;
                    seen.promise = Some(Horizon::At(time));
                    seen.last_ordered = None;
                    self.count("Time Constrained Enabled");
                }
                TimeEvent::TimeAdvanceGrant { federate, time } => {
                    let seen = self.seen.get_mut(&federate.0).unwrap();
                    let (kind, requested) = seen.request.take().expect("a grant answers a request");
                    assert!(!seen.suspended);
                    assert_ne!(kind, AdvanceKind::FlushQueueRequest);
                    if kind.is_next_message() {
                        assert!(seen.time <= value(time) && value(time) <= requested);
                    } else {
                        assert_eq!(value(time), requested);
                    }
                    let early = value(time) < requested;
                    seen.time = value(time);
                    assert!(!(hold && seen.constrained), "granted during the hold of a save");
                    if seen.constrained {
                        let promised =
                            if kind.is_strict() { Horizon::after(time) } else { Horizon::At(time) };
                        Self::promise(seen, promised);
                        // Not past a scheduled save: strictly before it for the services whose grant
                        // closes the granted time.
                        assert!(barrier.is_none_or(|barrier| promised <= Horizon::At(t(barrier))));
                    }
                    self.count(if early { "Time Advance Grant, to a message" } else { "Time Advance Grant" });
                }
                TimeEvent::FlushQueueGrant { federate, time, optimistic_time } => {
                    let seen = self.seen.get_mut(&federate.0).unwrap();
                    let (kind, requested) = seen.request.take().expect("a grant answers a request");
                    assert!(!seen.suspended);
                    assert_eq!(kind, AdvanceKind::FlushQueueRequest);
                    assert!(seen.time <= value(time) && time <= optimistic_time);
                    assert!(value(optimistic_time) <= requested);
                    seen.time = value(time);
                    seen.last_ordered = None;
                    assert!(!(hold && seen.constrained), "granted during the hold of a save");
                    if seen.constrained {
                        assert!(barrier.is_none_or(|barrier| value(time) <= barrier));
                        Self::promise(seen, Horizon::At(time));
                    }
                    self.count(if time < optimistic_time {
                        "Flush Queue Grant, capped"
                    } else {
                        "Flush Queue Grant"
                    });
                }
                TimeEvent::RequestRetraction { federate, .. } => {
                    assert!(self.seen.contains_key(&federate.0));
                    self.count("Request Retraction");
                }
            }
        }
        // Delivered by an implicit Time Advance Request Available that a scheduled save holds back.
        for n in implicit.keys() {
            if self.seen[n].regulation_requested {
                assert!(barrier.is_some(), "federate {n}");
                self.count("message TSO>TSO, 8.2, held by the save");
            }
        }
        let (mut held, mut waiting) = (0, 0);
        for (n, seen) in &self.seen {
            let status = self.tm.status(f(*n)).unwrap();
            assert_eq!(status.logical_time, t(seen.time));
            assert_eq!(status.constrained, seen.constrained);
            assert_eq!(status.advancing.map(|(kind, time)| (kind, value(time))), seen.request);
            assert_eq!(self.tm.is_time_advancing(f(*n)), seen.request.is_some());
            if !seen.constrained {
                assert_eq!(status.timestamp_order_queue, 0);
            }
            if !seen.suspended && (!seen.constrained || seen.asynchronous || seen.request.is_some()) {
                assert_eq!(status.receive_order_queue, 0);
            }
            if let (true, Some(galt), Some(promise)) = (seen.constrained, status.galt, seen.promise) {
                assert!(Horizon::At(galt) >= promise || galt == t(i64::MAX), "federate {n}");
            }
            match status.galt.map(value) {
                Some(galt) => {
                    let before = self.galts.insert(*n, galt);
                    assert!(before.is_none_or(|before| galt >= before), "GALT of {n}: {before:?} to {galt}");
                }
                None => {
                    self.galts.remove(n);
                }
            }
            if seen.constrained && seen.request.is_some() && !seen.suspended && barrier.is_some() {
                held += usize::from(self.tm.save_ready(f(*n)));
            }
            waiting += usize::from(hold && seen.constrained && seen.request.is_some() && !seen.suspended);
        }
        *self.outcomes.entry("held for a scheduled save").or_default() += held;
        *self.outcomes.entry("held for a save without timestamp").or_default() += waiting;
    }

    fn step(&mut self) {
        self.before = postcard::to_stdvec(&self.tm).unwrap();
        let n = 1 + self.random.below(FEDERATES as u64) as u32;
        let now = self.seen[&n].time;
        match self.random.below(27) {
            0 | 1 => {
                let lookahead = i(self.random.below(4) as i64);
                let result = self.tm.enable_time_regulation(f(n), lookahead);
                if self.accepted(result) {
                    self.seen.get_mut(&n).unwrap().regulation_requested = true;
                }
            }
            2 => {
                if self.random.below(3) == 0 {
                    let result = self.tm.disable_time_regulation(f(n));
                    self.accepted(result);
                }
            }
            3 | 4 => {
                let result = self.tm.enable_time_constrained(f(n));
                self.accepted(result);
            }
            5 => {
                if self.random.below(3) == 0 {
                    let result = self.tm.disable_time_constrained(f(n));
                    if self.accepted(result) {
                        let seen = self.seen.get_mut(&n).unwrap();
                        seen.constrained = false;
                        seen.promise = None;
                    }
                }
            }
            6..=12 => {
                let kind = KINDS[self.random.below(5) as usize];
                let time = now + self.random.below(6) as i64;
                let result = self.tm.request_advance(f(n), kind, t(time));
                if let Err(error) = &result {
                    assert_ne!(error.kind, ExceptionKind::LogicalTimeAlreadyPassed);
                }
                if self.accepted(result) {
                    self.seen.get_mut(&n).unwrap().request = Some((kind, time));
                }
            }
            13..=18 => self.send(n, now),
            19 => {
                if !self.handles.is_empty() {
                    let index = self.random.below(self.handles.len() as u64) as usize;
                    let (sender, handle) = self.handles[index];
                    let result = self.tm.retract(f(sender), handle);
                    if self.accepted(result) {
                        self.handles.swap_remove(index);
                        self.count("Retract");
                    }
                }
            }
            20 => {
                let seen = self.seen.get_mut(&n).unwrap();
                let result = if seen.asynchronous {
                    self.tm.disable_asynchronous_delivery(f(n))
                } else {
                    self.tm.enable_asynchronous_delivery(f(n))
                };
                result.unwrap();
                seen.asynchronous = !seen.asynchronous;
            }
            21 => {
                let lookahead = i(self.random.below(4) as i64);
                let result = self.tm.modify_lookahead(f(n), lookahead);
                self.accepted(result);
            }
            22 => {
                if self.random.below(4) == 0 {
                    self.tm.remove_federate(f(n)).unwrap();
                    self.tm.add_federate(f(n)).unwrap();
                    self.seen.insert(n, Seen::default());
                    self.galts.remove(&n);
                    self.handles.retain(|(sender, _)| *sender != n);
                }
            }
            23 => {
                // Federate save begins or ends at a federate. A constrained federate instructed for the
                // scheduled save has received everything up to it, and never anything more (4.19).
                let ready = (1..=FEDERATES).find(|m| {
                    let seen = &self.seen[m];
                    !seen.suspended && seen.constrained && self.tm.save_ready(f(*m))
                });
                match (self.barrier, ready) {
                    (Some(barrier), Some(m)) if self.random.below(2) == 0 => {
                        self.tm.close_through(f(m), t(barrier));
                        let seen = self.seen.get_mut(&m).unwrap();
                        Self::promise(seen, Horizon::after(t(barrier)));
                        seen.suspended = true;
                        self.tm.set_suspended(f(m), true).unwrap();
                        self.count("instructed at the save time");
                    }
                    _ => {
                        let seen = self.seen.get_mut(&n).unwrap();
                        if seen.suspended || self.random.below(3) == 0 {
                            seen.suspended = !seen.suspended;
                            self.tm.set_suspended(f(n), seen.suspended).unwrap();
                        }
                    }
                }
            }
            24 => {
                // A save is scheduled ahead of everybody, or the scheduled one is over.
                self.barrier = match self.barrier {
                    Some(_) => None,
                    None => {
                        let ahead = self.seen.values().map(|seen| seen.time).max().unwrap();
                        Some(ahead + 1 + self.random.below(5) as i64)
                    }
                };
                self.tm.set_save_barrier(self.barrier.map(t));
            }
            25 => {
                if self.switching && self.random.below(2) == 0 {
                    let enabled = self.tm.non_regulated_grant();
                    self.tm.set_non_regulated_grant(!enabled);
                } else if self.hold || self.random.below(4) == 0 {
                    // A save without timestamp waits for the constrained federates, or is under way.
                    self.hold = !self.hold;
                    self.tm.set_advance_hold(self.hold);
                }
            }
            _ => {
                self.payload += 1;
                let sent = self.tm.send(f(n), None, Order::Timestamp).unwrap();
                assert_eq!(sent.order, Order::Receive);
                for receiver in (1..=FEDERATES).filter(|receiver| *receiver != n) {
                    assert_eq!(self.tm.submit(f(receiver), self.payload, &sent), Some(Order::Receive));
                }
            }
        }
        self.check();
    }

    /// Sends a message with the lowest timestamp the federate may use, or a bit later, to all others.
    fn send(&mut self, n: u32, now: i64) {
        let lowest =
            (now..now + 20).find(|time| self.tm.check_send(f(n), Some(t(*time)), Order::Timestamp).is_ok());
        let Some(lowest) = lowest else { return };
        if lowest > now && self.tm.is_time_regulating(f(n)) {
            let result = self.tm.send(f(n), Some(t(lowest - 1)), Order::Timestamp);
            assert!(!self.accepted(result), "{} is below the lowest timestamp of federate {n}", lowest - 1);
        }
        let timestamp = lowest + self.random.below(4) as i64;
        let sent = self.tm.send(f(n), Some(t(timestamp)), Order::Timestamp).unwrap();
        self.payload += 1;
        for receiver in (1..=FEDERATES).filter(|receiver| *receiver != n) {
            let received = self.tm.submit(f(receiver), self.payload, &sent).unwrap();
            // Never too late for a constrained receiver: it is queued in timestamp order.
            let expected = if sent.order == Order::Timestamp && self.seen[&receiver].constrained {
                Order::Timestamp
            } else {
                Order::Receive
            };
            assert_eq!(received, expected, "federate {n} sends {timestamp} to {receiver}");
        }
        if let Some(handle) = sent.retraction {
            self.handles.push((n, handle));
        }
    }

    /// Saves are over, the switch is enabled, and everybody asks for the same far time until everybody
    /// is there.
    fn finish(&mut self) {
        self.barrier = None;
        self.tm.set_save_barrier(None);
        self.hold = false;
        self.tm.set_advance_hold(false);
        self.tm.set_non_regulated_grant(true);
        for n in 1..=FEDERATES {
            self.seen.get_mut(&n).unwrap().suspended = false;
            self.tm.set_suspended(f(n), false).unwrap();
        }
        self.check();
        let end = self.seen.values().map(|seen| seen.time).max().unwrap() + 100;
        for _ in 0..20 {
            for n in 1..=FEDERATES {
                if self.seen[&n].request.is_none() && self.tm.time_advance_request(f(n), t(end)).is_ok() {
                    self.seen.get_mut(&n).unwrap().request = Some((AdvanceKind::TimeAdvanceRequest, end));
                }
                self.check();
            }
        }
        for (n, seen) in &self.seen {
            assert_eq!((seen.time, seen.request), (end, None), "federate {n} is stuck");
        }
    }

    fn snapshot(&mut self) {
        let bytes = postcard::to_stdvec(&self.tm).unwrap();
        self.tm = postcard::from_bytes(&bytes).unwrap();
    }
}

fn run(seeds: std::ops::RangeInclusive<u64>, non_regulated_grant: bool) -> Outcomes {
    let mut outcomes = Outcomes::new();
    for seed in seeds {
        let mut soak = Soak::new(seed, non_regulated_grant);
        for step in 0..4000 {
            soak.step();
            if step % 50 == 49 {
                soak.snapshot();
            }
        }
        soak.finish();
        for (outcome, count) in soak.outcomes {
            *outcomes.entry(outcome).or_default() += count;
        }
    }
    outcomes
}

/// The run is worth something only if it went through every interesting path.
#[track_caller]
fn assert_reached(outcomes: &Outcomes, expected: &[&str]) {
    for outcome in expected {
        assert!(outcomes.get(outcome).is_some_and(|count| *count >= 5), "{outcome}: {outcomes:#?}");
    }
}

const EVERYWHERE: [&str; 24] = [
    "message TSO>TSO",
    "message TSO>TSO, 8.2",
    "RequestForTimeRegulationPending",
    "message TSO>RO",
    "message RO>RO",
    "Time Regulation Enabled",
    "Time Regulation Enabled, later",
    "Time Constrained Enabled",
    "Time Advance Grant",
    "Time Advance Grant, to a message",
    "Flush Queue Grant",
    "Flush Queue Grant, capped",
    "Request Retraction",
    "Retract",
    "held for a scheduled save",
    "held for a save without timestamp",
    "TimeRegulationAlreadyEnabled",
    "TimeRegulationIsNotEnabled",
    "TimeConstrainedAlreadyEnabled",
    "TimeConstrainedIsNotEnabled",
    "RequestForTimeConstrainedPending",
    "InTimeAdvancingState",
    "InvalidLogicalTime",
    "MessageCanNoLongerBeRetracted",
];

#[test]
fn random_federates_never_break_the_guarantees() {
    // The Non-Regulated Grant switch starts enabled and is switched now and then.
    assert_reached(&run(1..=10, true), &EVERYWHERE);
}

#[test]
fn random_federates_with_the_non_regulated_grant_switch_disabled() {
    assert_reached(&run(100..=105, false), &EVERYWHERE);
}
