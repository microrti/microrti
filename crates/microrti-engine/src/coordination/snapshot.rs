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
/// and directed interactions), which a later Join may complete. Version 8 serializes the same state as
/// version 7 and ends the snapshot with a checksum of everything before it ([`CHECKSUM_LEN`]), checked
/// before the body is decoded: a snapshot damaged after it was written is refused instead of restored
/// with what the damage left. Version 3 was used on the experimental MOM branch.
const FORMAT: u8 = 8;
/// Length of the checksum that ends a snapshot: the CRC-32 of IEEE 802.3 (the one of zip and PNG) of
/// every byte before it, magic and format version included, in little-endian order. It is there against
/// accidental damage (a bad copy, a disk, a hand edit); it proves nothing about who wrote the bytes.
const CHECKSUM_LEN: usize = 4;

impl Snapshot {
    /// The bytes handed to the [`SnapshotStore`]: magic, format version, the postcard encoding, then
    /// the checksum of all three.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, SnapshotError> {
        let capacity = MAGIC.len() + 1 + self.federation_state.len() + 64 + CHECKSUM_LEN;
        let mut bytes = Vec::with_capacity(capacity);
        bytes.extend_from_slice(MAGIC);
        bytes.push(FORMAT);
        let mut bytes = postcard::to_extend(self, bytes)
            .map_err(|e| SnapshotError::Storage(format!("encoding failed: {e}")))?;
        let checksum = crc32fast::hash(&bytes);
        bytes.extend_from_slice(&checksum.to_le_bytes());
        Ok(bytes)
    }

    /// Reads back what [`Snapshot::encode`] wrote. The magic and the format version are compared first,
    /// so that a snapshot of another format is named as such; then the checksum, before anything is
    /// decoded.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, SnapshotError> {
        let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else {
            return Err(SnapshotError::Corrupt("the magic bytes are missing".into()));
        };
        let Some((format, _)) = rest.split_first() else {
            return Err(SnapshotError::Corrupt("the format version is missing".into()));
        };
        if *format != FORMAT {
            return Err(SnapshotError::Corrupt(format!("format version {format} instead of {FORMAT}")));
        }
        let header = MAGIC.len() + 1;
        let Some((covered, recorded)) =
            bytes.split_last_chunk::<CHECKSUM_LEN>().filter(|(covered, _)| covered.len() >= header)
        else {
            return Err(SnapshotError::Corrupt("the checksum is missing".into()));
        };
        let (recorded, computed) = (u32::from_le_bytes(*recorded), crc32fast::hash(covered));
        if recorded != computed {
            return Err(SnapshotError::Corrupt(format!(
                "the checksum does not match the content, the snapshot is damaged \
                 (CRC-32 {computed:08x}, recorded {recorded:08x})"
            )));
        }
        let (snapshot, trailing) = postcard::take_from_bytes::<Snapshot>(&covered[header..])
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

    /// The CRC-32 of IEEE 802.3 computed bit by bit, independently of the crate the RTI uses, so that
    /// the format stays what its documentation says.
    fn reference_crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn a_snapshot_is_magic_format_body_and_the_checksum_of_all_three() {
        assert_eq!(reference_crc32(b"123456789"), 0xCBF4_3926, "the check value of CRC-32");
        let snapshot = sample();
        let bytes = snapshot.encode().unwrap();
        let (covered, checksum) = bytes.split_at(bytes.len() - 4);
        assert_eq!(&covered[..8], b"MRTISNAP");
        assert_eq!(covered[8], 8, "format version");
        assert_eq!(covered[9..], postcard::to_stdvec(&snapshot).unwrap(), "the postcard body");
        assert_eq!(checksum, reference_crc32(covered).to_le_bytes(), "little-endian CRC-32 of the rest");
    }

    #[test]
    fn a_checksum_that_does_not_match_names_both_values() {
        let mut bytes = sample().encode().unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 0x01;
        let (covered, recorded) = bytes.split_at(bytes.len() - 4);
        let recorded = u32::from_le_bytes(recorded.try_into().unwrap());
        let computed = reference_crc32(covered);
        assert_eq!(
            Snapshot::decode(&bytes),
            Err(SnapshotError::Corrupt(format!(
                "the checksum does not match the content, the snapshot is damaged \
                 (CRC-32 {computed:08x}, recorded {recorded:08x})"
            )))
        );
        // Too short to hold a checksum after the magic and the format version.
        for len in 9..13 {
            let mut short = MAGIC.to_vec();
            short.push(FORMAT);
            short.resize(len, 0);
            assert_eq!(
                Snapshot::decode(&short),
                Err(SnapshotError::Corrupt("the checksum is missing".into())),
                "{len} bytes"
            );
        }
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

    const CHECKSUM_MISMATCH: &str = "the checksum does not match the content, the snapshot is damaged (";

    /// Every change of one byte, wherever it is and whatever its new value, is refused, by the check that
    /// guards that place: the magic, the format version, or the checksum, before anything is decoded.
    /// Without the checksum, a change inside the federation state or in most names still decodes.
    #[test]
    fn every_change_of_one_byte_is_refused() {
        let good = sample().encode().unwrap();
        for at in 0..good.len() {
            let expected = match at {
                0..8 => "the magic bytes are missing",
                8 => "format version ",
                _ => CHECKSUM_MISMATCH,
            };
            for value in (0..=u8::MAX).filter(|value| *value != good[at]) {
                let mut bytes = good.clone();
                bytes[at] = value;
                let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&bytes) else {
                    panic!("byte {at} of {} changed to {value:#04x} was accepted", good.len());
                };
                assert!(reason.starts_with(expected), "byte {at} changed to {value:#04x}: {reason}");
            }
        }
    }

    /// A snapshot cut short anywhere, with bytes added at its end or inserted or removed in its middle is
    /// refused.
    #[test]
    fn a_snapshot_cut_short_or_with_bytes_added_or_removed_is_refused() {
        let good = sample().encode().unwrap();
        for len in 0..good.len() {
            let expected = match len {
                0..8 => "the magic bytes are missing",
                8 => "the format version is missing",
                9..13 => "the checksum is missing",
                _ => CHECKSUM_MISMATCH,
            };
            let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&good[..len]) else {
                panic!("cut to {len} bytes and accepted");
            };
            assert!(reason.starts_with(expected), "cut to {len} bytes: {reason}");
        }
        let added: [&[u8]; 6] = [&[0], &[0xFF], &[0; 4], &[0xFF; 4], &[1, 2, 3, 4, 5, 6, 7, 8], &good];
        for added in added {
            let mut bytes = good.clone();
            bytes.extend_from_slice(added);
            let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&bytes) else {
                panic!("{} bytes added and accepted", added.len());
            };
            assert!(reason.starts_with(CHECKSUM_MISMATCH), "{} bytes added: {reason}", added.len());
        }
        for at in [9, 10, good.len() / 2, good.len() - 5, good.len() - 4, good.len() - 1] {
            let mut inserted = good.clone();
            inserted.insert(at, 0);
            let mut removed = good.clone();
            removed.remove(at);
            for (what, bytes) in [("inserted", inserted), ("removed", removed)] {
                let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&bytes) else {
                    panic!("a byte {what} at {at} and accepted");
                };
                assert!(reason.starts_with(CHECKSUM_MISMATCH), "a byte {what} at {at}: {reason}");
            }
        }
        // A CRC leaves a constant residue: a snapshot followed by its own checksum ends with a checksum
        // that matches again. What follows the body still refuses it.
        let mut sealed_twice = good.clone();
        sealed_twice.extend_from_slice(&crc32fast::hash(&good).to_le_bytes());
        assert_eq!(
            Snapshot::decode(&sealed_twice),
            Err(SnapshotError::Corrupt("4 bytes after the snapshot".into()))
        );
    }

    #[test]
    fn incompatible_snapshot_versions_are_rejected_before_decoding() {
        let old_body = postcard::to_stdvec(&sample()).unwrap();
        for version in [1, 2, 3, 4, 5, 6, 7] {
            let mut bytes = MAGIC.to_vec();
            bytes.push(version);
            bytes.extend_from_slice(&old_body);
            let Err(SnapshotError::Corrupt(reason)) = Snapshot::decode(&bytes) else {
                panic!("obsolete snapshot format {version} must be rejected");
            };
            assert!(reason.starts_with(&format!("format version {version} instead of ")), "{reason}");
            // Even with a checksum that matches: the version decides first.
            let checksum = crc32fast::hash(&bytes);
            bytes.extend_from_slice(&checksum.to_le_bytes());
            assert_eq!(
                Snapshot::decode(&bytes),
                Err(SnapshotError::Corrupt(format!("format version {version} instead of 8"))),
                "format {version} with a checksum"
            );
        }
        // The format just before this one, as 0.4 wrote it: the same state, without a checksum. Its body
        // is still one this RTI could decode, which is why the version alone has to refuse it.
        let mut previous = MAGIC.to_vec();
        previous.push(7);
        previous.extend_from_slice(&old_body);
        assert_eq!(postcard::from_bytes::<Snapshot>(&previous[9..]).ok(), Some(sample()));
        assert_eq!(
            Snapshot::decode(&previous),
            Err(SnapshotError::Corrupt("format version 7 instead of 8".into())),
            "a snapshot of format 7 must not be restored"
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
