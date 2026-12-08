//! The library behind `microrti-cli`, the administration and supervision tool of the MicroRTI server.
//!
//! The binary `microrti-cli` is a client of the administration API of the server (the `[admin]`
//! listener): it reads the state of the server, its sessions, federations and federates, follows its
//! event log and the traffic of a federation, and runs the few administrative actions, without ever
//! joining a federation. `ping --fedpro` opens one Federate Protocol session (IEEE Std 1516.1-2025,
//! 12.13) without joining, to check a Federate Protocol listener.
//!
//! The library holds what the tool is made of; the example federates of `microrti-examples` use part of
//! it too:
//!
//! * [`admin`]: the client of the administration API, its errors and exit statuses, streams and text
//!   output;
//! * [`session`]: the command line options of a federate, the connection to the RTI with its queue of
//!   callbacks, signal handling and exit codes;
//! * [`model`]: the FOM modules of a federation execution as a decoder and encoder of values, and the text
//!   syntax of values on the command line;
//! * [`observer`]: a subscriber that turns callbacks into events with class, attribute and parameter
//!   names and decoded values (used by the example federates);
//! * [`update`]: the update notice, at most one question to GitHub a day.
//!
//! The commands themselves (`src/main.rs`, `src/commands.rs`, `src/describe.rs`) belong to the binary.
#![warn(missing_docs)]

pub mod admin;
pub mod model;
pub mod observer;
pub mod session;
pub mod update;
