//! Snapshots of a federation execution: the storage abstraction and the envelope the RTI writes.
//!
//! The engine performs no I/O. A federation save hands the bytes of a snapshot to a [`SnapshotStore`],
//! a federation restore asks it for them. [`MemorySnapshotStore`] keeps them in memory; a host that wants
//! saves to survive the process provides a store backed by a directory or a database.

use std::collections::{BTreeMap, BTreeSet};

use microrti_core::LogicalTime;
use serde::{Deserialize, Serialize};

use super::sync::SyncPoints;
use crate::handles::FederateHandle;

/// Failure of a snapshot store or of the decoding of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SnapshotError {
    /// The store could not read or write.
    #[error("snapshot storage failed: {0}")]
    Storage(String),
    /// The bytes are not a snapshot this RTI can read.
    #[error("not a readable snapshot: {0}")]
    Corrupt(String),
}

/// Persistent storage of snapshots, keyed by federation execution name and save label.
///
/// Both parts of the key are arbitrary strings chosen by federates: an implementation that maps them to
/// file names has to escape them. Stored snapshots outlive the federation execution (4.1.2).
pub trait SnapshotStore: Send + Sync {
    /// Stores a snapshot, replacing one with the same key.
    fn store(&mut self, federation: &str, label: &str, bytes: &[u8]) -> Result<(), SnapshotError>;

    /// The snapshot with this key; `None` when there is none.
    fn load(&self, federation: &str, label: &str) -> Result<Option<Vec<u8>>, SnapshotError>;

    /// Is there a snapshot with this key?
    fn exists(&self, federation: &str, label: &str) -> Result<bool, SnapshotError>;

    /// Removes a snapshot; false when there was none.
    fn delete(&mut self, federation: &str, label: &str) -> Result<bool, SnapshotError>;
}

/// A [`SnapshotStore`] that keeps everything in memory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySnapshotStore {
    /// Federation execution name, then save label.
    snapshots: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

impl MemorySnapshotStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored snapshots.
    pub fn len(&self) -> usize {
        self.snapshots.values().map(BTreeMap::len).sum()
    }

    /// True when nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Save labels stored for a federation execution, in ascending order.
    pub fn labels(&self, federation: &str) -> Vec<String> {
        self.snapshots.get(federation).map(|labels| labels.keys().cloned().collect()).unwrap_or_default()
    }
}

impl SnapshotStore for MemorySnapshotStore {
    fn store(&mut self, federation: &str, label: &str, bytes: &[u8]) -> Result<(), SnapshotError> {
        self.snapshots.entry(federation.to_owned()).or_default().insert(label.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn load(&self, federation: &str, label: &str) -> Result<Option<Vec<u8>>, SnapshotError> {
        Ok(self.snapshots.get(federation).and_then(|labels| labels.get(label)).cloned())
    }

    fn exists(&self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        Ok(self.snapshots.get(federation).is_some_and(|labels| labels.contains_key(label)))
    }

    fn delete(&mut self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        let Some(labels) = self.snapshots.get_mut(federation) else { return Ok(false) };
        let removed = labels.remove(label).is_some();
        if labels.is_empty() {
            self.snapshots.remove(federation);
        }
        Ok(removed)
    }
}

/// A federate as recorded in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedFederate {
    /// Its handle when the save was taken; the post-restore handle of the federate that takes it over.
    pub(crate) handle: FederateHandle,
    /// Its name when the save was taken.
    pub(crate) name: String,
    /// Its federate type.
    pub(crate) federate_type: String,
}

/// What the RTI stores for one federation save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    /// Name of the federation execution that was saved.
    pub(crate) federation_name: String,
    /// Federation save label (4.19).
    pub(crate) label: String,
    /// Timestamp of the save request, when it had one.
    pub(crate) time: Option<LogicalTime>,
    /// Identification of the FDD at save time (4.28).
    pub(crate) fdd_fingerprint: Vec<u8>,
    /// The federates joined when the save was taken, in ascending handle order.
    pub(crate) census: Vec<SavedFederate>,
    /// Handles of federates that had resigned before the save.
    pub(crate) former_federates: BTreeSet<FederateHandle>,
    /// The synchronization points pending when the save was taken.
    pub(crate) sync_points: SyncPoints,
    /// The federation state as serialized by [`super::FederationPort::capture_state`].
    pub(crate) federation_state: Vec<u8>,
}

/// First bytes of every snapshot written by this RTI.
const MAGIC: &[u8; 8] = b"MRTISNAP";
/// Version of the serialized state and its invariants. Version 5 combines the delayed subscription
/// candidates and delivery-filtered time grants of version 4 with the RTI-created MOM object
/// instances and their handle history. Version 6 adds the MOM state of the federates: the counters
/// and last reflected values of their MOM objects, the report periods and the service report serial
/// numbers. Version 7 adds to the FDD the sharing that no FOM module has given yet (interaction classes
/// and directed interactions), which a later Join may complete. Version 3 was used on the experimental
/// MOM branch.
const FORMAT: u8 = 7;

impl Snapshot {
    /// The bytes handed to the [`SnapshotStore`]: magic, format version, then the postcard encoding.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, SnapshotError> {
        let mut bytes = Vec::with_capacity(MAGIC.len() + 1 + self.federation_state.len() + 64);
        bytes.extend_from_slice(MAGIC);
        bytes.push(FORMAT);
        postcard::to_extend(self, bytes).map_err(|e| SnapshotError::Storage(format!("encoding failed: {e}")))
    }

    /// Reads back what [`Snapshot::encode`] wrote.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, SnapshotError> {
        let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else {
            return Err(SnapshotError::Corrupt("the magic bytes are missing".into()));
        };
        let Some((format, body)) = rest.split_first() else {
            return Err(SnapshotError::Corrupt("the format version is missing".into()));
        };
        if *format != FORMAT {
            return Err(SnapshotError::Corrupt(format!("format version {format} instead of {FORMAT}")));
        }
        let (snapshot, trailing) = postcard::take_from_bytes::<Snapshot>(body)
            .map_err(|e| SnapshotError::Corrupt(format!("decoding failed: {e}")))?;
        if !trailing.is_empty() {
            return Err(SnapshotError::Corrupt(format!("{} bytes after the snapshot", trailing.len())));
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            federation_name: "Fed".into(),
            label: "L1".into(),
            time: Some(LogicalTime::Float64(12.5)),
            fdd_fingerprint: vec![1, 2, 3],
            census: vec![
                SavedFederate { handle: FederateHandle(1), name: "a".into(), federate_type: "T".into() },
                SavedFederate { handle: FederateHandle(4), name: "b".into(), federate_type: "U".into() },
            ],
            former_federates: BTreeSet::from([FederateHandle(2), FederateHandle(3)]),
            sync_points: SyncPoints::default(),
            federation_state: vec![9; 300],
        }
    }

    #[test]
    fn memory_store_stores_loads_and_deletes() {
        let mut store = MemorySnapshotStore::new();
        assert!(store.is_empty());
        assert_eq!(store.load("Fed", "L1"), Ok(None));
        assert_eq!(store.exists("Fed", "L1"), Ok(false));
        assert_eq!(store.delete("Fed", "L1"), Ok(false));

        store.store("Fed", "L1", b"one").unwrap();
        store.store("Fed", "L2", b"two").unwrap();
        store.store("Other", "L1", b"three").unwrap();
        assert_eq!(store.len(), 3);
        assert_eq!(store.exists("Fed", "L1"), Ok(true));
        assert_eq!(store.load("Fed", "L1"), Ok(Some(b"one".to_vec())));
        assert_eq!(store.load("Other", "L1"), Ok(Some(b"three".to_vec())));
        assert_eq!(store.load("Other", "L2"), Ok(None), "labels are per federation execution");
        assert_eq!(store.labels("Fed"), ["L1", "L2"]);
        assert!(store.labels("Nobody").is_empty());

        store.store("Fed", "L1", b"replaced").unwrap();
        assert_eq!(store.len(), 3);
        assert_eq!(store.load("Fed", "L1"), Ok(Some(b"replaced".to_vec())));

        assert_eq!(store.delete("Fed", "L1"), Ok(true));
        assert_eq!(store.delete("Fed", "L1"), Ok(false));
        assert_eq!(store.exists("Fed", "L1"), Ok(false));
        assert_eq!(store.delete("Other", "L1"), Ok(true));
        assert_eq!(store.labels("Fed"), ["L2"]);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn memory_store_is_usable_as_a_trait_object_and_survives_serde() {
        let mut store = MemorySnapshotStore::new();
        {
            let dynamic: &mut dyn SnapshotStore = &mut store;
            dynamic.store("Fed", "L", &[1, 2, 3]).unwrap();
            assert_eq!(dynamic.load("Fed", "L"), Ok(Some(vec![1, 2, 3])));
        }
        let bytes = postcard::to_stdvec(&store).unwrap();
        assert_eq!(postcard::from_bytes::<MemorySnapshotStore>(&bytes).unwrap(), store);
    }

    #[test]
    fn snapshot_round_trips_through_its_encoding() {
        let snapshot = sample();
        let bytes = snapshot.encode().unwrap();
        assert!(bytes.starts_with(b"MRTISNAP"));
        assert_eq!(Snapshot::decode(&bytes), Ok(snapshot.clone()));

        let integer = Snapshot { time: Some(LogicalTime::Integer64(7)), ..snapshot.clone() };
        assert_eq!(Snapshot::decode(&integer.encode().unwrap()), Ok(integer));
        let untimed = Snapshot { time: None, ..snapshot };
        assert_eq!(Snapshot::decode(&untimed.encode().unwrap()), Ok(untimed));
    }

    #[test]
    fn decode_rejects_what_is_not_a_snapshot() {
        let bytes = sample().encode().unwrap();
        let corrupt = |bytes: &[u8]| matches!(Snapshot::decode(bytes), Err(SnapshotError::Corrupt(_)));

        assert!(corrupt(b""));
        assert!(corrupt(b"something else entirely"));
        assert!(corrupt(b"MRTISNAP"), "nothing after the magic bytes");
        assert!(corrupt(&bytes[..bytes.len() - 1]), "truncated");
        assert!(corrupt(&bytes[..20]), "truncated early");

        let mut other_format = bytes.clone();
        other_format[8] = FORMAT + 1;
        assert!(corrupt(&other_format));

        let mut trailing = bytes;
        trailing.push(0);
        assert!(corrupt(&trailing));
    }

    #[test]
    fn incompatible_snapshot_versions_are_rejected_before_decoding() {
        let old_body = postcard::to_stdvec(&sample()).unwrap();
        for version in [1, 2, 3, 4, 5, 6] {
            let mut bytes = MAGIC.to_vec();
            bytes.push(version);
            bytes.extend_from_slice(&old_body);
            let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&bytes) else {
                panic!("obsolete snapshot format {version} must be rejected");
            };
            assert!(reason.starts_with(&format!("format version {version} instead of ")), "{reason}");
        }
        // The format just before this one: its FDD has no record of the sharing left unspecified.
        let mut previous = MAGIC.to_vec();
        previous.push(6);
        previous.extend_from_slice(&old_body);
        assert_eq!(
            Snapshot::decode(&previous),
            Err(SnapshotError::Corrupt("format version 6 instead of 7".into())),
            "a snapshot of format 6 must not be restored"
        );
    }

    #[test]
    fn errors_have_readable_messages() {
        assert_eq!(
            SnapshotError::Storage("disk full".into()).to_string(),
            "snapshot storage failed: disk full"
        );
        assert_eq!(SnapshotError::Corrupt("x".into()).to_string(), "not a readable snapshot: x");
    }
}
