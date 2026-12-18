//! The RPR FOM 2.0 (SISO-STD-001.1-2015) seen from Rust: names, datatypes with their HLA encodings, and
//! typed views of the objects and interactions a gateway exchanges with a federation.
//!
//! Nothing here knows DIS: another gateway (ADS-B, AIS, MAVLink...) builds the same views from its own
//! messages. The FOM modules themselves are not part of this crate; the gateway is given them at run time.
//!
//! * [`names`]: object classes, attributes (named with their declaring class), interaction classes and
//!   their parameters;
//! * [`datatypes`]: `EntityIdentifierStruct`, `SpatialVariantStruct`, `MarkingStruct`... as Rust types
//!   encoded by `microrti-encoding`;
//! * [`encoding`]: the RPR encodings `RPRnullTerminatedArray` (object names) and `RPRlengthlessArray`;
//! * [`entity`], [`warfare`], [`radio`]: the views: entity attributes, `WeaponFire` and
//!   `MunitionDetonation`, radio transmitters, receivers and signals.

pub mod datatypes;
pub mod encoding;
pub mod entity;
pub mod names;
pub mod radio;
pub mod warfare;

pub use entity::{AttributeValues, EntityAttributes, class_of};
pub use names::{AttributeName, Flag, InteractionClass, ObjectClass, attr};
pub use warfare::{MunitionDetonation, ParameterValues, WeaponFire};
