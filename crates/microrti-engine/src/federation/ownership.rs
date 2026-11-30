//! Ownership of instance attributes: the federation adapter for clause 7.
//!
//! Negotiation and the current owner live on each instance attribute. An ownership operation
//! receives a view of what the federates know and publish, then returns callbacks and changes
//! for interchange with discovery, DDM, object advisories and time management.

use std::collections::BTreeSet;

use microrti_core::{ExceptionKind, RtiError, RtiResult};

use super::Federation;
use super::delivery::DeliveryClass;
use super::discovery::DiscoveryScope;
use super::objects::InstanceAttribute;
use crate::handles::{AttributeHandle, FederateHandle, ObjectClassHandle, ObjectInstanceHandle};
use crate::ownership::{InstanceFacts, InstanceOwnership, Outcome, check_unpublish, has_pending_acquisition};

pub(crate) use crate::ownership::{AttributeOwnership, Owner};

impl Federation {
    /// Facts from the known class at each federate, separate from the mutable ownership state.
    fn ownership_facts(&self, instance: ObjectInstanceHandle) -> InstanceFacts {
        let mut facts = InstanceFacts::default();
        for (&federate, state) in &self.federates {
            if let Some(class) = state.known.class_of(instance) {
                let available =
                    self.fdd.attributes_of(class.into()).iter().copied().map(AttributeHandle::from);
                facts.know(federate, available, state.declarations.published_attributes(class));
            }
        }
        facts
    }

    /// Runs a clause 7 ownership operation on the real object state and stages its callbacks.
    pub(crate) fn operate_ownership<T>(
        &mut self,
        instance: ObjectInstanceHandle,
        apply: impl FnOnce(
            &mut InstanceOwnership<'_, InstanceAttribute, InstanceFacts>,
            &mut Outcome,
        ) -> RtiResult<T>,
    ) -> RtiResult<T> {
        let facts = self.ownership_facts(instance);
        let object = self.objects.get_mut(instance).ok_or_else(|| {
            RtiError::new(
                ExceptionKind::ObjectInstanceNotKnown,
                format!("unknown object instance {instance}"),
            )
        })?;
        let mut outcome = Outcome::default();
        let value = apply(&mut InstanceOwnership::new(&mut object.attributes, &facts), &mut outcome);
        // Confirm Divestiture can resume the search and issue offers on NoAcquisitionPending (7.6).
        if value.is_ok()
            || value.as_ref().is_err_and(|error| error.kind == ExceptionKind::NoAcquisitionPending)
        {
            self.apply_ownership_outcome(instance, outcome);
        }
        value
    }

    fn apply_ownership_outcome(&mut self, instance: ObjectInstanceHandle, outcome: Outcome) {
        for event in outcome.events {
            self.deliver(event.recipient, event.callback.to_proto(instance), DeliveryClass::Callback);
        }
        if outcome.changes.is_empty() {
            return;
        }
        let scope_gaps = outcome
            .changes
            .iter()
            .filter_map(|change| {
                (!change.continuous && change.previous != Owner::Unowned && change.current != Owner::Unowned)
                    .then_some(change.attribute)
            })
            .collect();
        self.scope_ownership_gap(instance, &scope_gaps);
        for change in outcome.changes {
            if let Owner::Federate(previous) = change.previous {
                self.ddm_drop_owner_association(instance, change.attribute, previous);
            }
            if let Owner::Federate(current) = change.current {
                // Future messages use this owner's default order (8.24, 8.25); sent passels keep
                // the order type they were generated with.
                let order = self.default_attribute_order(current, change.attribute);
                if let Some(state) =
                    self.objects.get_mut(instance).and_then(|o| o.attributes.get_mut(&change.attribute))
                {
                    state.order = order;
                }
            }
        }
        // The new update associations take effect together; discover, then reevaluate scope,
        // transportation defaults, relevance and auto-provide once for the whole instance.
        self.evaluate_discovery(DiscoveryScope::Instance(instance));
    }

    /// A federate may now accept a pending offer at its published known class (5.2, 6.9, 7.4).
    pub(crate) fn ownership_became_eligible(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) {
        // Most discovered objects have no open negotiation or request for ownership.
        if self
            .objects
            .get(instance)
            .is_none_or(|object| object.attributes.values().all(|state| state.ownership.is_idle()))
        {
            return;
        }
        let _ = self.operate_ownership(instance, |state, outcome| {
            state.federate_became_eligible(federate, outcome);
            Ok(())
        });
    }

    /// Ends publication of the requested attributes and completes any resulting transfer.
    pub(crate) fn ownership_publication_stopped(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        unpublished: &BTreeSet<AttributeHandle>,
    ) {
        let _ = self.operate_ownership(instance, |state, outcome| {
            state.publication_stopped(federate, Some(unpublished), outcome);
            Ok(())
        });
    }

    /// Local Delete makes a rediscovering federate eligible for offers it saw before.
    pub(crate) fn ownership_instance_forgotten(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) {
        let _ = self.operate_ownership(instance, |state, _| {
            state.instance_forgotten(federate);
            Ok(())
        });
    }

    /// The ownership predicate of the routing seam: does the federate own this instance attribute, so
    /// that it may update it (6.10) or, for `HLAprivilegeToDeleteObject`, delete the instance (6.16)?
    pub(crate) fn owns(
        &self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> bool {
        self.objects
            .get(instance)
            .and_then(|object| object.attributes.get(&attribute))
            .is_some_and(|state| state.ownership.is_owned_by(federate))
    }

    /// A federate stopped knowing an object instance that is still in the federation execution, by a
    /// deletion sent in timestamp order (6.16.4 c, 6.17.4). It owns nothing of the instance and is
    /// acquiring nothing of it any more; a federate that still knows the instance and was acquiring
    /// what it owned gets it: see [`InstanceOwnership::knowledge_lost`].
    pub(crate) fn ownership_knowledge_lost(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) {
        let released = self
            .operate_ownership(instance, |state, outcome| Ok(state.knowledge_lost(federate, outcome)))
            .unwrap_or_default();
        // DDM: the update region associations of the federate with these attributes are lost (9.1.3.2).
        for attribute in released {
            self.ddm_owner_changed(instance, attribute, Some(federate));
        }
    }

    /// Makes the given attributes of one object instance unowned, as far as `federate` owns them.
    /// Returns the attributes that changed.
    #[cfg(test)]
    pub(crate) fn release_ownership(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> BTreeSet<AttributeHandle> {
        let Some(object) = self.objects.get_mut(instance) else { return BTreeSet::new() };
        let mut released = BTreeSet::new();
        for attribute in attributes {
            if let Some(state) = object.attributes.get_mut(attribute)
                && state.ownership.is_owned_by(federate)
            {
                state.ownership.set_owner(Owner::Unowned);
                released.insert(*attribute);
            }
        }
        // DDM: the update region associations of the federate with these attributes are lost (9.1.3.2).
        for attribute in &released {
            self.ddm_owner_changed(instance, *attribute, Some(federate));
        }
        released
    }

    /// Whether the federate has any pending ownership acquisition (4.12.3 f).
    pub(crate) fn has_pending_acquisitions(&self, federate: FederateHandle) -> bool {
        self.objects.iter().any(|object| has_pending_acquisition(&object.attributes, federate))
    }

    /// Clause 7 hook: is the federate acquiring an instance attribute whose corresponding class
    /// attribute it wants to unpublish (5.3, `OwnershipAcquisitionPending`)? `attributes` is `None` when
    /// the whole class is unpublished.
    pub(crate) fn unpublish_blocked_by_acquisition(
        &self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: Option<&BTreeSet<AttributeHandle>>,
    ) -> bool {
        let Some(state) = self.federates.get(&federate) else { return false };
        let known = state
            .known
            .with_class(class)
            .filter_map(|instance| Some((instance, &self.objects.get(instance)?.attributes)));
        let discontinued = attributes.map(|attributes| {
            state
                .declarations
                .object_publication(class)
                .map(|publication| publication.discontinued_by(attributes))
                .unwrap_or_default()
        });
        check_unpublish(known, federate, discontinued.as_ref()).is_err()
    }

    /// Whether the federate is acquiring any of this object's attributes (6.18.3 g).
    pub(crate) fn is_acquiring_attributes_of(
        &self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) -> bool {
        self.objects.get(instance).is_some_and(|object| has_pending_acquisition(&object.attributes, federate))
    }

    /// Cancels pending acquisitions before the delete and divest actions of a resign directive.
    pub(crate) fn cancel_resigning_acquisitions(&mut self, federate: FederateHandle) {
        for object in self.objects.iter_mut() {
            for state in object.attributes.values_mut() {
                state.ownership.abandon_acquisition(federate);
            }
        }
    }

    /// After deleting the instances selected by the resign directive, abandon the leaver's pending
    /// acquisitions and transfer or release the remaining attributes it held (4.12, 7.2).
    pub(crate) fn resign_ownership(&mut self, federate: FederateHandle) {
        // Only an instance on which the leaver owns an attribute or some negotiation is open can be
        // affected. The others, among them one RTI-owned MOM object per joined federate, are skipped
        // without collecting the ownership facts of every federate for each of them.
        let instances: Vec<_> = self
            .objects
            .iter()
            .filter(|object| {
                object
                    .attributes
                    .values()
                    .any(|state| state.ownership.is_owned_by(federate) || !state.ownership.is_idle())
            })
            .map(|object| object.handle())
            .collect();
        for instance in instances {
            let _ = self.operate_ownership(instance, |state, outcome| {
                state.federate_resigned(federate, false, None, outcome);
                Ok(())
            });
        }
    }
}
