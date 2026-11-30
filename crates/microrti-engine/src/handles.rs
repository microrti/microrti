//! Handle newtypes and their wire codecs.
//!
//! Federates see handles as opaque bytes. The engine encodes every handle big-endian with a fixed width
//! (see `docs/ARCHITECTURE.md`, "Handles on the wire"): four bytes for federates, classes, attributes,
//! parameters, dimensions and transportation types, eight bytes for object instances, regions and message
//! retractions.
//!
//! Decoding returns `None` for a byte string of the wrong length. The caller chooses the exception,
//! because it differs from service to service (`InvalidObjectClassHandle`, `ObjectClassNotDefined`,
//! `AttributeNotDefined`...); [`crate::convert`] has helpers that take the exception as an argument.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Common interface of the handle newtypes, for generic conversion code.
pub trait Handle: Copy + Ord + std::hash::Hash + std::fmt::Debug + std::fmt::Display {
    /// The protobuf message that carries this kind of handle.
    type Proto: Clone;

    /// What the handle designates, in lower case, for messages (for example `object class`).
    const KIND: &'static str;

    /// Number of bytes of the wire form.
    const WIRE_LEN: usize;

    /// Wire form: the value big-endian with a fixed width.
    fn encode(self) -> Bytes;

    /// Decodes the wire form; `None` when the length is wrong.
    fn decode(bytes: &[u8]) -> Option<Self>;

    /// The protobuf message carrying the wire form.
    fn to_proto(self) -> Self::Proto;

    /// Decodes an optional protobuf field; `None` when the field is missing or malformed.
    fn from_proto(value: Option<&Self::Proto>) -> Option<Self>;

    /// The bytes inside a protobuf handle message.
    fn wire(value: &Self::Proto) -> &[u8];
}

macro_rules! handles {
    ($($(#[$doc:meta])* $name:ident($int:ty), $kind:literal;)+) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name(pub $int);

        impl $name {
            /// Number of bytes of the wire form.
            pub const WIRE_LEN: usize = std::mem::size_of::<$int>();

            /// The numeric value of the handle.
            pub const fn value(self) -> $int {
                self.0
            }

            /// Wire form: the value big-endian with a fixed width.
            pub fn encode(self) -> Bytes {
                Bytes::copy_from_slice(&self.0.to_be_bytes())
            }

            /// Decodes the wire form; `None` when the length is wrong.
            pub fn decode(bytes: &[u8]) -> Option<Self> {
                Some(Self(<$int>::from_be_bytes(bytes.try_into().ok()?)))
            }

            /// The protobuf message carrying the wire form.
            pub fn to_proto(self) -> microrti_proto::$name {
                microrti_proto::$name { data: self.encode() }
            }

            /// Decodes an optional protobuf field; `None` when the field is missing or malformed.
            pub fn from_proto(value: Option<&microrti_proto::$name>) -> Option<Self> {
                Self::decode(&value?.data)
            }
        }

        impl Handle for $name {
            type Proto = microrti_proto::$name;

            const KIND: &'static str = $kind;
            const WIRE_LEN: usize = std::mem::size_of::<$int>();

            fn encode(self) -> Bytes {
                $name::encode(self)
            }

            fn decode(bytes: &[u8]) -> Option<Self> {
                $name::decode(bytes)
            }

            fn to_proto(self) -> Self::Proto {
                $name::to_proto(self)
            }

            fn from_proto(value: Option<&Self::Proto>) -> Option<Self> {
                $name::from_proto(value)
            }

            fn wire(value: &Self::Proto) -> &[u8] {
                &value.data
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl From<$int> for $name {
            fn from(value: $int) -> Self {
                Self(value)
            }
        }

        impl From<$name> for $int {
            fn from(handle: $name) -> Self {
                handle.0
            }
        }
    )+};
}

handles! {
    /// Handle of a joined federate, unique in its federation execution.
    FederateHandle(u32), "federate";
    /// Handle of an object class: its index in the merged FDD.
    ObjectClassHandle(u32), "object class";
    /// Handle of a class attribute; the same for the declaring class and all its subclasses.
    AttributeHandle(u32), "attribute";
    /// Handle of an interaction class: its index in the merged FDD.
    InteractionClassHandle(u32), "interaction class";
    /// Handle of a parameter; the same for the declaring interaction class and all its subclasses.
    ParameterHandle(u32), "parameter";
    /// Handle of a dimension of the merged FDD.
    DimensionHandle(u32), "dimension";
    /// Handle of a transportation type of the merged FDD.
    TransportationTypeHandle(u32), "transportation type";
    /// Handle of an object instance, unique in its federation execution.
    ObjectInstanceHandle(u64), "object instance";
    /// Handle of a region, unique in its federation execution.
    RegionHandle(u64), "region";
    /// Handle of a retractable timestamp-order message.
    MessageRetractionHandle(u64), "message retraction";
}

// The handles of everything the FDD defines are the table indices of `microrti-fom` (12.2: the same
// modules loaded in the same order give the same handles).
macro_rules! fdd_handles {
    ($($handle:ident <=> $id:ident;)+) => {$(
        impl From<microrti_fom::$id> for $handle {
            fn from(id: microrti_fom::$id) -> Self {
                Self(id.0)
            }
        }

        impl From<$handle> for microrti_fom::$id {
            fn from(handle: $handle) -> Self {
                microrti_fom::$id(handle.0)
            }
        }
    )+};
}

fdd_handles! {
    ObjectClassHandle <=> ObjectClassId;
    AttributeHandle <=> AttributeId;
    InteractionClassHandle <=> InteractionClassId;
    ParameterHandle <=> ParameterId;
    DimensionHandle <=> DimensionId;
}

// Transportation type handles are the FDD index plus one: HLAreliable is 1 and HLAbestEffort is 2.
// The widely used open-source Federate Protocol client of Pitch only accepts these two values for the
// standard transportation types (it rejects every callback carrying another handle), and a handle is
// opaque to conforming federates anyway. Handle 0 designates nothing.
impl From<microrti_fom::TransportationId> for TransportationTypeHandle {
    fn from(id: microrti_fom::TransportationId) -> Self {
        Self(id.0.wrapping_add(1))
    }
}

impl From<TransportationTypeHandle> for microrti_fom::TransportationId {
    fn from(handle: TransportationTypeHandle) -> Self {
        microrti_fom::TransportationId(handle.0.wrapping_sub(1))
    }
}
