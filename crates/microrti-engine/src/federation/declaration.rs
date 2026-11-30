//! Declaration management state (clause 5): what a federate publishes and subscribes.
//!
//! [`Declarations`] is the per-federate state. The operations of the services are methods of
//! [`Federation`], because publishing and subscribing reach beyond the federate: unpublishing ends
//! ownership (5.3), subscribing makes existing object instances discoverable (5.8, 6.1.1).
//!
//! Next to the publications and subscriptions of object class attributes and interaction classes the
//! state holds the published and subscribed directed interaction classes of every object class (5.1.4)
//! and what the relevance advisories last found for the federate (5.14 to 5.17, see
//! [`advisories`](super::advisories)). The update rate designator of every attribute subscription
//! (5.1.7, 6.1.13) is stored for Turn Updates On For Object Instance † and update rate reduction.
//!
//! # When a declaration takes effect
//!
//! * A subscription makes the existing object instances discoverable at once, and so does an
//!   unsubscription: it can move the candidate discovery class of an instance to a superclass (6.1.1).
//! * A publication never changes who owns an existing instance attribute (5.2); an unpublication ends
//!   the ownership of the corresponding instance attributes (5.3).
//! * Every operation re-evaluates the advisories of the federates it can concern.
//! * Messages are routed with the subscriptions that hold when they are generated, which is also when
//!   they are delivered as long as nothing queues them. A queue that holds a message back applies the
//!   subscriptions again when it releases the message
//!   ([`Federation::filter_by_current_subscriptions`], 8.1.8).

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiResult};
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::advisories::AdvisoryScope;
use super::discovery::DiscoveryScope;
use super::federate::Federate;
use crate::convert;
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle,
    ParameterHandle,
};
use crate::regions::SentRegions;

/// The publication of one object class by one federate (5.1.2 d to g).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ObjectClassPublication {
    /// The explicitly published attributes; never empty while the publication exists.
    explicit: BTreeSet<AttributeHandle>,
    /// `HLAprivilegeToDeleteObject` while it is implicitly published (5.1.2 f): from the moment the
    /// publication of the class is established until the federate explicitly publishes or unpublishes
    /// the attribute.
    implicit_privilege: Option<AttributeHandle>,
}

// Part of the read API is for the service groups to come (advisories, ownership management, MOM).
#[allow(dead_code)]
impl ObjectClassPublication {
    /// The published attributes: the explicitly and the implicitly published ones (5.1.2 g).
    pub(crate) fn attributes(&self) -> BTreeSet<AttributeHandle> {
        self.explicit.iter().copied().chain(self.implicit_privilege).collect()
    }

    /// The attributes that would stop being published, including an implicit privilege when the
    /// last explicit attribute is being unpublished.
    pub(crate) fn discontinued_by(
        &self,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> BTreeSet<AttributeHandle> {
        let mut discontinued: BTreeSet<_> = self.explicit.intersection(attributes).copied().collect();
        if let Some(privilege) = self.implicit_privilege
            && (attributes.contains(&privilege) || self.explicit.is_subset(attributes))
        {
            discontinued.insert(privilege);
        }
        discontinued
    }

    /// Whether the attribute is published, explicitly or implicitly.
    pub(crate) fn contains(&self, attribute: AttributeHandle) -> bool {
        self.explicit.contains(&attribute) || self.implicit_privilege == Some(attribute)
    }
}

/// The subscription to one class attribute at one object class (5.1.2 b, c; 5.1.7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AttributeSubscription {
    /// Active (true) or passive subscription; drives the advisories of the publishers.
    pub(crate) active: bool,
    /// Update rate designator of the FDD; `None` is the default update rate (no reduction).
    pub(crate) update_rate: Option<String>,
}

/// The subscription to one interaction class (5.1.3 a, b).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InteractionSubscription {
    /// Active (true) or passive subscription; drives Turn Interactions On / Off of the publishers.
    pub(crate) active: bool,
}

/// How a directed interaction class is subscribed at an object class (5.12, 6.1.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DirectedSubscription {
    /// Received for the object instances of which the federate owns an attribute.
    ByOwnership,
    /// Received for every object instance the federate knows.
    Universal,
}

/// Publications and subscriptions of one federate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Declarations {
    object_publications: BTreeMap<ObjectClassHandle, ObjectClassPublication>,
    /// Subscribed attributes per object class; a class without subscribed attribute has no entry.
    object_subscriptions: BTreeMap<ObjectClassHandle, BTreeMap<AttributeHandle, AttributeSubscription>>,
    interaction_publications: BTreeSet<InteractionClassHandle>,
    interaction_subscriptions: BTreeMap<InteractionClassHandle, InteractionSubscription>,
    /// Published directed interaction classes per object class (5.1.4 c); a class without published
    /// directed interaction has no entry.
    directed_publications: BTreeMap<ObjectClassHandle, BTreeSet<InteractionClassHandle>>,
    /// Subscribed directed interaction classes per object class (5.1.4 b), each by ownership or
    /// universally; a class without subscribed directed interaction has no entry.
    directed_subscriptions:
        BTreeMap<ObjectClassHandle, BTreeMap<InteractionClassHandle, DirectedSubscription>>,
    /// The published object classes for which the registration of object instances is advised at the
    /// moment (5.14, 5.15). It follows the conditions whatever the advisory switch of the federate
    /// says; a class that is not published is never in it (10.1.2.1 a).
    registration_advised: BTreeSet<ObjectClassHandle>,
    /// The published interaction classes that are relevant to another federate at the moment (5.16,
    /// 5.17), kept like `registration_advised` (10.1.2.1 b).
    interactions_turned_on: BTreeSet<InteractionClassHandle>,
}

// Part of the read API is for the service groups to come (advisories, ownership management, MOM).
#[allow(dead_code)]
impl Declarations {
    // -----------------------------------------------------------------------------------------------
    // object class publications

    /// Adds explicitly published attributes (5.2). An empty set adds nothing. `privilege` is the handle
    /// of `HLAprivilegeToDeleteObject`: it becomes implicitly published when the publication of the
    /// class is established, and stops being implicit once it is explicitly published.
    pub(crate) fn publish_attributes(
        &mut self,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
        privilege: Option<AttributeHandle>,
    ) {
        if attributes.is_empty() {
            return;
        }
        let publication = self.object_publications.entry(class).or_insert_with(|| ObjectClassPublication {
            explicit: BTreeSet::new(),
            implicit_privilege: privilege,
        });
        if publication.implicit_privilege.is_some_and(|p| attributes.contains(&p)) {
            publication.implicit_privilege = None;
        }
        publication.explicit.extend(attributes.iter().copied());
    }

    /// Removes published attributes (5.3) and returns the attributes that are not published any more.
    /// Explicitly unpublishing `HLAprivilegeToDeleteObject` ends its implicit publication; when no
    /// explicitly published attribute is left the publication of the class ends, and with it the
    /// implicit publication of the privilege.
    pub(crate) fn unpublish_attributes(
        &mut self,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> BTreeSet<AttributeHandle> {
        let Some(publication) = self.object_publications.get_mut(&class) else { return BTreeSet::new() };
        let before = publication.attributes();
        if publication.implicit_privilege.is_some_and(|p| attributes.contains(&p)) {
            publication.implicit_privilege = None;
        }
        publication.explicit.retain(|attribute| !attributes.contains(attribute));
        let after = if publication.explicit.is_empty() {
            self.object_publications.remove(&class);
            self.registration_advised.remove(&class);
            BTreeSet::new()
        } else {
            publication.attributes()
        };
        before.difference(&after).copied().collect()
    }

    /// Ends the publication of the class (5.3 without attribute set) and returns the attributes that
    /// were published.
    pub(crate) fn unpublish_class(&mut self, class: ObjectClassHandle) -> BTreeSet<AttributeHandle> {
        self.registration_advised.remove(&class);
        self.object_publications.remove(&class).map(|p| p.attributes()).unwrap_or_default()
    }

    /// The publication of an object class, if the class is published (5.1.2 i).
    pub(crate) fn object_publication(&self, class: ObjectClassHandle) -> Option<&ObjectClassPublication> {
        self.object_publications.get(&class)
    }

    /// Whether the federate publishes the object class, that is at least one of its attributes.
    pub(crate) fn is_class_published(&self, class: ObjectClassHandle) -> bool {
        self.object_publications.contains_key(&class)
    }

    /// The published attributes of an object class (empty when the class is not published).
    pub(crate) fn published_attributes(&self, class: ObjectClassHandle) -> BTreeSet<AttributeHandle> {
        self.object_publications.get(&class).map(ObjectClassPublication::attributes).unwrap_or_default()
    }

    /// Whether the federate publishes the class attribute at this object class.
    pub(crate) fn is_attribute_published(
        &self,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
    ) -> bool {
        self.object_publications.get(&class).is_some_and(|p| p.contains(attribute))
    }

    /// The published object classes, ascending.
    pub(crate) fn published_classes(&self) -> impl Iterator<Item = ObjectClassHandle> + '_ {
        self.object_publications.keys().copied()
    }

    // -----------------------------------------------------------------------------------------------
    // object class subscriptions

    /// Adds subscribed attributes (5.8). Every attribute of the set takes the active / passive nature
    /// and the update rate of this invocation; an empty set changes nothing.
    pub(crate) fn subscribe_attributes(
        &mut self,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
        active: bool,
        update_rate: Option<&str>,
    ) {
        if attributes.is_empty() {
            return;
        }
        let subscribed = self.object_subscriptions.entry(class).or_default();
        for attribute in attributes {
            let subscription = AttributeSubscription { active, update_rate: update_rate.map(str::to_owned) };
            subscribed.insert(*attribute, subscription);
        }
    }

    /// Removes subscribed attributes (5.9); the class stops being subscribed with its last attribute.
    pub(crate) fn unsubscribe_attributes(
        &mut self,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) {
        let Some(subscribed) = self.object_subscriptions.get_mut(&class) else { return };
        subscribed.retain(|attribute, _| !attributes.contains(attribute));
        if subscribed.is_empty() {
            self.object_subscriptions.remove(&class);
        }
    }

    /// Removes all subscribed attributes of the class (5.9 without attribute set).
    pub(crate) fn unsubscribe_class(&mut self, class: ObjectClassHandle) {
        self.object_subscriptions.remove(&class);
    }

    /// The subscribed attributes of an object class; `None` when the class is not subscribed (5.1.2 h).
    pub(crate) fn subscribed_attributes(
        &self,
        class: ObjectClassHandle,
    ) -> Option<&BTreeMap<AttributeHandle, AttributeSubscription>> {
        self.object_subscriptions.get(&class)
    }

    /// Whether the federate is subscribed to the object class, that is to at least one attribute of it.
    pub(crate) fn is_class_subscribed(&self, class: ObjectClassHandle) -> bool {
        self.object_subscriptions.contains_key(&class)
    }

    /// The subscription to a class attribute at this object class.
    pub(crate) fn attribute_subscription(
        &self,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
    ) -> Option<&AttributeSubscription> {
        self.object_subscriptions.get(&class)?.get(&attribute)
    }

    // -----------------------------------------------------------------------------------------------
    // interaction classes

    /// Publishes an interaction class (5.4).
    pub(crate) fn publish_interaction(&mut self, class: InteractionClassHandle) {
        self.interaction_publications.insert(class);
    }

    /// Unpublishes an interaction class (5.5).
    pub(crate) fn unpublish_interaction(&mut self, class: InteractionClassHandle) {
        self.interaction_publications.remove(&class);
        self.interactions_turned_on.remove(&class);
    }

    /// The published interaction classes, ascending.
    pub(crate) fn published_interactions(&self) -> impl Iterator<Item = InteractionClassHandle> + '_ {
        self.interaction_publications.iter().copied()
    }

    /// Whether the federate publishes the interaction class (5.1.3 c).
    pub(crate) fn is_interaction_published(&self, class: InteractionClassHandle) -> bool {
        self.interaction_publications.contains(&class)
    }

    /// Subscribes an interaction class, actively or passively (5.10); a new invocation replaces the
    /// nature of the subscription.
    pub(crate) fn subscribe_interaction(&mut self, class: InteractionClassHandle, active: bool) {
        self.interaction_subscriptions.insert(class, InteractionSubscription { active });
    }

    /// Unsubscribes an interaction class (5.11).
    pub(crate) fn unsubscribe_interaction(&mut self, class: InteractionClassHandle) {
        self.interaction_subscriptions.remove(&class);
    }

    /// The subscription to an interaction class, if it is subscribed (5.1.3 a).
    pub(crate) fn interaction_subscription(
        &self,
        class: InteractionClassHandle,
    ) -> Option<&InteractionSubscription> {
        self.interaction_subscriptions.get(&class)
    }

    /// Whether the federate is subscribed to exactly this interaction class.
    pub(crate) fn is_interaction_subscribed(&self, class: InteractionClassHandle) -> bool {
        self.interaction_subscriptions.contains_key(&class)
    }

    // -----------------------------------------------------------------------------------------------
    // directed interaction classes of an object class

    /// Adds published directed interaction classes of an object class (5.6); an empty set adds nothing.
    pub(crate) fn publish_directed(
        &mut self,
        class: ObjectClassHandle,
        interactions: &BTreeSet<InteractionClassHandle>,
    ) {
        if interactions.is_empty() {
            return;
        }
        self.directed_publications.entry(class).or_default().extend(interactions.iter().copied());
    }

    /// Removes published directed interaction classes of an object class (5.7): the given ones, or all
    /// of them for `None`. An empty set removes nothing.
    pub(crate) fn unpublish_directed(
        &mut self,
        class: ObjectClassHandle,
        interactions: Option<&BTreeSet<InteractionClassHandle>>,
    ) {
        let Some(interactions) = interactions else {
            self.directed_publications.remove(&class);
            return;
        };
        let Some(published) = self.directed_publications.get_mut(&class) else { return };
        published.retain(|interaction| !interactions.contains(interaction));
        if published.is_empty() {
            self.directed_publications.remove(&class);
        }
    }

    /// Whether the federate publishes the directed interaction class at this object class (5.1.4 c).
    pub(crate) fn is_directed_published(
        &self,
        class: ObjectClassHandle,
        interaction: InteractionClassHandle,
    ) -> bool {
        self.directed_publications.get(&class).is_some_and(|published| published.contains(&interaction))
    }

    /// Whether the federate publishes the directed interaction class at one object class at least.
    pub(crate) fn is_directed_published_somewhere(&self, interaction: InteractionClassHandle) -> bool {
        self.directed_publications.values().any(|published| published.contains(&interaction))
    }

    /// The published directed interaction classes of an object class, ascending.
    pub(crate) fn published_directed(
        &self,
        class: ObjectClassHandle,
    ) -> impl Iterator<Item = InteractionClassHandle> + '_ {
        self.directed_publications.get(&class).into_iter().flatten().copied()
    }

    /// Adds subscribed directed interaction classes of an object class (5.12). Every class of the set
    /// takes the nature of this invocation, by ownership or universal; an empty set changes nothing.
    pub(crate) fn subscribe_directed(
        &mut self,
        class: ObjectClassHandle,
        interactions: &BTreeSet<InteractionClassHandle>,
        nature: DirectedSubscription,
    ) {
        if interactions.is_empty() {
            return;
        }
        let subscribed = self.directed_subscriptions.entry(class).or_default();
        for interaction in interactions {
            subscribed.insert(*interaction, nature);
        }
    }

    /// Removes subscribed directed interaction classes of an object class (5.13): the given ones, or
    /// all of them for `None`. An empty set removes nothing.
    pub(crate) fn unsubscribe_directed(
        &mut self,
        class: ObjectClassHandle,
        interactions: Option<&BTreeSet<InteractionClassHandle>>,
    ) {
        let Some(interactions) = interactions else {
            self.directed_subscriptions.remove(&class);
            return;
        };
        let Some(subscribed) = self.directed_subscriptions.get_mut(&class) else { return };
        subscribed.retain(|interaction, _| !interactions.contains(interaction));
        if subscribed.is_empty() {
            self.directed_subscriptions.remove(&class);
        }
    }

    /// How the federate subscribes a directed interaction class at this object class, if it does
    /// (5.1.4 b).
    pub(crate) fn directed_subscription(
        &self,
        class: ObjectClassHandle,
        interaction: InteractionClassHandle,
    ) -> Option<DirectedSubscription> {
        self.directed_subscriptions.get(&class)?.get(&interaction).copied()
    }

    // -----------------------------------------------------------------------------------------------
    // whole tables, for the MOM reports of a federate (clause 11)

    /// The subscribed object classes with their subscribed attributes, ascending.
    pub(crate) fn object_subscriptions(
        &self,
    ) -> impl Iterator<Item = (ObjectClassHandle, &BTreeMap<AttributeHandle, AttributeSubscription>)> + '_
    {
        self.object_subscriptions.iter().map(|(class, attributes)| (*class, attributes))
    }

    /// The subscribed interaction classes with their nature, ascending.
    pub(crate) fn interaction_subscriptions(
        &self,
    ) -> impl Iterator<Item = (InteractionClassHandle, InteractionSubscription)> + '_ {
        self.interaction_subscriptions.iter().map(|(class, subscription)| (*class, *subscription))
    }

    /// The object classes with published directed interaction classes, ascending.
    pub(crate) fn directed_publications(
        &self,
    ) -> impl Iterator<Item = (ObjectClassHandle, &BTreeSet<InteractionClassHandle>)> + '_ {
        self.directed_publications.iter().map(|(class, interactions)| (*class, interactions))
    }

    /// The object classes with subscribed directed interaction classes, ascending.
    pub(crate) fn directed_subscriptions(
        &self,
    ) -> impl Iterator<Item = (ObjectClassHandle, impl Iterator<Item = InteractionClassHandle> + '_)> + '_
    {
        self.directed_subscriptions.iter().map(|(class, interactions)| (*class, interactions.keys().copied()))
    }

    // -----------------------------------------------------------------------------------------------
    // what the relevance advisories last found (written by `advisories.rs` only)

    /// Whether the registration of object instances of this published class is advised (5.14).
    pub(crate) fn is_registration_advised(&self, class: ObjectClassHandle) -> bool {
        self.registration_advised.contains(&class)
    }

    /// Records the condition of the registration advisories for a published object class.
    pub(crate) fn set_registration_advised(&mut self, class: ObjectClassHandle, advised: bool) {
        if advised && self.object_publications.contains_key(&class) {
            self.registration_advised.insert(class);
        } else {
            self.registration_advised.remove(&class);
        }
    }

    /// Whether this published interaction class is relevant to another federate (5.16).
    pub(crate) fn are_interactions_turned_on(&self, class: InteractionClassHandle) -> bool {
        self.interactions_turned_on.contains(&class)
    }

    /// Records the condition of the interaction relevance advisories for a published class.
    pub(crate) fn set_interactions_turned_on(&mut self, class: InteractionClassHandle, on: bool) {
        if on && self.interaction_publications.contains(&class) {
            self.interactions_turned_on.insert(class);
        } else {
            self.interactions_turned_on.remove(&class);
        }
    }
}

/// The declaration management operations on a federation execution. The handlers have validated the
/// arguments; these methods only fail when the federate is not in the federate table. Each of them
/// performs the whole service: discovery and the relevance advisories of the other federates included.
impl Federation {
    /// Publish Object Class Attributes (5.2).
    pub(crate) fn publish_object_class_attributes(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> RtiResult<()> {
        let privilege = self.privilege_to_delete();
        let state = self.expect_federate_mut(federate)?;
        state.declarations.publish_attributes(class, attributes, privilege);
        let known: Vec<_> = state.known.with_class(class).collect();
        for instance in known {
            self.ownership_became_eligible(federate, instance);
        }
        self.evaluate_registration_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Unpublish Object Class Attributes (5.3): the given attributes, or the whole class for `None`.
    /// The federate loses the ownership of the instance attributes whose corresponding class attribute
    /// is not published any more: those of the object instances it knows at this class (5.1.2 q). The
    /// directed interaction classes the federate publishes at the object class are not touched: they
    /// have their own service (5.7).
    pub(crate) fn unpublish_object_class_attributes(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: Option<&BTreeSet<AttributeHandle>>,
    ) -> RtiResult<()> {
        let state = self.expect_federate_mut(federate)?;
        let lost = match attributes {
            Some(attributes) => state.declarations.unpublish_attributes(class, attributes),
            None => state.declarations.unpublish_class(class),
        };
        let instances: Vec<ObjectInstanceHandle> = state.known.with_class(class).collect();
        for instance in instances {
            self.ownership_publication_stopped(federate, instance, &lost);
        }
        // With fewer published attributes the class may stop being relevant; the end of the publication
        // itself is not reported (5.15.3 c).
        self.evaluate_registration_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Publish Interaction Class (5.4).
    pub(crate) fn publish_interaction_class(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.publish_interaction(class);
        self.evaluate_interaction_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Unpublish Interaction Class (5.5).
    pub(crate) fn unpublish_interaction_class(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.unpublish_interaction(class);
        Ok(())
    }

    /// Subscribe Object Class Attributes (5.8). Object instances that exist already and that the new
    /// subscription makes discoverable are discovered at once (6.1.1).
    pub(crate) fn subscribe_object_class_attributes(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
        active: bool,
        update_rate: Option<&str>,
    ) -> RtiResult<()> {
        let declarations = &mut self.expect_federate_mut(federate)?.declarations;
        declarations.subscribe_attributes(class, attributes, active, update_rate);
        self.evaluate_discovery(DiscoveryScope::Federate(federate));
        self.evaluate_registration_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Unsubscribe Object Class Attributes (5.9): the given attributes, or the whole class for `None`.
    /// The object instances the federate has discovered stay known to it; it just gets no more values
    /// for the unsubscribed attributes (an implicit out-of-scope situation, 10.1.2.1). An object
    /// instance it does not know can become discoverable: when the class is not subscribed any more,
    /// the candidate discovery class of the instances of the class and of its subclasses is the next
    /// subscribed superclass, with the attributes subscribed there (6.1.1).
    pub(crate) fn unsubscribe_object_class_attributes(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: Option<&BTreeSet<AttributeHandle>>,
    ) -> RtiResult<()> {
        let declarations = &mut self.expect_federate_mut(federate)?.declarations;
        match attributes {
            Some(attributes) => declarations.unsubscribe_attributes(class, attributes),
            None => declarations.unsubscribe_class(class),
        }
        // Discovery ends with the scope and update relevance advisories for the same scope (6.19 to 6.24,
        // `scope.rs`); the federate is not told what its unsubscription took out of scope.
        self.evaluate_discovery(DiscoveryScope::Federate(federate));
        self.evaluate_registration_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Subscribe Interaction Class (5.10).
    pub(crate) fn subscribe_interaction_class(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        active: bool,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.subscribe_interaction(class, active);
        self.evaluate_interaction_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Unsubscribe Interaction Class (5.11).
    pub(crate) fn unsubscribe_interaction_class(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.unsubscribe_interaction(class);
        self.evaluate_interaction_advisories(AdvisoryScope::Classes(&[class]));
        Ok(())
    }

    /// Publish Object Class Directed Interactions (5.6): adds to the directed interaction classes the
    /// federate publishes at the object class.
    pub(crate) fn publish_object_class_directed_interactions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        interactions: &BTreeSet<InteractionClassHandle>,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.publish_directed(class, interactions);
        Ok(())
    }

    /// Unpublish Object Class Directed Interactions (5.7): the given classes, or all for `None`.
    pub(crate) fn unpublish_object_class_directed_interactions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        interactions: Option<&BTreeSet<InteractionClassHandle>>,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.unpublish_directed(class, interactions);
        Ok(())
    }

    /// Subscribe Object Class Directed Interactions (5.12), by ownership or universally.
    pub(crate) fn subscribe_object_class_directed_interactions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        interactions: &BTreeSet<InteractionClassHandle>,
        nature: DirectedSubscription,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.subscribe_directed(class, interactions, nature);
        Ok(())
    }

    /// Unsubscribe Object Class Directed Interactions (5.13): the given classes, or all for `None`.
    pub(crate) fn unsubscribe_object_class_directed_interactions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        interactions: Option<&BTreeSet<InteractionClassHandle>>,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.declarations.unsubscribe_directed(class, interactions);
        Ok(())
    }

    // -----------------------------------------------------------------------------------------------
    // subscriptions and queued messages (8.1.8)

    /// Applies the current subscriptions of `to` to a message that was routed earlier and has waited in
    /// a queue. Whatever the Delay Subscription Evaluation Switch says, the subscriptions that hold when
    /// a message becomes eligible for delivery decide whether it is delivered (8.1.8, 6.10, 6.12, 6.14).
    ///
    /// * Reflect Attribute Values †: only the attributes the federate still subscribes at its known
    ///   class of the instance stay, without regions or with regions that overlap (9.1.5 s); without
    ///   any, the message is dropped.
    /// * Receive Interaction †: select the current candidate class starting from the class carried by
    ///   the queued message. Keep its available parameters; drop the interaction if there is no
    ///   candidate or its subscribed regions do not overlap.
    /// * Receive Directed Interaction †: the same along the directed interaction classes the federate
    ///   subscribes at its known class of the target, with the ownership condition of 6.1.8.
    /// * Any other callback is returned unchanged.
    ///
    /// With delayed evaluation (8.1.8), reflections and interactions carry the complete passel or
    /// original class and parameters. Otherwise, send-time routing may have narrowed the message.
    ///
    /// A reflection or an interaction counts as sent with the default region here (9.1.6); the queues of
    /// time management know the regions and call
    /// [`Federation::filter_by_current_subscriptions_and_regions`].
    pub(crate) fn filter_by_current_subscriptions(
        &self,
        to: FederateHandle,
        callback: Callback,
    ) -> Option<Callback> {
        self.filter_by_current_subscriptions_and_regions(to, callback, &SentRegions::default())
    }

    /// [`Federation::filter_by_current_subscriptions`] with the update region set of the message:
    /// `sent` is the copy taken when the update or the interaction was sent (9.1.5 s 2, 9.1.3.3 a). A
    /// subscription without regions covers the message whatever the regions; a subscription with
    /// regions covers it when its region set, with the range bounds committed now, overlaps the copy.
    /// This is the decision of `route_update` and `route_interaction` (`ddm_sent_update_reaches`,
    /// `ddm_sent_interaction_reaches` in `ddm.rs`), taken again for the receiver alone.
    pub(crate) fn filter_by_current_subscriptions_and_regions(
        &self,
        to: FederateHandle,
        mut callback: Callback,
        sent: &SentRegions,
    ) -> Option<Callback> {
        let federate = self.federates.get(&to)?;
        let keep = match &mut callback {
            Callback::ReflectAttributeValues(m) => {
                self.recheck_reflect(federate, m.object_instance.as_ref(), &mut m.attribute_values, sent)
            }
            Callback::ReflectAttributeValuesWithTime(m) => {
                self.recheck_reflect(federate, m.object_instance.as_ref(), &mut m.attribute_values, sent)
            }
            Callback::ReceiveInteraction(m) => {
                self.recheck_interaction(federate, &mut m.interaction_class, &mut m.parameter_values, sent)
            }
            Callback::ReceiveInteractionWithTime(m) => {
                self.recheck_interaction(federate, &mut m.interaction_class, &mut m.parameter_values, sent)
            }
            Callback::ReceiveDirectedInteraction(m) => self.recheck_directed(
                federate,
                &mut m.interaction_class,
                m.object_instance.as_ref(),
                &mut m.parameter_values,
            ),
            Callback::ReceiveDirectedInteractionWithTime(m) => self.recheck_directed(
                federate,
                &mut m.interaction_class,
                m.object_instance.as_ref(),
                &mut m.parameter_values,
            ),
            _ => true,
        };
        keep.then_some(callback)
    }

    /// The reflect part of [`Federation::filter_by_current_subscriptions`]. A message whose instance
    /// the federate does not know (any more) is left alone: that is not a matter of subscriptions.
    fn recheck_reflect(
        &self,
        federate: &Federate,
        instance: Option<&proto::ObjectInstanceHandle>,
        values: &mut Option<proto::AttributeHandleValueMap>,
        sent: &SentRegions,
    ) -> bool {
        let Some(instance) = ObjectInstanceHandle::from_proto(instance) else { return true };
        let Some(known_class) = federate.known.class_of(instance) else { return true };
        let Ok(decoded) = convert::decode_attribute_values(values.as_ref(), ExceptionKind::RTIinternalError)
        else {
            return true;
        };
        let kept: BTreeMap<AttributeHandle, Bytes> = decoded
            .into_iter()
            .filter(|(attribute, _)| self.ddm_sent_update_reaches(sent, *attribute, federate, known_class))
            .collect();
        let keep = !kept.is_empty();
        *values = Some(convert::encode_attribute_values(kept));
        keep
    }

    /// The interaction part of [`Federation::filter_by_current_subscriptions`]. As in
    /// `route_interaction`, the candidate received class alone decides: when it is subscribed with
    /// regions that do not overlap, the interaction is not received at a superclass either.
    fn recheck_interaction(
        &self,
        federate: &Federate,
        class: &mut Option<proto::InteractionClassHandle>,
        values: &mut Option<proto::ParameterHandleValueMap>,
        sent: &SentRegions,
    ) -> bool {
        let Some(routed) = InteractionClassHandle::from_proto(class.as_ref()) else { return true };
        let Some(received) = self.candidate_received_class(federate, routed) else { return false };
        if !self.ddm_sent_interaction_reaches(sent, federate, received) {
            return false;
        }
        if received != routed {
            *class = Some(received.to_proto());
            self.narrow_parameters(received, values);
        }
        true
    }

    /// The directed interaction part of [`Federation::filter_by_current_subscriptions`].
    fn recheck_directed(
        &self,
        federate: &Federate,
        class: &mut Option<proto::InteractionClassHandle>,
        instance: Option<&proto::ObjectInstanceHandle>,
        values: &mut Option<proto::ParameterHandleValueMap>,
    ) -> bool {
        let Some(routed) = InteractionClassHandle::from_proto(class.as_ref()) else { return true };
        let Some(instance) = ObjectInstanceHandle::from_proto(instance) else { return true };
        let Some(object) = self.objects.get(instance) else { return true };
        let Some(recipient) = self.directed_recipient(federate, object, routed, &BTreeSet::new()) else {
            return false;
        };
        if recipient.class != routed {
            *class = Some(recipient.class.to_proto());
            self.narrow_parameters(recipient.class, values);
        }
        true
    }

    /// Keeps the parameter values that are available parameters of `class` (5.1.3 m).
    fn narrow_parameters(
        &self,
        class: InteractionClassHandle,
        values: &mut Option<proto::ParameterHandleValueMap>,
    ) {
        let Ok(decoded) = convert::decode_parameter_values(values.as_ref(), ExceptionKind::RTIinternalError)
        else {
            return;
        };
        let kept: BTreeMap<ParameterHandle, Bytes> = decoded
            .into_iter()
            .filter(|(parameter, _)| self.fdd.class_has_parameter(class.into(), (*parameter).into()))
            .collect();
        *values = Some(convert::encode_parameter_values(kept));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[u32]) -> BTreeSet<AttributeHandle> {
        ids.iter().copied().map(AttributeHandle).collect()
    }

    const CLASS: ObjectClassHandle = ObjectClassHandle(3);
    const PRIVILEGE: Option<AttributeHandle> = Some(AttributeHandle(0));

    #[test]
    fn privilege_is_implicitly_published_with_the_first_attribute() {
        let mut d = Declarations::default();
        d.publish_attributes(CLASS, &set(&[]), PRIVILEGE);
        assert!(!d.is_class_published(CLASS), "an empty set adds no publication");
        d.publish_attributes(CLASS, &set(&[5]), PRIVILEGE);
        assert_eq!(d.published_attributes(CLASS), set(&[0, 5]));
        assert!(d.is_attribute_published(CLASS, AttributeHandle(0)));
        assert!(!d.is_attribute_published(ObjectClassHandle(4), AttributeHandle(5)), "per class");
        assert_eq!(d.published_classes().collect::<Vec<_>>(), [CLASS]);
        d.publish_attributes(CLASS, &set(&[6]), PRIVILEGE);
        assert_eq!(d.published_attributes(CLASS), set(&[0, 5, 6]));
    }

    #[test]
    fn privilege_ends_with_the_last_explicit_attribute() {
        let mut d = Declarations::default();
        d.publish_attributes(CLASS, &set(&[5, 6]), PRIVILEGE);
        assert_eq!(d.unpublish_attributes(CLASS, &set(&[5])), set(&[5]));
        assert_eq!(d.published_attributes(CLASS), set(&[0, 6]));
        // The last explicit attribute takes the implicit privilege with it.
        assert_eq!(d.unpublish_attributes(CLASS, &set(&[6, 9])), set(&[0, 6]));
        assert!(!d.is_class_published(CLASS));
        assert_eq!(d.unpublish_attributes(CLASS, &set(&[6])), set(&[]), "nothing left to unpublish");
        // A new publication establishes the implicit privilege again.
        d.publish_attributes(CLASS, &set(&[7]), PRIVILEGE);
        assert_eq!(d.unpublish_class(CLASS), set(&[0, 7]));
        assert_eq!(d.unpublish_class(CLASS), set(&[]));
    }

    #[test]
    fn explicitly_unpublished_privilege_stays_unpublished() {
        let mut d = Declarations::default();
        d.publish_attributes(CLASS, &set(&[5]), PRIVILEGE);
        assert_eq!(d.unpublish_attributes(CLASS, &set(&[0])), set(&[0]));
        assert_eq!(d.published_attributes(CLASS), set(&[5]));
        d.publish_attributes(CLASS, &set(&[6]), PRIVILEGE);
        assert_eq!(d.published_attributes(CLASS), set(&[5, 6]), "not implicit again (5.1.2 f 2)");
        // Explicitly published it is a published attribute like any other.
        d.publish_attributes(CLASS, &set(&[0]), PRIVILEGE);
        assert_eq!(d.published_attributes(CLASS), set(&[0, 5, 6]));
        assert_eq!(d.unpublish_attributes(CLASS, &set(&[5, 6])), set(&[5, 6]));
        assert_eq!(d.published_attributes(CLASS), set(&[0]), "explicit: it does not need another attribute");
        assert_eq!(d.object_publication(CLASS).unwrap().attributes(), set(&[0]));
    }

    #[test]
    fn subscriptions_keep_nature_and_rate_per_attribute() {
        let mut d = Declarations::default();
        d.subscribe_attributes(CLASS, &set(&[]), true, None);
        assert!(!d.is_class_subscribed(CLASS));
        d.subscribe_attributes(CLASS, &set(&[1, 2]), true, None);
        d.subscribe_attributes(CLASS, &set(&[2, 3]), false, Some("Low"));
        d.subscribe_attributes(CLASS, &set(&[]), true, Some("High"));
        let nature = |d: &Declarations, id| {
            let s = d.attribute_subscription(CLASS, AttributeHandle(id)).expect("subscribed");
            (s.active, s.update_rate.clone())
        };
        assert_eq!(nature(&d, 1), (true, None));
        assert_eq!(nature(&d, 2), (false, Some("Low".to_owned())), "the later invocation wins");
        assert_eq!(nature(&d, 3), (false, Some("Low".to_owned())));
        assert_eq!(d.subscribed_attributes(CLASS).unwrap().len(), 3);

        d.unsubscribe_attributes(CLASS, &set(&[1, 3, 8]));
        assert!(d.attribute_subscription(CLASS, AttributeHandle(1)).is_none());
        assert!(d.is_class_subscribed(CLASS));
        d.unsubscribe_attributes(CLASS, &set(&[2]));
        assert!(!d.is_class_subscribed(CLASS), "no attribute left: the class is not subscribed");
        d.subscribe_attributes(CLASS, &set(&[1]), true, None);
        d.unsubscribe_class(CLASS);
        assert!(d.subscribed_attributes(CLASS).is_none());
        d.unsubscribe_attributes(CLASS, &set(&[1]));
    }

    #[test]
    fn interaction_declarations() {
        let mut d = Declarations::default();
        let class = InteractionClassHandle(4);
        assert!(!d.is_interaction_published(class) && !d.is_interaction_subscribed(class));
        d.publish_interaction(class);
        d.subscribe_interaction(class, true);
        assert!(d.is_interaction_published(class));
        assert_eq!(d.interaction_subscription(class), Some(&InteractionSubscription { active: true }));
        d.subscribe_interaction(class, false);
        assert_eq!(d.interaction_subscription(class), Some(&InteractionSubscription { active: false }));
        d.unpublish_interaction(class);
        d.unsubscribe_interaction(class);
        assert_eq!(d, Declarations::default());
    }

    #[test]
    fn directed_interaction_declarations_are_per_object_class() {
        let mut d = Declarations::default();
        let other = ObjectClassHandle(4);
        let (order, fire) = (InteractionClassHandle(7), InteractionClassHandle(8));
        let set = |ids: &[InteractionClassHandle]| ids.iter().copied().collect::<BTreeSet<_>>();

        d.publish_directed(CLASS, &set(&[]));
        assert_eq!(d, Declarations::default(), "an empty set adds nothing");
        d.publish_directed(CLASS, &set(&[order]));
        d.publish_directed(CLASS, &set(&[fire]));
        assert!(d.is_directed_published(CLASS, order) && d.is_directed_published(CLASS, fire));
        assert!(!d.is_directed_published(other, order), "per object class");
        assert!(d.is_directed_published_somewhere(order));
        assert_eq!(d.published_directed(CLASS).collect::<Vec<_>>(), [order, fire]);
        d.unpublish_directed(CLASS, Some(&set(&[])));
        d.unpublish_directed(other, None);
        assert!(d.is_directed_published(CLASS, order), "nothing of that removes it");
        d.unpublish_directed(CLASS, Some(&set(&[order])));
        assert!(!d.is_directed_published(CLASS, order) && d.is_directed_published(CLASS, fire));
        d.unpublish_directed(CLASS, None);
        assert!(!d.is_directed_published_somewhere(fire));
        assert_eq!(d, Declarations::default());

        d.subscribe_directed(CLASS, &set(&[order, fire]), DirectedSubscription::ByOwnership);
        d.subscribe_directed(CLASS, &set(&[fire]), DirectedSubscription::Universal);
        d.subscribe_directed(CLASS, &set(&[]), DirectedSubscription::Universal);
        assert_eq!(d.directed_subscription(CLASS, order), Some(DirectedSubscription::ByOwnership));
        assert_eq!(d.directed_subscription(CLASS, fire), Some(DirectedSubscription::Universal));
        assert_eq!(d.directed_subscription(other, fire), None);
        d.unsubscribe_directed(CLASS, Some(&set(&[order])));
        assert_eq!(d.directed_subscription(CLASS, order), None);
        d.unsubscribe_directed(CLASS, Some(&set(&[fire])));
        assert_eq!(d, Declarations::default());
        d.subscribe_directed(CLASS, &set(&[order]), DirectedSubscription::Universal);
        d.unsubscribe_directed(CLASS, None);
        assert_eq!(d, Declarations::default());
    }

    #[test]
    fn advisory_conditions_exist_only_for_published_classes() {
        let mut d = Declarations::default();
        let interaction = InteractionClassHandle(4);
        d.set_registration_advised(CLASS, true);
        d.set_interactions_turned_on(interaction, true);
        assert!(!d.is_registration_advised(CLASS) && !d.are_interactions_turned_on(interaction));

        d.publish_attributes(CLASS, &set(&[5, 6]), PRIVILEGE);
        d.publish_interaction(interaction);
        d.set_registration_advised(CLASS, true);
        d.set_interactions_turned_on(interaction, true);
        assert!(d.is_registration_advised(CLASS) && d.are_interactions_turned_on(interaction));
        d.unpublish_attributes(CLASS, &set(&[5]));
        assert!(d.is_registration_advised(CLASS), "the class is still published");
        d.unpublish_attributes(CLASS, &set(&[6]));
        d.unpublish_interaction(interaction);
        assert_eq!(d, Declarations::default(), "the condition ends with the publication");

        d.publish_attributes(CLASS, &set(&[5]), PRIVILEGE);
        d.set_registration_advised(CLASS, true);
        d.unpublish_class(CLASS);
        assert!(!d.is_registration_advised(CLASS));
        d.publish_attributes(CLASS, &set(&[5]), PRIVILEGE);
        d.set_registration_advised(CLASS, true);
        d.set_registration_advised(CLASS, false);
        assert!(!d.is_registration_advised(CLASS));
    }

    #[test]
    fn queued_messages_are_narrowed_to_the_current_subscriptions() {
        use crate::federation::tests::{attributes, class, registered, restaurant};
        let (mut f, [a, b, _]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, drink, &["NumberCups"]);
        let flavor = attributes(&f, soda, &["Flavor"]);
        let both: BTreeSet<AttributeHandle> = cups.union(&flavor).copied().collect();
        f.subscribe_object_class_attributes(b, soda, &both, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        f.discard_staged_deliveries();
        let values: BTreeMap<AttributeHandle, Bytes> =
            both.iter().map(|attribute| (*attribute, Bytes::from_static(b"v"))).collect();
        f.update_attribute_values(a, instance, &values, &Bytes::new(), None);
        let (_, reflect) = f.take_staged_deliveries().remove(0);
        assert_eq!(f.filter_by_current_subscriptions(b, reflect.clone()), Some(reflect.clone()));
        // One attribute was unsubscribed since: the other one is still reflected.
        f.unsubscribe_object_class_attributes(b, soda, Some(&flavor)).unwrap();
        let narrowed = f.filter_by_current_subscriptions(b, reflect.clone()).expect("NumberCups is left");
        let Callback::ReflectAttributeValues(message) = &narrowed else { panic!("{narrowed:?}") };
        let kept = convert::decode_attribute_values(
            message.attribute_values.as_ref(),
            ExceptionKind::RTIinternalError,
        )
        .expect("well formed");
        assert_eq!(kept.keys().copied().collect::<BTreeSet<_>>(), cups);
        f.unsubscribe_object_class_attributes(b, soda, None).unwrap();
        assert_eq!(f.filter_by_current_subscriptions(b, reflect), None, "nothing is subscribed any more");

        let interaction = |name: &str| -> InteractionClassHandle {
            f.fdd().interaction_class_by_name(name).expect("interaction class").into()
        };
        let transactions = interaction("CustomerTransactions");
        let main_course = interaction("CustomerTransactions.FoodServed.MainCourseServed");
        f.publish_interaction_class(a, main_course).unwrap();
        f.subscribe_interaction_class(b, main_course, true).unwrap();
        f.subscribe_interaction_class(b, transactions, true).unwrap();
        f.discard_staged_deliveries();
        let parameters: BTreeMap<ParameterHandle, Bytes> = f
            .fdd()
            .parameters_of(main_course.into())
            .iter()
            .map(|parameter| ((*parameter).into(), Bytes::from_static(b"p")))
            .collect();
        assert_eq!(parameters.len(), 3);
        f.send_interaction(a, main_course, &parameters, &Bytes::new(), None);
        let (_, receive) = f.take_staged_deliveries().remove(0);
        assert_eq!(f.filter_by_current_subscriptions(b, receive.clone()), Some(receive.clone()));
        // The received class was unsubscribed since: the interaction is promoted to the superclass that
        // is still subscribed, which has none of the parameters.
        f.unsubscribe_interaction_class(b, main_course).unwrap();
        let promoted = f.filter_by_current_subscriptions(b, receive.clone()).expect("promoted");
        let Callback::ReceiveInteraction(message) = &promoted else { panic!("{promoted:?}") };
        assert_eq!(message.interaction_class, Some(transactions.to_proto()));
        assert_eq!(message.parameter_values.as_ref().map(|map| map.parameter_handle_value.len()), Some(0));
        f.unsubscribe_interaction_class(b, transactions).unwrap();
        assert_eq!(f.filter_by_current_subscriptions(b, receive), None);

        // Callbacks that are no messages pass.
        let discovery = Callback::DiscoverObjectInstance(proto::DiscoverObjectInstance::default());
        assert_eq!(f.filter_by_current_subscriptions(b, discovery.clone()), Some(discovery));
    }
}
