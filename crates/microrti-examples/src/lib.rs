//! Example federates for MicroRTI, an RTI for IEEE Std 1516.1-2025 (HLA 4).
//!
//! The crate builds two binaries:
//!
//! | Binary | What it shows |
//! | --- | --- |
//! | `chat` | the smallest useful federate: one object class, one interaction class, both callback models |
//! | `restaurant` | the Restaurant sample FOM: a `waiter` that publishes, a `guest` that subscribes, and a self-checking `demo` |
//!
//! and two examples, `minimal_federate` and `interop_scenario`. The operator tool `microrti-cli` is in the
//! crate of the same name.
//!
//! This library holds what the binaries share. Three of its modules come from the library of
//! `microrti-cli` and are re-exported here:
//!
//! * [`session`]: the command line options every tool has in common, the connection to the RTI with its
//!   queue of callbacks, signal handling and exit codes;
//! * [`model`]: the FOM modules of a federation execution as a decoder and encoder of values, and the text
//!   syntax of values on the command line;
//! * [`observer`]: a subscriber that turns callbacks into events with class, attribute and parameter
//!   names and decoded values;
//! * [`restaurant`]: the data types of the Restaurant FOM as Rust types, and the two roles of the demo.
//!
//! The examples use only the services of clauses 4, 5, 6 and 10 that work without time management. The
//! place where a time-managed variant plugs in is [`restaurant::Pacing`].
#![warn(missing_docs)]

pub use microrti_cli::{model, observer, session};
pub mod restaurant;

/// The FOM module of the chat example (`fom/Chat.xml`).
pub const CHAT_FOM: &str = include_str!("../fom/Chat.xml");

/// Object class of the chat example: one instance per participant.
pub const CHAT_PARTICIPANT: &str = "HLAobjectRoot.Participant";

/// Attribute of [`CHAT_PARTICIPANT`]: the name of the participant, an `HLAunicodeString`.
pub const CHAT_NAME: &str = "Name";

/// Interaction class of the chat example: one line said by a participant.
pub const CHAT_COMMUNICATION: &str = "HLAinteractionRoot.Communication";

/// Parameter of [`CHAT_COMMUNICATION`]: who says it, an `HLAunicodeString`.
pub const CHAT_SENDER: &str = "Sender";

/// Parameter of [`CHAT_COMMUNICATION`]: what is said, an `HLAunicodeString`.
pub const CHAT_MESSAGE: &str = "Message";
