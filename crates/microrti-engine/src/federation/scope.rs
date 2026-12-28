//! Attribute scope (6.1.2) with the advisories Attributes In Scope † (6.19) and Attributes Out Of
//! Scope † (6.20), and the one entry point of all object management advisories.
//!
//! # Which function to call after which change
//!
//! [`Federation::reevaluate_object_advisories`] compares what is true now with what was true at the
//! last evaluation and sends a callback for every difference. Call it, with the narrowest
//! [`DiscoveryScope`] that covers the change, after everything that can change the scope of an instance
//! attribute, the relevance of its updates or its owner:
//!
//! | Change | Call |
//! | --- | --- |
//! | registration, subscription and unsubscription (with or without regions), an instance attribute got an owner, regions of an update or of a subscription changed, local deletion (6.18) | [`Federation::evaluate_discovery`], which ends with the re-evaluation for the same scope |
//! | an instance attribute lost or changed its owner (5.3, clause 7) | `reevaluate_object_advisories(DiscoveryScope::Instance(i))` |
//! | deletion (6.16) | done by `delete_object_instance` |
//! | resignation, lost federate (4.12, 4.1.6) | done by `resign::resign` with `DiscoveryScope::All` |
//! | Auto-Provide Switch, Advisories Use Known Class Switch (MOM) | [`Federation::set_auto_provide_switch`], [`Federation::set_advisories_use_known_class_switch`] |
//!
//! Nothing is to be called when a federate sets its Attribute Scope Advisory Switch or its Attribute
//! Relevance Advisory Switch: the state is kept whatever the switches say, a switch only decides whether
//! a change is told, and what happened while a switch was disabled is not told later (10.1.2.1).
//! Evaluating more often than needed is harmless: without a difference nothing is sent.
//!
//! The re-evaluation does four things, in this order: the transportation type of the instance attributes
//! that have a new owner is initialized ([`Federation::sync_attribute_transportation`], 6.27), scope
//! ([`Federation::evaluate_scope`]), update relevance ([`Federation::evaluate_update_advisories`], 6.23
//! and 6.24), and auto provide for what came into scope (6.1.9).
//!
//! # With the advisories of declaration management
//!
//! An operation that changes declarations also evaluates the relevance advisories about classes
//! (`advisories.rs`, 5.14 to 5.17). The order is the same everywhere: removals, discoveries, this
//! re-evaluation, then the advisories about classes; each runs once for what the operation changed. The
//! README of the crate has the table per service, `tests/advisory_order.rs` pins it.
//!
//! # DDM
//!
//! [`subscriptions_in_effect`] and [`is_subscribed`] are the two places that say how a federate is
//! subscribed to a class attribute: without regions (5.8), which every update satisfies, or with
//! regions (9.8), when the subscription region set overlaps the update region set of the instance
//! attribute on committed range bounds (6.1.2 c, 9.1.4, 9.1.5). Scope, update relevance and update rate
//! reduction therefore follow the regions without a line of their own. Every operation of `ddm.rs`
//! that changes regions in use evaluates discovery for what it changed, and with it this
//! re-evaluation: once per object instance whose update regions changed, once for a federate whose
//! subscription regions changed.

use std::collections::{BTreeMap, BTreeSet};

use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::delivery::DeliveryClass;
use super::discovery::DiscoveryScope;
use super::federate::Federate;
use super::objects::{ObjectInstance, visited};
use crate::convert;
use crate::handles::{
    AttributeHandle, FederateHandle, ObjectClassHandle, ObjectInstanceHandle, RegionHandle,
};
use crate::regions::{SentRegions, UsedRegions};

/// Instance attributes per object instance; no object instance has an empty set.
pub(crate) type InstanceAttributes = BTreeMap<ObjectInstanceHandle, BTreeSet<AttributeHandle>>;

/// The instance attributes that are in scope, per federate (6.1.2). Kept up to date by
/// [`Federation::evaluate_scope`] whatever the Attribute Scope Advisory Switch says, because the
/// Auto-Provide Switch relies on scope and not on that switch (6.1.9).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScopeState {
    in_scope: BTreeMap<FederateHandle, InstanceAttributes>,
}

impl ScopeState {
    /// Whether the instance attribute was in scope for the federate at the last evaluation.
    #[cfg_attr(not(test), allow(dead_code))] // read by MOM and by the tests
    pub(crate) fn is_in_scope(
        &self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> bool {
        self.in_scope
            .get(&federate)
            .and_then(|instances| instances.get(&instance))
            .is_some_and(|attributes| attributes.contains(&attribute))
    }

    /// Every instance attribute that is in scope for at least one federate.
    pub(crate) fn everything_in_scope(&self) -> InstanceAttributes {
        let mut all = InstanceAttributes::new();
        for instances in self.in_scope.values() {
            for (instance, attributes) in instances {
                all.entry(*instance).or_default().extend(attributes.iter().copied());
            }
        }
        all
    }

    /// The pairs of federate and object instance `scope` covers that have something in scope.
    fn pairs(&self, scope: DiscoveryScope) -> Vec<(FederateHandle, ObjectInstanceHandle)> {
        let all_of = |(federate, instances): (&FederateHandle, &InstanceAttributes)| {
            let federate = *federate;
            instances
                .keys()
                .inspect(|_| visited())
                .map(move |instance| (federate, *instance))
                .collect::<Vec<_>>()
        };
        match scope {
            DiscoveryScope::All => self.in_scope.iter().flat_map(all_of).collect(),
            DiscoveryScope::Instance(instance) => self
                .in_scope
                .iter()
                .filter(|(_, instances)| instances.contains_key(&instance))
                .map(|(federate, _)| (*federate, instance))
                .collect(),
            DiscoveryScope::Federate(federate) => {
                self.in_scope.get_key_value(&federate).map(all_of).unwrap_or_default()
            }
        }
    }

    /// The federate does not know the object instance any more (6.18): nothing of it is in scope, and
    /// nobody is told.
    pub(crate) fn forget(&mut self, federate: FederateHandle, instance: ObjectInstanceHandle) {
        self.replace(federate, instance, BTreeSet::new());
    }

    /// Stores what is in scope for a federate and an object instance and returns what was before.
    fn replace(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: BTreeSet<AttributeHandle>,
    ) -> BTreeSet<AttributeHandle> {
        let instances = self.in_scope.entry(federate).or_default();
        let before = if attributes.is_empty() {
            instances.remove(&instance)
        } else {
            instances.insert(instance, attributes)
        };
        if instances.is_empty() {
            self.in_scope.remove(&federate);
        }
        before.unwrap_or_default()
    }
}

/// A subscription of a federate to a class attribute at one object class that an update of an instance
/// attribute satisfies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubscriptionInEffect<'a> {
    /// Whether it makes the updates relevant for the owner (6.23): an active subscription without
    /// regions, or a subscription with regions of which an actively subscribed region overlaps the
    /// update region set (9.8).
    pub(crate) active: bool,
    /// Its update rate designator; `None` is the default update rate (no reduction).
    pub(crate) update_rate: Option<&'a str>,
}

/// The subscriptions of `subscriber` to the class attribute at `class` that an update of this instance
/// attribute satisfies: condition c of 6.1.2 holds when there is one. Scope, update relevance (6.23)
/// and update rate reduction (6.1.13) all read the subscriptions through this function.
///
/// * The subscription without regions (5.8), if there is one: it stands for the default region, which
///   every update region set overlaps (9.1.5).
/// * The subscription with regions (9.8), if its subscription region set overlaps the update region set
///   of the instance attribute. It is active when one of its actively subscribed regions overlaps.
pub(crate) fn subscriptions_in_effect<'a>(
    federation: &'a Federation,
    object: &ObjectInstance,
    attribute: AttributeHandle,
    subscriber: &'a Federate,
    class: ObjectClassHandle,
) -> Vec<SubscriptionInEffect<'a>> {
    subscriptions_for_update(federation, object, attribute, subscriber, class, None)
}

/// As [`subscriptions_in_effect`], but a queued passel uses the sender's region snapshot.
pub(super) fn subscriptions_for_update<'a>(
    federation: &'a Federation,
    object: &ObjectInstance,
    attribute: AttributeHandle,
    subscriber: &'a Federate,
    class: ObjectClassHandle,
    sent: Option<&SentRegions>,
) -> Vec<SubscriptionInEffect<'a>> {
    let mut subscriptions = Vec::new();
    if let Some(subscription) = subscriber.declarations.attribute_subscription(class, attribute) {
        subscriptions.push(SubscriptionInEffect {
            active: subscription.active,
            update_rate: subscription.update_rate.as_deref(),
        });
    }
    if let Some(subscription) = federation.ddm.attribute_subscription(subscriber.handle(), class, attribute) {
        let available = federation.available_object_dimensions(class);
        let (store, regions) = (&federation.ddm.regions, &subscription.regions);
        let overlaps = |handles| {
            let subscribed = UsedRegions::set(handles, available);
            match sent {
                None => store.overlaps(federation.update_region_set(object, attribute), subscribed),
                Some(sent) => store.sent_regions_overlap(sent, subscribed),
            }
        };
        if overlaps(regions.regions()) {
            // Without a passive region the overlap that was just found is an active one.
            let all_active = regions.active().count() == regions.regions().len();
            let active = all_active
                || (regions.has_active() && {
                    let active: BTreeSet<RegionHandle> = regions.active().collect();
                    overlaps(&active)
                });
            subscriptions
                .push(SubscriptionInEffect { active, update_rate: subscription.update_rate.as_deref() });
        }
    }
    subscriptions
}

/// Whether the federate is subscribed to the class attribute at `class` at all, with or without
/// regions and whatever the regions overlap. A federate that is not has itself made the corresponding
/// instance attributes go out of scope and is not told; one that is still subscribed with some region
/// relies on the RTI to be told (10.1.2.1).
pub(crate) fn is_subscribed(
    federation: &Federation,
    federate: &Federate,
    class: ObjectClassHandle,
    attribute: AttributeHandle,
) -> bool {
    federate.declarations.attribute_subscription(class, attribute).is_some()
        || federation.ddm.attribute_subscription(federate.handle(), class, attribute).is_some()
}

impl Federation {
    /// The instance attributes of an object instance that are in scope for a federate right now
    /// (6.1.2): the federate knows the instance, another federate or the RTI owns the attribute, and
    /// the federate is subscribed to the corresponding class attribute at its known class. The
    /// ownership condition is the one of discovery (`is_offered_by_another_owner`, `routing.rs`).
    pub(crate) fn attributes_in_scope(
        &self,
        federate: &Federate,
        object: &ObjectInstance,
    ) -> BTreeSet<AttributeHandle> {
        let Some(class) = federate.known.class_of(object.handle()) else { return BTreeSet::new() };
        object
            .attributes
            .iter()
            .filter(|(attribute, state)| {
                self.is_offered_by_another_owner(**attribute, &state.ownership, federate.handle())
                    && !subscriptions_in_effect(self, object, **attribute, federate, class).is_empty()
            })
            .map(|(attribute, _)| *attribute)
            .collect()
    }

    /// Brings [`ScopeState`] up to date for the pairs of federate and object instance `scope` covers
    /// and tells the federates whose Attribute Scope Advisory Switch is enabled: one Attributes In
    /// Scope † (6.19) and one Attributes Out Of Scope † (6.20) per federate and object instance, each
    /// with all attributes concerned. Returns the instance attributes that came into scope for at least
    /// one federate.
    ///
    /// A federate is not told that an instance attribute went out of scope when the federate itself
    /// caused it, by acquiring the attribute or by unsubscribing the class attribute (the implicit
    /// out-of-scope situations of 10.1.2.1), nor when it does not know the object instance any more
    /// (6.16 to 6.18).
    pub(crate) fn evaluate_scope(&mut self, scope: DiscoveryScope) -> InstanceAttributes {
        // What is in scope now ...
        let mut current: BTreeMap<(FederateHandle, ObjectInstanceHandle), BTreeSet<AttributeHandle>> =
            BTreeMap::new();
        let mut look_at = |federate: &Federate, instance: ObjectInstanceHandle| {
            if let Some(object) = self.objects.get(instance) {
                current.insert((federate.handle(), instance), self.attributes_in_scope(federate, object));
            }
        };
        match scope {
            DiscoveryScope::All => {
                for federate in self.federates.values() {
                    federate.known.handles().for_each(|instance| look_at(federate, instance));
                }
            }
            // One lookup for each federate: a registration or a deletion must not cost more in a
            // federation execution with more objects.
            DiscoveryScope::Instance(instance) => {
                for federate in self.federates.values().filter(|f| f.known.contains(instance)) {
                    look_at(federate, instance);
                }
            }
            DiscoveryScope::Federate(federate) => {
                if let Some(federate) = self.federates.get(&federate) {
                    federate.known.handles().for_each(|instance| look_at(federate, instance));
                }
            }
        }
        // ... and the pairs that had something in scope and may have nothing left.
        for pair in self.scope.pairs(scope) {
            current.entry(pair).or_default();
        }
        let mut entered = InstanceAttributes::new();
        let mut advisories = Vec::new();
        for ((federate, instance), now) in current {
            let before = self.scope.replace(federate, instance, now.clone());
            let came: BTreeSet<AttributeHandle> = now.difference(&before).copied().collect();
            let went: BTreeSet<AttributeHandle> = before.difference(&now).copied().collect();
            if !came.is_empty() {
                entered.entry(instance).or_default().extend(came.iter().copied());
            }
            let Some(state) = self.federates.get(&federate) else { continue };
            if !state.switches.attribute_scope_advisory {
                continue;
            }
            let went = self.told_out_of_scope(state, instance, went);
            if !went.is_empty() {
                let callback = Callback::AttributesOutOfScope(proto::AttributesOutOfScope {
                    object_instance: Some(instance.to_proto()),
                    attributes: Some(convert::encode_handle_set(went)),
                });
                advisories.push((federate, callback));
            }
            if !came.is_empty() {
                let callback = Callback::AttributesInScope(proto::AttributesInScope {
                    object_instance: Some(instance.to_proto()),
                    attributes: Some(convert::encode_handle_set(came)),
                });
                advisories.push((federate, callback));
            }
        }
        for (federate, callback) in advisories {
            self.deliver(federate, callback, DeliveryClass::Callback);
        }
        entered
    }

    /// Records the intermediate unowned state of a non-continuous ownership handoff (7.1.2.1).
    /// Only the changed attributes leave scope; final entry goes through normal discovery and scope.
    pub(crate) fn scope_ownership_gap(
        &mut self,
        instance: ObjectInstanceHandle,
        interrupted: &BTreeSet<AttributeHandle>,
    ) {
        if interrupted.is_empty() {
            return;
        }
        let affected: Vec<_> = self
            .scope
            .in_scope
            .iter()
            .filter_map(|(&federate, instances)| {
                let before = instances.get(&instance)?;
                let went: BTreeSet<_> = before.intersection(interrupted).copied().collect();
                (!went.is_empty())
                    .then(|| (federate, before.difference(interrupted).copied().collect(), went))
            })
            .collect();
        for (federate, now, went) in affected {
            self.scope.replace(federate, instance, now);
            let Some(state) = self.federates.get(&federate) else { continue };
            if state.switches.attribute_scope_advisory {
                let went = self.told_out_of_scope(state, instance, went);
                if !went.is_empty() {
                    let callback = Callback::AttributesOutOfScope(proto::AttributesOutOfScope {
                        object_instance: Some(instance.to_proto()),
                        attributes: Some(convert::encode_handle_set(went)),
                    });
                    self.deliver(federate, callback, DeliveryClass::Callback);
                }
            }
        }
    }

    /// Of the instance attributes that went out of scope for a federate, the ones it is told about.
    fn told_out_of_scope(
        &self,
        federate: &Federate,
        instance: ObjectInstanceHandle,
        went: BTreeSet<AttributeHandle>,
    ) -> BTreeSet<AttributeHandle> {
        let Some(class) = federate.known.class_of(instance) else { return BTreeSet::new() };
        let Some(object) = self.objects.get(instance) else { return BTreeSet::new() };
        went.into_iter()
            .filter(|attribute| {
                !object.is_owned_by(federate.handle(), *attribute)
                    && is_subscribed(self, federate, class, *attribute)
            })
            .collect()
    }

    /// The one entry point of the object management advisories: see the table in the documentation of
    /// this module for when to call it. Initializes the transportation type of instance attributes with
    /// a new owner (6.27), then sends Attributes In Scope † / Attributes Out Of Scope † (6.19, 6.20),
    /// Turn Updates On / Off For Object Instance † (6.23, 6.24) and, when the Auto-Provide Switch is
    /// enabled, Provide Attribute Value Update † for what came into scope (6.1.9), each only for what
    /// changed since the last evaluation.
    pub(crate) fn reevaluate_object_advisories(&mut self, scope: DiscoveryScope) {
        self.sync_attribute_transportation(scope);
        let entered = self.evaluate_scope(scope);
        self.evaluate_update_advisories(scope);
        self.auto_provide(&entered);
        match scope {
            DiscoveryScope::All => self.forget_resigned_federates(),
            DiscoveryScope::Instance(instance) if self.objects.get(instance).is_none() => {
                self.update_rates.forget_instance(instance);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::federation::resign;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    /// The staged callbacks as `(federate, alternative, attributes)`, and stages nothing afterwards.
    pub(crate) fn staged(federation: &mut Federation) -> Vec<(u64, &'static str, Vec<u32>)> {
        let set = |set: &Option<proto::AttributeHandleSet>| -> Vec<u32> {
            convert::decode_handle_set(set.as_ref(), microrti_core::ExceptionKind::RTIinternalError)
                .expect("a set of attribute handles")
                .into_iter()
                .map(|attribute: AttributeHandle| attribute.0)
                .collect()
        };
        federation
            .take_staged_deliveries()
            .into_iter()
            .map(|(conn, callback)| match callback {
                Callback::DiscoverObjectInstance(_) => (conn, "discover", Vec::new()),
                Callback::AttributesInScope(m) => (conn, "in scope", set(&m.attributes)),
                Callback::AttributesOutOfScope(m) => (conn, "out of scope", set(&m.attributes)),
                Callback::TurnUpdatesOnForObjectInstance(m) => (conn, "on", set(&m.attributes)),
                Callback::TurnUpdatesOnForObjectInstanceWithRate(m) => {
                    (conn, "on with rate", set(&m.attributes))
                }
                Callback::TurnUpdatesOffForObjectInstance(m) => (conn, "off", set(&m.attributes)),
                Callback::ProvideAttributeValueUpdate(m) => (conn, "provide", set(&m.attributes)),
                Callback::RemoveObjectInstance(_) => (conn, "remove", Vec::new()),
                Callback::StartRegistrationForObjectClass(_) => (conn, "start registration", Vec::new()),
                Callback::StopRegistrationForObjectClass(_) => (conn, "stop registration", Vec::new()),
                Callback::TurnInteractionsOn(_) => (conn, "interactions on", Vec::new()),
                Callback::TurnInteractionsOff(_) => (conn, "interactions off", Vec::new()),
                _ => (conn, "other", Vec::new()),
            })
            .collect()
    }

    #[test]
    fn scope_state_follows_discovery_ownership_and_subscription() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let both = attributes(&f, soda, &["NumberCups", "Flavor"]);
        let cups = *attributes(&f, soda, &["NumberCups"]).first().unwrap();
        let flavor = *attributes(&f, soda, &["Flavor"]).first().unwrap();
        f.federate_mut(b).unwrap().switches.attribute_scope_advisory = true;
        f.subscribe_object_class_attributes(b, soda, &both, true, None).unwrap();
        f.subscribe_object_class_attributes(c, soda, &both, true, None).unwrap();
        // a owns NumberCups only: Flavor is unowned and in scope for nobody.
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        assert!(f.scope.is_in_scope(b, instance, cups) && f.scope.is_in_scope(c, instance, cups));
        assert!(!f.scope.is_in_scope(b, instance, flavor) && !f.scope.is_in_scope(a, instance, cups));
        assert_eq!(
            f.scope.everything_in_scope(),
            InstanceAttributes::from([(instance, BTreeSet::from([cups]))])
        );
        let told: Vec<_> = staged(&mut f).into_iter().filter(|(_, what, _)| what.contains("scope")).collect();
        assert_eq!(told, [(2, "in scope", vec![cups.0])], "c has the advisory switch disabled");

        // The owner releases the attribute: out of scope for b and c, b is told.
        f.release_ownership(a, instance, &both);
        f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        assert!(!f.scope.is_in_scope(b, instance, cups) && !f.scope.is_in_scope(c, instance, cups));
        assert_eq!(f.scope, ScopeState::default(), "no empty entry is kept");
        assert_eq!(staged(&mut f), [(2, "out of scope", vec![cups.0])]);
        // Evaluating again finds no difference.
        f.reevaluate_object_advisories(DiscoveryScope::All);
        assert_eq!(staged(&mut f), []);
    }

    #[test]
    fn a_federate_is_not_told_what_it_caused_itself() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let both = attributes(&f, soda, &["NumberCups", "Flavor"]);
        let cups = attributes(&f, soda, &["NumberCups"]);
        let flavor = *attributes(&f, soda, &["Flavor"]).first().unwrap();
        f.federate_mut(b).unwrap().switches.attribute_scope_advisory = true;
        f.subscribe_object_class_attributes(b, soda, &both, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        staged(&mut f);
        // b unsubscribes NumberCups: implicit. In the same evaluation b becomes the owner of Flavor,
        // as an ownership acquisition would do: implicit too.
        f.unsubscribe_object_class_attributes(b, soda, Some(&cups)).unwrap();
        f.objects
            .get_mut(instance)
            .unwrap()
            .attributes
            .get_mut(&flavor)
            .unwrap()
            .ownership
            .set_owner(crate::federation::ownership::Owner::Federate(b));
        f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        assert_eq!(f.scope, ScopeState::default());
        let told: Vec<_> = staged(&mut f).into_iter().filter(|(conn, _, _)| *conn == 2).collect();
        assert_eq!(told, [], "implicit out-of-scope situations (10.1.2.1)");
    }

    #[test]
    fn a_resigned_federate_leaves_no_scope_behind() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        f.federate_mut(c).unwrap().switches.attribute_scope_advisory = true;
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        f.subscribe_object_class_attributes(c, soda, &cups, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        staged(&mut f);
        resign::resign(&mut f, b, microrti_fom::ResignAction::NoAction);
        assert!(!f.scope.in_scope.contains_key(&b));
        assert_eq!(staged(&mut f), [], "nothing changes for a and c");
        // The owner is lost and its attributes become unowned: out of scope for c.
        resign::resign(&mut f, a, microrti_fom::ResignAction::UnconditionallyDivestAttributes);
        let cups = cups.first().unwrap().0;
        assert_eq!(staged(&mut f), [(3, "out of scope", vec![cups])]);
        assert!(f.objects.get(instance).is_some(), "c still knows it");
    }
}
