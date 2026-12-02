//! Opaque handles (12.2, 12.13.3.3 c).
//!
//! A handle is the byte string an RTI produced for a designator. This crate stores and compares the bytes
//! and never looks inside, so it works with the handle encoding of any HLA 4 RTI.

use std::fmt;
use std::hash::Hash;

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto as proto;

use crate::wire::{FromWire, ToWire, WireCx, malformed};

fn write_hex(bytes: &[u8], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    for byte in bytes {
        write!(f, "{byte:02x}")?;
    }
    Ok(())
}

mod sealed {
    /// Keeps [`Handle`](super::Handle) to the handle types of this crate.
    pub trait Sealed {}
}

/// What the ten handle types have in common: the opaque byte string an RTI produced (12.2, 12.13.3.3 c),
/// compared, ordered, hashed and printed by its bytes. For code that works with any kind of handle, such
/// as a binding to another language. An extension of this library: the standard APIs give each handle
/// type the same operations without a common interface.
///
/// The trait is sealed: the handle types of this crate are its only implementations, so that methods can
/// be added to it later without breaking anything. Each type also has the methods as its own, usable
/// without importing the trait.
///
/// ```
/// use microrti_client::{AttributeHandle, Handle, ObjectClassHandle};
///
/// fn describe<H: Handle>(handle: &H) -> String {
///     format!("{} {handle} ({} bytes)", H::TYPE_NAME, handle.encoded_length())
/// }
///
/// assert_eq!(describe(&ObjectClassHandle::from_encoded(vec![0, 7])), "ObjectClassHandle 0007 (2 bytes)");
/// let attribute = <AttributeHandle as Handle>::decode(&[1, 2, 3])?;
/// assert_eq!(Handle::encode(&attribute).as_ref(), [1, 2, 3]);
/// # Ok::<(), microrti_client::RtiError>(())
/// ```
pub trait Handle:
    sealed::Sealed + Clone + fmt::Debug + fmt::Display + Eq + Ord + Hash + AsRef<[u8]> + Send + Sync + 'static
{
    /// Name of the handle type, as in the standard APIs: `"ObjectClassHandle"` for example.
    const TYPE_NAME: &'static str;

    /// Wraps the encoded form of a handle exactly as an RTI produced it.
    fn from_encoded(encoded: impl Into<Bytes>) -> Self;

    /// Reconstitutes a handle that was received as a value, for example inside an attribute or parameter
    /// value (12.2). Fails with `CouldNotDecode` when there are no bytes at all.
    fn decode(encoded: &[u8]) -> RtiResult<Self>;

    /// The encoded form, ready to be sent as a value to other federates (12.2).
    fn encode(&self) -> Bytes;

    /// The encoded bytes.
    fn as_bytes(&self) -> &[u8];

    /// Number of bytes of the encoded form.
    fn encoded_length(&self) -> usize;
}

macro_rules! handles {
    ($($(#[$doc:meta])* $name:ident;)+) => {$(
        $(#[$doc])*
        ///
        /// Opaque: equality, ordering and hashing work on the encoded bytes. `Display` prints them in
        /// hexadecimal. Its methods are also those of the [`Handle`] trait.
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Bytes);

        impl $name {
            /// Wraps the encoded form of a handle exactly as an RTI produced it.
            pub fn from_encoded(encoded: impl Into<Bytes>) -> Self {
                Self(encoded.into())
            }

            /// Reconstitutes a handle that was received as a value, for example inside an attribute or
            /// parameter value (12.2). Fails with `CouldNotDecode` when there are no bytes at all.
            pub fn decode(encoded: &[u8]) -> RtiResult<Self> {
                if encoded.is_empty() {
                    return Err(RtiError::new(
                        ExceptionKind::CouldNotDecode,
                        concat!("an encoded ", stringify!($name), " cannot be empty"),
                    ));
                }
                Ok(Self(Bytes::copy_from_slice(encoded)))
            }

            /// The encoded form, ready to be sent as a value to other federates (12.2).
            pub fn encode(&self) -> Bytes {
                self.0.clone()
            }

            /// The encoded bytes.
            pub fn as_bytes(&self) -> &[u8] {
                &self.0
            }

            /// Number of bytes of the encoded form.
            pub fn encoded_length(&self) -> usize {
                self.0.len()
            }
        }

        impl sealed::Sealed for $name {}

        impl Handle for $name {
            const TYPE_NAME: &'static str = stringify!($name);

            fn from_encoded(encoded: impl Into<Bytes>) -> Self {
                $name::from_encoded(encoded)
            }

            fn decode(encoded: &[u8]) -> RtiResult<Self> {
                $name::decode(encoded)
            }

            fn encode(&self) -> Bytes {
                $name::encode(self)
            }

            fn as_bytes(&self) -> &[u8] {
                $name::as_bytes(self)
            }

            fn encoded_length(&self) -> usize {
                $name::encoded_length(self)
            }
        }

        impl AsRef<[u8]> for $name {
            fn as_ref(&self) -> &[u8] {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write_hex(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "("))?;
                write_hex(&self.0, f)?;
                f.write_str(")")
            }
        }

        impl ToWire<Option<proto::$name>> for &$name {
            fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::$name>> {
                Ok(Some(proto::$name { data: self.0.clone() }))
            }
        }

        impl FromWire<Option<proto::$name>> for $name {
            fn from_wire(wire: Option<proto::$name>, _: &WireCx) -> RtiResult<Self> {
                match wire {
                    Some(handle) => Ok(Self(handle.data)),
                    None => Err(malformed(concat!("missing ", stringify!($name)))),
                }
            }
        }

        /// An absent (or empty) handle is "no value" (12.10).
        impl FromWire<Option<proto::$name>> for Option<$name> {
            fn from_wire(wire: Option<proto::$name>, _: &WireCx) -> RtiResult<Self> {
                Ok(wire.filter(|handle| !handle.data.is_empty()).map(|handle| $name(handle.data)))
            }
        }
    )+};
}

handles! {
    /// Handle of a joined federate.
    FederateHandle;
    /// Handle of an object class of the FDD.
    ObjectClassHandle;
    /// Handle of a class attribute of the FDD.
    AttributeHandle;
    /// Handle of an interaction class of the FDD.
    InteractionClassHandle;
    /// Handle of an interaction parameter of the FDD.
    ParameterHandle;
    /// Handle of an object instance.
    ObjectInstanceHandle;
    /// Handle of a dimension of the FDD.
    DimensionHandle;
    /// Handle of a region created with Create Region.
    RegionHandle;
    /// Handle of a transportation type.
    TransportationTypeHandle;
    /// Handle of a sent message that may still be retracted.
    MessageRetractionHandle;
}
