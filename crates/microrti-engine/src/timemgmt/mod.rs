//! Time management (clause 8) as a self-contained component: logical time of every federate, time
//! regulation and time constrained state, lookahead, GALT and LITS, the timestamp-order and receive-order
//! message queues, time advance requests and grants, message retraction.
//!
//! The component knows nothing about objects, interactions or connections: messages are opaque payloads
//! of a type `M`. One [`TimeManager`] holds the temporal state (Figure 17) of all joined federates of one
//! federation execution. Its operations for 8.2 to 8.22 and `submit` produce [`TimeEvent`]s.
//! Operations that can deliver take [`TimeHooks`] as a runtime argument, never part of a snapshot.
//!
//! # Messages and other callbacks
//!
//! A message (clause 3, 8.1.3, 12.10) is an attribute update, an interaction, a directed interaction or
//! the deletion of an object instance. Exactly four callbacks carry messages and pass through this
//! component: Reflect Attribute Values † (6.11), Receive Interaction † (6.13), Receive Directed
//! Interaction † (6.15) and Remove Object Instance † (6.17). Every other callback (discovery, ownership,
//! synchronization points, save and restore, advisories, MOM, and the time management callbacks of this
//! clause) is not a message: the federation hands it to the federate at once, in any temporal state.
//!
//! # API (crate internal)
//!
//! ```text
//! TimeManager::new(kind, non_regulated_grant)        set_non_regulated_grant(bool)
//! add_federate(f) -> RtiResult<()>                   remove_federate(f) -> Option<RemovedFederate<M>>
//! enable_time_regulation(f, lookahead)      8.2      disable_time_regulation(f)               8.4
//! enable_time_constrained(f)                8.5      disable_time_constrained(f)              8.7
//! request_advance(f, AdvanceKind, t)        8.8-8.12
//! enable_asynchronous_delivery(f)           8.15     disable_asynchronous_delivery(f)         8.16
//! query_galt(f) -> Option<LogicalTime>      8.17     query_logical_time(f) -> LogicalTime     8.18
//! query_lits(f) -> Option<LogicalTime>      8.19     modify_lookahead(f, lookahead)           8.20
//! query_lookahead(f) -> LogicalTimeInterval 8.21     retract(f, handle) -> Retraction<M>      8.22
//! check_send(f, timestamp, preferred) -> Order       send(f, timestamp, preferred) -> SentMessage
//! submit(receiver, payload, &SentMessage) -> Option<Order>
//! drain_events() -> Vec<TimeEvent<M>>
//! is_time_advancing(f)  logical_time(f)  is_time_regulating(f)  is_time_constrained(f)  status(f)
//! pending_advance(f)  has_received_through(f, t)  any_time_managed()
//! check_scheduled_time(f, t)  set_save_barrier(Option<t>)  save_ready(f)  set_advance_hold(bool)
//! close_through(f, t)  implicit_advance(f)  set_suspended(f, bool)
//! ```
//!
//! Services return `RtiResult` with the exceptions of their clause, checked in the precedence of the
//! exception list (the last one listed first). `NotConnected`, `FederateNotExecutionMember`,
//! `SaveInProgress` and `RestoreInProgress` are answered by `dispatch` before; a federate handle that was
//! never added is an `RTIinternalError` here. A service that fails changes nothing.
//!
//! Events: `Deliver` (a message, with timestamp if any, sent and received order type, retraction handle
//! if the message was sent in timestamp order), `TimeRegulationEnabled` (8.3), `TimeConstrainedEnabled`
//! (8.6), `TimeAdvanceGrant` (8.14), `FlushQueueGrant` (8.13, logical time and optimistic logical time),
//! `RequestRetraction` (8.23). They are produced in a deterministic order: after a state change the
//! waiting federates are served in ascending handle order; for one federate its receive-order messages
//! come first (oldest first), then its timestamp-order messages (smallest timestamp first), then the
//! grant.
//!
//! # Rules
//!
//! * Order types follow Table 2 and Table 3: a message is sent in timestamp order when its preferred
//!   order type is timestamp, its sender is time-regulating and a timestamp was supplied; it is received
//!   in timestamp order when it was sent so and the receiver is time-constrained. A retraction handle
//!   exists exactly for the messages sent in timestamp order.
//! * Time values are discrete (8.1.1, 12.4), so "greater than t" is "at least the next time after t".
//!   Every bound is kept as a [`Horizon`]: a lowest allowed time, or `Never`. The zero lookahead
//!   restriction of 8.1.5 and the two flavours of grant guarantee (up to and including, or below, the
//!   granted time) become one epsilon step. Additions saturate at the final time.
//! * Promise of a regulating federate: the lowest timestamp it can ever send again. Time Granted:
//!   logical time plus actual lookahead. Time Advance Request (Available) pending: requested time plus
//!   the lookahead it will have there. Next Message Request (Available) pending at a constrained
//!   federate: the same from the earliest of the requested time, its first queued message and the
//!   promises of the other regulating federates. The unfiltered queue head is conservative until
//!   eligible; dropping an eligible miss revises the promise before other grants. After a Flush Queue
//!   Grant: the earliest of the optimistic logical time, its first queued message and the promises of the
//!   others, since the next flush can lower the optimistic logical time that far, but never below
//!   logical time plus lookahead. The mutual dependency is solved exactly (greatest solution), which is
//!   what makes federates that all wait in Next Message Request advance together.
//! * GALT of a federate (8.1.6) is the lowest promise of the other regulating federates, undefined
//!   without any; LITS is the smaller of GALT and the first queued timestamp-order message. With an
//!   undefined GALT the Non-Regulated Grant switch decides: enabled, any advance is granted; disabled,
//!   nothing beyond the current logical time.
//! * Grants (Table 1, 8.8 to 8.14): a federate that is not constrained is granted to the requested time
//!   in the same call. A constrained one: Time Advance Request to tR when tR is below GALT, Time Advance
//!   Request Available when tR does not exceed GALT; before that it receives the queued messages up to
//!   tR as far as GALT makes them final. Next Message Request (Available) uses those two conditions
//!   to examine queued timestamps up to tR. It skips a timestamp with no accepted deliveries and
//!   grants at the first with a delivery, or at tR if no message is delivered. Flush Queue Request:
//!   evaluate all queued messages at the flush, then logical time = smallest of tR,
//!   GALT and the smallest delivered timestamp, optimistic logical time = the same without GALT.
//! * Receive-order messages are delivered at once unless the receiver is constrained, has asynchronous
//!   delivery disabled and is not in the Time Advancing state; then they wait for its next request.
//! * Late arrivals: time regulation is enabled at the smallest time from which the new regulator cannot
//!   send below what any constrained federate was promised (its logical time, one step later after Time
//!   Advance Request or Next Message Request, and every timestamp it already received in order); for a
//!   constrained federate that is an implicit Time Advance Request Available (8.2). That time is the one
//!   of the moment the request is honoured: a pending request is looked at again when a constrained
//!   federate stops being one or leaves, and may then be honoured at an earlier time. What a
//!   constrained federate was promised includes the time of a save it was instructed for (4.19, see
//!   below). Time constrained is enabled, at the unchanged logical time, once that time does not exceed
//!   GALT (8.6, E.8.6).
//! * Resign or loss: the federate stops constraining the others, which are re-evaluated; the messages
//!   it sent stay queued at their receivers and are delivered under the normal rules, so every logical
//!   time is a valid last known time position (4.1.6) and its logical time is reported.
//! * Equal timestamps: delivered in the order in which the copies were submitted, which is the order of
//!   the `send` calls and therefore the same at every receiver. The standard leaves this order open.
//!
//! # Decisions where the standard leaves room
//!
//! * GALT is computed as a true lower bound of what a federate can still receive. It therefore never
//!   decreases unless another federate becomes regulating, and it depends on the federate's own state
//!   where the others react to its messages (the factors listed in 8.1.6).
//! * After a Flush Queue Grant the federate may send from the optimistic logical time plus optimistic
//!   lookahead (Table 1), but the others are only promised what survives a later flush and a Modify
//!   Lookahead; otherwise a conservative federate could receive a message in its past.
//! * A request below the optimistic logical time of the last Flush Queue Grant (precondition e of 8.8
//!   to 8.12) is answered `InvalidLogicalTime`; `LogicalTimeAlreadyPassed` is kept for times before the
//!   logical time.
//! * Final time: additions saturate (8.1.1), so a federate with positive lookahead at the final time may
//!   still send with the final time as timestamp, and only Time Advance Request Available reaches the
//!   final time while such a federate regulates. A zero lookahead federate granted to the final time by
//!   Time Advance Request or Next Message Request can send nothing any more (`Horizon::Never`); Query
//!   GALT then reports the final time. A constrained federate granted to the final time that way was
//!   promised that nothing follows: a later message with the final timestamp is received in receive
//!   order (E.8.1.1).
//! * Non-Regulated Grant disabled and GALT undefined: every kind of request, and the implicit advance of
//!   Enable Time Regulation at a constrained federate, is granted up to the current logical time only.
//!   8.1.6 holds back the grant, not the messages: nothing can come below them any more, so Time
//!   Advance Request (Available) still delivers the messages up to the requested time, and Next Message
//!   Request (Available) the next message, as 8.8 to 8.11 and Table 1 require before a grant. This is
//!   also what happens when the last other time-regulating federate leaves while a request waits. The
//!   implicit advance of 8.2 is the exception, in that state as in every other: see the next point.
//! * The implicit Time Advance Request Available of Enable Time Regulation at a constrained federate
//!   (8.2, footnote 17 of 8.1.2) delivers receive-order messages while it waits and its timestamp-order
//!   messages together with Time Regulation Enabled †, its implicit grant, never before. Its time is not
//!   the federate's: the RTI takes the smallest time allowed when it honours the request (8.2), and while
//!   the request waits that time follows the floors of the other constrained federates, down as well as
//!   up. Table 1 (8.1.2) lets a Time Advance Request Available deliver messages up to its time only, and
//!   8.1.2 grants it at that time: a message delivered while the request waits could lie beyond the time
//!   finally given. With an undefined GALT and the Non-Regulated Grant switch disabled, an implicit
//!   advance beyond the current logical time therefore delivers no timestamp-order message, where an
//!   explicit Time Advance Request Available, whose time is fixed, delivers them and waits for its grant
//!   (`the_implicit_advance_of_enable_time_regulation_delivers_timestamp_order_messages_with_its_grant`
//!   in `tests/audit_c8.rs`). It matters only when a federate that has left regulation left messages
//!   behind. A save with timestamp that holds the implicit advance is the exception (see below).
//! * Messages that are final are delivered while Time Advance Request (Available) still waits for its
//!   grant. A message stamped GALT is not final: the federate GALT comes from can still send with that
//!   timestamp, and a message that goes behind the others of its timestamp would be delivered before
//!   them. It waits until GALT has passed it, or for the grant of a request that takes it (8.9). For
//!   the federates that were time-regulating before the first message of a timestamp was delivered,
//!   what a federate receives at that timestamp through Time Advance Request or Next Message Request
//!   then does not depend on the moment of its request. Exceptions: a federate that becomes
//!   time-regulating later is admitted where it cannot send below what the constrained federates have
//!   received (8.2), which can be that very timestamp; GALT never passes the final time (8.1.1), so
//!   messages with the final time do not wait; and the receive-order deletions of a resign directive
//!   (4.12) make a federate that has not received the updates of those instances yet drop them
//!   (6.11.3 c), so what it receives then depends on when the resignation arrives. The cost is
//!   latency: a message stamped with the logical time of its sender plus its lookahead reaches a
//!   receiver that waits for a grant only when GALT passes that timestamp, that is when every
//!   time-regulating federate that could still send with it has asked to advance beyond it or stopped
//!   being time-regulating (with one other time-regulating federate, at the next request of the
//!   sender). The condition of a grant of Time Advance Request (Available) does not depend on what was
//!   delivered, so this delays no grant. Receive-order messages are delivered during the implicit
//!   advance of 8.2.
//! * Request Retraction † goes only to federates with an accepted delivery. This is a precision
//!   policy; 8.23 requires that a retracted copy never be delivered, but permits spurious notices.
//!   A handle whose message has been passed or retracted answers `MessageCanNoLongerBeRetracted`;
//!   a handle of another federate, or
//!   of an earlier join with the same federate handle, `InvalidMessageRetractionHandle`.
//! * Disable Time Regulation and Disable Time Constrained do not cancel a pending enable request.
//! * A federate that becomes time-regulating while a save with timestamp runs, or after it: the standard
//!   does not address it (8.2, 8.3 and 4.19 to 4.26 are silent). A time-constrained federate is
//!   instructed to save at t only once it has received every timestamp-order message up to t that it
//!   will ever receive (4.19): for t, that is the confirmation a grant of Time Advance Request to t
//!   gives (8.1.2), and it has no end. `close_through` therefore raises its floor beyond t at the
//!   instruction, and 8.2 (the smallest time that keeps every constraint of timestamp-order delivery)
//!   starts every later time-regulating federate where it cannot send up to t, until the instructed
//!   federate's own grants carry its floor further. This holds after Federation Saved †, after a save
//!   that failed or was aborted, and after a restore of that save (a save of a version without this
//!   rule, snapshot format 7 or earlier, is not restored). A constrained federate whose implicit Time
//!   Advance Request Available (8.2) must therefore go beyond t is held by the save barrier. While it
//!   is held it receives the timestamp-order messages up to t that are final, as an explicit request
//!   held by the save does (8.2
//!   lets it receive them before Time Regulation Enabled †); each closes its timestamp in the floor of
//!   the federate, and the time of the implicit advance never goes below what that floor closes, so
//!   Table 1 holds although that time may still go down. Its pending request counts as the Time
//!   Advancing state of 4.19 and 4.20 (`implicit_advance`); this is a reading, since 8.2 says the case is
//!   not shown in Figure 17 and the standard says nothing more. So it is instructed once it has received
//!   everything up to t, and Time Regulation Enabled † follows the save (`tests/audit_c8.rs`, section
//!   "8.2 and 8.3 with 4.19"). One case has no way through: no federate is time-regulating, the
//!   Non-Regulated Grant switch is disabled, and a constrained federate asks to become time-regulating
//!   after another was instructed at t, with a lookahead that puts its start beyond its logical time. It
//!   has to start at t plus one step
//!   minus its lookahead (8.2 with 4.19); when that is beyond its logical time 8.1.6 does not grant it
//!   without a time-regulating federate, and as that grant is not beyond t it cannot be instructed
//!   either (4.19, Available form). The save waits for it. This is one of the degenerate states 8.1.6
//!   leaves to the federates to avoid or get out of, and safety comes first: a federate that becomes
//!   time-regulating (GALT is defined again), or that federate's Disable Time Constrained or resignation
//!   ends it; a host that changes the switch would too. Abort Federation Save ends the save, so that the
//!   others go on, but the request of that federate waits on until a federate is time-regulating
//!   (`a_save_that_waits_for_a_federate_held_back_by_8_1_6_ends_by_the_ways_out_of_that_state`). On
//!   0.4.0 it could start lower and send up to t to the instructed federate. A save at the final time
//!   cannot be closed: the time after it is `Horizon::Never`, `regulation_time` takes the final time, a
//!   federate with zero lookahead starts there and may send with the final timestamp, and the
//!   instructed federate receives that message in receive order, as after a grant at the final time
//!   (E.8.1.1).
//!
//! # Invariants
//!
//! * The logical time of a federate, the sum of its logical time and actual lookahead, and its promise
//!   never decrease while it stays regulating.
//! * For a constrained federate, GALT is never below its floor (the lowest timestamp it may still
//!   receive in order), so a message accepted by `send` is never older than what a receiver was granted.
//! * A federate that is not constrained has an empty timestamp-order queue; a federate that may receive
//!   receive-order messages has an empty receive-order queue once events are drained.
//! * `submit`, `retract` and disabling regulation/constrained can leave scheduler work pending.
//!   The engine settles after submitting a batch or after applying the service's object-side effects.
//! * All state is plain data (`BTreeMap`, `BTreeSet`, `VecDeque`), cloneable and serializable.
//!
//! # Complexity
//!
//! With F federates and Q queued messages at a receiver: `submit` is O(log Q) and never recomputes
//! GALT (a new message cannot change a promise). A change of a promise (request, grant, enable,
//! disable, resign) costs one O(F) pass that recomputes all promises and looks at the waiting
//! federates; GALT of a federate is then O(1). Grants to federates that are not regulating do not start
//! a new pass, so a regulator advancing in front of many constrained federates costs O(F) in total;
//! a cascade of k grants to regulating federates costs O(k F). Retraction is O(receivers x log Q).
//!
//! # Integration notes
//!
//! The component is embedded in the federation execution as `Federation::time.manager`
//! (`federation/time.rs`, `federation/delivery.rs`); this is what the engine does with it.
//!
//! * Create Federation Execution: `TimeManager::new(time kind, FDD switch nonRegulatedGrant)`. No
//!   service of the engine changes the switch afterwards (10.56 only reads it, the MOM attribute is
//!   static); `set_non_regulated_grant` is there for a host that would.
//! * Join: `add_federate`. Resign and lost federate: `remove_federate`; the result has the last logical
//!   time (HLAreportFederateLost when `was_regulating`) and the undelivered payloads.
//! * Handlers of `services/time.rs`: decode the arguments with the time kind of the federation
//!   execution and call the operation as the last fallible step (`request_advance` for 8.8 to 8.12);
//!   the queries return their value directly. A refused operation has changed nothing.
//! * Events are not drained by the handlers: a service is committed by `dispatch` when its handler has
//!   succeeded (`Federation::take_staged_deliveries`). The commit registers the retraction handles the
//!   service was given, takes the events the operation produced, submits the staged messages (with
//!   `take_events` after each `submit`, for what is delivered at once) and ends with `drain_events`,
//!   until nothing is left. Events reach the federates in that order: `Deliver` becomes the message
//!   callback (with or without the time arguments of 12.10, depending on `timestamp`), the others are
//!   the callbacks of 8.3, 8.6, 8.13, 8.14 and 8.23. The delivery and time-position hooks apply object
//!   knowledge changes in scheduler order, before another copy is checked for eligibility (6.17.4).
//! * The payload `M` of the engine is `QueuedCallback`: the callback as the sending service built it and,
//!   for a reflection or an interaction, the copy of the regions it was sent with (8.1.8, 9.1.7). What
//!   depends on the receiver at delivery (its subscriptions, its regions, its switches) is decided by
//!   [`TimeHooks::prepare_delivery`] when the scheduler would dequeue or deliver the candidate. A
//!   rejection produces no event and does not count for grants, floors or retraction receipts.
//! * The received order type is final only in the `Deliver` event (a queued timestamp-order copy becomes
//!   a receive-order one when its receiver disables time constrained): the order type, time and
//!   retraction arguments of the callback are filled from the event.
//! * Sending (6.10, 6.12, 6.14, 6.16, 9.12): `check_send` validates the timestamp after all other
//!   checks (`InvalidLogicalTime`) and tells the sent order type, per passel: `preferred = Timestamp`
//!   for the attributes (or the interaction class, or HLAprivilegeToDeleteObject) with that preferred
//!   order type. `plan_send` tells the retraction handle of the invocation without using it up, so that
//!   a service that fails afterwards leaves no trace; `register_send` records it at the commit. `send`
//!   is both in one call. Then `submit` once per receiver and passel; receive-order passels and
//!   everything the RTI sends itself are `SentMessage::receive_order`.
//! * Messages sent by a federate that later disables time regulation or resigns stay valid.
//! * Retract (8.22): `retract` returns the dequeued copies and the notified federates; the federation
//!   undoes a retracted deletion (reconstitution of the object instance).
//! * Order type services 8.24 to 8.26 never touch this component: they change the preferred order type
//!   held with the instance attribute, the class attribute default of the federate and the interaction
//!   class of the federate, which the federation reads to compute `preferred`.
//! * Disable Time Regulation and Disable Time Constrained have object management consequences
//!   (6.16.4 c, 6.17.4 c) that the federation applies before further scheduling.
//! * State of a federate for the other services: `is_time_advancing`, `is_time_regulating`,
//!   `is_time_constrained`, `logical_time`, `any_time_managed`; MOM attributes of HLAfederate: `status`.
//! * Federation save and restore: the save state machine of the engine (`coordination`) decides who
//!   is instructed and when, from `is_time_regulating`, `is_time_constrained`, `query_galt`,
//!   `pending_advance`, `check_send` and `has_received_through`; `Federation::align_time_with_save_state`
//!   makes this component wait for it at every commit. `check_scheduled_time` and `save_ready` state
//!   the same rules in one call each, for a host without that state machine.
//! * Save without timestamp (4.20): `set_advance_hold(true)` while constrained federates are left to
//!   instruct. One that requests an advance then stays in the Time Advancing state, is instructed, and
//!   is granted when the hold is lifted.
//! * Save with timestamp (4.19): `set_save_barrier(Some(t))` while federates are left to instruct. A
//!   constrained federate is instructed in the Time Advancing state, when it has received everything up
//!   to `t` and its grant is at `t` (Time Advance Request, Next Message Request) or beyond it;
//!   `set_save_barrier(None)` when everybody is instructed. A pending Enable Time Regulation of a
//!   constrained federate is the Time Advancing state of its implicit Time Advance Request Available,
//!   whose time `implicit_advance` tells. `close_through(f, t)` when Initiate Federate Save † with `t`
//!   goes to `f` (see the decisions above). A message that a `Deliver` event not taken yet hands to the
//!   federate has not been received: the save state machine also runs inside a service (a federate
//!   that resigns releases messages and is removed from the save in the same service), and the
//!   federate is instructed at the commit, behind the message.
//! * A federate that saves or restores is not suspended here: the engine keeps its callbacks, the
//!   grants and messages of this component included, in its hold layer (`federation/hold.rs`), in the
//!   order of delivery. `set_suspended` does the same inside this component, for a host without such a
//!   layer. The manager is serialized with the rest of the federation; restore replaces it by the
//!   deserialized value (undrained events are part of it).

mod federate;
mod manager;
#[cfg(test)]
mod tests;

use microrti_core::{LogicalTime, LogicalTimeInterval, TimeKind};
use serde::{Deserialize, Serialize};

pub(crate) use manager::TimeManager;

use crate::handles::{FederateHandle, MessageRetractionHandle};

/// Federation policy run at the dequeue boundary, in scheduler order. No policy is saved with queues.
pub(crate) trait TimeHooks<M> {
    /// Prepare or reject an eligible delivery before it counts for grants, floors or retraction (8.1.8).
    fn prepare_delivery(
        &mut self,
        delivery: Delivery<M>,
        queued: bool,
        receiver_time: LogicalTime,
    ) -> Option<Delivery<M>>;

    /// An advance has been granted (including the implicit advance of Enable Time Regulation).
    fn time_position_reached(&mut self, federate: FederateHandle, time: LogicalTime);

    /// Is the message queued behind the timestamp-order messages of the same timestamp, whenever they
    /// were sent? The order of equal timestamps is not specified (clause 3 "timestamp order", 8.1.4);
    /// the engine says yes for Remove Object Instance †, so that what was sent about the instance with
    /// the timestamp of its deletion (6.10.3 i) is still received (6.11.3 c).
    fn after_equal_timestamps(&self, _payload: &M) -> bool {
        false
    }
}

#[cfg(test)]
impl<M> TimeHooks<M> for () {
    fn prepare_delivery(&mut self, delivery: Delivery<M>, _: bool, _: LogicalTime) -> Option<Delivery<M>> {
        Some(delivery)
    }

    fn time_position_reached(&mut self, _: FederateHandle, _: LogicalTime) {}
}

/// Order type of a message (8.1.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum Order {
    /// Receive order (RO).
    Receive,
    /// Timestamp order (TSO).
    Timestamp,
}

impl From<Order> for microrti_proto::OrderType {
    fn from(order: Order) -> Self {
        match order {
            Order::Receive => microrti_proto::OrderType::Receive,
            Order::Timestamp => microrti_proto::OrderType::Timestamp,
        }
    }
}

impl From<microrti_proto::OrderType> for Order {
    fn from(order: microrti_proto::OrderType) -> Self {
        match order {
            microrti_proto::OrderType::Receive => Order::Receive,
            microrti_proto::OrderType::Timestamp => Order::Timestamp,
        }
    }
}

/// A lower bound on timestamps: nothing before the given time, or nothing at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Horizon {
    /// The given time and everything after it.
    At(LogicalTime),
    /// No time: the bound lies beyond the final time.
    Never,
}

impl Horizon {
    /// Everything strictly after `time`.
    pub(crate) fn after(time: LogicalTime) -> Self {
        if time.is_final() { Horizon::Never } else { Horizon::At(time.next_after()) }
    }

    /// The bound as a logical time, with the final time standing in for `Never`.
    pub(crate) fn time_or_final(self, kind: TimeKind) -> LogicalTime {
        match self {
            Horizon::At(time) => time,
            Horizon::Never => kind.final_time(),
        }
    }
}

/// The five services that request an advance of logical time (8.1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum AdvanceKind {
    /// Time Advance Request (8.8).
    TimeAdvanceRequest,
    /// Time Advance Request Available (8.9).
    TimeAdvanceRequestAvailable,
    /// Next Message Request (8.10).
    NextMessageRequest,
    /// Next Message Request Available (8.11).
    NextMessageRequestAvailable,
    /// Flush Queue Request (8.12).
    FlushQueueRequest,
}

impl AdvanceKind {
    /// Does the grant exclude further messages with the granted time itself (8.14)?
    pub(crate) fn is_strict(self) -> bool {
        matches!(self, AdvanceKind::TimeAdvanceRequest | AdvanceKind::NextMessageRequest)
    }

    /// Is the grant time decided by the next message (8.10, 8.11)?
    pub(crate) fn is_next_message(self) -> bool {
        matches!(self, AdvanceKind::NextMessageRequest | AdvanceKind::NextMessageRequestAvailable)
    }
}

/// What `send` decided about a message; passed to `submit` for every receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SentMessage {
    /// The sending federate; `None` for messages of the RTI itself.
    pub(crate) sender: Option<FederateHandle>,
    /// The timestamp supplied by the sender.
    pub(crate) timestamp: Option<LogicalTime>,
    /// Sent message order type (Table 2).
    pub(crate) order: Order,
    /// Retraction handle, present exactly when the message was sent in timestamp order.
    pub(crate) retraction: Option<MessageRetractionHandle>,
}

impl SentMessage {
    /// A message sent in receive order, with the timestamp it carries along if any.
    pub(crate) fn receive_order(sender: Option<FederateHandle>, timestamp: Option<LogicalTime>) -> Self {
        Self { sender, timestamp, order: Order::Receive, retraction: None }
    }
}

/// A message leaving the queues for its receiver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Delivery<M> {
    /// The federate that receives the message.
    pub(crate) receiver: FederateHandle,
    /// The message as given to `submit`.
    pub(crate) payload: M,
    /// Timestamp, when the sender supplied one. Without it the callback has no time arguments (12.10).
    pub(crate) timestamp: Option<LogicalTime>,
    /// Sent message order type.
    pub(crate) sent_order: Order,
    /// Received message order type (Table 3).
    pub(crate) received_order: Order,
    /// Retraction handle, when the message was sent in timestamp order.
    pub(crate) retraction: Option<MessageRetractionHandle>,
    /// The sending federate; `None` for messages of the RTI itself.
    pub(crate) sender: Option<FederateHandle>,
    /// Delivered in timestamp order by a Flush Queue Request, possibly ahead of the logical time of
    /// the receiver (6.17.4 c).
    pub(crate) flush: bool,
}

/// Something the federation has to pass on to a federate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum TimeEvent<M> {
    /// A message callback (6.11, 6.13, 6.15, 6.17).
    Deliver(Delivery<M>),
    /// Time Regulation Enabled † (8.3).
    TimeRegulationEnabled {
        /// The federate that is now time-regulating.
        federate: FederateHandle,
        /// Its logical time.
        time: LogicalTime,
    },
    /// Time Constrained Enabled † (8.6).
    TimeConstrainedEnabled {
        /// The federate that is now time-constrained.
        federate: FederateHandle,
        /// Its logical time.
        time: LogicalTime,
    },
    /// Time Advance Grant † (8.14).
    TimeAdvanceGrant {
        /// The federate that leaves the Time Advancing state.
        federate: FederateHandle,
        /// Its new logical time.
        time: LogicalTime,
    },
    /// Flush Queue Grant † (8.13).
    FlushQueueGrant {
        /// The federate that leaves the Time Advancing state.
        federate: FederateHandle,
        /// Its new logical time.
        time: LogicalTime,
        /// Optimistic logical time.
        optimistic_time: LogicalTime,
    },
    /// Request Retraction † (8.23).
    RequestRetraction {
        /// A federate that received the retracted message.
        federate: FederateHandle,
        /// The retraction handle it got with the message.
        retraction: MessageRetractionHandle,
    },
}

/// Result of a successful Retract (8.22).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Retraction<M> {
    /// The retraction handle.
    pub(crate) handle: MessageRetractionHandle,
    /// Timestamp of the retracted message.
    pub(crate) timestamp: LogicalTime,
    /// Copies that were still queued, with their receiver; they will never be delivered.
    pub(crate) dequeued: Vec<(FederateHandle, M)>,
    /// Federates that had received the message and got a Request Retraction † event.
    pub(crate) notified: Vec<FederateHandle>,
}

/// What is left of a federate that resigned or was lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemovedFederate<M> {
    /// Its logical time: the last known time position of 4.1.6.
    pub(crate) logical_time: LogicalTime,
    /// It was time-regulating.
    pub(crate) was_regulating: bool,
    /// It was time-constrained.
    pub(crate) was_constrained: bool,
    /// It was in the Time Advancing state.
    pub(crate) was_time_advancing: bool,
    /// Messages that were queued for it, receive-order ones first.
    pub(crate) undelivered: Vec<M>,
}

/// Snapshot of the temporal state of a federate (Figure 17 and the MOM attributes of HLAfederate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TimeStatus {
    /// Logical time.
    pub(crate) logical_time: LogicalTime,
    /// Time-regulating.
    pub(crate) regulating: bool,
    /// Enable Time Regulation not honoured yet.
    pub(crate) regulation_pending: bool,
    /// Time-constrained.
    pub(crate) constrained: bool,
    /// Enable Time Constrained not honoured yet.
    pub(crate) constrained_pending: bool,
    /// The pending request while in the Time Advancing state.
    pub(crate) advancing: Option<(AdvanceKind, LogicalTime)>,
    /// Actual lookahead, when regulating.
    pub(crate) lookahead: Option<LogicalTimeInterval>,
    /// Asynchronous delivery enabled.
    pub(crate) asynchronous_delivery: bool,
    /// GALT, when defined.
    pub(crate) galt: Option<LogicalTime>,
    /// LITS, when defined.
    pub(crate) lits: Option<LogicalTime>,
    /// Optimistic logical time of the last grant when it was a Flush Queue Grant.
    pub(crate) optimistic_time: Option<LogicalTime>,
    /// Length of the receive-order queue.
    pub(crate) receive_order_queue: usize,
    /// Length of the timestamp-order queue.
    pub(crate) timestamp_order_queue: usize,
}
