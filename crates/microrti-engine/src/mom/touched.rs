//! The object instances a federate has updated, or reflected: `HLAobjectInstancesUpdated` and
//! `HLAobjectInstancesReflected` (Table 8), and the reports that count them by registered class
//! (Table 18).
//!
//! An object instance counts once, however often it is touched, and goes on counting after its deletion.
//! Telling whether it was touched before takes its handle, for as long as it can be touched again; once it
//! has left the federation execution, its class is enough. The table is therefore as large as the
//! object instances that exist, not as all those there ever were.
//!
//! # In a snapshot
//!
//! One map from handle to registered class, what it was when every handle was kept: the snapshot format
//! did not change, in either direction. The object instances that are gone are written under handles from
//! [`GONE_BASE`] on, which no object instance has or gets.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::ser::{Error as _, SerializeMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::objects::MOM_HANDLE_BASE;
use crate::handles::{ObjectClassHandle, ObjectInstanceHandle};

/// The first of the handles under which a snapshot holds the object instances that are gone. The ordinary
/// handles are assigned from 1 on: a billion registrations a second reach this one after 146 years. The
/// ones of the MOM object instances begin at [`MOM_HANDLE_BASE`].
const GONE_BASE: u64 = 1 << 62;

/// The object instances one federate has touched, each counted once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TouchedInstances {
    /// The ones a callback or a service can still touch, with their registered class.
    known: BTreeMap<ObjectInstanceHandle, ObjectClassHandle>,
    /// How many others there were, per registered class. No class has zero.
    gone: BTreeMap<ObjectClassHandle, u64>,
}

impl TouchedInstances {
    /// The federate touches an object instance of this registered class.
    pub(super) fn insert(&mut self, instance: ObjectInstanceHandle, class: ObjectClassHandle) {
        self.known.insert(instance, class);
    }

    /// The registered class of an object instance the federate has touched, unless it was forgotten.
    pub(super) fn class_of(&self, instance: ObjectInstanceHandle) -> Option<ObjectClassHandle> {
        self.known.get(&instance).copied()
    }

    /// How many object instances the federate has touched.
    pub(super) fn count(&self) -> u64 {
        self.known.len() as u64 + self.gone.values().sum::<u64>()
    }

    /// The same, per registered class.
    pub(super) fn by_class(&self) -> BTreeMap<ObjectClassHandle, u64> {
        let mut counts = self.gone.clone();
        for class in self.known.values() {
            *counts.entry(*class).or_default() += 1;
        }
        counts
    }

    /// The object instance cannot be touched any more: only its class still counts.
    pub(super) fn forget(&mut self, instance: ObjectInstanceHandle) {
        if let Some(class) = self.known.remove(&instance) {
            *self.gone.entry(class).or_default() += 1;
        }
    }

    /// [`TouchedInstances::forget`] for every object instance for which `exists` answers false.
    pub(super) fn forget_unless(&mut self, exists: impl Fn(ObjectInstanceHandle) -> bool) {
        let gone = &mut self.gone;
        self.known.retain(|instance, class| {
            let keep = exists(*instance);
            if !keep {
                *gone.entry(*class).or_default() += 1;
            }
            keep
        });
    }

    /// Number of object instances kept one by one.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.known.len()
    }
}

impl Serialize for TouchedInstances {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let entries = usize::try_from(self.count()).map_err(S::Error::custom)?;
        let mut map = serializer.serialize_map(Some(entries))?;
        // In ascending order of the handles, like any other map of the snapshot.
        let mom = ObjectInstanceHandle(MOM_HANDLE_BASE);
        for (instance, class) in self.known.range(..mom) {
            map.serialize_entry(instance, class)?;
        }
        let gone = self.gone.iter().flat_map(|(class, count)| (0..*count).map(move |_| class));
        for (handle, class) in (GONE_BASE..).zip(gone) {
            map.serialize_entry(&ObjectInstanceHandle(handle), class)?;
        }
        for (instance, class) in self.known.range(mom..) {
            map.serialize_entry(instance, class)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for TouchedInstances {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = TouchedInstances;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map from object instance handles to object class handles")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TouchedInstances, A::Error> {
                let mut touched = TouchedInstances::default();
                while let Some((instance, class)) =
                    map.next_entry::<ObjectInstanceHandle, ObjectClassHandle>()?
                {
                    if (GONE_BASE..MOM_HANDLE_BASE).contains(&instance.0) {
                        *touched.gone.entry(class).or_default() += 1;
                    } else {
                        touched.known.insert(instance, class);
                    }
                }
                Ok(touched)
            }
        }

        deserializer.deserialize_map(Entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a snapshot of the same format held before the object instances that are gone were forgotten.
    type Plain = BTreeMap<ObjectInstanceHandle, ObjectClassHandle>;

    const TANK: ObjectClassHandle = ObjectClassHandle(7);
    const DEPOT: ObjectClassHandle = ObjectClassHandle(3);
    const MOM: ObjectInstanceHandle = ObjectInstanceHandle(MOM_HANDLE_BASE + 2);

    fn touched() -> TouchedInstances {
        let mut touched = TouchedInstances::default();
        for (instance, class) in [(1, TANK), (2, TANK), (300, DEPOT), (70_000, TANK), (MOM.0, DEPOT)] {
            touched.insert(ObjectInstanceHandle(instance), class);
        }
        touched
    }

    #[test]
    fn an_instance_counts_once_and_goes_on_counting_when_it_is_forgotten() {
        let mut touched = touched();
        touched.insert(ObjectInstanceHandle(2), TANK);
        let counts = BTreeMap::from([(DEPOT, 2), (TANK, 3)]);
        assert_eq!((touched.count(), touched.by_class()), (5, counts.clone()));

        touched.forget(ObjectInstanceHandle(2));
        touched.forget(ObjectInstanceHandle(2));
        touched.forget(ObjectInstanceHandle(9));
        assert_eq!((touched.kept(), touched.count(), touched.by_class()), (4, 5, counts.clone()));
        assert_eq!(touched.class_of(ObjectInstanceHandle(1)), Some(TANK));
        assert_eq!(touched.class_of(ObjectInstanceHandle(2)), None);

        touched.forget_unless(|instance| instance == ObjectInstanceHandle(300));
        assert_eq!((touched.kept(), touched.count(), touched.by_class()), (1, 5, counts));
    }

    #[test]
    fn a_table_without_forgotten_instances_is_written_as_the_map_it_was() {
        let plain: Plain = touched().known;
        let bytes = postcard::to_stdvec(&plain).unwrap();
        assert_eq!(postcard::to_stdvec(&touched()).unwrap(), bytes);
        assert_eq!(postcard::from_bytes::<TouchedInstances>(&bytes).unwrap(), touched());
    }

    #[test]
    fn forgotten_instances_are_written_as_entries_that_count_for_their_class() {
        let mut table = touched();
        for instance in [2, 300, 70_000] {
            table.forget(ObjectInstanceHandle(instance));
        }
        let bytes = postcard::to_stdvec(&table).unwrap();
        let plain: Plain = postcard::from_bytes(&bytes).unwrap();
        let gone = |index: u64| ObjectInstanceHandle((1 << 62) + index);
        let expected = [
            (ObjectInstanceHandle(1), TANK),
            (gone(0), DEPOT),
            (gone(1), TANK),
            (gone(2), TANK),
            (MOM, DEPOT),
        ];
        assert_eq!(plain, BTreeMap::from(expected));
        // Neither side changes what the other wrote.
        assert_eq!(postcard::to_stdvec(&plain).unwrap(), bytes, "in ascending order");
        assert_eq!(postcard::from_bytes::<TouchedInstances>(&bytes).unwrap(), table);
    }
}
