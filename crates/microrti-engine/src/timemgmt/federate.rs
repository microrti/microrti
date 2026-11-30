//! Time management state of one joined federate and the rules that depend on this state only: actual
//! lookahead at a future time, the lowest timestamp the federate may send, and the promise it makes to the
//! other federates (its contribution to their GALT).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use microrti_core::{LogicalTime, LogicalTimeInterval, TimeKind};
use serde::{Deserialize, Serialize};

use super::{AdvanceKind, Delivery, Horizon, Order};
use crate::handles::{FederateHandle, MessageRetractionHandle};

/// `time + interval` with the saturation of 8.1.1: a result past the final time is the final time.
pub(super) fn add(time: LogicalTime, interval: LogicalTimeInterval) -> LogicalTime {
    let last = time.kind().final_time();
    match time.checked_add(interval) {
        Ok(sum) if sum <= last => sum,
        _ => last,
    }
}

/// A message waiting in one of the two queues of a federate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Queued<M> {
    pub(super) payload: M,
    pub(super) timestamp: Option<LogicalTime>,
    pub(super) sent_order: Order,
    pub(super) retraction: Option<MessageRetractionHandle>,
    pub(super) sender: Option<FederateHandle>,
}

impl<M> Queued<M> {
    pub(super) fn into_delivery(
        self,
        receiver: FederateHandle,
        received_order: Order,
        flush: bool,
    ) -> Delivery<M> {
        Delivery {
            receiver,
            received_order,
            flush,
            payload: self.payload,
            timestamp: self.timestamp,
            sent_order: self.sent_order,
            retraction: self.retraction,
            sender: self.sender,
        }
    }
}

/// The pending request of a federate in the Time Advancing state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Advance {
    pub(super) kind: AdvanceKind,
    /// The requested time (tR of Table 1).
    pub(super) time: LogicalTime,
    /// Smallest timestamp delivered in timestamp order since the request was made.
    pub(super) min_delivered: Option<LogicalTime>,
}

/// Why the promise of a regulating federate depends on what it may still receive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Soft {
    /// Constrained with a pending Next Message Request (Available): the grant time, and with it the
    /// lowest timestamp it sends afterwards, follows the earliest message it receives.
    Next(AdvanceKind),
    /// Advancing by, or last advanced by, Flush Queue Request: the next flush can lower the optimistic
    /// logical time down to the earliest message it receives.
    Flush,
}

/// Everything time management knows about one joined federate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Federate<M> {
    /// Number of this join in the federation execution; the upper bits of its retraction handles.
    pub(super) serial: u64,
    /// Logical time (time position).
    pub(super) time: LogicalTime,
    pub(super) regulating: bool,
    /// Lookahead of an Enable Time Regulation request that is not honoured yet.
    pub(super) regulation_pending: Option<LogicalTimeInterval>,
    pub(super) constrained: bool,
    pub(super) constrained_pending: bool,
    /// Actual lookahead; zero while not regulating.
    pub(super) lookahead: LogicalTimeInterval,
    /// Requested lookahead of a Modify Lookahead reduction that is still taking effect.
    pub(super) lookahead_target: Option<LogicalTimeInterval>,
    pub(super) advance: Option<Advance>,
    /// The zero lookahead restriction of 8.1.5 applies at the current logical time.
    pub(super) strict_send: bool,
    /// Optimistic logical time of the last grant when it was a Flush Queue Grant.
    pub(super) optimistic: Option<LogicalTime>,
    /// Constrained federates: no message will be delivered in timestamp order below this.
    pub(super) floor: Horizon,
    pub(super) asynchronous: bool,
    /// Federate save or restore in progress: nothing is delivered or granted.
    pub(super) suspended: bool,
    /// Timestamp-order queue, keyed by (timestamp, submission sequence number); the most significant
    /// bit of the number is set for a message that goes behind the others of its timestamp.
    pub(super) tso: BTreeMap<(LogicalTime, u64), Queued<M>>,
    /// Receive-order queue, first in first out.
    pub(super) ro: VecDeque<Queued<M>>,
    /// Number of retraction handles issued to this federate.
    pub(super) next_retraction: u64,
    /// Sent timestamp-order messages that may still be retracted, oldest timestamp first.
    pub(super) retractable: BTreeSet<(LogicalTime, MessageRetractionHandle)>,
}

impl<M> Federate<M> {
    pub(super) fn new(kind: TimeKind, serial: u64) -> Self {
        Self {
            serial,
            time: kind.initial(),
            regulating: false,
            regulation_pending: None,
            constrained: false,
            constrained_pending: false,
            lookahead: kind.zero(),
            lookahead_target: None,
            advance: None,
            strict_send: false,
            optimistic: None,
            floor: Horizon::At(kind.initial()),
            asynchronous: false,
            suspended: false,
            tso: BTreeMap::new(),
            ro: VecDeque::new(),
            next_retraction: 0,
            retractable: BTreeSet::new(),
        }
    }

    /// Smallest timestamp in the timestamp-order queue.
    pub(super) fn first_timestamp(&self) -> Option<LogicalTime> {
        self.tso.first_key_value().map(|(key, _)| key.0)
    }

    /// May receive-order messages be delivered now (Receive Message #1 and #2 of Figure 17)? A
    /// constrained federate that is becoming regulating is included: 8.2 makes that an implicit Time
    /// Advance Request Available.
    pub(super) fn receive_order_eligible(&self) -> bool {
        !self.suspended
            && (!self.constrained
                || self.asynchronous
                || self.advance.is_some()
                || self.regulation_pending.is_some())
    }

    /// Is there anything the manager could do for this federate when the situation changes?
    pub(super) fn wants_attention(&self) -> bool {
        !self.suspended
            && (self.advance.is_some()
                || self.constrained_pending
                || self.regulation_pending.is_some()
                || !self.ro.is_empty())
    }

    /// Actual lookahead the federate would have at `time` (8.20, 8.13.4 a, 8.14.4 a): a pending
    /// reduction shrinks it by the logical time advanced, down to the requested value.
    pub(super) fn lookahead_at(&self, time: LogicalTime) -> LogicalTimeInterval {
        let Some(target) = self.lookahead_target else { return self.lookahead };
        if time <= self.time {
            return self.lookahead;
        }
        let zero = self.time.kind().zero();
        let remaining = match self.time.distance(time) {
            Ok(advanced) => match self.lookahead.checked_sub(advanced) {
                Ok(rest) if rest > zero => rest,
                _ => zero,
            },
            Err(_) => zero,
        };
        remaining.max(target)
    }

    /// Lowest timestamp the federate could send from logical time `time`: `time` plus the lookahead it
    /// has there; with zero lookahead and `strict`, the next time after `time` (8.1.5).
    pub(super) fn out_at(&self, time: LogicalTime, strict: bool) -> Horizon {
        let lookahead = self.lookahead_at(time);
        if !lookahead.is_zero() {
            Horizon::At(add(time, lookahead))
        } else if strict {
            Horizon::after(time)
        } else {
            Horizon::At(time)
        }
    }

    /// Does the zero lookahead restriction apply after a grant of `kind` to `time`? Time Advance Request
    /// and Next Message Request impose it; the other services keep it only when the logical time does
    /// not move (8.1.5).
    pub(super) fn strict_after(&self, kind: AdvanceKind, time: LogicalTime) -> bool {
        kind.is_strict() || (time == self.time && self.strict_send)
    }

    /// Lowest timestamp the federate could send from its current logical time.
    pub(super) fn base(&self) -> Horizon {
        self.out_at(self.time, self.strict_send)
    }

    /// Lowest timestamp of a timestamp-order message the federate may send right now (Table 1): bound
    /// by the requested time while advancing, by the optimistic logical time after a Flush Queue Grant,
    /// by the logical time otherwise.
    pub(super) fn send_bound(&self) -> Horizon {
        match (self.advance, self.optimistic) {
            (Some(advance), _) => self.out_at(advance.time, self.strict_after(advance.kind, advance.time)),
            (None, Some(optimistic)) => self.out_at(optimistic, optimistic == self.time && self.strict_send),
            (None, None) => self.base(),
        }
    }

    /// Whether, and why, the promise of this regulating federate follows the messages it receives.
    pub(super) fn soft(&self) -> Option<Soft> {
        match self.advance {
            Some(advance) if advance.kind.is_next_message() && self.constrained => {
                Some(Soft::Next(advance.kind))
            }
            Some(advance) if advance.kind == AdvanceKind::FlushQueueRequest => Some(Soft::Flush),
            Some(_) => None,
            None => match self.optimistic {
                Some(optimistic) if optimistic > self.time => Some(Soft::Flush),
                _ => None,
            },
        }
    }

    /// The promise if the earliest message the federate still receives had timestamp `incoming`.
    /// Monotonic in `incoming`.
    pub(super) fn relay(&self, soft: Soft, incoming: Horizon) -> Horizon {
        match (soft, incoming) {
            (_, Horizon::Never) => Horizon::Never,
            (Soft::Next(kind), Horizon::At(time)) => {
                let time = time.max(self.time);
                self.out_at(time, self.strict_after(kind, time))
            }
            // The lookahead may be modified down to zero before the next request (8.20), so beyond the
            // promise already made at the current logical time only the incoming timestamp counts.
            (Soft::Flush, Horizon::At(time)) => self.base().max(Horizon::At(time)),
        }
    }

    /// The promise of this regulating federate when nothing is received any more: no timestamp-order
    /// message it sends from now on has a smaller timestamp.
    pub(super) fn own_ceiling(&self) -> Horizon {
        match self.soft() {
            None => match self.advance {
                Some(advance) => self.out_at(advance.time, self.strict_after(advance.kind, advance.time)),
                None => self.base(),
            },
            Some(soft) => {
                let mut cap = match self.advance {
                    Some(advance) => advance.min_delivered.map_or(advance.time, |d| d.min(advance.time)),
                    None => self.optimistic.unwrap_or(self.time),
                };
                if let Some(first) = self.first_timestamp() {
                    cap = cap.min(first);
                }
                self.relay(soft, Horizon::At(cap))
            }
        }
    }

    /// The promise of this regulating federate when `lowest_other` is the lowest promise among the other
    /// regulating federates (8.1.6: its contribution to the GALT of every other federate).
    pub(super) fn bound(&self, lowest_other: Horizon) -> Horizon {
        match self.soft() {
            None => self.own_ceiling(),
            Some(soft) => self.own_ceiling().min(self.relay(soft, lowest_other)),
        }
    }

    /// A sent message can be retracted only while its timestamp is larger than this (8.22).
    pub(super) fn retraction_limit(&self) -> LogicalTime {
        let from = self.advance.map_or(self.time, |advance| advance.time);
        add(from, self.lookahead)
    }

    /// Applies a pending lookahead reduction for an advance of the logical time to `time`.
    pub(super) fn reduce_lookahead(&mut self, time: LogicalTime) {
        if let Some(target) = self.lookahead_target {
            let lookahead = self.lookahead_at(time);
            if lookahead <= target {
                self.lookahead = target;
                self.lookahead_target = None;
            } else {
                self.lookahead = lookahead;
            }
        }
    }
}
