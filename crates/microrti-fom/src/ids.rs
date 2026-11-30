//! Index newtypes of the merged FDD. The value is the index into the matching table of the
//! [`Fdd`](crate::Fdd) and at the same time the RTI handle value.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name(pub u32);

        impl $name {
            /// Position in the corresponding table of the [`Fdd`](crate::Fdd).
            pub fn index(self) -> usize {
                self.0 as usize
            }

            /// The id of the entry that would be appended to a table of `len` entries.
            pub(crate) fn next(len: usize) -> Self {
                Self(u32::try_from(len).unwrap_or(u32::MAX))
            }
        }

        impl From<u32> for $name {
            fn from(value: u32) -> Self {
                Self(value)
            }
        }

        impl From<$name> for u32 {
            fn from(id: $name) -> u32 {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    /// Handle of an object class.
    ObjectClassId
);
id_type!(
    /// Handle of a class attribute: one value for the declaring class and all its subclasses.
    AttributeId
);
id_type!(
    /// Handle of an interaction class.
    InteractionClassId
);
id_type!(
    /// Handle of a parameter: one value for the declaring class and all its subclasses.
    ParameterId
);
id_type!(
    /// Handle of a dimension.
    DimensionId
);
id_type!(
    /// Handle of a transportation type.
    TransportationId
);
id_type!(
    /// Index of an update rate designator.
    UpdateRateId
);
