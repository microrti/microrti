//! The delivery seam: the single place where a callback is handed to a joined federate.
//!
//! ```ignore
//! federation.deliver(federate, callback, DeliveryClass::Callback);            // an ordinary callback
//! federation.deliver(federate, callback, DeliveryClass::Message(info));       // reflect, receive, remove
//! ```
//!
//! No other code pushes a callback of a federation execution to a connection outbox.
//!
//! # Staging
//!
//! `deliver` does not reach the connection: it stages the callback in the federation execution.
//! `dispatch` commits the staged callbacks when the handler of the service has succeeded and discards
//! them when it has answered with an exception. A handler therefore cannot leave a partial effect on
//! the federates behind. Code that runs outside a service invocation
//! ([`federate_lost`](super::federate_lost), `Rti::tick`) commits with `Rti::commit_deliveries` itself.
//!
//! # Time management (clause 8)
//!
//! Only the commit ([`Federation::take_staged_deliveries`]) talks to the time manager, so that a
//! discarded service leaves nothing in its queues:
//!
//! 1. the retraction handles the service handed out ([`Federation::retraction_for`]) are registered;
//! 2. what the time manager produced while the service ran (grants, messages released by a clause 8
//!    service) becomes callbacks;
//! 3. the staged callbacks follow in the order of the `deliver` calls: an ordinary callback as it is; a
//!    message is submitted to the time manager, which delivers it at once or queues it in the
//!    receive-order or timestamp-order queue of the receiver (8.1.4, 8.1.6, Figure 17);
//! 4. the time manager is brought in line with the federation save the service leaves behind
//!    (`align_time_with_save_state` in `time.rs`) and settles: the messages and grants that are
//!    due now follow, in the order the time management component documents (federates by handle;
//!    receive-order messages, timestamp-order messages, grant);
//! 5. while a federation save still has federates to instruct, the save state machine looks at the
//!    temporal state again (`coordination_time_state_changed`, 4.20); the Initiate Federate Save †
//!    callbacks it stages are taken up at step 3.
//!
//! # Federation save and restore (4.1.1)
//!
//! Everything that leaves passes through the hold layer (`hold_back`, `hold.rs`): a callback for a
//! federate that saves or restores waits there, the messages and grants of time management like any
//! other, in the order of delivery. The callbacks of step 4 pass it before step 5, so that what a
//! federate received before it was instructed to save reaches it before Initiate Federate Save †; the
//! grant of the advance it was instructed in follows Federation Saved †.
//!
//! A message callback gets its sent order type, received order type and retraction designator when it
//! leaves the time manager (12.10): the received order type is only known then. A message that waited
//! in a queue is filtered again with what the receiver knows and subscribes at that moment (8.1.8).
//! A callback that then waits in the hold layer is not filtered a second time: the message was
//! eligible for delivery when it left the time manager, which is the moment 8.1.8 names, and a federate
//! that saves or restores cannot change its subscriptions or its regions before the release (every
//! service that could is refused with `SaveInProgress` or `RestoreInProgress`).
//!
//! # Regions (clause 9)
//!
//! A reflection or an interaction is staged with a copy of its update region set
//! ([`Federation::deliver_with_regions`], `SentRegions`): the realizations with the range bounds
//! committed when the service was invoked (9.1.5 s 2, 9.1.3.3 a). The copy stays with the message in
//! the queues and in a snapshot. At delivery it is compared with the subscription regions of the
//! receiver as they are committed then (8.1.8), and it is what the receiver is conveyed when its Convey
//! Region Designator Sets switch is enabled at that moment (9.1.7).
//!
//! The hooks of the services that send messages:
//!
//! * [`Federation::check_timestamp`]: nothing left to check; the constraint depends on the preferred
//!   order type, see `Federation::check_message_timestamp` in `time.rs`;
//! * [`Federation::sent_order_type`]: Table 2 of 8.1.4;
//! * [`Federation::retraction_for`]: the message retraction designator of a service invocation;
//! * [`Federation::received_order_type`]: Table 3 of 8.1.4, as it would be decided now;
//! * [`Federation::deliver`] with [`MessageInfo`]; [`Federation::deliver_with_regions`] for a
//!   reflection or an interaction.

use microrti_core::{LogicalTime, RtiResult};
use microrti_fom::OrderType;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::time::{QueuedCallback, order_of, order_type_of, sent_message};
use crate::conn::ConnId;
use crate::convert;
use crate::handles::{FederateHandle, MessageRetractionHandle};
use crate::regions::SentRegions;
use crate::timemgmt::{Order, SentMessage};

/// What time management needs to know about a message (8.1.3): a callback that corresponds to an Update
/// Attribute Values, Send Interaction, Send Directed Interaction or Delete Object Instance invocation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MessageInfo {
    /// The federate that sent the message; `None` when the RTI itself is the source (MOM).
    pub(crate) sender: Option<FederateHandle>,
    /// The timestamp the sender supplied, if any.
    pub(crate) timestamp: Option<LogicalTime>,
    /// The preferred order type of the data in the message (8.1.4 a).
    pub(crate) preferred_order: OrderType,
    /// The order type of the sent message, as [`Federation::sent_order_type`] decided.
    pub(crate) sent_order: OrderType,
    /// The retraction designator of the sent message; present only for a timestamp-order message.
    pub(crate) retraction: Option<MessageRetractionHandle>,
}

/// The kind of callback that is delivered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DeliveryClass {
    /// An ordinary callback: discovery, name reservation results, advisories, confirmations... It is
    /// not a message in the sense of 8.1.3: it is never queued and reaches the federate in any temporal
    /// state.
    Callback,
    /// A message: Reflect Attribute Values †, Receive Interaction †, Receive Directed Interaction † or
    /// Remove Object Instance †. Time management decides when it is delivered.
    Message(MessageInfo),
}

/// Delivery state of a federation execution: what the service that is running has staged. It never is
/// part of a snapshot, because no service runs across a save; the queued messages are in the time
/// manager.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Delivery {
    #[serde(skip)]
    staged: Vec<(FederateHandle, Callback, DeliveryClass, Option<SentRegions>)>,
    /// The timestamp-order messages for which the running service got a retraction designator.
    #[serde(skip)]
    planned: Vec<SentMessage>,
}

impl Delivery {
    /// Number of staged callbacks.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn staged_len(&self) -> usize {
        self.staged.len()
    }
}

impl Federation {
    /// Hands a callback to a joined federate. Every callback of a federation execution goes through
    /// this function.
    ///
    /// For a message carried by one of the callback alternatives with timestamp, the sent order type,
    /// the received order type and the retraction designator of the callback are filled in when the
    /// message is delivered (12.10): the caller builds the callback without them.
    pub(crate) fn deliver(&mut self, to: FederateHandle, callback: Callback, class: DeliveryClass) {
        self.delivery.staged.push((to, callback, class, None));
    }

    /// [`Federation::deliver`] for a Reflect Attribute Values † or Receive Interaction † message, with
    /// the copy of the update region set it was sent with (`sent_regions_of_update`,
    /// `sent_regions_of_interaction` in `time.rs`). The copy decides, with the subscription regions of
    /// the receiver at that moment, whether a message that waited in a queue is delivered (8.1.8), and
    /// gives the regions it conveys (9.1.7).
    pub(crate) fn deliver_with_regions(
        &mut self,
        to: FederateHandle,
        callback: Callback,
        message: MessageInfo,
        sent_regions: &SentRegions,
    ) {
        let class = DeliveryClass::Message(message);
        self.delivery.staged.push((to, callback, class, Some(sent_regions.clone())));
    }

    /// The timestamp of a message was decoded as a value of the time representation of the federation
    /// execution; whether it is acceptable depends on the order type the message is sent with:
    /// `Federation::check_message_timestamp`. Kept for the callers of the kernel.
    pub(crate) fn check_timestamp(&self, sender: FederateHandle, timestamp: LogicalTime) -> RtiResult<()> {
        let _ = (sender, timestamp);
        Ok(())
    }

    /// The order type of a sent message (Table 2 of 8.1.4): timestamp order when the preferred order
    /// type is timestamp order, the sender is time-regulating and a timestamp was supplied. A timestamp
    /// the sender may not use in timestamp order (`Federation::check_message_timestamp` refuses it)
    /// never enters a timestamp-order queue: such a message is sent in receive order.
    pub(crate) fn sent_order_type(
        &self,
        sender: Option<FederateHandle>,
        preferred: OrderType,
        timestamp: Option<LogicalTime>,
    ) -> OrderType {
        let Some(sender) = sender else { return OrderType::Receive };
        let order = self.time.manager.check_send(sender, timestamp, order_of(preferred));
        order_type_of(order.unwrap_or(Order::Receive))
    }

    /// The order type of a received message (Table 3 of 8.1.4), as it would be decided now: timestamp
    /// order when the message was sent in timestamp order and the receiver is time-constrained. What a
    /// callback carries is decided when the message is delivered.
    #[cfg_attr(not(test), allow(dead_code))] // a hook of the kernel, for the callers to come
    pub(crate) fn received_order_type(&self, receiver: FederateHandle, message: &MessageInfo) -> OrderType {
        if message.sent_order == OrderType::TimeStamp && self.time.manager.is_time_constrained(receiver) {
            OrderType::TimeStamp
        } else {
            OrderType::Receive
        }
    }

    /// The message retraction designator of a service invocation that sends messages (6.10, 6.12,
    /// 6.14, 6.16, 9.12). `timestamp_order` tells whether at least one of its messages is sent in
    /// timestamp order; only then is there a designator, the same for all those messages. It becomes
    /// usable for Retract (8.22) when the service succeeds.
    pub(crate) fn retraction_for(
        &mut self,
        sender: Option<FederateHandle>,
        timestamp: Option<LogicalTime>,
        timestamp_order: bool,
    ) -> Option<MessageRetractionHandle> {
        if !timestamp_order {
            return None;
        }
        let (sender, timestamp) = (sender?, timestamp?);
        let planned = self.delivery.planned.iter().filter(|sent| sent.sender == Some(sender)).count();
        let planned = u64::try_from(planned).unwrap_or(u64::MAX);
        let sent = self.time.manager.plan_send(sender, Some(timestamp), Order::Timestamp, planned).ok()?;
        let handle = sent.retraction?;
        self.delivery.planned.push(sent);
        Some(handle)
    }

    /// Commits the staged callbacks: passes the messages through time management (see the module
    /// documentation) and returns every callback that is due now with the connection of its federate,
    /// in the order of delivery. Callbacks for a federate that is not joined any more are dropped.
    pub(crate) fn take_staged_deliveries(&mut self) -> Vec<(ConnId, Callback)> {
        // What leaves now, and what was produced since the last pass through the hold layer.
        let mut leaving: Vec<(FederateHandle, Callback)> = Vec::new();
        let mut ready: Vec<(FederateHandle, Callback)> = Vec::new();
        for sent in std::mem::take(&mut self.delivery.planned) {
            self.time.manager.register_send(&sent);
        }
        let released = self.time.manager.take_events();
        Self::absorb_time_events(released, &mut ready);
        loop {
            let staged = std::mem::take(&mut self.delivery.staged);
            self.with_time_manager(|manager, hooks| {
                for (to, callback, class, sent_regions) in staged {
                    match class {
                        DeliveryClass::Callback => ready.push((to, callback)),
                        DeliveryClass::Message(info) => {
                            let message = QueuedCallback { callback, sent_regions };
                            manager.submit(to, message, &sent_message(&info), hooks);
                            Self::absorb_time_events(manager.take_events(), &mut ready);
                        }
                    }
                }
            });
            // A save that has federates left to instruct holds grants in the time manager; when it has
            // none any more, what was held follows the callbacks staged so far.
            self.align_time_with_save_state();
            let due = self.with_time_manager(|manager, hooks| manager.drain_events(hooks));
            Self::absorb_time_events(due, &mut ready);
            if self.coordination.save_initiation_pending() {
                // 4.20: the federates whose temporal state now allows it are instructed to save. What
                // they were handed before leaves before Initiate Federate Save †.
                let passed = self.hold_back(std::mem::take(&mut ready)); // HOLD (4.1.1): see hold.rs
                leaving.extend(passed);
                self.coordination_time_state_changed();
            }
            if self.delivery.staged.is_empty() {
                break;
            }
        }
        self.settle_scheduled_deletions();
        let passed = self.hold_back(ready); // HOLD (4.1.1): see hold.rs
        leaving.extend(passed);
        self.mom_count_deliveries(&leaving); // MOM (clause 11): what the federates are invoked with
        leaving
            .into_iter()
            .filter_map(|(federate, callback)| Some((self.federates.get(&federate)?.conn(), callback)))
            .collect()
    }

    /// Drops the staged callbacks: the service that produced them answered with an exception. The
    /// retraction designators it was given are free again.
    pub(crate) fn discard_staged_deliveries(&mut self) {
        self.delivery.staged.clear();
        self.delivery.planned.clear();
        self.mom_federates.discard(); // MOM (clause 11): a failed service counts for nothing
    }
}

/// Fills the order types and the retraction designator into a callback alternative with timestamp. The
/// alternatives without timestamp have no such fields (12.10). A retraction designator is provided if
/// and only if the sent order type is timestamp order (6.11, 6.13, 6.17).
pub(super) fn stamp_message(
    callback: &mut Callback,
    sent_order: OrderType,
    received_order: OrderType,
    retraction: Option<MessageRetractionHandle>,
) {
    let sent = convert::order_type_to_proto(sent_order) as i32;
    let received = convert::order_type_to_proto(received_order) as i32;
    let retraction =
        retraction.filter(|_| sent_order == OrderType::TimeStamp).map(MessageRetractionHandle::to_proto);
    match callback {
        Callback::ReflectAttributeValuesWithTime(message) => {
            message.sent_order_type = sent;
            message.received_order_type = received;
            message.optional_retraction = retraction;
        }
        Callback::ReceiveInteractionWithTime(message) => {
            message.sent_order_type = sent;
            message.received_order_type = received;
            message.optional_retraction = retraction;
        }
        Callback::ReceiveDirectedInteractionWithTime(message) => {
            message.sent_order_type = sent;
            message.received_order_type = received;
            message.optional_retraction = retraction;
        }
        Callback::RemoveObjectInstanceWithTime(message) => {
            message.sent_order_type = sent;
            message.received_order_type = received;
            message.optional_retraction = retraction;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use microrti_core::LogicalTimeInterval;
    use microrti_proto as proto;

    use super::*;
    use crate::federation::tests::restaurant;

    fn removal_with_time() -> Callback {
        Callback::RemoveObjectInstanceWithTime(proto::RemoveObjectInstanceWithTime::default())
    }

    fn stamped(sent: proto::OrderType, received: proto::OrderType, handle: Option<u64>) -> Callback {
        Callback::RemoveObjectInstanceWithTime(proto::RemoveObjectInstanceWithTime {
            sent_order_type: sent as i32,
            received_order_type: received as i32,
            optional_retraction: handle.map(|handle| MessageRetractionHandle(handle).to_proto()),
            ..Default::default()
        })
    }

    #[test]
    fn stamping_follows_the_order_types() {
        let handle = MessageRetractionHandle(9);
        let mut callback = removal_with_time();
        stamp_message(&mut callback, OrderType::TimeStamp, OrderType::Receive, Some(handle));
        assert_eq!(callback, stamped(proto::OrderType::Timestamp, proto::OrderType::Receive, Some(9)));

        // Sent in receive order: no retraction designator, whatever the caller passed.
        let mut callback = Callback::ReflectAttributeValuesWithTime(Default::default());
        stamp_message(&mut callback, OrderType::Receive, OrderType::Receive, Some(handle));
        let Callback::ReflectAttributeValuesWithTime(message) = &callback else { unreachable!() };
        assert_eq!(message.optional_retraction, None);
        assert_eq!(message.sent_order_type, proto::OrderType::Receive as i32);

        // An alternative without timestamp is left alone.
        let plain = Callback::RemoveObjectInstance(proto::RemoveObjectInstance::default());
        let mut callback = plain.clone();
        stamp_message(&mut callback, OrderType::TimeStamp, OrderType::TimeStamp, Some(handle));
        assert_eq!(callback, plain);
    }

    #[test]
    fn deliveries_are_staged_in_order_and_resolved_to_connections() {
        let (mut federation, [a, b, c]) = restaurant();
        let time = LogicalTime::Float64(1.0);
        let sent_order = federation.sent_order_type(Some(a), OrderType::TimeStamp, Some(time));
        assert_eq!(sent_order, OrderType::Receive, "nobody is time-regulating");
        assert_eq!(federation.retraction_for(Some(a), Some(time), false), None);
        assert_eq!(federation.check_timestamp(a, LogicalTime::Float64(-5.0)), Ok(()));
        let info = MessageInfo {
            sender: Some(a),
            timestamp: Some(time),
            preferred_order: OrderType::TimeStamp,
            sent_order,
            retraction: None,
        };
        assert_eq!(federation.received_order_type(c, &info), OrderType::Receive);
        federation.deliver(c, removal_with_time(), DeliveryClass::Message(info));
        let discovery = Callback::DiscoverObjectInstance(proto::DiscoverObjectInstance::default());
        federation.deliver(b, discovery.clone(), DeliveryClass::Callback);
        federation.deliver(c, discovery.clone(), DeliveryClass::Callback);
        assert_eq!(federation.delivery.staged_len(), 3);

        // b resigns before the commit: what was staged for it is dropped.
        federation.remove_federate(b);
        let committed = federation.take_staged_deliveries();
        assert_eq!(committed, [(3, removal_with_time()), (3, discovery)]);
        assert_eq!(federation.delivery.staged_len(), 0);

        federation.deliver(a, removal_with_time(), DeliveryClass::Callback);
        federation.discard_staged_deliveries();
        assert!(federation.take_staged_deliveries().is_empty());
    }

    #[test]
    fn messages_follow_the_order_types_of_sender_and_receiver() {
        let (mut federation, [a, b, c]) = restaurant();
        let lookahead = LogicalTimeInterval::Float64(1.0);
        federation
            .with_time_manager(|manager, hooks| manager.enable_time_regulation(a, lookahead, hooks))
            .unwrap();
        federation.with_time_manager(|manager, hooks| manager.enable_time_constrained(b, hooks)).unwrap();
        assert_eq!(federation.take_staged_deliveries().len(), 2, "the two confirmations");

        // Table 2: preferred order, time regulation and a timestamp are all needed.
        let time = Some(LogicalTime::Float64(3.0));
        assert_eq!(federation.sent_order_type(Some(a), OrderType::TimeStamp, time), OrderType::TimeStamp);
        assert_eq!(federation.sent_order_type(Some(a), OrderType::Receive, time), OrderType::Receive);
        assert_eq!(federation.sent_order_type(Some(a), OrderType::TimeStamp, None), OrderType::Receive);
        assert_eq!(federation.sent_order_type(Some(b), OrderType::TimeStamp, time), OrderType::Receive);
        assert_eq!(federation.sent_order_type(None, OrderType::TimeStamp, time), OrderType::Receive);
        // Below its lookahead a cannot send in timestamp order.
        let early = Some(LogicalTime::Float64(0.5));
        assert_eq!(federation.sent_order_type(Some(a), OrderType::TimeStamp, early), OrderType::Receive);
        assert_eq!(federation.retraction_for(Some(a), early, true), None);

        // One designator per invocation; a second invocation of the same service gets the next one.
        let first = federation.retraction_for(Some(a), time, true).expect("sent in timestamp order");
        let second = federation.retraction_for(Some(a), time, true).expect("sent in timestamp order");
        assert_ne!(first, second);
        assert_eq!(federation.retraction_for(None, time, true), None);
        assert_eq!(federation.retraction_for(Some(a), None, true), None);

        let info = MessageInfo {
            sender: Some(a),
            timestamp: time,
            preferred_order: OrderType::TimeStamp,
            sent_order: OrderType::TimeStamp,
            retraction: Some(first),
        };
        // Table 3: b is time-constrained, c is not.
        assert_eq!(federation.received_order_type(b, &info), OrderType::TimeStamp);
        assert_eq!(federation.received_order_type(c, &info), OrderType::Receive);
        federation.deliver(b, removal_with_time(), DeliveryClass::Message(info));
        federation.deliver(c, removal_with_time(), DeliveryClass::Message(info));
        let (timestamp, receive) = (proto::OrderType::Timestamp, proto::OrderType::Receive);
        assert_eq!(federation.take_staged_deliveries(), [(3, stamped(timestamp, receive, Some(first.0)))]);
        assert_eq!(federation.time_status(b).unwrap().timestamp_order_queue, 1);

        // b receives it in timestamp order when its logical time gets there.
        let to = LogicalTime::Float64(5.0);
        federation
            .with_time_manager(|manager, hooks| {
                manager.request_advance(a, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, to, hooks)
            })
            .unwrap();
        federation
            .with_time_manager(|manager, hooks| {
                manager.request_advance(b, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, to, hooks)
            })
            .unwrap();
        let committed = federation.take_staged_deliveries();
        assert_eq!(committed.len(), 3, "grant of a, message and grant of b");
        assert_eq!(committed[1], (2, stamped(timestamp, timestamp, Some(first.0))));
        // Both designators were registered; logical time plus lookahead has passed their timestamp.
        for handle in [first, second] {
            let refused = federation.retract_message(a, handle).expect_err("5 + 1 has passed 3");
            assert_eq!(refused.kind, microrti_core::ExceptionKind::MessageCanNoLongerBeRetracted);
        }
    }
}
