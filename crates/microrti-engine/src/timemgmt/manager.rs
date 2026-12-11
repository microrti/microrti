//! [`TimeManager`]: the temporal state of one federation execution and the services of 8.2 to 8.23.

use std::collections::{BTreeMap, BTreeSet};

use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiError, RtiResult, TimeKind};
use serde::{Deserialize, Serialize};

use super::federate::{Advance, Federate, Queued, add};
use super::{
    AdvanceKind, Delivery, Horizon, Order, RemovedFederate, Retraction, SentMessage, TimeEvent, TimeHooks,
    TimeStatus,
};
use crate::handles::{FederateHandle, MessageRetractionHandle};

/// Bits of a retraction handle that count the messages of one sender; the bits above hold the join
/// serial of the sender, so handles are unique in the federation execution and never reused.
const RETRACTION_BITS: u32 = 40;
const RETRACTION_LIMIT: u64 = 1 << RETRACTION_BITS;
const JOIN_LIMIT: u64 = 1 << (64 - RETRACTION_BITS);

/// How far a time-constrained federate may advance right now (8.1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ceiling {
    /// No other regulating federate can send anything any more, or GALT is undefined and the
    /// Non-Regulated Grant switch is enabled.
    Unbounded,
    /// GALT is defined and has this value.
    Galt(LogicalTime),
    /// GALT is undefined and the Non-Regulated Grant switch is disabled: no grant beyond the current
    /// logical time.
    Frozen(LogicalTime),
}

impl Ceiling {
    /// Grant condition of Time Advance Request and Next Message Request: no message with a timestamp
    /// up to and including `time` can arrive any more.
    fn allows_strict(self, time: LogicalTime) -> bool {
        match self {
            Ceiling::Unbounded => true,
            Ceiling::Galt(galt) => time < galt,
            Ceiling::Frozen(now) => time <= now,
        }
    }

    /// Grant condition of the other requests: no message with a timestamp below `time` can arrive.
    fn allows_available(self, time: LogicalTime) -> bool {
        match self {
            Ceiling::Unbounded => true,
            Ceiling::Galt(galt) => time <= galt,
            Ceiling::Frozen(now) => time <= now,
        }
    }

    /// Largest timestamp that can be delivered without a later message going below it (more messages
    /// with this very timestamp may follow), and the cap of a Flush Queue Grant.
    fn cap(self) -> Option<LogicalTime> {
        match self {
            Ceiling::Unbounded => None,
            Ceiling::Galt(time) | Ceiling::Frozen(time) => Some(time),
        }
    }
}

/// The promises of the regulating federates, reduced to what GALT needs: GALT of the federate with the
/// lowest promise is the second lowest promise, GALT of every other federate is the lowest one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Summary {
    lowest: Option<(Horizon, FederateHandle)>,
    second: Option<Horizon>,
}

/// Who received a retractable message.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Receipt {
    /// Join serial of the receiver, to tell it from a later federate with the same handle.
    serial: u64,
    delivered: bool,
}

/// A sent timestamp-order message that its sender may still retract.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Retractable {
    timestamp: LogicalTime,
    receivers: BTreeMap<FederateHandle, Receipt>,
}

/// Time management of one federation execution; see the module documentation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TimeManager<M> {
    kind: TimeKind,
    non_regulated_grant: bool,
    federates: BTreeMap<FederateHandle, Federate<M>>,
    /// Number of joins so far.
    joins: u64,
    /// Number of messages queued in timestamp order so far; breaks ties between equal timestamps
    /// (together with [`BEHIND_EQUAL_TIMESTAMPS`]).
    sequence: u64,
    retractions: BTreeMap<MessageRetractionHandle, Retractable>,
    save_barrier: Option<LogicalTime>,
    /// A federation save without timestamp waits for constrained federates to request an advance.
    advance_hold: bool,
    events: Vec<TimeEvent<M>>,
    summary: Summary,
    summary_dirty: bool,
    /// Federates to look at again although no promise changed.
    dirty: BTreeSet<FederateHandle>,
}

/// Bit of the second half of a key of the timestamp-order queue, set for a message that is delivered
/// after the others of its timestamp ([`TimeHooks::after_equal_timestamps`]); the other bits are the
/// submission number. The serialized form of the queue is the same with and without it.
const BEHIND_EQUAL_TIMESTAMPS: u64 = 1 << 63;

fn error(kind: ExceptionKind, message: impl Into<String>) -> RtiError {
    RtiError::new(kind, message)
}

// The whole API of the component: one operation per service of 8.2 to 8.23 and the accessors. The engine
// reaches some of them through the general forms (`request_advance`, `plan_send` with `register_send`);
// the unit tests use every one.
#[allow(dead_code)]
impl<M> TimeManager<M> {
    /// Time management of a new federation execution that uses the time representation `kind` and the
    /// given value of the Non-Regulated Grant switch (8.1.6, 10.56).
    pub(crate) fn new(kind: TimeKind, non_regulated_grant: bool) -> Self {
        Self {
            kind,
            non_regulated_grant,
            federates: BTreeMap::new(),
            joins: 0,
            sequence: 0,
            retractions: BTreeMap::new(),
            save_barrier: None,
            advance_hold: false,
            events: Vec::new(),
            summary: Summary::default(),
            summary_dirty: false,
            dirty: BTreeSet::new(),
        }
    }

    /// Time representation of the federation execution.
    pub(crate) fn kind(&self) -> TimeKind {
        self.kind
    }

    /// Value of the Non-Regulated Grant switch (10.56).
    pub(crate) fn non_regulated_grant(&self) -> bool {
        self.non_regulated_grant
    }

    /// Changes the Non-Regulated Grant switch and re-evaluates every pending request.
    pub(crate) fn set_non_regulated_grant(&mut self, enabled: bool, hooks: &mut dyn TimeHooks<M>) {
        self.non_regulated_grant = enabled;
        self.summary_dirty = true;
        self.settle(hooks);
    }

    // ----------------------------------------------------------------------------------------------
    // Federate lifecycle
    // ----------------------------------------------------------------------------------------------

    /// A federate joined: logical time is the initial time, neither regulating nor constrained,
    /// asynchronous delivery disabled (8.1.2, Figure 17).
    pub(crate) fn add_federate(&mut self, federate: FederateHandle) -> RtiResult<()> {
        if self.federates.contains_key(&federate) {
            return Err(RtiError::internal(format!("federate {federate} is already time managed")));
        }
        if self.joins + 1 >= JOIN_LIMIT {
            return Err(RtiError::internal("too many joins for message retraction handles"));
        }
        self.joins += 1;
        self.federates.insert(federate, Federate::new(self.kind, self.joins));
        Ok(())
    }

    /// A federate resigned or was lost (4.1.6). Messages queued for it are returned undelivered; the
    /// messages it sent stay queued at their receivers and can no longer be retracted; it stops
    /// constraining the others, whose requests are re-evaluated.
    pub(crate) fn remove_federate(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> Option<RemovedFederate<M>> {
        self.settle(hooks);
        let fed = self.federates.remove(&federate)?;
        for (_, handle) in &fed.retractable {
            self.retractions.remove(handle);
        }
        self.dirty.remove(&federate);
        self.summary_dirty = true;
        self.settle(hooks);
        let undelivered =
            fed.ro.into_iter().chain(fed.tso.into_values()).map(|queued| queued.payload).collect();
        Some(RemovedFederate {
            logical_time: fed.time,
            was_regulating: fed.regulating,
            was_constrained: fed.constrained,
            was_time_advancing: fed.advance.is_some(),
            undelivered,
        })
    }

    // ----------------------------------------------------------------------------------------------
    // Services 8.2 to 8.22
    // ----------------------------------------------------------------------------------------------

    /// Enable Time Regulation (8.2). Honoured by a `TimeRegulationEnabled` event, at once when possible.
    pub(crate) fn enable_time_regulation(
        &mut self,
        federate: FederateHandle,
        lookahead: LogicalTimeInterval,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let kind = self.kind;
        let fed = self.fed_mut(federate)?;
        if fed.regulating {
            return Err(error(ExceptionKind::TimeRegulationAlreadyEnabled, "time regulation is enabled"));
        }
        if fed.regulation_pending.is_some() {
            return Err(error(
                ExceptionKind::RequestForTimeRegulationPending,
                "a request to enable time regulation is pending",
            ));
        }
        if fed.advance.is_some() {
            return Err(error(ExceptionKind::InTimeAdvancingState, "in the Time Advancing state"));
        }
        check_lookahead(kind, lookahead)?;
        fed.regulation_pending = Some(lookahead);
        self.dirty.insert(federate);
        self.settle(hooks);
        Ok(())
    }

    /// Disable Time Regulation (8.4). Settle again after applying object-side effects.
    pub(crate) fn disable_time_regulation(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let kind = self.kind;
        let fed = self.fed_mut(federate)?;
        if !fed.regulating {
            return Err(error(ExceptionKind::TimeRegulationIsNotEnabled, "time regulation is not enabled"));
        }
        fed.regulating = false;
        fed.lookahead = kind.zero();
        fed.lookahead_target = None;
        self.summary_dirty = true;
        Ok(())
    }

    /// Enable Time Constrained (8.5). Honoured by a `TimeConstrainedEnabled` event, at once when the
    /// logical time of the federate does not exceed its GALT.
    pub(crate) fn enable_time_constrained(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let fed = self.fed_mut(federate)?;
        if fed.constrained {
            return Err(error(ExceptionKind::TimeConstrainedAlreadyEnabled, "time constrained is enabled"));
        }
        if fed.constrained_pending {
            return Err(error(
                ExceptionKind::RequestForTimeConstrainedPending,
                "a request to enable time constrained is pending",
            ));
        }
        if fed.advance.is_some() {
            return Err(error(ExceptionKind::InTimeAdvancingState, "in the Time Advancing state"));
        }
        fed.constrained_pending = true;
        self.dirty.insert(federate);
        self.settle(hooks);
        Ok(())
    }

    /// Disable Time Constrained (8.7): the queued timestamp-order messages become receive-order
    /// messages, in timestamp order behind the ones already waiting. Settle again after applying
    /// object-side effects.
    pub(crate) fn disable_time_constrained(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let fed = self.fed_mut(federate)?;
        if !fed.constrained {
            return Err(error(ExceptionKind::TimeConstrainedIsNotEnabled, "time constrained is not enabled"));
        }
        fed.constrained = false;
        fed.floor = Horizon::At(fed.time);
        let queued = std::mem::take(&mut fed.tso);
        fed.ro.extend(queued.into_values());
        if fed.regulating {
            self.summary_dirty = true;
        }
        self.dirty.insert(federate);
        // Its floor no longer bounds where a new time-regulating federate starts (8.2): a pending
        // request to enable time regulation may be honoured now, or at an earlier time.
        let enabling = self.federates.iter().filter(|(_, other)| other.regulation_pending.is_some());
        let enabling: Vec<FederateHandle> = enabling.map(|(handle, _)| *handle).collect();
        self.dirty.extend(enabling);
        Ok(())
    }

    /// The five services of 8.8 to 8.12: the federate enters the Time Advancing state; the grant follows
    /// as an event, in the same call when nothing has to be waited for.
    pub(crate) fn request_advance(
        &mut self,
        federate: FederateHandle,
        kind: AdvanceKind,
        time: LogicalTime,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let representation = self.kind;
        let fed = self.fed_mut(federate)?;
        if fed.constrained_pending {
            return Err(error(
                ExceptionKind::RequestForTimeConstrainedPending,
                "a request to enable time constrained is pending",
            ));
        }
        if fed.regulation_pending.is_some() {
            return Err(error(
                ExceptionKind::RequestForTimeRegulationPending,
                "a request to enable time regulation is pending",
            ));
        }
        if fed.advance.is_some() {
            return Err(error(ExceptionKind::InTimeAdvancingState, "already in the Time Advancing state"));
        }
        check_time(representation, time)?;
        if time < fed.time {
            return Err(error(
                ExceptionKind::LogicalTimeAlreadyPassed,
                format!("{time} is before the logical time {}", fed.time),
            ));
        }
        if let Some(optimistic) = fed.optimistic
            && time < optimistic
        {
            return Err(error(
                ExceptionKind::InvalidLogicalTime,
                format!("{time} is before the optimistic logical time {optimistic} of the last grant"),
            ));
        }
        fed.advance = Some(Advance { kind, time, min_delivered: None });
        if fed.regulating {
            self.summary_dirty = true;
        }
        self.dirty.insert(federate);
        self.settle(hooks);
        Ok(())
    }

    /// Enable Asynchronous Delivery (8.15).
    pub(crate) fn enable_asynchronous_delivery(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let fed = self.fed_mut(federate)?;
        if fed.asynchronous {
            return Err(error(
                ExceptionKind::AsynchronousDeliveryAlreadyEnabled,
                "asynchronous delivery is enabled",
            ));
        }
        fed.asynchronous = true;
        self.dirty.insert(federate);
        self.settle(hooks);
        Ok(())
    }

    /// Disable Asynchronous Delivery (8.16).
    pub(crate) fn disable_asynchronous_delivery(
        &mut self,
        federate: FederateHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let fed = self.fed_mut(federate)?;
        if !fed.asynchronous {
            return Err(error(
                ExceptionKind::AsynchronousDeliveryAlreadyDisabled,
                "asynchronous delivery is disabled",
            ));
        }
        fed.asynchronous = false;
        Ok(())
    }

    /// Query GALT (8.17): `None` when GALT is undefined, that is when no other federate is regulating.
    /// When the other regulating federates can send nothing any more the final time is returned.
    pub(crate) fn query_galt(&self, federate: FederateHandle) -> RtiResult<Option<LogicalTime>> {
        self.fed(federate)?;
        Ok(self.galt_horizon(federate).map(|galt| galt.time_or_final(self.kind)))
    }

    /// Query Logical Time (8.18).
    pub(crate) fn query_logical_time(&self, federate: FederateHandle) -> RtiResult<LogicalTime> {
        Ok(self.fed(federate)?.time)
    }

    /// Greatest current time position of the time-constrained members (4.19).
    pub(crate) fn latest_constrained_time(&self) -> Option<LogicalTime> {
        self.federates.values().filter(|fed| fed.constrained).map(|fed| fed.time).max()
    }

    /// Query LITS (8.19): the smaller of GALT and the first queued timestamp-order message; `None` when
    /// both are missing.
    pub(crate) fn query_lits(&self, federate: FederateHandle) -> RtiResult<Option<LogicalTime>> {
        let fed = self.fed(federate)?;
        let galt = self.galt_horizon(federate).map(|galt| galt.time_or_final(self.kind));
        Ok(match (galt, fed.first_timestamp()) {
            (Some(galt), Some(first)) => Some(galt.min(first)),
            (galt, first) => galt.or(first),
        })
    }

    /// Modify Lookahead (8.20): an increase takes effect at once, a reduction as the logical time
    /// advances.
    pub(crate) fn modify_lookahead(
        &mut self,
        federate: FederateHandle,
        lookahead: LogicalTimeInterval,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        let kind = self.kind;
        let fed = self.fed_mut(federate)?;
        if !fed.regulating {
            return Err(error(ExceptionKind::TimeRegulationIsNotEnabled, "time regulation is not enabled"));
        }
        if fed.advance.is_some() {
            return Err(error(ExceptionKind::InTimeAdvancingState, "in the Time Advancing state"));
        }
        check_lookahead(kind, lookahead)?;
        if lookahead >= fed.lookahead {
            fed.lookahead = lookahead;
            fed.lookahead_target = None;
            self.prune_retractions(federate);
            self.summary_dirty = true;
            self.settle(hooks);
        } else {
            fed.lookahead_target = Some(lookahead);
        }
        Ok(())
    }

    /// Query Lookahead (8.21): the actual lookahead.
    pub(crate) fn query_lookahead(&self, federate: FederateHandle) -> RtiResult<LogicalTimeInterval> {
        let fed = self.fed(federate)?;
        if !fed.regulating {
            return Err(error(ExceptionKind::TimeRegulationIsNotEnabled, "time regulation is not enabled"));
        }
        Ok(fed.lookahead)
    }

    /// Retract (8.22). Copies still queued are removed and returned; every federate that already
    /// received the message gets a `RequestRetraction` event (8.23). Settle again after applying
    /// object-side effects.
    pub(crate) fn retract(
        &mut self,
        federate: FederateHandle,
        handle: MessageRetractionHandle,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<Retraction<M>> {
        self.settle(hooks);
        let fed = self.fed(federate)?;
        if !fed.regulating {
            return Err(error(ExceptionKind::TimeRegulationIsNotEnabled, "time regulation is not enabled"));
        }
        let (serial, number) = (handle.0 >> RETRACTION_BITS, handle.0 & (RETRACTION_LIMIT - 1));
        if serial != fed.serial || number >= fed.next_retraction {
            return Err(error(
                ExceptionKind::InvalidMessageRetractionHandle,
                format!("retraction handle {handle} was not given to this federate"),
            ));
        }
        let limit = fed.retraction_limit();
        let timestamp = match self.retractions.get(&handle) {
            Some(record) if record.timestamp > limit => record.timestamp,
            Some(record) => {
                return Err(error(
                    ExceptionKind::MessageCanNoLongerBeRetracted,
                    format!("timestamp {} is not larger than {limit}", record.timestamp),
                ));
            }
            None => {
                return Err(error(
                    ExceptionKind::MessageCanNoLongerBeRetracted,
                    "the message was retracted before or its timestamp has been passed",
                ));
            }
        };
        let record = self.retractions.remove(&handle);
        if let Some(fed) = self.federates.get_mut(&federate) {
            fed.retractable.remove(&(timestamp, handle));
        }
        let mut dequeued = Vec::new();
        let mut notified = Vec::new();
        for (receiver, receipt) in record.map(|record| record.receivers).unwrap_or_default() {
            let Some(fed) = self.federates.get_mut(&receiver) else { continue };
            if fed.serial != receipt.serial {
                continue;
            }
            let keys: Vec<(LogicalTime, u64)> = fed
                .tso
                .range((timestamp, 0)..=(timestamp, u64::MAX))
                .filter(|(_, queued)| queued.retraction == Some(handle))
                .map(|(key, _)| *key)
                .collect();
            let mut removed = false;
            for key in keys {
                if let Some(queued) = fed.tso.remove(&key) {
                    dequeued.push((receiver, queued.payload));
                    removed = true;
                }
            }
            if fed.ro.iter().any(|queued| queued.retraction == Some(handle)) {
                let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut fed.ro)
                    .into_iter()
                    .partition(|queued| queued.retraction == Some(handle));
                fed.ro = kept.into();
                dequeued.extend(gone.into_iter().map(|queued| (receiver, queued.payload)));
                removed = true;
            }
            if receipt.delivered {
                self.events.push(TimeEvent::RequestRetraction { federate: receiver, retraction: handle });
                notified.push(receiver);
            }
            if removed {
                if fed.regulating {
                    self.summary_dirty = true;
                }
                self.dirty.insert(receiver);
            }
        }
        Ok(Retraction { handle, timestamp, dequeued, notified })
    }

    // ----------------------------------------------------------------------------------------------
    // Messages
    // ----------------------------------------------------------------------------------------------

    /// Order type a message of `sender` would be sent with (Table 2), after validating the timestamp
    /// (8.1.5, 8.1.7, Table 1): `InvalidLogicalTime` when a timestamp-order message would be below what
    /// the sender may send in its current state, or when the timestamp has the wrong representation.
    pub(crate) fn check_send(
        &self,
        sender: FederateHandle,
        timestamp: Option<LogicalTime>,
        preferred: Order,
    ) -> RtiResult<Order> {
        let fed = self.fed(sender)?;
        let Some(timestamp) = timestamp else { return Ok(Order::Receive) };
        if timestamp.kind() != self.kind {
            return Err(error(
                ExceptionKind::InvalidLogicalTime,
                format!("timestamp is not a {} value", self.kind),
            ));
        }
        if preferred == Order::Receive || !fed.regulating {
            return Ok(Order::Receive);
        }
        let bound = fed.send_bound();
        if timestamp > self.kind.final_time() || Horizon::At(timestamp) < bound {
            let lowest = match bound {
                Horizon::At(time) => format!("the lowest timestamp it may send is {time}"),
                Horizon::Never => "it may not send timestamp-order messages any more".to_owned(),
            };
            return Err(error(
                ExceptionKind::InvalidLogicalTime,
                format!("timestamp {timestamp} is not allowed for federate {sender}: {lowest}"),
            ));
        }
        Ok(Order::Timestamp)
    }

    /// A federate sends a message (6.10, 6.12, 6.14, 6.16, 9.12): validates like [`Self::check_send`],
    /// decides the sent order type and, for a timestamp-order message, allocates the retraction handle
    /// the service returns. Pass the result to [`Self::submit`] once per receiver.
    pub(crate) fn send(
        &mut self,
        sender: FederateHandle,
        timestamp: Option<LogicalTime>,
        preferred: Order,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<SentMessage> {
        self.settle(hooks);
        let sent = self.plan_send(sender, timestamp, preferred, 0)?;
        self.register_send(&sent);
        Ok(sent)
    }

    /// The first half of [`Self::send`], without effect: validates, decides the sent order type and
    /// tells which retraction handle the message gets when it is registered. `planned` is the number of
    /// timestamp-order messages of the same sender that were planned before and are not registered yet.
    pub(crate) fn plan_send(
        &self,
        sender: FederateHandle,
        timestamp: Option<LogicalTime>,
        preferred: Order,
        planned: u64,
    ) -> RtiResult<SentMessage> {
        let order = self.check_send(sender, timestamp, preferred)?;
        if order == Order::Receive {
            return Ok(SentMessage::receive_order(Some(sender), timestamp));
        }
        let fed = self.fed(sender)?;
        let number = fed.next_retraction.saturating_add(planned);
        if number >= RETRACTION_LIMIT {
            return Err(RtiError::internal("message retraction handles of this federate are exhausted"));
        }
        let handle = MessageRetractionHandle((fed.serial << RETRACTION_BITS) | number);
        Ok(SentMessage { sender: Some(sender), timestamp, order, retraction: Some(handle) })
    }

    /// The second half of [`Self::send`]: records a planned timestamp-order message so that it can be
    /// retracted. Messages have to be registered in the order in which they were planned. Returns false,
    /// without effect, for a receive-order message and when the sender has left in the meantime.
    pub(crate) fn register_send(&mut self, sent: &SentMessage) -> bool {
        let (Order::Timestamp, Some(sender), Some(time), Some(handle)) =
            (sent.order, sent.sender, sent.timestamp, sent.retraction)
        else {
            return false;
        };
        let Some(fed) = self.federates.get_mut(&sender) else { return false };
        let (serial, number) = (handle.0 >> RETRACTION_BITS, handle.0 & (RETRACTION_LIMIT - 1));
        if serial != fed.serial || number < fed.next_retraction {
            return false;
        }
        fed.next_retraction = number + 1;
        fed.retractable.insert((time, handle));
        self.retractions.insert(handle, Retractable { timestamp: time, receivers: BTreeMap::new() });
        true
    }

    /// Hands one copy of a sent message to `receiver`: decides the received order type (Table 3) and
    /// either delivers it at once or queues it. Returns the received order type, `None` when the
    /// receiver is not joined. Grants this makes possible are evaluated by [`Self::drain_events`] (and
    /// by the next service call).
    pub(crate) fn submit(
        &mut self,
        receiver: FederateHandle,
        payload: M,
        sent: &SentMessage,
        hooks: &mut dyn TimeHooks<M>,
    ) -> Option<Order> {
        let fed = self.federates.get_mut(&receiver)?;
        let timestamped = match (sent.order, sent.timestamp) {
            (Order::Timestamp, Some(timestamp)) => Some(timestamp),
            _ => None,
        };
        if timestamped.is_some()
            && let Some(handle) = sent.retraction
            && let Some(record) = self.retractions.get_mut(&handle)
        {
            record.receivers.entry(receiver).or_insert(Receipt { serial: fed.serial, delivered: false });
        }
        let queued = Queued {
            payload,
            timestamp: sent.timestamp,
            sent_order: sent.order,
            retraction: if timestamped.is_some() { sent.retraction } else { None },
            sender: sent.sender,
        };
        // A timestamp below the floor cannot be delivered in timestamp order any more; this does not
        // happen for timestamps accepted by `send`, except after a grant that excluded every later
        // message (see the module documentation). Such a message is received in receive order (E.8.1.1).
        match timestamped {
            Some(timestamp) if fed.constrained && Horizon::At(timestamp) >= fed.floor => {
                let rank =
                    if hooks.after_equal_timestamps(&queued.payload) { BEHIND_EQUAL_TIMESTAMPS } else { 0 };
                fed.tso.insert((timestamp, self.sequence | rank), queued);
                self.sequence += 1;
                if fed.wants_attention() {
                    self.dirty.insert(receiver);
                }
                Some(Order::Timestamp)
            }
            _ => {
                if fed.receive_order_eligible() && fed.ro.is_empty() {
                    let (serial, time) = (fed.serial, fed.time);
                    let delivery = queued.into_delivery(receiver, Order::Receive, false);
                    self.emit(delivery, serial, time, false, hooks);
                } else {
                    fed.ro.push_back(queued);
                    if fed.receive_order_eligible() {
                        self.dirty.insert(receiver);
                    }
                }
                Some(Order::Receive)
            }
        }
    }

    /// Finishes every evaluation left open by [`Self::submit`] and returns the events produced since the
    /// last call, in the order in which they have to reach the federates.
    pub(crate) fn drain_events(&mut self, hooks: &mut dyn TimeHooks<M>) -> Vec<TimeEvent<M>> {
        self.settle(hooks);
        std::mem::take(&mut self.events)
    }

    /// The events produced so far, without finishing the evaluations left open by [`Self::submit`]:
    /// for a caller that submits several messages and wants what was delivered at once in between.
    /// [`Self::drain_events`] has to follow.
    pub(crate) fn take_events(&mut self) -> Vec<TimeEvent<M>> {
        std::mem::take(&mut self.events)
    }

    // ----------------------------------------------------------------------------------------------
    // Hooks for the other service groups
    // ----------------------------------------------------------------------------------------------

    /// Is the federate in the Time Advancing state (Figure 17)?
    pub(crate) fn is_time_advancing(&self, federate: FederateHandle) -> bool {
        self.federates.get(&federate).is_some_and(|fed| fed.advance.is_some())
    }

    /// Current logical time of the federate.
    pub(crate) fn logical_time(&self, federate: FederateHandle) -> Option<LogicalTime> {
        self.federates.get(&federate).map(|fed| fed.time)
    }

    /// Is the federate time-regulating?
    pub(crate) fn is_time_regulating(&self, federate: FederateHandle) -> bool {
        self.federates.get(&federate).is_some_and(|fed| fed.regulating)
    }

    /// Is the federate time-constrained?
    pub(crate) fn is_time_constrained(&self, federate: FederateHandle) -> bool {
        self.federates.get(&federate).is_some_and(|fed| fed.constrained)
    }

    /// Is any joined federate time-regulating or time-constrained, or asking to become so?
    pub(crate) fn any_time_managed(&self) -> bool {
        self.federates.values().any(|fed| {
            fed.regulating || fed.constrained || fed.constrained_pending || fed.regulation_pending.is_some()
        })
    }

    /// For a federate in the Time Advancing state: the kind of its request, the requested time, and the
    /// logical time of the grant as far as it is known now (the requested time, or for the Next Message
    /// and Flush Queue requests the smallest timestamp delivered or queued when that is smaller).
    pub(crate) fn pending_advance(
        &self,
        federate: FederateHandle,
    ) -> Option<(AdvanceKind, LogicalTime, LogicalTime)> {
        let fed = self.federates.get(&federate)?;
        let advance = fed.advance?;
        let expected = match advance.kind {
            AdvanceKind::TimeAdvanceRequest | AdvanceKind::TimeAdvanceRequestAvailable => advance.time,
            _ => next_message_time(fed, advance),
        };
        Some((advance.kind, advance.time, expected))
    }

    /// Has the federate received every timestamp-order message with a timestamp up to and including
    /// `time` that it will ever receive in timestamp order? True when its GALT is beyond `time` or
    /// undefined and no such message is queued for it or on its way to it ([`Self::on_its_way`]).
    pub(crate) fn has_received_through(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        let Some(fed) = self.federates.get(&federate) else { return false };
        self.galt_horizon(federate).is_none_or(|galt| galt > Horizon::At(time))
            && fed.first_timestamp().is_none_or(|first| first > time)
            && !self.on_its_way(federate, time)
    }

    /// Is a timestamp-order message with a timestamp up to and including `time` delivered to the
    /// federate by an event that has not been taken yet? Such a message has left the queue but has not
    /// reached the federate: the operation that released it (the departure of the federate GALT came
    /// from, for example) is still running, and the commit that takes the events hands it over (4.19).
    fn on_its_way(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.events.iter().any(|event| {
            matches!(event, TimeEvent::Deliver(delivery)
                if delivery.receiver == federate
                    && delivery.received_order == Order::Timestamp
                    && delivery.timestamp.is_some_and(|timestamp| timestamp <= time))
        })
    }

    /// Is the federate held back by [`Self::set_suspended`]?
    pub(crate) fn is_suspended(&self, federate: FederateHandle) -> bool {
        self.federates.get(&federate).is_some_and(|fed| fed.suspended)
    }

    /// Everything the Management Object Model reports about the temporal state of a federate.
    pub(crate) fn status(&self, federate: FederateHandle) -> Option<TimeStatus> {
        let fed = self.federates.get(&federate)?;
        Some(TimeStatus {
            logical_time: fed.time,
            regulating: fed.regulating,
            regulation_pending: fed.regulation_pending.is_some(),
            constrained: fed.constrained,
            constrained_pending: fed.constrained_pending,
            advancing: fed.advance.map(|advance| (advance.kind, advance.time)),
            lookahead: fed.regulating.then_some(fed.lookahead),
            asynchronous_delivery: fed.asynchronous,
            galt: self.query_galt(federate).ok().flatten(),
            lits: self.query_lits(federate).ok().flatten(),
            optimistic_time: fed.optimistic,
            receive_order_queue: fed.ro.len(),
            timestamp_order_queue: fed.tso.len(),
        })
    }

    /// The time-regulating federates with the lowest promise: GALT of every other federate comes from
    /// them (8.1.6). Not those that only relay the promise of others, while they wait for a next message.
    /// For the inspection, with [`Self::held_by`].
    pub(crate) fn galt_setters(&self) -> Vec<FederateHandle> {
        let Some((lowest, _)) = self.summary.lowest else { return Vec::new() };
        self.regulating().filter(|(_, fed)| fed.own_ceiling() == lowest).map(|(handle, _)| handle).collect()
    }

    /// The federates that keep a federate from the advance it has asked for: those its GALT comes from,
    /// when it is this GALT that holds the grant back (8.1.6, 8.8 to 8.11). In ascending handle order;
    /// none when the federate waits for nothing, or for something else (a federation save, a time-regulating
    /// federate where there is none). `setters` is what [`Self::galt_setters`] gives.
    pub(crate) fn held_by(
        &self,
        federate: FederateHandle,
        setters: &[FederateHandle],
    ) -> Vec<FederateHandle> {
        let Some(fed) = self.federates.get(&federate) else { return Vec::new() };
        let Some(advance) = fed.advance.filter(|_| fed.constrained) else { return Vec::new() };
        let ceiling = self.ceiling(federate, fed);
        let allowed = match advance.kind {
            AdvanceKind::TimeAdvanceRequest => ceiling.allows_strict(advance.time),
            AdvanceKind::TimeAdvanceRequestAvailable => ceiling.allows_available(advance.time),
            AdvanceKind::NextMessageRequest => ceiling.allows_strict(next_message_time(fed, advance)),
            AdvanceKind::NextMessageRequestAvailable => {
                ceiling.allows_available(next_message_time(fed, advance))
            }
            // Granted at GALT when that is as far as it goes (8.12).
            AdvanceKind::FlushQueueRequest => true,
        };
        let (false, Some((lowest, owner))) = (allowed, self.summary.lowest) else { return Vec::new() };
        if federate != owner {
            return setters.iter().copied().filter(|setter| *setter != federate).collect();
        }
        // Its own promise is the lowest: its GALT is the lowest of the others.
        let Some(second) = self.summary.second else { return Vec::new() };
        let others = || self.regulating().filter(|(handle, _)| *handle != federate);
        others().filter(|(_, fed)| fed.bound(lowest) == second).map(|(handle, _)| handle).collect()
    }

    fn regulating(&self) -> impl Iterator<Item = (FederateHandle, &Federate<M>)> {
        self.federates.iter().filter(|(_, fed)| fed.regulating).map(|(handle, fed)| (*handle, fed))
    }

    /// May `federate` use `time` as the timestamp of a scheduled federation save (4.19)? It has to be
    /// regulating with `time` valid for a timestamp-order message, or have a defined GALT below `time`.
    pub(crate) fn check_scheduled_time(&self, federate: FederateHandle, time: LogicalTime) -> RtiResult<()> {
        let fed = self.fed(federate)?;
        let galt = self.galt_horizon(federate);
        if !fed.regulating && galt.is_none() {
            return Err(error(
                ExceptionKind::FederateUnableToUseTime,
                "the federate is not time-regulating and its GALT is undefined",
            ));
        }
        check_time(self.kind, time)?;
        let valid = if fed.regulating {
            Horizon::At(time) >= fed.send_bound()
        } else {
            galt.is_some_and(|galt| Horizon::At(time) > galt)
        };
        if valid {
            Ok(())
        } else if time < fed.time {
            Err(error(ExceptionKind::LogicalTimeAlreadyPassed, format!("{time} has already passed")))
        } else {
            Err(error(ExceptionKind::InvalidLogicalTime, format!("{time} is too early for a scheduled save")))
        }
    }

    /// Sets or clears the timestamp of a scheduled federation save (4.19). Hold advances when their
    /// grant reaches the save (strict requests) or exceeds it (available requests and FQR). A full
    /// flush still drains its whole queue when it can grant at or before the save (8.12).
    pub(crate) fn set_save_barrier(&mut self, barrier: Option<LogicalTime>, hooks: &mut dyn TimeHooks<M>) {
        self.save_barrier = barrier;
        self.summary_dirty = true;
        self.settle(hooks);
    }

    /// Timestamp of the scheduled federation save, if any.
    pub(crate) fn save_barrier(&self) -> Option<LogicalTime> {
        self.save_barrier
    }

    /// Sets or lifts the hold of a federation save without timestamp (4.20: a constrained federate is
    /// instructed to save only in the Time Advancing state). While it is set, a constrained federate
    /// that requests an advance stays in the Time Advancing state: it receives receive-order messages
    /// but no timestamp-order message and no grant. The federation suspends it once it has been
    /// instructed, and lifts the hold when nobody is left to instruct.
    pub(crate) fn set_advance_hold(&mut self, hold: bool, hooks: &mut dyn TimeHooks<M>) {
        if self.advance_hold == hold {
            return;
        }
        self.advance_hold = hold;
        if !hold {
            self.summary_dirty = true;
            self.settle(hooks);
        }
    }

    /// Is the hold of a federation save without timestamp set?
    pub(crate) fn advance_hold(&self) -> bool {
        self.advance_hold
    }

    /// With a save barrier set: is the federate where 4.19 wants it before Initiate Federate Save †?
    /// A constrained federate is when it is in the Time Advancing state, has received every
    /// timestamp-order message up to the barrier, and its next grant would pass the barrier. A federate
    /// that is not constrained always is.
    pub(crate) fn save_ready(&self, federate: FederateHandle) -> bool {
        let (Some(barrier), Some(fed)) = (self.save_barrier, self.federates.get(&federate)) else {
            return false;
        };
        if !fed.constrained {
            return true;
        }
        let Some(advance) = fed.advance else { return false };
        let ceiling = self.ceiling(federate, fed);
        if !ceiling.allows_strict(barrier)
            || fed.first_timestamp().is_some_and(|first| first <= barrier)
            || self.on_its_way(federate, barrier)
        {
            return false;
        }
        let next_grant = match advance.kind {
            AdvanceKind::TimeAdvanceRequest | AdvanceKind::TimeAdvanceRequestAvailable => advance.time,
            AdvanceKind::NextMessageRequest | AdvanceKind::NextMessageRequestAvailable => {
                next_message_time(fed, advance)
            }
            AdvanceKind::FlushQueueRequest => flush_times(fed, advance, ceiling).0,
        };
        if advance.kind.is_strict() { next_grant >= barrier } else { next_grant > barrier }
    }

    /// Initiate Federate Save † with timestamp `time` goes to the federate (4.19, 4.20). A constrained
    /// federate is instructed only once it has received every timestamp-order message up to `time` that
    /// it will ever receive: for `time`, the instruction is the confirmation a grant of Time Advance
    /// Request to `time` gives (8.1.2). Its floor goes beyond `time` and stays there whatever becomes
    /// of the save, so that this remains true: nothing up to `time` is delivered to it in timestamp
    /// order any more, and a federate that becomes time-regulating from now on starts where it cannot
    /// send that low (8.2). Nothing changes for a federate that is not constrained, and nothing is
    /// queued for it up to `time` when the instruction follows the rules of 4.19.
    pub(crate) fn close_through(&mut self, federate: FederateHandle, time: LogicalTime) {
        if let Some(fed) = self.federates.get_mut(&federate)
            && fed.constrained
        {
            fed.floor = fed.floor.max(Horizon::after(time));
        }
    }

    /// For a constrained federate whose request to enable time regulation is pending: the time it would
    /// be given if the request were honoured now. The request is an implicit Time Advance Request
    /// Available (8.2, footnote 17 of 8.1.2) and this the time of its grant as far as it is known now; it
    /// follows the floors of the other constrained federates while the request waits.
    pub(crate) fn implicit_advance(&self, federate: FederateHandle) -> Option<LogicalTime> {
        let fed = self.federates.get(&federate)?;
        let lookahead = fed.regulation_pending.filter(|_| fed.constrained)?;
        Some(self.regulation_time(federate, fed, lookahead))
    }

    /// Federate save or restore in progress at `federate` (or over): while suspended it gets no message
    /// and no grant; everything stays queued and pending.
    pub(crate) fn set_suspended(
        &mut self,
        federate: FederateHandle,
        suspended: bool,
        hooks: &mut dyn TimeHooks<M>,
    ) -> RtiResult<()> {
        self.settle(hooks);
        self.fed_mut(federate)?.suspended = suspended;
        self.dirty.insert(federate);
        self.settle(hooks);
        Ok(())
    }

    // ----------------------------------------------------------------------------------------------
    // Internals
    // ----------------------------------------------------------------------------------------------

    fn fed(&self, federate: FederateHandle) -> RtiResult<&Federate<M>> {
        self.federates.get(&federate).ok_or_else(|| unknown(federate))
    }

    fn fed_mut(&mut self, federate: FederateHandle) -> RtiResult<&mut Federate<M>> {
        self.federates.get_mut(&federate).ok_or_else(|| unknown(federate))
    }

    /// GALT of a federate (8.1.6): the lowest promise among the other regulating federates; `None` when
    /// there is no other regulating federate.
    fn galt_horizon(&self, federate: FederateHandle) -> Option<Horizon> {
        let (lowest, owner) = self.summary.lowest?;
        if owner == federate { self.summary.second } else { Some(lowest) }
    }

    fn ceiling(&self, federate: FederateHandle, fed: &Federate<M>) -> Ceiling {
        match self.galt_horizon(federate) {
            None if self.non_regulated_grant => Ceiling::Unbounded,
            None => Ceiling::Frozen(fed.time),
            Some(Horizon::Never) => Ceiling::Unbounded,
            Some(Horizon::At(galt)) => Ceiling::Galt(galt),
        }
    }

    /// Recomputes the promises of all regulating federates. The promise of a federate whose next grant
    /// follows the messages it receives depends on the promises of the others; the greatest consistent
    /// solution is: the federate with the lowest own ceiling keeps it, every other such federate relays
    /// that lowest value. Linear in the number of federates.
    fn recompute_summary(&mut self) {
        let mut lowest: Option<(Horizon, FederateHandle)> = None;
        for (&handle, fed) in &self.federates {
            if !fed.regulating {
                continue;
            }
            let ceiling = fed.own_ceiling();
            if lowest.is_none_or(|(current, _)| ceiling < current) {
                lowest = Some((ceiling, handle));
            }
        }
        let mut second: Option<Horizon> = None;
        if let Some((floor, owner)) = lowest {
            for (&handle, fed) in &self.federates {
                if !fed.regulating || handle == owner {
                    continue;
                }
                let bound = fed.bound(floor);
                if second.is_none_or(|current| bound < current) {
                    second = Some(bound);
                }
            }
        }
        self.summary = Summary { lowest, second };
        self.summary_dirty = false;
    }

    /// Brings the federation back to rest: delivers what may be delivered, grants what may be granted,
    /// honours pending enable requests, until nothing changes any more. After a change of a promise all
    /// waiting federates are looked at again, in ascending handle order.
    pub(crate) fn settle(&mut self, hooks: &mut dyn TimeHooks<M>) {
        loop {
            if self.summary_dirty {
                self.recompute_summary();
                self.dirty.clear();
                let waiting: Vec<FederateHandle> = self
                    .federates
                    .iter()
                    .filter(|(_, fed)| fed.wants_attention())
                    .map(|(handle, _)| *handle)
                    .collect();
                for handle in waiting {
                    self.progress(handle, hooks);
                    if self.summary_dirty {
                        break;
                    }
                }
            } else if let Some(handle) = self.dirty.pop_first() {
                self.progress(handle, hooks);
            } else {
                break;
            }
        }
    }

    fn progress(&mut self, handle: FederateHandle, hooks: &mut dyn TimeHooks<M>) {
        // Detached while it is worked on: the rest of the map is then "the other federates".
        let Some(mut fed) = self.federates.remove(&handle) else { return };
        if !fed.suspended {
            if fed.receive_order_eligible() {
                self.flush_receive_order(handle, &mut fed, hooks);
            }
            if fed.constrained_pending {
                self.try_enable_constrained(handle, &mut fed);
            }
            if let Some(lookahead) = fed.regulation_pending {
                self.try_enable_regulation(handle, &mut fed, lookahead, hooks);
            }
            if let Some(advance) = fed.advance {
                self.try_grant(handle, &mut fed, advance, hooks);
            }
        }
        self.federates.insert(handle, fed);
    }

    /// Time Constrained Enabled † (8.6, E.8.6): as soon as the logical time does not exceed GALT, with
    /// the unchanged logical time.
    fn try_enable_constrained(&mut self, handle: FederateHandle, fed: &mut Federate<M>) {
        let possible = match self.galt_horizon(handle) {
            None | Some(Horizon::Never) => true,
            Some(Horizon::At(galt)) => fed.time <= galt,
        };
        if possible {
            fed.constrained_pending = false;
            fed.constrained = true;
            fed.floor = Horizon::At(fed.time);
            self.events.push(TimeEvent::TimeConstrainedEnabled { federate: handle, time: fed.time });
        }
    }

    /// Time Regulation Enabled † (8.2, 8.3): at the smallest time from which the federate cannot send
    /// below what a constrained federate has been promised. For a constrained federate this is an
    /// implicit Time Advance Request Available to that time.
    ///
    /// What a constrained federate has been promised includes what Initiate Federate Save † told it
    /// (4.19): [`Self::close_through`] raised its floor beyond the time of the save, so a federate that
    /// becomes time-regulating later, during the save or after it, cannot send it a message at or
    /// before that time. The standard does not address a federate that becomes time-regulating while a
    /// save with timestamp runs (8.2, 8.3 and 4.19 to 4.26 are silent on it); this is the reading of
    /// 8.2 (all the constraints of timestamp-order delivery) together with 4.19 that this RTI takes.
    fn try_enable_regulation(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        lookahead: LogicalTimeInterval,
        hooks: &mut dyn TimeHooks<M>,
    ) {
        let time = self.regulation_time(handle, fed, lookahead);
        if fed.constrained {
            let ceiling = self.ceiling(handle, fed);
            let held_by_save = self.save_barrier.filter(|barrier| time > *barrier);
            if let Some(barrier) = held_by_save {
                self.deliver_through_save(handle, fed, barrier, ceiling, hooks);
            }
            if held_by_save.is_some() || !ceiling.allows_available(time) {
                return;
            }
            self.deliver_timestamp_order(handle, fed, Some(time), None, true, hooks);
            fed.floor = fed.floor.max(Horizon::At(time));
        }
        fed.time = time;
        fed.regulating = true;
        fed.regulation_pending = None;
        fed.lookahead = lookahead;
        fed.lookahead_target = None;
        fed.strict_send = false;
        fed.optimistic = None;
        self.prune(fed);
        self.summary_dirty = true;
        hooks.time_position_reached(handle, time);
        self.events.push(TimeEvent::TimeRegulationEnabled { federate: handle, time });
    }

    /// The implicit Time Advance Request Available of a constrained federate whose time-regulating
    /// state the save barrier holds back: its time lies beyond the save (`time > barrier`), so it can
    /// be neither granted nor, until it has received everything up to the save, instructed (4.19). It
    /// gets the timestamp-order messages up to the save that are final already (below GALT), as an
    /// explicit request held by the save does; 8.2 lets a constrained federate receive timestamp-order
    /// messages before Time Regulation Enabled †. Table 1 lets a Time Advance Request Available deliver
    /// nothing beyond the time it is granted at, and that time may still go down while the request
    /// waits (8.2: it is chosen when the request is honoured): each delivered timestamp is closed in
    /// the floor of the federate, and [`Self::regulation_time`] never goes below it. The standard says
    /// nothing about a save that holds an implicit advance; this is the reading of this RTI.
    fn deliver_through_save(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        barrier: LogicalTime,
        ceiling: Ceiling,
        hooks: &mut dyn TimeHooks<M>,
    ) {
        let mut limit = barrier;
        let mut open = None;
        if let Ceiling::Galt(galt) = ceiling {
            limit = limit.min(galt);
            if galt < self.kind.final_time() {
                open = Some(galt);
            }
        }
        let first = self.events.len();
        self.deliver_timestamp_order(handle, fed, Some(limit), open, true, hooks);
        let last = self.events[first..]
            .iter()
            .filter_map(|event| match event {
                TimeEvent::Deliver(delivery)
                    if delivery.receiver == handle && delivery.received_order == Order::Timestamp =>
                {
                    delivery.timestamp
                }
                _ => None,
            })
            .max();
        if let Some(last) = last {
            fed.floor = fed.floor.max(Horizon::after(last));
        }
    }

    /// Smallest time, not before the logical time of `fed`, from which `fed` (the federate `handle`)
    /// with `lookahead` cannot send below the floor of any other constrained federate. `fed` may be
    /// detached from the map or not. For a constrained `fed` the time is not below the last time its
    /// own floor closes either: the timestamps it received while its implicit advance waited for a
    /// save ([`Self::deliver_through_save`]) and the time of a save it was instructed for
    /// ([`Self::close_through`]). Otherwise the floor closes at most the logical time itself (after a
    /// Time Advance Request or a Next Message Request), and nothing changes.
    fn regulation_time(
        &self,
        handle: FederateHandle,
        fed: &Federate<M>,
        lookahead: LogicalTimeInterval,
    ) -> LogicalTime {
        let closed = match fed.floor {
            _ if !fed.constrained => None,
            Horizon::At(floor) => floor.checked_sub(self.kind.epsilon()).ok(),
            Horizon::Never => Some(self.kind.final_time()),
        };
        let start = closed.map_or(fed.time, |closed| closed.max(fed.time));
        let others = self.federates.iter().filter(|(other, _)| **other != handle).map(|(_, other)| other);
        let need = others.filter(|other| other.constrained).map(|other| other.floor).max();
        let Some(need) = need.map(|need| need.time_or_final(self.kind)) else { return start };
        if need <= start {
            return start;
        }
        if lookahead.is_zero() {
            return need;
        }
        let mut time = match need.checked_sub(lookahead) {
            Ok(time) if time > start => time,
            _ => start,
        };
        // Float rounding: move to the exact smallest value.
        for _ in 0..4 {
            if add(time, lookahead) >= need {
                break;
            }
            time = time.next_after();
        }
        if add(time, lookahead) < need {
            return need;
        }
        for _ in 0..4 {
            match time.checked_sub(self.kind.epsilon()) {
                Ok(previous) if previous >= start && add(previous, lookahead) >= need => time = previous,
                _ => break,
            }
        }
        time
    }

    /// Delivers what the pending request allows and grants it when its condition holds (8.8 to 8.14).
    fn try_grant(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        advance: Advance,
        hooks: &mut dyn TimeHooks<M>,
    ) {
        if !fed.constrained {
            // Nothing can arrive in timestamp order: the guarantee of the grant holds trivially (8.1.2).
            self.grant(handle, fed, advance.kind, (advance.time, advance.time), hooks);
            return;
        }
        if self.advance_hold {
            // 4.20: it stays in the Time Advancing state until it has been instructed to save.
            return;
        }
        let ceiling = self.ceiling(handle, fed);
        let barrier = self.save_barrier;
        let strict = advance.kind.is_strict();
        match advance.kind {
            AdvanceKind::TimeAdvanceRequest | AdvanceKind::TimeAdvanceRequestAvailable => {
                let allowed = if strict {
                    ceiling.allows_strict(advance.time)
                        && barrier.is_none_or(|barrier| advance.time < barrier)
                } else {
                    ceiling.allows_available(advance.time)
                        && barrier.is_none_or(|barrier| advance.time <= barrier)
                };
                // What is due before the grant: the messages up to the requested time (8.8, 8.9), as far
                // as a pending save lets them through. An undefined GALT with the Non-Regulated Grant
                // switch disabled holds the grant back, not these messages (8.1.6): no regulating
                // federate is left to send below them.
                let mut limit = advance.time;
                if let Some(barrier) = barrier {
                    limit = limit.min(barrier);
                }
                // Ahead of the grant, the messages stamped GALT wait: the federate GALT comes from can
                // still send with that timestamp. Delivered together once no more can come (or with the
                // grant of a request that takes them, 8.9), the messages of one timestamp reach the
                // federate in an order, and with the removal behind them, that does not depend on the
                // moment it asked to advance. GALT never passes the final time (8.1.1): there the
                // messages do not wait.
                let mut open = None;
                if let Ceiling::Galt(galt) = ceiling {
                    limit = limit.min(galt);
                    if !allowed && galt < self.kind.final_time() {
                        open = Some(galt);
                    }
                }
                self.deliver_timestamp_order(handle, fed, Some(limit), open, true, hooks);
                if allowed {
                    self.grant(handle, fed, advance.kind, (advance.time, advance.time), hooks);
                }
            }
            AdvanceKind::NextMessageRequest | AdvanceKind::NextMessageRequestAvailable => {
                while let Some(advance) = fed.advance {
                    let time = next_message_time(fed, advance);
                    let allowed =
                        if strict { ceiling.allows_strict(time) } else { ceiling.allows_available(time) };
                    if barrier.is_some_and(|barrier| time > barrier) {
                        break;
                    }
                    if !allowed {
                        // Undefined GALT, Non-Regulated Grant disabled: the grant is held back (8.1.6),
                        // the message the request is about is not (8.10, 8.11), since no regulating
                        // federate is left to send below it.
                        let due =
                            matches!(ceiling, Ceiling::Frozen(_)) && fed.first_timestamp() == Some(time);
                        if due {
                            self.deliver_timestamp_order(handle, fed, Some(time), None, true, hooks);
                            if fed.advance.is_some_and(|advance| advance.min_delivered.is_none()) {
                                continue;
                            }
                        }
                        break;
                    }
                    if fed.first_timestamp() == Some(time) {
                        self.deliver_timestamp_order(handle, fed, Some(time), None, true, hooks);
                        if fed.advance.is_some_and(|advance| advance.min_delivered.is_none()) {
                            // A rejected head was only a conservative promise. Continue under the
                            // current (possibly lower) ceiling, then republish before other receivers.
                            self.summary_dirty |= fed.regulating;
                            continue;
                        }
                    }
                    if !(strict && barrier == Some(time)) {
                        self.grant(handle, fed, advance.kind, (time, time), hooks);
                    }
                    break;
                }
            }
            AdvanceKind::FlushQueueRequest => {
                if let Some(barrier) = barrier {
                    // If the request/GALT alone would put the grant beyond the save, only a real
                    // delivery through the barrier can allow a flush now. Leave later copies queued
                    // (and unevaluated) if the grant must wait until the barrier lifts.
                    let exceeds_barrier =
                        advance.time > barrier && ceiling.cap().is_none_or(|cap| cap > barrier);
                    if exceeds_barrier {
                        let head = fed.first_timestamp();
                        self.deliver_timestamp_order(handle, fed, Some(barrier), None, false, hooks);
                        if fed.advance.is_some_and(|advance| advance.min_delivered.is_none()) {
                            self.summary_dirty |= fed.regulating && fed.first_timestamp() != head;
                            return;
                        }
                    }
                }
                // The grant does not cross the save. FQR must still provide all queued TSO messages,
                // including those later than the grant or the pending save (8.12, 4.19).
                self.deliver_timestamp_order(handle, fed, None, None, false, hooks);
                let times = flush_times(fed, fed.advance.unwrap_or(advance), ceiling);
                self.grant(handle, fed, advance.kind, times, hooks);
            }
        }
    }

    /// Time Advance Grant † (8.14) or Flush Queue Grant † (8.13).
    fn grant(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        kind: AdvanceKind,
        (time, optimistic): (LogicalTime, LogicalTime),
        hooks: &mut dyn TimeHooks<M>,
    ) {
        let moved = time > fed.time;
        fed.reduce_lookahead(time);
        fed.time = time;
        if kind.is_strict() {
            fed.strict_send = true;
        } else if moved {
            fed.strict_send = false;
        }
        if fed.constrained {
            let promised = if kind.is_strict() { Horizon::after(time) } else { Horizon::At(time) };
            fed.floor = fed.floor.max(promised);
        }
        fed.advance = None;
        let flush = kind == AdvanceKind::FlushQueueRequest;
        fed.optimistic = flush.then_some(optimistic);
        self.prune(fed);
        if fed.regulating {
            self.summary_dirty = true;
        }
        hooks.time_position_reached(handle, time);
        self.events.push(if flush {
            TimeEvent::FlushQueueGrant { federate: handle, time, optimistic_time: optimistic }
        } else {
            TimeEvent::TimeAdvanceGrant { federate: handle, time }
        });
    }

    fn flush_receive_order(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        hooks: &mut dyn TimeHooks<M>,
    ) {
        while let Some(queued) = fed.ro.pop_front() {
            let delivery = queued.into_delivery(handle, Order::Receive, false);
            self.emit(delivery, fed.serial, fed.time, true, hooks);
        }
    }

    /// Process eligible copies in queue order. Rejected copies do not set a floor, anchor a grant
    /// or mark a receipt; only an accepted delivery does (8.1.8, 8.10–8.13, 8.23).
    fn deliver_timestamp_order(
        &mut self,
        handle: FederateHandle,
        fed: &mut Federate<M>,
        limit: Option<LogicalTime>,
        open: Option<LogicalTime>,
        ordered: bool,
        hooks: &mut dyn TimeHooks<M>,
    ) {
        while let Some(entry) = fed.tso.first_entry() {
            let timestamp = entry.key().0;
            if limit.is_some_and(|limit| timestamp > limit) || open.is_some_and(|open| timestamp >= open) {
                break;
            }
            let delivery = entry.remove().into_delivery(handle, Order::Timestamp, !ordered);
            if !self.emit(delivery, fed.serial, fed.time, true, hooks) {
                continue;
            }
            if ordered {
                fed.floor = fed.floor.max(Horizon::At(timestamp));
            }
            if let Some(advance) = fed.advance.as_mut() {
                advance.min_delivered = Some(advance.min_delivered.map_or(timestamp, |d| d.min(timestamp)));
            }
        }
    }

    fn emit(
        &mut self,
        delivery: Delivery<M>,
        serial: u64,
        time: LogicalTime,
        queued: bool,
        hooks: &mut dyn TimeHooks<M>,
    ) -> bool {
        let Some(delivery) = hooks.prepare_delivery(delivery, queued, time) else {
            return false;
        };
        if let Some(handle) = delivery.retraction
            && let Some(record) = self.retractions.get_mut(&handle)
            && let Some(receipt) = record.receivers.get_mut(&delivery.receiver)
            && receipt.serial == serial
        {
            receipt.delivered = true;
        }
        self.events.push(TimeEvent::Deliver(delivery));
        true
    }

    /// Forgets the sent messages of `fed` whose timestamp it has passed for good: they can never be
    /// retracted again (8.22), because logical time plus actual lookahead never decreases.
    fn prune(&mut self, fed: &mut Federate<M>) {
        if !fed.regulating {
            return;
        }
        let limit = add(fed.time, fed.lookahead);
        while let Some(&(timestamp, handle)) = fed.retractable.first() {
            if timestamp > limit {
                break;
            }
            fed.retractable.pop_first();
            self.retractions.remove(&handle);
        }
    }

    fn prune_retractions(&mut self, federate: FederateHandle) {
        if let Some(mut fed) = self.federates.remove(&federate) {
            self.prune(&mut fed);
            self.federates.insert(federate, fed);
        }
    }
}

/// Grant time of a pending Next Message Request (Available): the requested time or the smallest
/// timestamp delivered or queued, whichever is smaller (8.10, 8.11).
fn next_message_time<M>(fed: &Federate<M>, advance: Advance) -> LogicalTime {
    let mut time = advance.time;
    for candidate in [advance.min_delivered, fed.first_timestamp()].into_iter().flatten() {
        time = time.min(candidate);
    }
    time
}

/// Logical time and optimistic logical time of the grant of a pending Flush Queue Request (8.12, 8.13).
fn flush_times<M>(fed: &Federate<M>, advance: Advance, ceiling: Ceiling) -> (LogicalTime, LogicalTime) {
    let optimistic = next_message_time(fed, advance);
    let mut time = optimistic;
    if let Some(cap) = ceiling.cap() {
        time = time.min(cap);
    }
    let time = time.max(fed.time);
    (time, optimistic.max(time))
}

fn unknown(federate: FederateHandle) -> RtiError {
    RtiError::internal(format!("federate {federate} is unknown to time management"))
}

fn check_lookahead(kind: TimeKind, lookahead: LogicalTimeInterval) -> RtiResult<()> {
    if lookahead.kind() != kind {
        return Err(error(ExceptionKind::InvalidLookahead, format!("lookahead is not a {kind} interval")));
    }
    if lookahead.is_negative() || !lookahead.as_f64().is_finite() {
        return Err(error(ExceptionKind::InvalidLookahead, format!("lookahead {lookahead} is not allowed")));
    }
    Ok(())
}

fn check_time(kind: TimeKind, time: LogicalTime) -> RtiResult<()> {
    if time.kind() != kind {
        return Err(error(ExceptionKind::InvalidLogicalTime, format!("logical time is not a {kind} value")));
    }
    if time > kind.final_time() {
        return Err(error(ExceptionKind::InvalidLogicalTime, format!("{time} is after the final time")));
    }
    Ok(())
}
