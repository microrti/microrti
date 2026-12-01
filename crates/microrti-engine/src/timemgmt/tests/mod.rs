//! Unit tests of the time management component: a small harness, then one file for the services, one
//! for the classic scenarios, one for the messages that wait for their timestamp to be final and one
//! randomized run that checks the guarantees of clause 8.

mod held;
mod scenarios;
mod services;
mod soak;

use std::fmt::Debug;

use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiResult, TimeKind};

use super::{AdvanceKind, Order, RemovedFederate, Retraction, SentMessage, TimeEvent, TimeManager};
use crate::handles::{FederateHandle, MessageRetractionHandle};

/// The standalone scheduler tests use opaque numbered messages and accept every delivery.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct Tm(TimeManager<u32>);

impl std::ops::Deref for Tm {
    type Target = TimeManager<u32>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Tm {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

macro_rules! accepting {
    ($($method:ident($($arg:ident: $ty:ty),*) $(-> $out:ty)?;)*) => {
        impl Tm {
            $(fn $method(&mut self, $($arg: $ty),*) $(-> $out)? {
                self.0.$method($($arg,)* &mut ())
            })*
        }
    };
}
accepting! {
    set_non_regulated_grant(enabled: bool);
    remove_federate(federate: FederateHandle) -> Option<RemovedFederate<u32>>;
    enable_time_regulation(federate: FederateHandle, lookahead: LogicalTimeInterval) -> RtiResult<()>;
    enable_time_constrained(federate: FederateHandle) -> RtiResult<()>;
    request_advance(federate: FederateHandle, kind: AdvanceKind, time: LogicalTime) -> RtiResult<()>;
    enable_asynchronous_delivery(federate: FederateHandle) -> RtiResult<()>;
    disable_asynchronous_delivery(federate: FederateHandle) -> RtiResult<()>;
    modify_lookahead(federate: FederateHandle, lookahead: LogicalTimeInterval) -> RtiResult<()>;
    send(sender: FederateHandle, timestamp: Option<LogicalTime>, preferred: Order) -> RtiResult<SentMessage>;
    submit(receiver: FederateHandle, payload: u32, sent: &SentMessage) -> Option<Order>;
    drain_events() -> Vec<TimeEvent<u32>>;
    set_save_barrier(barrier: Option<LogicalTime>);
    set_advance_hold(hold: bool);
    set_suspended(federate: FederateHandle, suspended: bool) -> RtiResult<()>;
}

impl Tm {
    fn disable_time_regulation(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.0.disable_time_regulation(federate, &mut ())?;
        self.0.settle(&mut ());
        Ok(())
    }

    fn disable_time_constrained(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.0.disable_time_constrained(federate, &mut ())?;
        self.0.settle(&mut ());
        Ok(())
    }

    fn retract(
        &mut self,
        federate: FederateHandle,
        handle: MessageRetractionHandle,
    ) -> RtiResult<Retraction<u32>> {
        let result = self.0.retract(federate, handle, &mut ())?;
        self.0.settle(&mut ());
        Ok(result)
    }
}

macro_rules! advances {
    ($($method:ident: $kind:ident),*) => {
        impl Tm {
            $(fn $method(&mut self, federate: FederateHandle, time: LogicalTime) -> RtiResult<()> {
                self.request_advance(federate, AdvanceKind::$kind, time)
            })*
        }
    };
}
advances! {
    time_advance_request: TimeAdvanceRequest,
    time_advance_request_available: TimeAdvanceRequestAvailable,
    next_message_request: NextMessageRequest,
    next_message_request_available: NextMessageRequestAvailable,
    flush_queue_request: FlushQueueRequest
}

const KINDS: [AdvanceKind; 5] = [
    AdvanceKind::TimeAdvanceRequest,
    AdvanceKind::TimeAdvanceRequestAvailable,
    AdvanceKind::NextMessageRequest,
    AdvanceKind::NextMessageRequestAvailable,
    AdvanceKind::FlushQueueRequest,
];

fn f(n: u32) -> FederateHandle {
    FederateHandle(n)
}

fn t(value: i64) -> LogicalTime {
    LogicalTime::Integer64(value)
}

fn i(value: i64) -> LogicalTimeInterval {
    LogicalTimeInterval::Integer64(value)
}

fn ft(value: f64) -> LogicalTime {
    LogicalTime::Float64(value)
}

fn fi(value: f64) -> LogicalTimeInterval {
    LogicalTimeInterval::Float64(value)
}

/// Integer time, Non-Regulated Grant enabled, federates 1 to `n` joined.
fn federation(n: u32) -> Tm {
    federation_with(TimeKind::Integer64, true, n)
}

fn federation_with(kind: TimeKind, non_regulated_grant: bool, n: u32) -> Tm {
    let mut tm = Tm(TimeManager::new(kind, non_regulated_grant));
    for handle in 1..=n {
        tm.add_federate(f(handle)).unwrap();
    }
    tm
}

/// Federates 1 to `n`, all regulating with this lookahead and constrained, at time 0, events drained.
fn peers(n: u32, lookahead: i64) -> Tm {
    let mut tm = federation(n);
    for handle in 1..=n {
        regulating(&mut tm, handle, lookahead);
        constrained(&mut tm, handle);
    }
    assert_eq!(tm.drain_events().len(), 2 * n as usize);
    tm
}

fn regulating(tm: &mut Tm, n: u32, lookahead: i64) {
    tm.enable_time_regulation(f(n), i(lookahead)).unwrap();
}

fn constrained(tm: &mut Tm, n: u32) {
    tm.enable_time_constrained(f(n)).unwrap();
}

fn exception<T: Debug>(result: RtiResult<T>) -> ExceptionKind {
    result.unwrap_err().kind
}

fn order_name(order: Order) -> &'static str {
    match order {
        Order::Receive => "RO",
        Order::Timestamp => "TSO",
    }
}

/// One event as a short line: `2 msg 7 @5 TSO>RO` (receiver, payload, timestamp, sent > received order),
/// `2 msg 7 RO` (no timestamp), `1 regulating @0`, `1 constrained @0`, `1 grant @5`,
/// `1 flush @5 olt 7`, `3 retract`.
fn show(event: &TimeEvent<u32>) -> String {
    match event {
        TimeEvent::Deliver(d) => match d.timestamp {
            Some(time) => format!(
                "{} msg {} @{time} {}>{}",
                d.receiver,
                d.payload,
                order_name(d.sent_order),
                order_name(d.received_order)
            ),
            None => format!("{} msg {} {}", d.receiver, d.payload, order_name(d.received_order)),
        },
        TimeEvent::TimeRegulationEnabled { federate, time } => format!("{federate} regulating @{time}"),
        TimeEvent::TimeConstrainedEnabled { federate, time } => format!("{federate} constrained @{time}"),
        TimeEvent::TimeAdvanceGrant { federate, time } => format!("{federate} grant @{time}"),
        TimeEvent::FlushQueueGrant { federate, time, optimistic_time } => {
            format!("{federate} flush @{time} olt {optimistic_time}")
        }
        TimeEvent::RequestRetraction { federate, .. } => format!("{federate} retract"),
    }
}

/// Drains the events as lines.
fn ev(tm: &mut Tm) -> Vec<String> {
    tm.drain_events().iter().map(show).collect()
}

/// Nothing happened.
#[track_caller]
fn quiet(tm: &mut Tm) {
    assert_eq!(ev(tm), Vec::<String>::new());
}

/// Federate `from` sends a message that the federates `to` receive.
fn post(
    tm: &mut Tm,
    from: u32,
    to: &[u32],
    payload: u32,
    timestamp: Option<LogicalTime>,
    preferred: Order,
) -> Option<MessageRetractionHandle> {
    let sent = tm.send(f(from), timestamp, preferred).unwrap();
    for receiver in to {
        tm.submit(f(*receiver), payload, &sent).unwrap();
    }
    sent.retraction
}

/// A timestamp-order message; returns its retraction handle.
#[track_caller]
fn tso(tm: &mut Tm, from: u32, to: &[u32], payload: u32, timestamp: i64) -> MessageRetractionHandle {
    post(tm, from, to, payload, Some(t(timestamp)), Order::Timestamp).expect("sent in timestamp order")
}

/// A receive-order message without timestamp.
fn ro(tm: &mut Tm, from: u32, to: &[u32], payload: u32) {
    assert!(post(tm, from, to, payload, None, Order::Receive).is_none());
}

/// May federate `n` send a timestamp-order message with this timestamp right now?
#[track_caller]
fn may_send(tm: &Tm, n: u32, timestamp: i64) -> bool {
    match tm.check_send(f(n), Some(t(timestamp)), Order::Timestamp) {
        Ok(Order::Timestamp) => true,
        Ok(Order::Receive) => panic!("federate {n} is not regulating"),
        Err(error) => {
            assert_eq!(error.kind, ExceptionKind::InvalidLogicalTime);
            false
        }
    }
}

fn galt(tm: &Tm, n: u32) -> Option<LogicalTime> {
    tm.query_galt(f(n)).unwrap()
}

fn lits(tm: &Tm, n: u32) -> Option<LogicalTime> {
    tm.query_lits(f(n)).unwrap()
}

fn time_of(tm: &Tm, n: u32) -> LogicalTime {
    tm.query_logical_time(f(n)).unwrap()
}

/// Federate 1 is constrained at 0 with a request to enable time regulation that cannot be honoured:
/// federate 2 is constrained and was granted to 10, so federate 1 would have to advance, but nobody
/// else is regulating and the Non-Regulated Grant switch is disabled (8.1.6).
fn pending_regulation() -> Tm {
    let mut tm = federation(2);
    constrained(&mut tm, 2);
    tm.time_advance_request(f(2), t(10)).unwrap();
    tm.set_non_regulated_grant(false);
    constrained(&mut tm, 1);
    tm.enable_time_regulation(f(1), i(0)).unwrap();
    assert_eq!(ev(&mut tm), ["2 constrained @0", "2 grant @10", "1 constrained @0"]);
    assert!(tm.status(f(1)).unwrap().regulation_pending);
    tm
}
