//! Update relevance: Turn Updates On For Object Instance † (6.23) and Turn Updates Off For Object
//! Instance † (6.24).
//!
//! The updates of an instance attribute are relevant when a federate other than its owner has it in
//! scope through an active subscription (6.23.3 e, 6.24.3 e). When the Advisories Use Known Class
//! Switch is disabled, the subscriptions decide instead of the known class (6.1.5): the updates are
//! relevant when another federate is actively subscribed to the attribute at the registered class of
//! the object instance or at a superclass of it, whether or not it has discovered the instance.
//!
//! [`UpdateAdvisoryState`] remembers, per instance attribute, that the updates are on, for which owner
//! and with which update rate designator. [`Federation::evaluate_update_advisories`] brings it up to
//! date and tells the owners whose Attribute Relevance Advisory Switch is enabled. It is part of
//! [`Federation::reevaluate_object_advisories`], which is what the other service groups call (see
//! `scope.rs` for the table of changes and calls).
//!
//! A federate that becomes the owner of an instance attribute starts with the updates turned off
//! (10.1.2.1 c): it gets Turn Updates On † when the updates are relevant, also when the previous owner
//! had been told so. A federate that stops being the owner is told nothing more (6.24.3 c).
//!
//! # Update rate (6.1.13)
//!
//! Turn Updates On † carries the designator of the highest update rate among the active subscriptions
//! that make the updates relevant, and no designator as soon as one of them has the default update
//! rate. The callback is sent again when that maximum changes.

use std::collections::{BTreeMap, BTreeSet};

use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::delivery::DeliveryClass;
use super::discovery::DiscoveryScope;
use super::objects::ObjectInstance;
use super::ownership::Owner;
use super::scope::{SubscriptionInEffect, subscriptions_in_effect};
use crate::convert;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle};

/// The updates of an instance attribute are on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdatesOn {
    /// The owner the relevance was evaluated for.
    owner: FederateHandle,
    /// The maximum update rate designator the owner was to be told; `None` for the default rate.
    rate: Option<String>,
}

/// The instance attributes whose updates are on (the state Updates Turned On of figure 15). Kept up to
/// date whatever the Attribute Relevance Advisory Switch of the owner says: the switch only decides
/// whether a change is told (10.1.2.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateAdvisoryState {
    on: BTreeMap<ObjectInstanceHandle, BTreeMap<AttributeHandle, UpdatesOn>>,
}

impl UpdateAdvisoryState {
    /// Whether the updates of the instance attribute were on at the last evaluation.
    #[cfg_attr(not(test), allow(dead_code))] // read by MOM and by the tests
    pub(crate) fn is_on(&self, instance: ObjectInstanceHandle, attribute: AttributeHandle) -> bool {
        self.on.get(&instance).is_some_and(|attributes| attributes.contains_key(&attribute))
    }
}

impl Federation {
    /// The update rate of a designator in updates per second; `None` for the default update rate,
    /// which is no reduction (5.1.7).
    pub(crate) fn update_rate_of(&self, designator: Option<&str>) -> Option<f64> {
        designator.and_then(|name| self.fdd.update_rate_value(name))
    }

    /// The subscriptions of the federates other than `owner` that make the updates of an instance
    /// attribute relevant: the active ones among those the updates satisfy, with or without regions.
    fn relevant_subscriptions<'a>(
        &'a self,
        object: &ObjectInstance,
        attribute: AttributeHandle,
        owner: FederateHandle,
    ) -> Vec<SubscriptionInEffect<'a>> {
        let mut relevant = Vec::new();
        for federate in self.federates.values().filter(|federate| federate.handle() != owner) {
            if self.switches.advisories_use_known_class {
                if let Some(class) = federate.known.class_of(object.handle()) {
                    relevant.extend(subscriptions_in_effect(self, object, attribute, federate, class));
                }
            } else {
                let mut class = Some(object.class());
                while let Some(candidate) = class {
                    relevant.extend(subscriptions_in_effect(self, object, attribute, federate, candidate));
                    class = self.fdd.object_class_parent(candidate.into()).map(Into::into);
                }
            }
        }
        relevant.retain(|subscription| subscription.active);
        relevant
    }

    /// Whether the updates of an instance attribute are relevant for its owner: `None` when they are
    /// not, else the maximum update rate designator to report, which is `None` when an active
    /// subscription has the default update rate (6.23). Of several designators with the same rate the
    /// first in alphabetical order is reported.
    fn update_relevance(
        &self,
        object: &ObjectInstance,
        attribute: AttributeHandle,
        owner: FederateHandle,
    ) -> Option<Option<String>> {
        let relevant = self.relevant_subscriptions(object, attribute, owner);
        if relevant.is_empty() {
            return None;
        }
        let mut maximum: Option<(f64, &str)> = None;
        for subscription in relevant {
            let designator = subscription.update_rate;
            let (Some(name), Some(rate)) = (designator, self.update_rate_of(designator)) else {
                return Some(None);
            };
            let higher = match maximum {
                None => true,
                Some((best, best_name)) => rate > best || (rate == best && name < best_name),
            };
            if higher {
                maximum = Some((rate, name));
            }
        }
        Some(maximum.map(|(_, name)| name.to_owned()))
    }

    /// Brings [`UpdateAdvisoryState`] up to date and tells the owners whose Attribute Relevance
    /// Advisory Switch is enabled: Turn Updates Off For Object Instance † (6.24) for the attributes
    /// whose updates stopped being relevant, Turn Updates On For Object Instance † (6.23) for the ones
    /// whose updates became relevant or whose maximum subscribed update rate changed. One callback per
    /// owner, object instance and update rate designator, with all attributes concerned.
    ///
    /// `DiscoveryScope::Instance` looks at one object instance; the other scopes look at all of them,
    /// because the subscriptions of one federate matter for every object instance.
    pub(crate) fn evaluate_update_advisories(&mut self, scope: DiscoveryScope) {
        let instances: BTreeSet<ObjectInstanceHandle> = match scope {
            DiscoveryScope::Instance(instance) => BTreeSet::from([instance]),
            _ => self
                .objects
                .iter()
                .map(ObjectInstance::handle)
                .chain(self.update_advisories.on.keys().copied())
                .collect(),
        };
        type Key = (FederateHandle, ObjectInstanceHandle);
        let mut turned_off: BTreeMap<Key, BTreeSet<AttributeHandle>> = BTreeMap::new();
        let mut turned_on: BTreeMap<(Key, Option<String>), BTreeSet<AttributeHandle>> = BTreeMap::new();
        for instance in instances {
            let mut before = self.update_advisories.on.remove(&instance).unwrap_or_default();
            let mut now = BTreeMap::new();
            if let Some(object) = self.objects.get(instance) {
                for (attribute, state) in &object.attributes {
                    let Owner::Federate(owner) = state.ownership.owner() else { continue };
                    // What a previous owner was told does not count for this one (10.1.2.1 c).
                    let told = before.remove(attribute).filter(|on| on.owner == owner);
                    match (self.update_relevance(object, *attribute, owner), told) {
                        (None, None) => {}
                        (None, Some(_)) => {
                            turned_off.entry((owner, instance)).or_default().insert(*attribute);
                        }
                        (Some(rate), Some(on))
                            if self.update_rate_of(rate.as_deref())
                                == self.update_rate_of(on.rate.as_deref()) =>
                        {
                            now.insert(*attribute, on);
                        }
                        (Some(rate), _) => {
                            turned_on
                                .entry(((owner, instance), rate.clone()))
                                .or_default()
                                .insert(*attribute);
                            now.insert(*attribute, UpdatesOn { owner, rate });
                        }
                    }
                }
            }
            if !now.is_empty() {
                self.update_advisories.on.insert(instance, now);
            }
        }

        let advised = |federation: &Federation, owner: FederateHandle| {
            federation.federates.get(&owner).is_some_and(|f| f.switches.attribute_relevance_advisory)
        };
        for ((owner, instance), attributes) in turned_off {
            if !advised(self, owner) {
                continue;
            }
            let callback =
                Callback::TurnUpdatesOffForObjectInstance(proto::TurnUpdatesOffForObjectInstance {
                    object_instance: Some(instance.to_proto()),
                    attributes: Some(convert::encode_handle_set(attributes)),
                });
            self.deliver(owner, callback, DeliveryClass::Callback);
        }
        for (((owner, instance), rate), attributes) in turned_on {
            if !advised(self, owner) {
                continue;
            }
            let object_instance = Some(instance.to_proto());
            let attributes = Some(convert::encode_handle_set(attributes));
            let callback = match rate {
                None => Callback::TurnUpdatesOnForObjectInstance(proto::TurnUpdatesOnForObjectInstance {
                    object_instance,
                    attributes,
                }),
                Some(update_rate_designator) => Callback::TurnUpdatesOnForObjectInstanceWithRate(
                    proto::TurnUpdatesOnForObjectInstanceWithRate {
                        object_instance,
                        attributes,
                        update_rate_designator,
                    },
                ),
            };
            self.deliver(owner, callback, DeliveryClass::Callback);
        }
    }

    /// Sets the Advisories Use Known Class Switch (6.1.5; MOM interaction `HLAsetSwitches`) and tells
    /// the owners for which the relevance of their updates changes with it.
    #[cfg_attr(not(test), allow(dead_code))] // called by MOM (clause 11)
    pub(crate) fn set_advisories_use_known_class_switch(&mut self, enabled: bool) {
        self.switches.advisories_use_known_class = enabled;
        self.evaluate_update_advisories(DiscoveryScope::All);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::scope::tests::staged;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    #[test]
    fn relevance_follows_the_subscriptions_or_the_known_class() {
        let (mut f, [a, b, _]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let food = class(&f, "Food");
        let cups = attributes(&f, drink, &["NumberCups"]);
        let privilege = BTreeSet::from([f.privilege_to_delete().unwrap()]);
        let (cup, delete) = (cups.first().unwrap().0, privilege.first().unwrap().0);
        assert!(!f.switches.advisories_use_known_class, "the default of the switches table");
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        assert_eq!(staged(&mut f), []);

        // b discovers the instance at Drink and then subscribes the privilege to delete at Food: at
        // its known class of the instance it is not subscribed to it, so that attribute is not in
        // scope. With the switch disabled the subscription counts all the same. The advisories about
        // the object instance come before the registration advisory of declaration management (5.14).
        f.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        assert_eq!(
            staged(&mut f),
            [
                (2, "discover", vec![]),
                (1, "on", vec![cup]),
                (1, "provide", vec![cup]),
                (1, "start registration", vec![])
            ]
        );
        f.subscribe_object_class_attributes(b, food, &privilege, true, None).unwrap();
        assert_eq!(staged(&mut f), [(1, "on", vec![delete])], "relevant without being in scope");
        assert!(f.update_advisories.is_on(instance, AttributeHandle(delete)));

        // With the switch enabled only what is in scope at the known class counts.
        f.set_advisories_use_known_class_switch(true);
        assert_eq!(staged(&mut f), [(1, "off", vec![delete])]);
        assert!(!f.update_advisories.is_on(instance, AttributeHandle(delete)));
        assert!(f.update_advisories.is_on(instance, AttributeHandle(cup)));
        f.set_advisories_use_known_class_switch(false);
        assert_eq!(staged(&mut f), [(1, "on", vec![delete])]);
    }

    #[test]
    fn a_new_owner_starts_with_the_updates_turned_off() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        staged(&mut f);
        // The attribute changes hands, as ownership management will do it: c is told, a is not.
        f.objects
            .get_mut(instance)
            .unwrap()
            .attributes
            .get_mut(&cup)
            .unwrap()
            .ownership
            .set_owner(Owner::Federate(c));
        f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        assert_eq!(staged(&mut f), [(3, "on", vec![cup.0])]);
        // Unowned: nobody is told, and nothing is remembered.
        f.release_ownership(c, instance, &cups);
        f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        assert_eq!(staged(&mut f), []);
        assert_eq!(f.update_advisories, UpdateAdvisoryState::default());
    }

    #[test]
    fn the_highest_active_rate_is_reported() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        let object = f.objects.get(instance).unwrap().clone();
        let cup = *cups.first().unwrap();
        assert_eq!(f.update_relevance(&object, cup, a), None);
        f.subscribe_object_class_attributes(b, soda, &cups, false, Some("High")).unwrap();
        assert_eq!(f.update_relevance(&object, cup, a), None, "a passive subscription is not relevant");
        f.subscribe_object_class_attributes(c, soda, &cups, true, Some("Low")).unwrap();
        assert_eq!(f.update_relevance(&object, cup, a), Some(Some("Low".into())));
        f.subscribe_object_class_attributes(b, soda, &cups, true, Some("Medium")).unwrap();
        assert_eq!(f.update_relevance(&object, cup, a), Some(Some("Medium".into())));
        f.subscribe_object_class_attributes(c, soda, &cups, true, None).unwrap();
        assert_eq!(f.update_relevance(&object, cup, a), Some(None), "a default rate subscription");
        assert_eq!(f.update_relevance(&object, cup, b), Some(None), "as seen by another owner");
        assert_eq!(f.update_rate_of(Some("Medium")), Some(5.0));
        assert_eq!(f.update_rate_of(None), None);
    }
}
