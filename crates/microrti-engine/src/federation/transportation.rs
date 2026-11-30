//! Transportation types (6.1.11, 6.25 to 6.33).
//!
//! * An instance attribute has one transportation type: `InstanceAttribute::transportation`. Update
//!   Attribute Values (6.10) forms its passels with it (6.1.12) and Reflect Attribute Values † reports
//!   it. It is initialized when a federate becomes the owner of the attribute, from the default of that
//!   federate for the class attribute (6.25, 6.27), and it is the one of the FDD while nobody owns the
//!   attribute (6.29).
//! * Each federate has a default transportation type per class attribute, the one of the FDD until the
//!   federate changes it (6.27). It is kept by attribute, whatever object class was used to change it.
//! * Each federate has a transportation type per interaction class, the one of the FDD until the
//!   federate changes it (6.30). Send Interaction (6.12) uses the one of the sender.
//!
//! Every transportation type of the FDD is accepted as it is: the type that Confirm Attribute
//! Transportation Type Change † (6.26) and Confirm Interaction Transportation Type Change † (6.31)
//! report as achieved is the requested one. Whether a type is reliable or best effort decides how
//! update rate reduction treats the attribute (6.1.13, `update_rate.rs`).
//!
//! A change is complete when its service returns: the confirmation is delivered by the same service
//! invocation and the new type is in use from then on. An instance attribute or an interaction class
//! is therefore never found in the process of changing its transportation type.
//!
//! Ownership management has nothing to call here: [`Federation::sync_attribute_transportation`] is
//! part of [`Federation::reevaluate_object_advisories`] and finds the instance attributes with a new
//! owner by itself.

use std::collections::{BTreeMap, BTreeSet};

use microrti_core::{RtiError, RtiResult};
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::delivery::DeliveryClass;
use super::discovery::DiscoveryScope;
use super::objects::ObjectInstance;
use super::ownership::Owner;
use crate::convert;
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, ObjectInstanceHandle, TransportationTypeHandle,
};

/// The transportation types federates have chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TransportationState {
    /// Default transportation type of class attributes, per federate, where it differs from what the
    /// federate started with (6.27).
    attribute_defaults: BTreeMap<FederateHandle, BTreeMap<AttributeHandle, TransportationTypeHandle>>,
    /// Transportation type of interaction classes, per federate, where the federate changed it (6.30).
    interactions: BTreeMap<FederateHandle, BTreeMap<InteractionClassHandle, TransportationTypeHandle>>,
    /// The owner for which the transportation type of an instance attribute was initialized. An owner
    /// that differs from it is a new owner (6.27).
    initialized_for: BTreeMap<ObjectInstanceHandle, BTreeMap<AttributeHandle, FederateHandle>>,
}

impl Federation {
    /// The transportation type the FDD gives a class attribute.
    pub(crate) fn fdd_attribute_transportation(
        &self,
        attribute: AttributeHandle,
    ) -> Option<TransportationTypeHandle> {
        self.fdd.attribute(attribute.into()).map(|definition| definition.transportation.into())
    }

    /// The default transportation type of a class attribute at a federate (6.27).
    pub(crate) fn default_attribute_transportation(
        &self,
        federate: FederateHandle,
        attribute: AttributeHandle,
    ) -> Option<TransportationTypeHandle> {
        let chosen = self.transportation.attribute_defaults.get(&federate);
        chosen
            .and_then(|defaults| defaults.get(&attribute))
            .copied()
            .or_else(|| self.fdd_attribute_transportation(attribute))
    }

    /// Change Default Attribute Transportation Type (6.27): the instance attributes of which the
    /// federate becomes the owner from now on start with this transportation type. The instance
    /// attributes it owns already and the defaults of the other federates stay as they are.
    pub(crate) fn change_default_attribute_transportation_type(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        transportation: TransportationTypeHandle,
    ) {
        if attributes.is_empty() {
            return;
        }
        let defaults = self.transportation.attribute_defaults.entry(federate).or_default();
        for attribute in attributes {
            defaults.insert(*attribute, transportation);
        }
    }

    /// Request Attribute Transportation Type Change (6.25) for instance attributes the federate owns:
    /// the updates of these attributes use the transportation type from now on, and the federate gets
    /// one Confirm Attribute Transportation Type Change † (6.26) with all attributes of the request.
    pub(crate) fn request_attribute_transportation_type_change(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: &BTreeSet<AttributeHandle>,
        transportation: TransportationTypeHandle,
    ) {
        if let Some(object) = self.objects.get_mut(instance) {
            for attribute in attributes {
                if let Some(state) = object.attributes.get_mut(attribute) {
                    state.transportation = transportation;
                }
            }
        }
        let confirmation = proto::ConfirmAttributeTransportationTypeChange {
            object_instance: Some(instance.to_proto()),
            attributes: Some(convert::encode_handle_set(attributes.iter().copied())),
            transportation_type: Some(transportation.to_proto()),
        };
        let callback = Callback::ConfirmAttributeTransportationTypeChange(confirmation);
        self.deliver(federate, callback, DeliveryClass::Callback);
    }

    /// The transportation type in use for an instance attribute (6.29): the one of the FDD while the
    /// attribute is unowned. `None` when the object instance has no such attribute.
    pub(crate) fn attribute_transportation_in_use(
        &self,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> Option<TransportationTypeHandle> {
        let state = self.objects.get(instance)?.attributes.get(&attribute)?;
        match state.ownership.owner() {
            Owner::Unowned => self.fdd_attribute_transportation(attribute),
            Owner::Federate(_) | Owner::Rti => Some(state.transportation),
        }
    }

    /// Query Attribute Transportation Type (6.28): the federate gets Report Attribute Transportation
    /// Type † (6.29).
    pub(crate) fn query_attribute_transportation_type(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> RtiResult<()> {
        let Some(transportation) = self.attribute_transportation_in_use(instance, attribute) else {
            let message = format!("object instance {instance} has no attribute with the handle {attribute}");
            return Err(RtiError::internal(message));
        };
        let report = proto::ReportAttributeTransportationType {
            object_instance: Some(instance.to_proto()),
            attribute: Some(attribute.to_proto()),
            transportation_type: Some(transportation.to_proto()),
        };
        self.deliver(federate, Callback::ReportAttributeTransportationType(report), DeliveryClass::Callback);
        Ok(())
    }

    /// The transportation type a federate uses for an interaction class (6.33): the one it chose with
    /// 6.30, else the one of the FDD; always the one of the FDD for a federate that does not publish
    /// the class or is not joined. `None` when the FDD has no such interaction class.
    pub(crate) fn interaction_transportation_in_use(
        &self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> Option<TransportationTypeHandle> {
        let fdd: TransportationTypeHandle = self.fdd.interaction_class(class.into())?.transportation.into();
        let publishes =
            self.federates.get(&federate).is_some_and(|f| f.declarations.is_interaction_published(class));
        if !publishes {
            return Some(fdd);
        }
        let chosen = self.transportation.interactions.get(&federate);
        Some(chosen.and_then(|classes| classes.get(&class)).copied().unwrap_or(fdd))
    }

    /// Request Interaction Transportation Type Change (6.30) for an interaction class the federate
    /// publishes: the interactions of this class the federate sends use the transportation type from
    /// now on, and the federate gets Confirm Interaction Transportation Type Change † (6.31).
    pub(crate) fn request_interaction_transportation_type_change(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        transportation: TransportationTypeHandle,
    ) {
        self.transportation.interactions.entry(federate).or_default().insert(class, transportation);
        let confirmation = proto::ConfirmInteractionTransportationTypeChange {
            interaction_class: Some(class.to_proto()),
            transportation_type: Some(transportation.to_proto()),
        };
        let callback = Callback::ConfirmInteractionTransportationTypeChange(confirmation);
        self.deliver(federate, callback, DeliveryClass::Callback);
    }

    /// Query Interaction Transportation Type (6.32): `requester` gets Report Interaction Transportation
    /// Type † (6.33) with the transportation type `federate` uses for the interaction class.
    pub(crate) fn query_interaction_transportation_type(
        &mut self,
        requester: FederateHandle,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> RtiResult<()> {
        let Some(transportation) = self.interaction_transportation_in_use(federate, class) else {
            return Err(RtiError::internal(format!("no interaction class has the handle {class}")));
        };
        let report = proto::ReportInteractionTransportationType {
            federate: Some(federate.to_proto()),
            interaction_class: Some(class.to_proto()),
            transportation_type: Some(transportation.to_proto()),
        };
        let callback = Callback::ReportInteractionTransportationType(report);
        self.deliver(requester, callback, DeliveryClass::Callback);
        Ok(())
    }

    /// Initializes the transportation type of the instance attributes that have another owner than at
    /// the last evaluation: with the default of the new owner for the class attribute (6.25, 6.27),
    /// or with the one of the FDD when a federate stopped owning the attribute and nobody took over
    /// (6.29). Part of [`Federation::reevaluate_object_advisories`].
    ///
    /// `DiscoveryScope::Instance` looks at one object instance, the other scopes at all of them.
    pub(crate) fn sync_attribute_transportation(&mut self, scope: DiscoveryScope) {
        let instances: BTreeSet<ObjectInstanceHandle> = match scope {
            DiscoveryScope::Instance(instance) => BTreeSet::from([instance]),
            _ => self
                .objects
                .iter()
                .map(ObjectInstance::handle)
                .chain(self.transportation.initialized_for.keys().copied())
                .collect(),
        };
        for instance in instances {
            let before = self.transportation.initialized_for.remove(&instance).unwrap_or_default();
            let Some(object) = self.objects.get(instance) else { continue };
            let mut now = BTreeMap::new();
            let mut changes = Vec::new();
            for (attribute, state) in &object.attributes {
                let transportation = match state.ownership.owner() {
                    Owner::Federate(owner) => {
                        now.insert(*attribute, owner);
                        if before.get(attribute) == Some(&owner) {
                            continue;
                        }
                        self.default_attribute_transportation(owner, *attribute)
                    }
                    Owner::Rti | Owner::Unowned if before.contains_key(attribute) => {
                        self.fdd_attribute_transportation(*attribute)
                    }
                    Owner::Rti | Owner::Unowned => continue,
                };
                if let Some(transportation) = transportation {
                    changes.push((*attribute, transportation));
                }
            }
            if let Some(object) = self.objects.get_mut(instance) {
                for (attribute, transportation) in changes {
                    if let Some(state) = object.attributes.get_mut(&attribute) {
                        state.transportation = transportation;
                    }
                }
            }
            if !now.is_empty() {
                self.transportation.initialized_for.insert(instance, now);
            }
        }
    }

    /// Drops what is kept per federate for the federates that are not joined any more, their default
    /// transportation types and the update rate reduction of what they received, and what is kept
    /// about object instances that do not exist any more. Federate handles and object instance handles
    /// are never reused, so this only keeps the state small.
    pub(crate) fn forget_resigned_federates(&mut self) {
        let (federates, objects) = (&self.federates, &self.objects);
        self.transportation.attribute_defaults.retain(|federate, _| federates.contains_key(federate));
        self.transportation.interactions.retain(|federate, _| federates.contains_key(federate));
        self.update_rates.retain(|federate, instance| {
            federates.contains_key(&federate) && objects.get(instance).is_some()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    fn transportation(federation: &Federation, name: &str) -> TransportationTypeHandle {
        federation.fdd().transportation_by_name(name).expect("transportation type").into()
    }

    #[test]
    fn a_new_owner_gets_its_own_default() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        let (reliable, best_effort) =
            (transportation(&f, "HLAreliable"), transportation(&f, "HLAbestEffort"));
        assert_eq!(f.default_attribute_transportation(a, cup), Some(reliable), "the FDD");
        f.change_default_attribute_transportation_type(a, &cups, best_effort);
        f.change_default_attribute_transportation_type(a, &BTreeSet::new(), reliable);
        assert_eq!(f.default_attribute_transportation(a, cup), Some(best_effort));
        assert_eq!(f.default_attribute_transportation(b, cup), Some(reliable), "per federate");

        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        assert_eq!(f.attribute_transportation_in_use(instance, cup), Some(best_effort));
        let flavor = *attributes(&f, soda, &["Flavor"]).first().unwrap();
        assert_eq!(f.attribute_transportation_in_use(instance, flavor), Some(reliable), "unowned");

        // The attribute changes hands, as ownership management will do it: b has the FDD default.
        let owner = |f: &mut Federation, owner| {
            f.objects.get_mut(instance).unwrap().attributes.get_mut(&cup).unwrap().ownership.set_owner(owner);
            f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        };
        owner(&mut f, Owner::Federate(b));
        assert_eq!(f.attribute_transportation_in_use(instance, cup), Some(reliable));
        // b changes the type of its instance attribute, loses the attribute and gets it back: the
        // default of b again (6.25).
        f.request_attribute_transportation_type_change(b, instance, &cups, best_effort);
        assert_eq!(f.attribute_transportation_in_use(instance, cup), Some(best_effort));
        owner(&mut f, Owner::Unowned);
        assert_eq!(f.attribute_transportation_in_use(instance, cup), Some(reliable), "the FDD (6.29)");
        owner(&mut f, Owner::Federate(b));
        assert_eq!(f.attribute_transportation_in_use(instance, cup), Some(reliable));
        assert_eq!(f.attribute_transportation_in_use(instance, AttributeHandle(9999)), None);
        assert_eq!(f.attribute_transportation_in_use(ObjectInstanceHandle(77), cup), None);
    }

    #[test]
    fn what_a_resigned_federate_chose_is_forgotten() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let best_effort = transportation(&f, "HLAbestEffort");
        let seated: InteractionClassHandle =
            f.fdd().interaction_class_by_name("CustomerTransactions.CustomerSeated").unwrap().into();
        f.publish_interaction_class(a, seated).unwrap();
        f.change_default_attribute_transportation_type(a, &cups, best_effort);
        f.request_interaction_transportation_type_change(a, seated, best_effort);
        assert_eq!(f.interaction_transportation_in_use(a, seated), Some(best_effort));
        assert_ne!(f.interaction_transportation_in_use(b, seated), Some(best_effort), "per federate");
        assert_eq!(f.interaction_transportation_in_use(a, InteractionClassHandle(9999)), None);
        crate::federation::resign::resign(&mut f, a, microrti_fom::ResignAction::NoAction);
        assert_eq!(f.transportation, TransportationState::default());
    }
}
