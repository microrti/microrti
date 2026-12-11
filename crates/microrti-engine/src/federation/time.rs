//! Time management of a federation execution (clause 8): the glue between the self-contained
//! [`timemgmt`](crate::timemgmt) component and the rest of the federation state.
//!
//! * [`TimeState`] (in [`Federation`]): the [`TimeManager`] with the temporal state of every joined
//!   federate and the message queues; the preferred order types a federate chose for itself (8.25,
//!   8.26); the deletions of object instances that were sent in timestamp order and have not taken
//!   effect everywhere (6.16.4 c, 6.17.4 c).
//! * Messages (reflect, receive, receive directed, remove) are staged by `Federation::deliver` and reach
//!   the time manager when the service that sent them has succeeded (`delivery.rs`). What the time
//!   manager hands out comes back here as events and becomes callbacks: [`Federation::absorb_time_events`].
//! * The operations of the clause 8 services that touch more than the time manager, the checks of the
//!   services that send messages with a timestamp, and the helpers the other service groups call.
//!
//! # For the other service groups
//!
//! * `InvalidLogicalTime` of a service that sends a message: `check_message_timestamp(sender, preferred,
//!   timestamp)?` after all other checks (or the variants for updates, interactions and deletions).
//! * Preferred order type: of an instance attribute, `InstanceAttribute::order`; for a new owner,
//!   `default_attribute_order(owner, attribute)` (8.24, 8.25); of an interaction a federate sends,
//!   `interaction_order(sender, class)` (8.26).
//! * State of a federate: `is_time_advancing`, `is_time_regulating`, `is_time_constrained`,
//!   `logical_time`, `time_status` (MOM), `any_time_managed`, `last_known_time_position` (4.1.6).
//! * A message that waited in a queue is filtered again when it is delivered (8.1.8): what the receiver
//!   knows is checked here, its subscriptions, with and without regions, by
//!   `Federation::filter_by_current_subscriptions` and its variant with regions (`declaration.rs`).
//!
//! # Regions (clause 9)
//!
//! Which regions count for a message that waits (8.1.8, 9.1.5 s 2, 9.1.3.3 a, 9.1.7):
//!
//! * the sender's side is fixed when the service is invoked: a copy of the update region set of the
//!   passel, or of the regions of Send Interaction With Regions, with the range bounds committed then
//!   (`sent_regions_of_update`, `sent_regions_of_interaction`, kept in [`QueuedCallback`]). A later
//!   commit, a deleted region, a lost association or the resignation of the sender changes nothing;
//! * the receiver's side is read when the message is delivered: its subscriptions of that moment, the
//!   regions they use and the range bounds it has committed by then;
//! * the regions conveyed to the receiver are that copy, if its Convey Region Designator Sets switch is
//!   enabled when the callback is invoked.
//!
//! A deletion sent in timestamp order keeps the update region associations of the instance until the
//! deletion has taken effect for its owners; what a federate lost when it stopped knowing the instance
//! does not come back with a retraction (9.1.3.2 a).
//!
//! # Federation save and restore
//!
//! The save state machine reads the temporal state through `time_facts`, `is_valid_tso_timestamp` and
//! `has_received_tso_through` (its `TimeView` in `coordination.rs` forwards to them), and decides who is
//! instructed to save and when (4.19, 4.20). [`Federation::align_time_with_save_state`], called at
//! every commit, makes the time manager follow:
//!
//! * a save with timestamp that has federates left to instruct is the save barrier of the time manager:
//!   a constrained federate whose next grant would cross the barrier stays in the Time Advancing state
//!   with only messages through the save time delivered. A flush that can still grant at or before the
//!   save drains its whole queue (4.19, 8.12);
//! * a save without timestamp that has federates left to instruct holds the advance of constrained
//!   federates: one that requests an advance stays in the Time Advancing state and is instructed;
//! * a federate that saves or restores is not held here: what the time manager hands out for it (the
//!   grant of the advance it was instructed in, messages) waits in the hold layer (`hold.rs`) with its
//!   other callbacks, in the order of delivery, and follows Federation Saved † or Federation Restored †.
//!   A snapshot has the time manager (logical times, lookaheads, pending requests, queued messages) and
//!   the hold queues.

use std::collections::{BTreeMap, BTreeSet};

use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult, TimeKind};
use microrti_fom::OrderType;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Federation;
use super::delivery::{MessageInfo, stamp_message};
use super::discovery::DiscoveryScope;
use super::federate::Federate;
use super::ownership::Owner;
use crate::convert;
use crate::coordination::{PendingAdvance, TimeFacts};
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, MessageRetractionHandle, ObjectClassHandle,
    ObjectInstanceHandle, RegionHandle,
};
use crate::regions::{SentRegions, UsedRegions};
use crate::timemgmt::{Delivery, Order, SentMessage, TimeEvent, TimeHooks, TimeManager, TimeStatus};

/// A message waiting in a queue of the time manager: the callback as built by the sending service, and
/// for a reflection or an interaction the copy of the update region set it was sent with (8.1.8,
/// 9.1.7). A snapshot holds the protobuf encoding of the callback and the copy.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QueuedCallback {
    /// The callback, without the arguments that are decided at delivery (12.10).
    pub(crate) callback: Callback,
    /// The regions used for the update or for sending the interaction, as they were then; `None` for
    /// the messages that have none (remove, directed interaction).
    pub(crate) sent_regions: Option<SentRegions>,
}

impl Serialize for QueuedCallback {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let message = proto::CallbackRequest { callback_request: Some(self.callback.clone()) };
        (proto::Message::encode_to_vec(&message), &self.sent_regions).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for QueuedCallback {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (bytes, sent_regions) = <(Vec<u8>, Option<SentRegions>)>::deserialize(deserializer)?;
        let message = <proto::CallbackRequest as proto::Message>::decode(bytes.as_slice())
            .map_err(serde::de::Error::custom)?;
        let callback = message
            .callback_request
            .ok_or_else(|| serde::de::Error::custom("a queued callback without alternative"))?;
        Ok(Self { callback, sent_regions })
    }
}

/// The preferred order types a federate has chosen for what it sends; everything else follows the FDD.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct OrderPreferences {
    /// Default order type of class attributes, for the instance attributes it comes to own (8.25).
    attributes: BTreeMap<AttributeHandle, OrderType>,
    /// Order type of the interactions it sends, per interaction class (8.26).
    interactions: BTreeMap<InteractionClassHandle, OrderType>,
}

/// What a federate lost when it stopped knowing an object instance whose deletion is scheduled; given
/// back when the deletion is retracted (8.22).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Forgotten {
    class: ObjectClassHandle,
    owned: BTreeSet<AttributeHandle>,
}

/// A Delete Object Instance that was sent in timestamp order (6.16.4 c): the object instance stays in
/// the federation execution until every federate that knew it has stopped knowing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ScheduledDeletion {
    timestamp: LogicalTime,
    deleter: FederateHandle,
    retraction: MessageRetractionHandle,
    forgotten: BTreeMap<FederateHandle, Forgotten>,
}

/// Time management state of a federation execution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TimeState {
    /// Temporal state of the federates, message queues, retraction records.
    pub(crate) manager: TimeManager<QueuedCallback>,
    preferences: BTreeMap<FederateHandle, OrderPreferences>,
    scheduled_deletions: BTreeMap<ObjectInstanceHandle, ScheduledDeletion>,
    /// Object instances a federate was told to remove by a message that a Flush Queue Request delivered
    /// ahead of its logical time: it knows them until it reaches the timestamp (6.17.4 c).
    deferred_removals: BTreeMap<FederateHandle, BTreeMap<ObjectInstanceHandle, LogicalTime>>,
    /// A requested federation save has a hold on the time manager (save barrier or hold of advances):
    /// see [`Federation::align_time_with_save_state`].
    gated: bool,
}

impl TimeState {
    /// Time management of a new federation execution.
    pub(crate) fn new(kind: TimeKind, non_regulated_grant: bool) -> Self {
        Self {
            manager: TimeManager::new(kind, non_regulated_grant),
            preferences: BTreeMap::new(),
            scheduled_deletions: BTreeMap::new(),
            deferred_removals: BTreeMap::new(),
            gated: false,
        }
    }
}

pub(super) fn order_of(order: OrderType) -> Order {
    match order {
        OrderType::Receive => Order::Receive,
        OrderType::TimeStamp => Order::Timestamp,
    }
}

pub(super) fn order_type_of(order: Order) -> OrderType {
    match order {
        Order::Receive => OrderType::Receive,
        Order::Timestamp => OrderType::TimeStamp,
    }
}

/// What the time manager needs to know about a staged message.
pub(super) fn sent_message(info: &MessageInfo) -> SentMessage {
    SentMessage {
        sender: info.sender,
        timestamp: info.timestamp,
        order: order_of(info.sent_order),
        retraction: info.retraction.filter(|_| info.sent_order == OrderType::TimeStamp),
    }
}

fn time_callback(time: LogicalTime) -> Option<proto::LogicalTime> {
    Some(convert::encode_time(time))
}

/// Sets the Set of Sent Region Designators of a reflection or of an interaction (9.1.7, 12.10).
fn convey_sent_regions(callback: &mut Callback, conveyed: Option<proto::ConveyedRegionSet>) {
    match callback {
        Callback::ReflectAttributeValues(message) => message.optional_sent_regions = conveyed,
        Callback::ReflectAttributeValuesWithTime(message) => message.optional_sent_regions = conveyed,
        Callback::ReceiveInteraction(message) => message.optional_sent_regions = conveyed,
        Callback::ReceiveInteractionWithTime(message) => message.optional_sent_regions = conveyed,
        _ => {}
    }
}

/// The object instance a Remove Object Instance † callback is about.
fn removed_instance(callback: &Callback) -> Option<ObjectInstanceHandle> {
    match callback {
        Callback::RemoveObjectInstance(message) => {
            ObjectInstanceHandle::from_proto(message.object_instance.as_ref())
        }
        Callback::RemoveObjectInstanceWithTime(message) => {
            ObjectInstanceHandle::from_proto(message.object_instance.as_ref())
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------------
// what the other service groups call

#[allow(dead_code)] // part of it is for the service groups to come (clauses 4, 7, 9 and 11)
impl Federation {
    /// Is the federate in the Time Advancing state (`InTimeAdvancingState`, guard of Figure 4)?
    pub(crate) fn is_time_advancing(&self, federate: FederateHandle) -> bool {
        self.time.manager.is_time_advancing(federate)
    }

    /// Is the federate time-regulating?
    pub(crate) fn is_time_regulating(&self, federate: FederateHandle) -> bool {
        self.time.manager.is_time_regulating(federate)
    }

    /// Is the federate time-constrained?
    pub(crate) fn is_time_constrained(&self, federate: FederateHandle) -> bool {
        self.time.manager.is_time_constrained(federate)
    }

    /// Logical time of a joined federate.
    pub(crate) fn logical_time(&self, federate: FederateHandle) -> Option<LogicalTime> {
        self.time.manager.logical_time(federate)
    }

    /// Is any joined federate time-regulating or time-constrained, or asking to become so?
    pub(crate) fn any_time_managed(&self) -> bool {
        self.time.manager.any_time_managed()
    }

    /// The temporal state of a federate as MOM reports it (`HLAtimeConstrained`, `HLAtimeRegulating`,
    /// `HLAasynchronousDelivery`, `HLAtimeState`, `HLAlogicalTime`, `HLAlookahead`, `HLAGALT`,
    /// `HLALITS`, `HLAROlength`, `HLATSOlength`).
    pub(crate) fn time_status(&self, federate: FederateHandle) -> Option<TimeStatus> {
        self.time.manager.status(federate)
    }

    /// The time-regulating federates that GALT comes from, for [`Federation::held_by`].
    pub(crate) fn galt_setters(&self) -> Vec<FederateHandle> {
        self.time.manager.galt_setters()
    }

    /// The federates that keep a federate from the advance it has asked for (8.1.6); `setters` is what
    /// [`Federation::galt_setters`] gives.
    pub(crate) fn held_by(
        &self,
        federate: FederateHandle,
        setters: &[FederateHandle],
    ) -> Vec<FederateHandle> {
        self.time.manager.held_by(federate, setters)
    }

    /// Last known time position of a time-regulating federate (4.1.6, `HLAreportFederateLost`): its
    /// logical time, because every timestamp-order message it sent stays queued at its receivers.
    /// `None` for a federate that is not time-regulating. Ask before the federate is resigned.
    pub(crate) fn last_known_time_position(&self, federate: FederateHandle) -> Option<LogicalTime> {
        self.is_time_regulating(federate).then(|| self.logical_time(federate)).flatten()
    }

    /// Changes the Non-Regulated Grant switch (8.1.6, 10.56; MOM): the pending requests are looked at
    /// again and what they get is delivered with the callbacks of the running service.
    pub(crate) fn set_non_regulated_grant(&mut self, enabled: bool) {
        self.switches.non_regulated_grant = enabled;
        self.with_time_manager(|manager, hooks| manager.set_non_regulated_grant(enabled, hooks));
    }

    /// The constraint of clause 8 on the timestamp of a message `sender` wants to send
    /// (`InvalidLogicalTime`): a message that will be sent in timestamp order, because the preferred
    /// order type of its data is timestamp order and the sender is time-regulating, cannot have a
    /// timestamp below what the sender may send in its temporal state (8.1.5, Table 1). Call it after
    /// the checks that have precedence and before anything changes.
    pub(crate) fn check_message_timestamp(
        &self,
        sender: FederateHandle,
        preferred: OrderType,
        timestamp: Option<LogicalTime>,
    ) -> RtiResult<()> {
        self.time.manager.check_send(sender, timestamp, order_of(preferred)).map(|_| ())
    }

    /// [`Federation::check_message_timestamp`] for Update Attribute Values (6.10): the update is
    /// constrained as soon as one of its attributes prefers timestamp order. A time-regulating federate
    /// that has scheduled the deletion of the instance cannot update it beyond that (6.10.3 i).
    pub(crate) fn check_update_timestamp<'a>(
        &self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: impl IntoIterator<Item = &'a AttributeHandle>,
        timestamp: Option<LogicalTime>,
    ) -> RtiResult<()> {
        let Some(time) = timestamp else { return Ok(()) };
        let object = self.objects.get(instance);
        let timestamp_order = attributes.into_iter().any(|attribute| {
            object
                .and_then(|object| object.attributes.get(attribute))
                .is_some_and(|state| state.order == OrderType::TimeStamp)
        });
        let preferred = if timestamp_order { OrderType::TimeStamp } else { OrderType::Receive };
        self.check_message_timestamp(sender, preferred, timestamp)?;
        if let Some(scheduled) = self.time.scheduled_deletions.get(&instance)
            && scheduled.deleter == sender
            && self.is_time_regulating(sender)
            && time > scheduled.timestamp
        {
            return Err(RtiError::new(
                ExceptionKind::InvalidLogicalTime,
                format!(
                    "timestamp {time} is after the deletion of object instance {instance}, scheduled at {}",
                    scheduled.timestamp
                ),
            ));
        }
        Ok(())
    }

    /// [`Federation::check_message_timestamp`] for Send Interaction (6.12, 9.12), with the order type
    /// the sender uses for the interaction class (8.26).
    pub(crate) fn check_interaction_timestamp(
        &self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        timestamp: Option<LogicalTime>,
    ) -> RtiResult<()> {
        self.check_message_timestamp(sender, self.interaction_order(Some(sender), class), timestamp)
    }

    /// [`Federation::check_message_timestamp`] for Delete Object Instance (6.16), with the order type of
    /// the privilege to delete. An object instance has at most one scheduled deletion: a second one in
    /// timestamp order is refused.
    pub(crate) fn check_delete_timestamp(
        &self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        timestamp: Option<LogicalTime>,
    ) -> RtiResult<()> {
        let preferred = self
            .privilege_to_delete()
            .and_then(|privilege| self.objects.get(instance)?.attributes.get(&privilege))
            .map_or(OrderType::Receive, |state| state.order);
        self.check_message_timestamp(sender, preferred, timestamp)?;
        if self.sent_order_type(Some(sender), preferred, timestamp) == OrderType::TimeStamp
            && let Some(scheduled) = self.time.scheduled_deletions.get(&instance)
        {
            return Err(RtiError::new(
                ExceptionKind::InvalidLogicalTime,
                format!(
                    "the deletion of object instance {instance} is already scheduled at {}",
                    scheduled.timestamp
                ),
            ));
        }
        Ok(())
    }

    /// The preferred order type of the interactions of `class` that `sender` sends (8.26): what the
    /// federate chose with Change Interaction Order Type, else the order type of the FDD. `None` is the
    /// RTI itself.
    pub(crate) fn interaction_order(
        &self,
        sender: Option<FederateHandle>,
        class: InteractionClassHandle,
    ) -> OrderType {
        sender
            .and_then(|sender| self.time.preferences.get(&sender)?.interactions.get(&class).copied())
            .or_else(|| self.fdd.interaction_class(class.into()).map(|definition| definition.order))
            .unwrap_or(OrderType::Receive)
    }

    /// The preferred order type an instance attribute gets when `owner` comes to own it, by
    /// registration or by ownership transfer (8.24, 8.25): the default the federate chose with Change
    /// Default Attribute Order Type, else the order type of the class attribute in the FDD.
    pub(crate) fn default_attribute_order(
        &self,
        owner: FederateHandle,
        attribute: AttributeHandle,
    ) -> OrderType {
        self.time
            .preferences
            .get(&owner)
            .and_then(|preferences| preferences.attributes.get(&attribute).copied())
            .or_else(|| self.fdd.attribute(attribute.into()).map(|definition| definition.order))
            .unwrap_or(OrderType::Receive)
    }

    /// [`Federation::check_message_timestamp`] for Send Directed Interaction (6.14), with the order type
    /// of the interaction class in the FDD: Change Interaction Order Type (8.26) is about Send
    /// Interaction only.
    pub(crate) fn check_directed_interaction_timestamp(
        &self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        timestamp: Option<LogicalTime>,
    ) -> RtiResult<()> {
        let preferred = self.interaction_order(None, class);
        self.check_message_timestamp(sender, preferred, timestamp)
    }

    /// The time management facts the federation save reads about a federate (4.19, 4.20). A federate
    /// whose advance is held for the save is in the Time Advancing state, and so is a constrained
    /// federate whose request to enable time regulation is pending: the request is an implicit Time
    /// Advance Request Available (8.2, footnote 17 of 8.1.2), which it could not leave by any request of
    /// its own (8.8.3 g) while the save waited for it. That it is the Time Advancing state of 4.20 is a
    /// reading of this RTI: 8.2 says this case is not shown in Figure 17, and the standard says no more.
    pub(crate) fn time_facts(&self, federate: FederateHandle) -> TimeFacts {
        let manager = &self.time.manager;
        let explicit = manager
            .pending_advance(federate)
            .map(|(kind, _, grant_time)| PendingAdvance { strict: kind.is_strict(), grant_time });
        let implicit = || {
            manager.implicit_advance(federate).map(|grant_time| PendingAdvance { strict: false, grant_time })
        };
        TimeFacts {
            constrained: manager.is_time_constrained(federate),
            regulating: manager.is_time_regulating(federate),
            galt: manager.query_galt(federate).ok().flatten(),
            advance: explicit.or_else(implicit),
        }
    }

    /// Initiate Federate Save † with timestamp `time` goes to the federate (4.19, 4.20): a constrained
    /// federate has received everything up to `time` that it will ever receive in timestamp order, and
    /// time management keeps it so (`TimeManager::close_through`).
    pub(crate) fn time_save_initiated(&mut self, federate: FederateHandle, time: LogicalTime) {
        self.time.manager.close_through(federate, time);
    }

    /// May the federate put `time` on a timestamp-order message now (8.1.5)? Only a time-regulating
    /// federate may.
    pub(crate) fn is_valid_tso_timestamp(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.time.manager.check_send(federate, Some(time), Order::Timestamp) == Ok(Order::Timestamp)
    }

    /// Has the federate received every timestamp-order message with a timestamp up to and including
    /// `time` that it will ever receive in timestamp order?
    pub(crate) fn has_received_tso_through(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.time.manager.has_received_through(federate, time)
    }
}

// ---------------------------------------------------------------------------------------------------
// lifecycle, operations of the clause 8 services, hooks of the kernel

impl Federation {
    /// Drive the scheduler with the live federation as its delivery policy. The hooks use object and
    /// subscription state, not the manager: they receive the logical time at the point of delivery.
    pub(crate) fn with_time_manager<R>(
        &mut self,
        run: impl FnOnce(&mut TimeManager<QueuedCallback>, &mut Self) -> R,
    ) -> R {
        let empty = TimeManager::new(self.time_kind(), self.switches.non_regulated_grant);
        let mut manager = std::mem::replace(&mut self.time.manager, empty);
        let result = run(&mut manager, self);
        self.time.manager = manager;
        result
    }

    /// A federate joined (4.11): it is neither time-regulating nor time-constrained, its logical time
    /// is the initial time (8.1.2).
    pub(crate) fn time_federate_joined(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.time.manager.add_federate(federate)
    }

    /// A federate resigned or was lost (4.12, 4.1.6): it stops constraining the others; the
    /// timestamp-order messages it sent stay queued at their receivers and cannot be retracted any
    /// more; what was queued for it is dropped. The grants this makes possible are delivered with the
    /// callbacks of the resignation.
    pub(crate) fn time_federate_removed(&mut self, federate: FederateHandle) {
        self.with_time_manager(|manager, hooks| manager.remove_federate(federate, hooks));
        self.time.preferences.remove(&federate);
        self.time.deferred_removals.remove(&federate);
        for scheduled in self.time.scheduled_deletions.values_mut() {
            scheduled.forgotten.remove(&federate);
        }
    }

    /// Makes the time manager follow a requested federation save that has federates left to instruct
    /// (4.19, 4.20); called at every commit, cheap while there is none. With a timestamp, the save is the
    /// save barrier of the time manager; without, the advance of constrained federates is held. Both go
    /// when everybody is instructed or the save has failed: what the time manager then hands out for a
    /// federate that saves waits in the hold layer.
    pub(super) fn align_time_with_save_state(&mut self) {
        let pending = self.coordination.save_initiation_pending();
        if !pending && !self.time.gated {
            return;
        }
        let save = if pending { self.coordination.next_save() } else { None };
        let barrier = save.as_ref().and_then(|save| save.time);
        let hold = save.is_some_and(|save| save.time.is_none());
        self.with_time_manager(|manager, hooks| {
            if manager.save_barrier() != barrier {
                manager.set_save_barrier(barrier, hooks);
            }
            manager.set_advance_hold(hold, hooks);
        });
        self.time.gated = pending;
    }

    /// Disable Time Regulation (8.4). The object instances whose deletion the federate has scheduled
    /// become unknown to it at once (6.16.4 c 2).
    pub(crate) fn disable_time_regulation(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.with_time_manager(|manager, hooks| manager.disable_time_regulation(federate, hooks))?;
        let scheduled: Vec<ObjectInstanceHandle> = self
            .time
            .scheduled_deletions
            .iter()
            .filter(|(_, scheduled)| scheduled.deleter == federate)
            .map(|(instance, _)| *instance)
            .collect();
        for instance in scheduled {
            self.forget_instance(federate, instance);
        }
        self.with_time_manager(|manager, hooks| manager.settle(hooks));
        Ok(())
    }

    /// Disable Time Constrained (8.7). The queued timestamp-order messages are delivered in receive
    /// order, and the object instances a flushed removal left known become unknown at once (6.17.4 c).
    pub(crate) fn disable_time_constrained(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.with_time_manager(|manager, hooks| manager.disable_time_constrained(federate, hooks))?;
        let deferred = self.time.deferred_removals.remove(&federate).unwrap_or_default();
        for instance in deferred.into_keys() {
            self.forget_instance(federate, instance);
        }
        self.with_time_manager(|manager, hooks| manager.settle(hooks));
        Ok(())
    }

    /// Retract (8.22). Retracting a scheduled deletion reconstitutes the object instance: the federates
    /// that stopped knowing it know it again and own what they owned, and it can be discovered again.
    pub(crate) fn retract_message(
        &mut self,
        federate: FederateHandle,
        handle: MessageRetractionHandle,
    ) -> RtiResult<()> {
        self.with_time_manager(|manager, hooks| manager.retract(federate, handle, hooks))?;
        self.reconstitute_retracted_instance(handle);
        self.with_time_manager(|manager, hooks| manager.settle(hooks));
        Ok(())
    }

    fn reconstitute_retracted_instance(&mut self, handle: MessageRetractionHandle) {
        let instance = self
            .time
            .scheduled_deletions
            .iter()
            .find(|(_, scheduled)| scheduled.retraction == handle)
            .map(|(instance, _)| *instance);
        let Some(instance) = instance else { return };
        let Some(scheduled) = self.time.scheduled_deletions.remove(&instance) else { return };
        let mut back = Vec::new();
        for (former, forgotten) in scheduled.forgotten {
            let Some(state) = self.federates.get_mut(&former) else { continue };
            if state.known.contains(instance) {
                continue;
            }
            state.known.insert(instance, forgotten.class);
            back.push(former);
            // 7.1.1: only what the federate still publishes at its known class comes back to it.
            let published = state.declarations.published_attributes(forgotten.class);
            let Some(object) = self.objects.get_mut(instance) else { continue };
            for attribute in forgotten.owned {
                if published.contains(&attribute)
                    && let Some(state) = object.attributes.get_mut(&attribute)
                    && state.ownership.owner() == Owner::Unowned
                {
                    state.ownership.set_owner(Owner::Federate(former));
                }
            }
        }
        for deferred in self.time.deferred_removals.values_mut() {
            deferred.remove(&instance);
        }
        // 7.4: a federate that knows the instance again is eligible again for the attributes the RTI
        // is seeking an owner for; it is not rediscovered, so discovery does not ask it.
        for former in back {
            self.ownership_became_eligible(former, instance);
        }
        self.evaluate_discovery(DiscoveryScope::Instance(instance));
    }

    /// Change Attribute Order Type (8.24) for instance attributes the caller owns.
    pub(crate) fn set_attribute_order(
        &mut self,
        instance: ObjectInstanceHandle,
        attributes: &BTreeSet<AttributeHandle>,
        order: OrderType,
    ) {
        let Some(object) = self.objects.get_mut(instance) else { return };
        for attribute in attributes {
            if let Some(state) = object.attributes.get_mut(attribute) {
                state.order = order;
            }
        }
    }

    /// Change Default Attribute Order Type (8.25): for the instance attributes the federate comes to
    /// own from now on, whatever the object class.
    pub(crate) fn set_default_attribute_order(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        order: OrderType,
    ) {
        let preferences = self.time.preferences.entry(federate).or_default();
        for attribute in attributes {
            preferences.attributes.insert(*attribute, order);
        }
    }

    /// Change Interaction Order Type (8.26): for the interactions of exactly this class the federate
    /// sends from now on.
    pub(crate) fn set_interaction_order(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        order: OrderType,
    ) {
        self.time.preferences.entry(federate).or_default().interactions.insert(class, order);
    }

    /// Hook of Delete Object Instance (6.16.4 c): a deletion sent in timestamp order does not remove
    /// the object instance now. The deleter knows it until its logical time reaches the timestamp (or
    /// it stops being time-regulating); every other federate knows it until it receives its Remove
    /// Object Instance † (6.17.4); nobody discovers it any more. Returns false, without effect, for a
    /// deletion in receive order, which takes effect at once.
    pub(crate) fn schedule_deletion(
        &mut self,
        instance: ObjectInstanceHandle,
        message: &MessageInfo,
    ) -> bool {
        let (OrderType::TimeStamp, Some(deleter), Some(timestamp), Some(retraction)) =
            (message.sent_order, message.sender, message.timestamp, message.retraction)
        else {
            return false;
        };
        let scheduled = ScheduledDeletion { timestamp, deleter, retraction, forgotten: BTreeMap::new() };
        self.time.scheduled_deletions.insert(instance, scheduled);
        true
    }

    /// Hook of Update Attribute Values (6.10): the copy of the update region set of a passel, with the
    /// range bounds committed now (9.1.5 s 2). `regions` is the passel key of `ddm_passel_regions`,
    /// `None` for the default region; the available dimensions are those of the known class of the
    /// instance at the sender. Hand it to `deliver_with_regions` with every message of the passel.
    pub(crate) fn sent_regions_of_update(
        &self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        regions: Option<&BTreeSet<RegionHandle>>,
    ) -> SentRegions {
        let class = self.known_class(sender, instance).or_else(|| Some(self.objects.get(instance)?.class()));
        let Some(class) = class else { return SentRegions::default() };
        self.ddm.regions.sent_regions(UsedRegions::new(regions, self.available_object_dimensions(class)))
    }

    /// Hook of Send Interaction and Send Interaction With Regions (6.12, 9.12): the copy of the regions
    /// the interaction is sent with, with the range bounds committed now (9.1.3.3 a). `regions` is
    /// `None` for the default region; the available dimensions are those of the sent class. Hand it to
    /// `deliver_with_regions` with every message of the interaction.
    pub(crate) fn sent_regions_of_interaction(
        &self,
        class: InteractionClassHandle,
        regions: Option<&BTreeSet<RegionHandle>>,
    ) -> SentRegions {
        let dimensions = self.available_interaction_dimensions(class);
        self.ddm.regions.sent_regions(UsedRegions::new(regions, dimensions))
    }

    /// Hook of discovery (6.9): is the deletion of the object instance scheduled, so that it is not
    /// discovered any more?
    pub(crate) fn deletion_scheduled(&self, instance: ObjectInstanceHandle) -> bool {
        self.time.scheduled_deletions.contains_key(&instance)
    }

    // -----------------------------------------------------------------------------------------------
    // from the time manager to the federates

    /// Turns already accepted deliveries and other time events into callbacks, in scheduler order.
    pub(super) fn absorb_time_events(
        events: Vec<TimeEvent<QueuedCallback>>,
        ready: &mut Vec<(FederateHandle, Callback)>,
    ) {
        for event in events {
            match event {
                TimeEvent::Deliver(delivery) => {
                    let Delivery { receiver, payload, sent_order, received_order, retraction, .. } = delivery;
                    let mut callback = payload.callback;
                    stamp_message(
                        &mut callback,
                        order_type_of(sent_order),
                        order_type_of(received_order),
                        retraction,
                    );
                    ready.push((receiver, callback));
                }
                TimeEvent::TimeRegulationEnabled { federate, time } => {
                    let message = proto::TimeRegulationEnabled { time: time_callback(time) };
                    ready.push((federate, Callback::TimeRegulationEnabled(message)));
                }
                TimeEvent::TimeConstrainedEnabled { federate, time } => {
                    let message = proto::TimeConstrainedEnabled { time: time_callback(time) };
                    ready.push((federate, Callback::TimeConstrainedEnabled(message)));
                }
                TimeEvent::TimeAdvanceGrant { federate, time } => {
                    let message = proto::TimeAdvanceGrant { time: time_callback(time) };
                    ready.push((federate, Callback::TimeAdvanceGrant(message)));
                }
                TimeEvent::FlushQueueGrant { federate, time, optimistic_time } => {
                    let message = proto::FlushQueueGrant {
                        time: time_callback(time),
                        optimistic_time: time_callback(optimistic_time),
                    };
                    ready.push((federate, Callback::FlushQueueGrant(message)));
                }
                TimeEvent::RequestRetraction { federate, retraction } => {
                    let message = proto::RequestRetraction { retraction: Some(retraction.to_proto()) };
                    ready.push((federate, Callback::RequestRetraction(message)));
                }
            }
        }
    }

    /// A message that waited in a queue is about to be delivered: what is left of it with what the
    /// receiver knows and subscribes now (8.1.8, 6.10, 6.12, 6.14, 6.17), or `None` when nothing is.
    ///
    /// Knowledge is checked here: a reflection or a directed interaction is for an object instance the
    /// receiver still knows, a removal follows the rules of a scheduled deletion. The subscriptions are
    /// applied by `filter_by_current_subscriptions` (`declaration.rs`): reflected attributes, received
    /// class and parameters of an interaction and of a directed interaction.
    ///
    /// Regions (clause 9): the update side is the copy that came with the message, the subscription
    /// side is what the receiver has committed now. The regions the callback conveys are that copy,
    /// for a receiver whose Convey Region Designator Sets switch is enabled now (9.1.7).
    fn filter_at_delivery(
        &self,
        receiver: FederateHandle,
        callback: Callback,
        sent_regions: Option<&SentRegions>,
        retraction: Option<MessageRetractionHandle>,
    ) -> Option<Callback> {
        let federate = self.federates.get(&receiver)?;
        let knows = |instance: &Option<proto::ObjectInstanceHandle>| {
            ObjectInstanceHandle::from_proto(instance.as_ref())
                .is_none_or(|instance| federate.known.contains(instance))
        };
        let keep = match &callback {
            Callback::ReflectAttributeValues(message) => knows(&message.object_instance),
            Callback::ReflectAttributeValuesWithTime(message) => knows(&message.object_instance),
            Callback::ReceiveDirectedInteraction(message) => knows(&message.object_instance),
            Callback::ReceiveDirectedInteractionWithTime(message) => knows(&message.object_instance),
            Callback::RemoveObjectInstance(message) => {
                self.still_removed(federate, message.object_instance.as_ref(), retraction)
            }
            Callback::RemoveObjectInstanceWithTime(message) => {
                self.still_removed(federate, message.object_instance.as_ref(), retraction)
            }
            _ => true,
        };
        if !keep {
            return None;
        }
        let Some(sent) = sent_regions else {
            return self.filter_by_current_subscriptions(receiver, callback);
        };
        let mut callback = self.filter_by_current_subscriptions_and_regions(receiver, callback, sent)?;
        let conveyed = if federate.switches.convey_region_designator_sets { sent.conveyed() } else { None };
        convey_sent_regions(&mut callback, conveyed);
        Some(callback)
    }

    /// Remove Object Instance †. A deletion in receive order has taken effect when it was sent: the
    /// removal is always delivered. A scheduled deletion reaches a federate that still knows the
    /// instance, unless the schedule is gone: retracted, or overtaken by a deletion in receive order.
    fn still_removed(
        &self,
        federate: &Federate,
        instance: Option<&proto::ObjectInstanceHandle>,
        retraction: Option<MessageRetractionHandle>,
    ) -> bool {
        let (Some(instance), Some(retraction)) = (ObjectInstanceHandle::from_proto(instance), retraction)
        else {
            return true;
        };
        federate.known.contains(instance)
            && self
                .time
                .scheduled_deletions
                .get(&instance)
                .is_some_and(|scheduled| scheduled.retraction == retraction)
    }

    /// A federate received the Remove Object Instance † of a scheduled deletion (6.17.4): it stops
    /// knowing the instance, at once or, with `flushed_at` (the timestamp of a removal that a Flush
    /// Queue Request delivered in timestamp order), when its logical time reaches that timestamp.
    fn removal_delivered(
        &mut self,
        receiver: FederateHandle,
        instance: ObjectInstanceHandle,
        flushed_at: Option<LogicalTime>,
        receiver_time: LogicalTime,
    ) {
        if !self.time.scheduled_deletions.contains_key(&instance) {
            return;
        }
        match flushed_at {
            Some(timestamp) if receiver_time < timestamp => {
                self.time.deferred_removals.entry(receiver).or_default().insert(instance, timestamp);
            }
            _ => self.forget_instance(receiver, instance),
        }
    }

    /// A federate stops knowing an object instance whose deletion is scheduled: it does not own its
    /// attributes any more either. What it lost is remembered for a retraction of the deletion.
    fn forget_instance(&mut self, federate: FederateHandle, instance: ObjectInstanceHandle) {
        if let Some(deferred) = self.time.deferred_removals.get_mut(&federate) {
            deferred.remove(&instance);
        }
        let Some(state) = self.federates.get_mut(&federate) else { return };
        let Some(class) = state.known.class_of(instance) else { return };
        state.known.remove(instance);
        let owned: BTreeSet<AttributeHandle> = self
            .objects
            .get(instance)
            .map(|object| {
                object
                    .attributes
                    .iter()
                    .filter(|(_, state)| state.ownership.is_owned_by(federate))
                    .map(|(attribute, _)| *attribute)
                    .collect()
            })
            .unwrap_or_default();
        self.ownership_knowledge_lost(federate, instance);
        if let Some(scheduled) = self.time.scheduled_deletions.get_mut(&instance) {
            scheduled.forgotten.insert(federate, Forgotten { class, owned });
        }
    }

    /// Completes the scheduled deletions: an object instance nobody knows any more leaves the
    /// federation execution (6.16), and the records of instances that are gone are dropped.
    pub(super) fn settle_scheduled_deletions(&mut self) {
        if self.time.scheduled_deletions.is_empty() {
            return;
        }
        let known: BTreeSet<ObjectInstanceHandle> =
            self.federates.values().flat_map(|federate| federate.known.handles()).collect();
        let mut finished = false;
        for instance in self.time.scheduled_deletions.keys() {
            if known.contains(instance) {
                continue;
            }
            finished = true;
            if let Some(object) = self.objects.get_mut(*instance) {
                for state in object.attributes.values_mut() {
                    state.ownership.set_owner(Owner::Unowned);
                }
            }
        }
        if finished {
            self.purge_orphans();
        }
        let objects = &self.objects;
        self.time.scheduled_deletions.retain(|instance, _| objects.get(*instance).is_some());
        for deferred in self.time.deferred_removals.values_mut() {
            deferred.retain(|instance, _| objects.get(*instance).is_some());
        }
        self.time.deferred_removals.retain(|_, deferred| !deferred.is_empty());
    }
}

impl TimeHooks<QueuedCallback> for Federation {
    /// A Remove Object Instance † follows the other messages of its timestamp: an update the deleting
    /// federate stamped like its scheduled deletion (6.10.3 i) is reflected before the instance stops
    /// being known (6.11.3 c, 6.17.4 b), in whichever order the two were sent.
    fn after_equal_timestamps(&self, payload: &QueuedCallback) -> bool {
        removed_instance(&payload.callback).is_some()
    }

    fn prepare_delivery(
        &mut self,
        delivery: Delivery<QueuedCallback>,
        queued: bool,
        receiver_time: LogicalTime,
    ) -> Option<Delivery<QueuedCallback>> {
        let Delivery { receiver, payload, timestamp, received_order, retraction, flush, .. } = delivery;
        let QueuedCallback { callback, sent_regions } = payload;
        // An interaction or a directed interaction always carries its sent class: its
        // received class is the candidate received class at the moment of receipt (6.1.7, 5.1.3). A
        // reflection is evaluated here when it was not at generation (8.1.8, switch enabled), an
        // update of a MOM object instance included (`route_update`). The interactions the RTI sends
        // (MOM reports) are built the same way.
        let evaluated_at_receipt = match &callback {
            Callback::ReceiveInteraction(_)
            | Callback::ReceiveInteractionWithTime(_)
            | Callback::ReceiveDirectedInteraction(_)
            | Callback::ReceiveDirectedInteractionWithTime(_) => true,
            _ => self.switches.delay_subscription_evaluation && sent_regions.is_some(),
        };
        // MOM (clause 11): an interaction is counted by its sent class, which only this point knows.
        let sent_interaction = crate::mom::federate_object::sent_interaction(&callback);
        let mut callback = if queued || evaluated_at_receipt {
            self.filter_at_delivery(receiver, callback, sent_regions.as_ref(), retraction)?
        } else {
            callback
        };
        if !self.apply_reflection_rate(receiver, &mut callback, sent_regions.as_ref()) {
            return None;
        }
        self.mom_federates.count_received_interaction(receiver, sent_interaction);
        if let Some(instance) = removed_instance(&callback) {
            let flushed = received_order == Order::Timestamp && flush;
            self.removal_delivered(receiver, instance, timestamp.filter(|_| flushed), receiver_time);
        }
        Some(Delivery { payload: QueuedCallback { callback, sent_regions }, ..delivery })
    }

    /// The logical time of a federate is now `time`: the object instances whose deletion it scheduled
    /// up to that time (6.16.4 c 2), and the ones it was told to remove by a flushed message with a
    /// timestamp up to that time (6.17.4 c), become unknown to it.
    fn time_position_reached(&mut self, federate: FederateHandle, time: LogicalTime) {
        let scheduled = self
            .time
            .scheduled_deletions
            .iter()
            .filter(|(_, scheduled)| scheduled.deleter == federate && scheduled.timestamp <= time)
            .map(|(instance, _)| *instance);
        let deferred = self.time.deferred_removals.get(&federate).into_iter().flat_map(|deferred| {
            deferred.iter().filter(|(_, timestamp)| **timestamp <= time).map(|(instance, _)| *instance)
        });
        let due: Vec<ObjectInstanceHandle> = scheduled.chain(deferred).collect();
        for instance in due {
            self.forget_instance(federate, instance);
        }
    }
}

#[cfg(test)]
mod tests {
    use microrti_core::LogicalTimeInterval;

    use super::*;
    use crate::federation::delivery::DeliveryClass;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    fn t(value: f64) -> LogicalTime {
        LogicalTime::Float64(value)
    }

    fn commit(federation: &mut Federation) -> Vec<(crate::conn::ConnId, Callback)> {
        federation.take_staged_deliveries()
    }

    /// Federate a (regulating, lookahead 1) owns a Soda that b (constrained) and c know.
    fn scene() -> (Federation, [FederateHandle; 3], ObjectInstanceHandle, AttributeHandle) {
        let (mut f, [a, b, c]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let cups = attributes(&f, drink, &["NumberCups"]);
        f.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        f.subscribe_object_class_attributes(c, drink, &cups, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        f.with_time_manager(|manager, hooks| {
            manager.enable_time_regulation(a, LogicalTimeInterval::Float64(1.0), hooks)
        })
        .unwrap();
        f.with_time_manager(|manager, hooks| manager.enable_time_constrained(b, hooks)).unwrap();
        // Regulation and constrained enabled, then the registration advisory of a and two discoveries.
        let committed = commit(&mut f);
        assert!(matches!(committed[..2], [(1, Callback::TimeRegulationEnabled(_)), (2, _)]));
        (f, [a, b, c], instance, *cups.first().unwrap())
    }

    #[test]
    fn queued_callbacks_survive_a_snapshot() {
        let (mut f, [a, b, _], instance, cups) = scene();
        let values = [(cups, bytes::Bytes::from_static(b"3"))].into_iter().collect();
        let handle = f.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), Some(t(5.0)));
        assert!(handle.is_some(), "NumberCups prefers timestamp order and a is time-regulating");
        let delivered = commit(&mut f);
        assert_eq!(delivered.len(), 1, "c is not constrained: it reflects at once");
        assert_eq!(f.time_status(b).unwrap().timestamp_order_queue, 1);

        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let mut restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored, f);
        assert_eq!(postcard::to_stdvec(&restored).expect("serialize again"), bytes);
        // The restored federation execution delivers the queued message like the original.
        for federation in [&mut f, &mut restored] {
            federation
                .with_time_manager(|manager, hooks| {
                    manager.request_advance(
                        a,
                        crate::timemgmt::AdvanceKind::TimeAdvanceRequest,
                        t(10.0),
                        hooks,
                    )
                })
                .unwrap();
            federation
                .with_time_manager(|manager, hooks| {
                    manager.request_advance(
                        b,
                        crate::timemgmt::AdvanceKind::TimeAdvanceRequest,
                        t(6.0),
                        hooks,
                    )
                })
                .unwrap();
        }
        let (original, copy) = (commit(&mut f), commit(&mut restored));
        assert_eq!(original, copy);
        assert_eq!(original.len(), 3, "grant to a, reflect and grant to b");
        let Callback::ReflectAttributeValuesWithTime(reflect) = &original[1].1 else {
            panic!("a reflect, not {:?}", original[1].1)
        };
        assert_eq!(reflect.received_order_type, proto::OrderType::Timestamp as i32);
        assert_eq!(reflect.optional_retraction, handle.map(MessageRetractionHandle::to_proto));
    }

    #[test]
    fn a_failed_service_leaves_the_time_manager_alone() {
        let (mut f, [a, b, _], instance, cups) = scene();
        let before = postcard::to_stdvec(&f).expect("serialize");
        let values = [(cups, bytes::Bytes::from_static(b"3"))].into_iter().collect();
        let first = f.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), Some(t(5.0)));
        // The service answers with an exception: dispatch discards what it staged.
        f.discard_staged_deliveries();
        assert!(postcard::to_stdvec(&f).expect("serialize") == before, "nothing was queued or recorded");
        assert_eq!(f.time_status(b).unwrap().timestamp_order_queue, 0);
        // The retraction handle was not used up.
        let second = f.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), Some(t(5.0)));
        assert_eq!(first, second);
        commit(&mut f);
        assert_eq!(f.time_status(b).unwrap().timestamp_order_queue, 1);
    }

    #[test]
    fn the_save_state_machine_reads_the_temporal_state() {
        let (mut f, [a, b, c], instance, cups) = scene();
        assert_eq!(
            f.time_facts(a),
            TimeFacts { constrained: false, regulating: true, galt: None, advance: None }
        );
        assert_eq!(
            f.time_facts(b),
            TimeFacts { constrained: true, regulating: false, galt: Some(t(1.0)), advance: None }
        );
        assert_eq!(f.time_facts(FederateHandle(99)), TimeFacts::default());
        assert!(f.is_valid_tso_timestamp(a, t(1.0)) && !f.is_valid_tso_timestamp(a, t(0.5)));
        assert!(!f.is_valid_tso_timestamp(c, t(9.0)), "c is not time-regulating");
        assert!(f.has_received_tso_through(b, t(0.5)) && !f.has_received_tso_through(b, t(1.0)));

        let values = [(cups, bytes::Bytes::from_static(b"3"))].into_iter().collect();
        f.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), Some(t(2.0)));
        f.with_time_manager(|manager, hooks| {
            manager.request_advance(a, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(4.0), hooks)
        })
        .unwrap();
        f.with_time_manager(|manager, hooks| {
            manager.request_advance(b, crate::timemgmt::AdvanceKind::NextMessageRequest, t(9.0), hooks)
        })
        .unwrap();
        // The grant of b is ready as soon as the message is queued; before the commit it is pending.
        let advance = f.time_facts(b).advance.expect("in the Time Advancing state");
        assert_eq!(advance, PendingAdvance { strict: true, grant_time: t(9.0) });
        assert!(f.is_time_advancing(b) && !f.is_time_advancing(a));
        commit(&mut f);
        assert_eq!(f.logical_time(b), Some(t(2.0)));
        assert_eq!(f.time_facts(b).galt, Some(t(5.0)));
        assert!(f.any_time_managed());
        assert_eq!(f.last_known_time_position(a), Some(t(4.0)));
        assert_eq!(f.last_known_time_position(b), None);
    }

    #[test]
    fn the_time_manager_follows_a_save_with_timestamp() {
        let (mut f, [a, b, c], _, _) = scene();
        // c is not time-regulating and its GALT is 1: it can only schedule a save beyond that (4.19).
        let refused = f.request_federation_save(c, "S", Some(Ok(t(1.0)))).unwrap_err();
        assert_eq!(refused.kind, ExceptionKind::LogicalTimeAlreadyPassed);
        f.request_federation_save(a, "S", Some(Ok(t(6.0)))).unwrap();
        assert!(commit(&mut f).is_empty(), "b is not in the Time Advancing state");
        assert_eq!(f.time.manager.save_barrier(), Some(t(6.0)));
        assert!(f.time.gated && !f.time.manager.advance_hold());

        f.with_time_manager(|manager, hooks| {
            manager.request_advance(b, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(8.0), hooks)
        })
        .unwrap();
        assert!(commit(&mut f).is_empty(), "messages up to 6 can still arrive");
        f.with_time_manager(|manager, hooks| {
            manager.request_advance(a, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(8.0), hooks)
        })
        .unwrap();
        // a is granted; b has received everything up to 6 and waits for a grant beyond it: the three
        // are instructed to save, behind what they were handed before.
        let committed = commit(&mut f);
        assert_eq!(committed.len(), 4, "{committed:?}");
        assert!(matches!(committed[0], (1, Callback::TimeAdvanceGrant(_))));
        for (index, conn) in [(1, 1), (2, 2), (3, 3)] {
            let (to, Callback::InitiateFederateSaveWithTime(initiate)) = &committed[index] else {
                panic!("not an Initiate Federate Save: {:?}", committed[index])
            };
            assert_eq!((*to, initiate.time.clone()), (conn, Some(convert::encode_time(t(6.0)))));
        }
        // Nobody is left to instruct: the barrier is gone. The grant of b waits behind its save (4.1.1).
        assert_eq!(f.time.manager.save_barrier(), None);
        assert!(!f.time.gated);
        assert_eq!((f.logical_time(b), f.hold.waiting(b)), (Some(t(8.0)), 1));
        let snapshot = postcard::to_stdvec(&f).expect("serialize");
        let saved: Federation = postcard::from_bytes(&snapshot).expect("deserialize");
        assert_eq!((saved.logical_time(b), saved.hold.waiting(b)), (Some(t(8.0)), 1));

        // The save ends: b gets its grant behind Federation Not Saved †.
        f.abort_federation_save(a).unwrap();
        let committed = commit(&mut f);
        assert_eq!(committed.len(), 4, "{committed:?}");
        assert!(
            committed[..3].iter().all(|(_, callback)| matches!(callback, Callback::FederationNotSaved(_)))
        );
        assert!(matches!(committed[3], (2, Callback::TimeAdvanceGrant(_))));
        assert!(f.hold.is_empty());
    }

    #[test]
    fn the_time_manager_follows_a_save_without_timestamp() {
        let (mut f, [_, b, c], _, _) = scene();
        f.request_federation_save(c, "S", None).unwrap();
        // a and c are not constrained: instructed at once. b has to request an advance first (4.20).
        assert_eq!(commit(&mut f).len(), 2);
        assert!(f.time.manager.advance_hold() && f.time.manager.save_barrier().is_none());
        assert!(f.time.gated);
        // The request alone would be granted at once: b is instructed in the Time Advancing state, and
        // its grant waits behind its save.
        f.with_time_manager(|manager, hooks| {
            manager.request_advance(b, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(0.5), hooks)
        })
        .unwrap();
        assert!(f.is_time_advancing(b));
        let committed = commit(&mut f);
        assert_eq!(committed.len(), 1, "{committed:?}");
        assert!(matches!(committed[0], (2, Callback::InitiateFederateSave(_))));
        assert!(!f.time.manager.advance_hold() && !f.time.gated);
        assert_eq!((f.logical_time(b), f.hold.waiting(b)), (Some(t(0.5)), 1));

        f.abort_federation_save(b).unwrap();
        let committed = commit(&mut f);
        assert_eq!(committed.len(), 4, "{committed:?}");
        assert!(matches!(committed[3], (2, Callback::TimeAdvanceGrant(_))));
        assert!(f.hold.is_empty());
    }

    #[test]
    fn non_message_callbacks_are_never_queued() {
        let (mut f, [_, b, _], _, _) = scene();
        let discovery = Callback::DiscoverObjectInstance(proto::DiscoverObjectInstance::default());
        f.deliver(b, discovery.clone(), DeliveryClass::Callback);
        // b is constrained, Time Granted, without asynchronous delivery: a message would wait.
        let removal = Callback::RemoveObjectInstance(proto::RemoveObjectInstance::default());
        let info = MessageInfo {
            sender: None,
            timestamp: None,
            preferred_order: OrderType::Receive,
            sent_order: OrderType::Receive,
            retraction: None,
        };
        f.deliver(b, removal.clone(), DeliveryClass::Message(info));
        assert_eq!(commit(&mut f), [(2, discovery)]);
        assert_eq!(f.time_status(b).unwrap().receive_order_queue, 1);
        f.with_time_manager(|manager, hooks| manager.enable_asynchronous_delivery(b, hooks)).unwrap();
        assert_eq!(commit(&mut f), [(2, removal)]);
    }

    #[test]
    fn the_non_regulated_grant_switch_reaches_the_time_manager() {
        let (mut f, [_, b, c], _, _) = scene();
        assert!(!f.switches.non_regulated_grant && !f.time.manager.non_regulated_grant());
        f.with_time_manager(|manager, hooks| manager.enable_time_constrained(c, hooks)).unwrap();
        f.time_federate_removed(FederateHandle(1));
        f.with_time_manager(|manager, hooks| {
            manager.request_advance(b, crate::timemgmt::AdvanceKind::TimeAdvanceRequest, t(3.0), hooks)
        })
        .unwrap();
        assert_eq!(commit(&mut f).len(), 1, "c is constrained; b waits: nobody regulates");
        f.set_non_regulated_grant(true);
        assert!(f.switches.non_regulated_grant);
        assert_eq!(commit(&mut f).len(), 1, "the grant of b");
    }
}
