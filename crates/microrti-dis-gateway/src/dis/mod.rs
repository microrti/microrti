//! DIS: the wire format, the tolerance for older simulators, and the translation to and from the RPR FOM.
//!
//! * [`frame`]: the PDU header and the cutting of datagrams into PDUs (bundles included);
//! * [`pdu`]: the translated PDUs, decoded and encoded without loss (Entity State, Entity State Update,
//!   Fire, Detonation, Transmitter, Signal, Receiver); every other type crosses the gateway untouched as
//!   octets and is only counted and logged;
//! * [`legacy`]: what older simulators get wrong, absorbed in one place;
//! * [`appearance`]: the appearance and capabilities bit fields split into RPR attributes;
//! * [`mapping`]: PDUs to RPR views and back;
//! * [`wire`], [`timestamp`], [`names`]: fields, records, timestamps, names for the log.

pub mod appearance;
pub mod frame;
pub mod legacy;
pub mod mapping;
pub mod names;
pub mod pdu;
pub mod timestamp;
pub mod wire;

pub use frame::{Frame, FrameIssue, PduHeader, Split, SplitOptions, split};
pub use pdu::{Body, Pdu};
pub use wire::{EntityId, EntityType};
