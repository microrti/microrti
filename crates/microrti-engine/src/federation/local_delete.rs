//! Local Delete Object Instance (6.18).
//!
//! The federate stops knowing the object instance, as if it had never discovered it; the instance
//! stays in the federation execution. Nothing of it is in scope for the federate any more, and the
//! federate is not told so: it does not know the instance (6.20.3 c).
//!
//! Rediscovery: the conditions of Discover Object Instance † (6.1.1) are evaluated at once. A federate
//! that is still subscribed to an attribute of the instance that somebody else owns discovers the
//! instance again in the same service invocation, at its candidate discovery class of that moment,
//! which can differ from the class it knew the instance at. What comes into scope by the rediscovery is
//! advised and auto-provided like after any discovery.
//!
//! An object instance that nobody knows any more and of which no attribute is owned is an orphan and
//! is deleted (6.1.6).

use microrti_core::RtiResult;

use super::Federation;
use super::discovery::DiscoveryScope;
use crate::handles::{FederateHandle, ObjectInstanceHandle};

impl Federation {
    /// Local Delete Object Instance (6.18). The handler has checked that the federate knows the
    /// instance, owns none of its attributes and is not acquiring any.
    pub(crate) fn local_delete_object_instance(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) -> RtiResult<()> {
        self.expect_federate_mut(federate)?.known.remove(instance);
        self.ownership_instance_forgotten(federate, instance);
        self.scope.forget(federate, instance);
        self.update_rates.forget_known(federate, instance);
        // Rediscovery, and with it the advisories for what changed for the federate and the owners.
        self.evaluate_discovery(DiscoveryScope::Federate(federate));
        for orphan in self.purge_orphans() {
            self.reevaluate_object_advisories(DiscoveryScope::Instance(orphan));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::federation::discovery::DiscoveryScope;
    use crate::federation::scope::tests::staged;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    #[test]
    fn an_instance_nobody_knows_or_owns_is_deleted() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        // a gives up everything it owns of the instance and forgets it; b still knows it.
        let owned = f.objects.get(instance).unwrap().attributes.keys().copied().collect();
        f.release_ownership(a, instance, &owned);
        f.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        f.local_delete_object_instance(a, instance).unwrap();
        assert!(f.objects.get(instance).is_some() && f.known_class(a, instance).is_none());
        staged(&mut f);
        // b forgets it too: nothing is owned, so b cannot discover it again and it is an orphan.
        f.local_delete_object_instance(b, instance).unwrap();
        assert!(f.objects.get(instance).is_none());
        assert_eq!(staged(&mut f), []);
        assert_eq!(f.scope, Default::default());
        assert_eq!(f.update_advisories, Default::default());
        assert_eq!(f.transportation, Default::default());
    }
}
