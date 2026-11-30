//! The facts about one object instance that ownership management needs and cannot know: who knows the
//! instance, which attributes its known class has there, and what each federate publishes at that
//! class.
//!
//! "Publishes" always refers to the known class of the object instance at the federate in question
//! (7.1.1): the registered class for the federate that registered the instance, the discovered class
//! for everybody else (5.1.2 o). A federate that does not know the instance has no known class and is
//! never eligible to own one of its attributes.

use std::collections::{BTreeMap, BTreeSet};

use crate::handles::{AttributeHandle, FederateHandle};

/// Read-only view of one object instance, supplied by the federation for every call into
/// [`super::InstanceOwnership`].
pub(crate) trait InstanceView {
    /// The joined federates that know the object instance, in ascending order.
    fn knowing_federates(&self) -> Vec<FederateHandle>;

    /// Whether the joined federate knows the object instance.
    fn knows(&self, federate: FederateHandle) -> bool;

    /// Whether the attribute is an available attribute of the known class of the object instance at
    /// this federate. False for a federate that does not know the instance.
    fn is_available(&self, federate: FederateHandle, attribute: AttributeHandle) -> bool;

    /// Whether the federate publishes its known class of the object instance, which is to say at
    /// least one attribute of it (5.1.2 i). False for a federate that does not know the instance.
    fn publishes_known_class(&self, federate: FederateHandle) -> bool;

    /// Whether the federate publishes the class attribute at its known class of the object instance,
    /// explicitly or, for `HLAprivilegeToDeleteObject`, implicitly (5.1.2 f, g). False for a federate
    /// that does not know the instance.
    fn publishes(&self, federate: FederateHandle, attribute: AttributeHandle) -> bool;
}

/// What one federate that knows the object instance sees of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KnownFacts {
    /// The available attributes of the known class of the instance at the federate.
    pub(crate) available: BTreeSet<AttributeHandle>,
    /// The attributes the federate publishes at that class.
    pub(crate) published: BTreeSet<AttributeHandle>,
}

/// An [`InstanceView`] made of plain sets, for callers that prefer to collect the facts before the
/// call instead of borrowing the federation tables during it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InstanceFacts {
    federates: BTreeMap<FederateHandle, KnownFacts>,
}

impl InstanceFacts {
    /// The federate knows the instance: `available` are the attributes of its known class,
    /// `published` the ones it publishes at that class. Replaces what was recorded for the federate.
    pub(crate) fn know(
        &mut self,
        federate: FederateHandle,
        available: impl IntoIterator<Item = AttributeHandle>,
        published: impl IntoIterator<Item = AttributeHandle>,
    ) {
        let available: BTreeSet<AttributeHandle> = available.into_iter().collect();
        let published = published.into_iter().filter(|attribute| available.contains(attribute)).collect();
        self.federates.insert(federate, KnownFacts { available, published });
    }

    /// The federate does not know the instance any more (resigned, Local Delete Object Instance).
    /// Returns whether it knew it.
    pub(crate) fn forget(&mut self, federate: FederateHandle) -> bool {
        self.federates.remove(&federate).is_some()
    }

    /// The federate starts publishing these attributes at its known class; attributes the class does
    /// not have and federates that do not know the instance are ignored.
    pub(crate) fn publish(
        &mut self,
        federate: FederateHandle,
        attributes: impl IntoIterator<Item = AttributeHandle>,
    ) {
        if let Some(facts) = self.federates.get_mut(&federate) {
            let attributes = attributes.into_iter().filter(|attribute| facts.available.contains(attribute));
            facts.published.extend(attributes);
        }
    }

    /// The federate stops publishing these attributes at its known class.
    pub(crate) fn unpublish(
        &mut self,
        federate: FederateHandle,
        attributes: impl IntoIterator<Item = AttributeHandle>,
    ) {
        if let Some(facts) = self.federates.get_mut(&federate) {
            for attribute in attributes {
                facts.published.remove(&attribute);
            }
        }
    }

    /// What is recorded for a federate that knows the instance.
    pub(crate) fn of(&self, federate: FederateHandle) -> Option<&KnownFacts> {
        self.federates.get(&federate)
    }
}

impl InstanceView for InstanceFacts {
    fn knowing_federates(&self) -> Vec<FederateHandle> {
        self.federates.keys().copied().collect()
    }

    fn knows(&self, federate: FederateHandle) -> bool {
        self.federates.contains_key(&federate)
    }

    fn is_available(&self, federate: FederateHandle, attribute: AttributeHandle) -> bool {
        self.federates.get(&federate).is_some_and(|facts| facts.available.contains(&attribute))
    }

    fn publishes_known_class(&self, federate: FederateHandle) -> bool {
        self.federates.get(&federate).is_some_and(|facts| !facts.published.is_empty())
    }

    fn publishes(&self, federate: FederateHandle, attribute: AttributeHandle) -> bool {
        self.federates.get(&federate).is_some_and(|facts| facts.published.contains(&attribute))
    }
}
