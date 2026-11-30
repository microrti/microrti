//! Discovery evaluation (6.1.1, 6.9): one function that finds the object instances federates must
//! discover and performs the discoveries.
//!
//! Call [`Federation::evaluate_discovery`] after every change that can make an object instance
//! discoverable:
//!
//! * an object instance was registered (6.8): `DiscoveryScope::Instance`;
//! * a federate subscribed, with or without regions (5.8, 9.8): `DiscoveryScope::Federate`;
//! * an instance attribute got an owner (clause 7): `DiscoveryScope::Instance`;
//! * regions were created, modified or associated (clause 9): `DiscoveryScope::All` or narrower;
//! * a federate stopped knowing an instance that it could discover again (Local Delete Object
//!   Instance, 6.18): `DiscoveryScope::Federate`.
//!
//! Evaluating more often than needed is harmless: a federate never discovers an instance it knows.

use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::Federation;
use super::delivery::DeliveryClass;
use super::routing::Discovery;
use crate::handles::{FederateHandle, ObjectInstanceHandle};

/// Which pairs of object instance and federate a discovery evaluation looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiscoveryScope {
    /// Every object instance and every federate.
    #[cfg_attr(not(test), allow(dead_code))] // for DDM and ownership changes
    All,
    /// One object instance and every federate.
    Instance(ObjectInstanceHandle),
    /// Every object instance and one federate.
    Federate(FederateHandle),
}

impl Federation {
    /// Finds the discoveries that are due in `scope` ([`Federation::route_discovery`]) and performs
    /// them: the object instance becomes known to the federate with the discovered class, and the
    /// federate gets Discover Object Instance † (6.9) through the delivery seam. The producing federate
    /// of the callback is the one that registered the instance. Returns the discoveries, ordered by
    /// object instance and then by federate.
    pub(crate) fn evaluate_discovery(&mut self, scope: DiscoveryScope) -> Vec<Discovery> {
        let discoveries = self.route_discovery(scope);
        for discovery in &discoveries {
            let Some(object) = self.objects.get(discovery.instance) else { continue };
            let callback = Callback::DiscoverObjectInstance(proto::DiscoverObjectInstance {
                object_instance: Some(discovery.instance.to_proto()),
                object_class: Some(discovery.class.to_proto()),
                object_instance_name: object.name().to_owned(),
                producing_federate: Some(object.registered_by().to_proto()),
            });
            let Some(federate) = self.federates.get_mut(&discovery.federate) else { continue };
            federate.known.insert(discovery.instance, discovery.class);
            self.deliver(discovery.federate, callback, DeliveryClass::Callback);
            self.ownership_became_eligible(discovery.federate, discovery.instance);
        }
        // What the discoveries bring into scope, and whatever else the change that caused this
        // evaluation did to scope, update relevance and ownership (6.19 to 6.24, `scope.rs`).
        self.reevaluate_object_advisories(scope);
        discoveries
    }
}
