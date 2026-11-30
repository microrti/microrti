//! Directed interactions (5.1.4, 6.1.8): Send Directed Interaction (6.14) and Receive Directed
//! Interaction † (6.15).
//!
//! A directed interaction is an interaction sent to one object instance, the target. Its routing has
//! nothing in common with the subscriptions of interaction classes (5.10):
//!
//! * a federate publishes and subscribes directed interaction classes per object class (5.6, 5.12), and
//!   a declaration at one object class says nothing about any other object class (5.1.4 b, c);
//! * the sender must publish the sent class at its known class of the target (6.14.3 d);
//! * a receiver must know the target. At its known class of the target it subscribes the sent class or
//!   a superclass of it; the closest one is the received class, with the sent parameters that are
//!   available at that class (6.1.8, 5.12);
//! * a class subscribed by ownership is received only by a federate that owns an attribute of the
//!   target, a class subscribed universally by every federate that knows the target (6.1.8 c). The
//!   nature of the received class alone decides: a universal subscription above a subscription by
//!   ownership is not looked at;
//! * the sender never receives its own directed interaction (6.14).
//!
//! The messages go through the delivery seam as [`DeliveryClass::Message`], exactly like the ones of
//! Send Interaction (6.12): order types, retraction designators and queues are time management.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult};
use microrti_fom::OrderType;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::Federation;
use super::declaration::DirectedSubscription;
use super::delivery::{DeliveryClass, MessageInfo};
use super::federate::Federate;
use super::objects::ObjectInstance;
use super::routing::InteractionRecipient;
use crate::convert;
use crate::handles::{
    FederateHandle, InteractionClassHandle, MessageRetractionHandle, ObjectClassHandle, ObjectInstanceHandle,
    ParameterHandle,
};

impl Federation {
    /// A set of directed interaction classes of an object class, as the argument of the services 5.6,
    /// 5.7, 5.12 and 5.13: `InteractionClassNotDefined` for a malformed handle and for an interaction
    /// class that is not an available directed interaction class of the object class (5.1.1 g, m).
    /// The available ones are those the FDD declares for the object class and for its superclasses. An
    /// empty or missing set is empty.
    pub(crate) fn directed_interactions_arg(
        &self,
        class: ObjectClassHandle,
        set: Option<&proto::InteractionClassHandleSet>,
    ) -> RtiResult<BTreeSet<InteractionClassHandle>> {
        let invalid = ExceptionKind::InteractionClassNotDefined;
        let interactions: BTreeSet<InteractionClassHandle> = convert::decode_handle_set(set, invalid)?;
        for interaction in &interactions {
            if self.fdd.directed_interaction(class.into(), (*interaction).into()).is_some() {
                continue;
            }
            let class_name = self.fdd.object_class_name(class.into()).unwrap_or("?");
            let message = match self.fdd.interaction_class_name((*interaction).into()) {
                Some(name) => {
                    format!("{name} is not an available directed interaction class of {class_name}")
                }
                None => format!("no interaction class has the handle {interaction}"),
            };
            return Err(RtiError::new(invalid, message));
        }
        Ok(interactions)
    }

    /// What one federate receives of a directed interaction of class `sent` to `target` (6.1.8), if
    /// anything: its received class and the sent parameters that are available at that class.
    ///
    /// The federate must know the target; the candidate received class is the sent class or its closest
    /// superclass among the directed interaction classes the federate subscribes at its known class of
    /// the target; subscribed by ownership it needs the federate to own an attribute of the target. The
    /// received class is an available directed interaction class of the known class (5.12).
    pub(crate) fn directed_recipient(
        &self,
        federate: &Federate,
        target: &ObjectInstance,
        sent: InteractionClassHandle,
        parameters: &BTreeSet<ParameterHandle>,
    ) -> Option<InteractionRecipient> {
        let known_class = federate.known.class_of(target.handle())?;
        let mut candidate = Some(sent);
        let (class, nature) = loop {
            let class = candidate?;
            if let Some(nature) = federate.declarations.directed_subscription(known_class, class) {
                break (class, nature);
            }
            candidate = self.fdd.interaction_class_parent(class.into()).map(Into::into);
        };
        let entitled = match nature {
            DirectedSubscription::ByOwnership => target.has_attribute_owned_by(federate.handle()),
            DirectedSubscription::Universal => true,
        };
        if !entitled || self.fdd.directed_interaction(known_class.into(), class.into()).is_none() {
            return None;
        }
        let parameters = parameters
            .iter()
            .copied()
            .filter(|parameter| self.fdd.class_has_parameter(class.into(), (*parameter).into()))
            .collect();
        Some(InteractionRecipient { federate: federate.handle(), class, parameters })
    }

    /// Who receives a directed interaction of class `sent` to the object instance `target` (6.14,
    /// 6.15): every federate other than the sender for which [`Federation::directed_recipient`] finds
    /// a received class. Recipients come in the order of their federate handles, at most once each.
    pub(crate) fn route_directed_interaction(
        &self,
        sender: Option<FederateHandle>,
        sent: InteractionClassHandle,
        target: ObjectInstanceHandle,
        parameters: &BTreeSet<ParameterHandle>,
    ) -> Vec<InteractionRecipient> {
        let Some(object) = self.objects.get(target) else { return Vec::new() };
        // TIME MANAGEMENT (8.1.8): with delayed subscription evaluation every other joined federate
        // gets a candidate; what it knows and subscribes is evaluated when the message is delivered.
        let defer = sender.is_some() && self.switches.delay_subscription_evaluation;
        self.federates
            .values()
            .filter(|federate| Some(federate.handle()) != sender)
            .filter_map(|federate| {
                if defer {
                    let (federate, parameters) = (federate.handle(), parameters.clone());
                    return Some(InteractionRecipient { federate, class: sent, parameters });
                }
                self.directed_recipient(federate, object, sent, parameters)
            })
            .collect()
    }

    /// Send Directed Interaction (6.14): one Receive Directed Interaction † (6.15) for every recipient
    /// of [`Federation::route_directed_interaction`], with its received class and the parameters of that
    /// class. The transportation type is the one of the interaction class at the sending federate
    /// (6.15, 6.30: `transportation.rs`), the preferred order type the one of the sent class.
    /// Returns the message retraction designator, if the interaction was sent in timestamp order.
    pub(crate) fn send_directed_interaction(
        &mut self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        target: ObjectInstanceHandle,
        values: &BTreeMap<ParameterHandle, Bytes>,
        tag: &Bytes,
        timestamp: Option<LogicalTime>,
    ) -> Option<MessageRetractionHandle> {
        let definition = self.fdd.interaction_class(class.into())?;
        let transportation = self.interaction_transportation_in_use(sender, class)?;
        self.mom_federates.count_directed_interaction(sender, class, transportation);
        let preferred_order = definition.order;
        let sent_order = self.sent_order_type(Some(sender), preferred_order, timestamp);
        let retraction = self.retraction_for(Some(sender), timestamp, sent_order == OrderType::TimeStamp);
        let info = MessageInfo { sender: Some(sender), timestamp, preferred_order, sent_order, retraction };
        let parameters: BTreeSet<ParameterHandle> = values.keys().copied().collect();
        for recipient in self.route_directed_interaction(Some(sender), class, target, &parameters) {
            // TIME MANAGEMENT (5.1.3, 8.1.8): the message carries the sent class and all sent
            // parameters; the received class is decided when the message is delivered
            // (`TimeHooks::prepare_delivery` in `time.rs`).
            let sent_values = values.iter().map(|(parameter, value)| (*parameter, value.clone()));
            let parameter_values = Some(convert::encode_parameter_values(sent_values));
            let callback = match timestamp {
                None => Callback::ReceiveDirectedInteraction(proto::ReceiveDirectedInteraction {
                    interaction_class: Some(class.to_proto()),
                    object_instance: Some(target.to_proto()),
                    parameter_values,
                    user_supplied_tag: tag.clone(),
                    transportation_type: Some(transportation.to_proto()),
                    producing_federate: Some(sender.to_proto()),
                }),
                // The order types and the retraction designator are stamped by the delivery seam.
                Some(time) => {
                    Callback::ReceiveDirectedInteractionWithTime(proto::ReceiveDirectedInteractionWithTime {
                        interaction_class: Some(class.to_proto()),
                        object_instance: Some(target.to_proto()),
                        parameter_values,
                        user_supplied_tag: tag.clone(),
                        transportation_type: Some(transportation.to_proto()),
                        producing_federate: Some(sender.to_proto()),
                        time: Some(convert::encode_time(time)),
                        sent_order_type: 0,
                        received_order_type: 0,
                        optional_retraction: None,
                    })
                }
            };
            self.deliver(recipient.federate, callback, DeliveryClass::Message(info));
        }
        retraction
    }

    /// The Send Directed Interaction service (6.14) for both alternatives, from the arguments as the
    /// federate sent them. `time` is `None` for the alternative without timestamp and the field of the
    /// request otherwise.
    ///
    /// Checks in the precedence of 6.14.5: the interaction class is defined
    /// (`InteractionClassNotDefined`), the parameters are available parameters of it
    /// (`InteractionParameterNotDefined`), the federate publishes the class as a directed interaction
    /// class (`InteractionClassNotPublished`), it knows the object instance (`ObjectInstanceNotKnown`),
    /// the timestamp is valid (`InvalidLogicalTime`).
    ///
    /// The publication that counts is the one at the known class of the target, which only exists for
    /// a known instance. So `InteractionClassNotPublished` comes first for a federate that publishes
    /// the class at no object class at all, then `ObjectInstanceNotKnown`, then
    /// `InteractionClassNotPublished` for the known class.
    pub(crate) fn send_directed_interaction_checked(
        &mut self,
        federate: FederateHandle,
        interaction_class: Option<&proto::InteractionClassHandle>,
        object_instance: Option<&proto::ObjectInstanceHandle>,
        parameter_values: Option<&proto::ParameterHandleValueMap>,
        tag: &Bytes,
        time: Option<Option<&proto::LogicalTime>>,
    ) -> RtiResult<proto::MessageRetractionReturn> {
        let class =
            self.interaction_class_arg(interaction_class, ExceptionKind::InteractionClassNotDefined)?;
        let values = convert::decode_parameter_values(
            parameter_values,
            ExceptionKind::InteractionParameterNotDefined,
        )?;
        for parameter in values.keys() {
            self.check_class_parameter(class, *parameter, ExceptionKind::InteractionParameterNotDefined)?;
        }
        let class_name = self.fdd.interaction_class_name(class.into()).unwrap_or("?").to_owned();
        let declarations = &self.expect_federate(federate)?.declarations;
        if !declarations.is_directed_published_somewhere(class) {
            return Err(RtiError::new(
                ExceptionKind::InteractionClassNotPublished,
                format!(
                    "the federate publishes the directed interaction class {class_name} at no object class"
                ),
            ));
        }
        let (target, known_class) = self.known_object_instance_arg(federate, object_instance)?;
        if !self.expect_federate(federate)?.declarations.is_directed_published(known_class, class) {
            let object_class = self.fdd.object_class_name(known_class.into()).unwrap_or("?");
            let message = format!(
                "the federate does not publish the directed interaction class {class_name} at \
                 {object_class}, its known class of object instance {target}"
            );
            return Err(RtiError::new(ExceptionKind::InteractionClassNotPublished, message));
        }
        let timestamp = match time {
            None => None,
            Some(value) => Some(self.timestamp_arg(federate, value)?),
        };
        // Time management (8.1.5): a timestamp-order message cannot be sent into the past of the sender.
        self.check_directed_interaction_timestamp(federate, class, timestamp)?;
        let retraction = self.send_directed_interaction(federate, class, target, &values, tag, timestamp);
        Ok(convert::retraction_return(retraction))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    fn interaction(federation: &Federation, name: &str) -> InteractionClassHandle {
        federation.fdd().interaction_class_by_name(name).expect("interaction class").into()
    }

    fn set(classes: &[InteractionClassHandle]) -> BTreeSet<InteractionClassHandle> {
        classes.iter().copied().collect()
    }

    /// a registers a Server and owns it, b and c discover it; returns the instance.
    fn server(f: &mut Federation, [a, b, c]: [FederateHandle; 3]) -> ObjectInstanceHandle {
        let server = class(f, "Employee.Server");
        let pay = attributes(f, server, &["PayRate"]);
        for subscriber in [b, c] {
            f.subscribe_object_class_attributes(subscriber, server, &pay, true, None).unwrap();
        }
        let instance = registered(f, a, "Employee.Server", &["PayRate"]);
        f.discard_staged_deliveries();
        instance
    }

    #[test]
    fn the_nature_of_the_subscription_selects_the_recipients() {
        let (mut f, [a, b, c]) = restaurant();
        let instance = server(&mut f, [a, b, c]);
        let server = class(&f, "Employee.Server");
        let take_order = interaction(&f, "ServerAction.TakeOrder");
        let none = BTreeSet::new();
        assert_eq!(f.route_directed_interaction(Some(c), take_order, instance, &none), [], "no subscriber");

        // By ownership: the owner a receives, b who only knows the instance does not.
        for federate in [a, b] {
            let d = &mut f.federate_mut(federate).unwrap().declarations;
            d.subscribe_directed(server, &set(&[take_order]), DirectedSubscription::ByOwnership);
        }
        let to = |federate| InteractionRecipient { federate, class: take_order, parameters: BTreeSet::new() };
        assert_eq!(f.route_directed_interaction(Some(c), take_order, instance, &none), [to(a)]);
        // Universally: b receives as well; the sender never does.
        let d = &mut f.federate_mut(b).unwrap().declarations;
        d.subscribe_directed(server, &set(&[take_order]), DirectedSubscription::Universal);
        assert_eq!(f.route_directed_interaction(Some(c), take_order, instance, &none), [to(a), to(b)]);
        assert_eq!(f.route_directed_interaction(Some(a), take_order, instance, &none), [to(b)]);
        assert_eq!(f.route_directed_interaction(None, take_order, instance, &none), [to(a), to(b)]);
        // A subscription at another object class does not count, nor does an unknown target.
        let employee = class(&f, "Employee");
        let d = &mut f.federate_mut(c).unwrap().declarations;
        d.subscribe_directed(employee, &set(&[take_order]), DirectedSubscription::Universal);
        assert_eq!(f.route_directed_interaction(Some(a), take_order, instance, &none), [to(b)]);
        assert_eq!(f.route_directed_interaction(Some(a), take_order, ObjectInstanceHandle(99), &none), []);
    }

    #[test]
    fn sending_delivers_messages_through_the_delivery_seam() {
        let (mut f, [a, b, c]) = restaurant();
        let instance = server(&mut f, [a, b, c]);
        let server = class(&f, "Employee.Server");
        let take_order = interaction(&f, "ServerAction.TakeOrder");
        f.subscribe_object_class_directed_interactions(
            a,
            server,
            &set(&[take_order]),
            DirectedSubscription::ByOwnership,
        )
        .unwrap();
        let tag = Bytes::from_static(b"tag");
        let time = LogicalTime::Float64(2.5);
        let retraction =
            f.send_directed_interaction(b, take_order, instance, &BTreeMap::new(), &tag, Some(time));
        assert_eq!(retraction, None, "nobody is time-regulating");
        let staged = f.take_staged_deliveries();
        assert_eq!(staged.len(), 1);
        let (conn, Callback::ReceiveDirectedInteractionWithTime(message)) = &staged[0] else {
            panic!("unexpected callback: {staged:?}");
        };
        assert_eq!(*conn, 1);
        assert_eq!(message.interaction_class, Some(take_order.to_proto()));
        assert_eq!(message.object_instance, Some(instance.to_proto()));
        assert_eq!(message.producing_federate, Some(b.to_proto()));
        assert_eq!(message.time, Some(convert::encode_time(time)));
        assert_eq!(message.user_supplied_tag, tag);
        assert_eq!(message.sent_order_type, proto::OrderType::Receive as i32, "stamped by the seam");
    }

    #[test]
    fn a_queued_message_is_checked_against_the_subscriptions_at_its_release() {
        let (mut f, [a, b, c]) = restaurant();
        let instance = server(&mut f, [a, b, c]);
        let server = class(&f, "Employee.Server");
        let take_order = interaction(&f, "ServerAction.TakeOrder");
        let nature = DirectedSubscription::Universal;
        f.subscribe_object_class_directed_interactions(b, server, &set(&[take_order]), nature).unwrap();
        f.send_directed_interaction(a, take_order, instance, &BTreeMap::new(), &Bytes::new(), None);
        let (_, callback) = f.take_staged_deliveries().remove(0);
        assert_eq!(f.filter_by_current_subscriptions(b, callback.clone()), Some(callback.clone()));
        f.unsubscribe_object_class_directed_interactions(b, server, None).unwrap();
        assert_eq!(f.filter_by_current_subscriptions(b, callback.clone()), None, "unsubscribed since");
        assert_eq!(f.filter_by_current_subscriptions(FederateHandle(9), callback), None, "resigned since");
    }
}
