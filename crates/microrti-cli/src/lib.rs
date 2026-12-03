//! The library behind `microrti-cli`, the operator tool of MicroRTI for any HLA 4 RTI that serves the
//! Federate Protocol (IEEE Std 1516.1-2025, 12.13).
//!
//! The binary `microrti-cli` lists federation executions and their members, destroys an empty federation
//! execution, watches the traffic of a federation execution decoded with its FOM, sends one interaction and
//! pings the RTI. It speaks only the Federate Protocol, so it works with any RTI that serves it.
//!
//! The library holds what the tool is made of; the example federates of `microrti-examples` use it too:
//!
//! * [`session`]: the command line options every tool has in common, the connection to the RTI with its
//!   queue of callbacks, signal handling and exit codes;
//! * [`model`]: the FOM modules of a federation execution as a decoder and encoder of values, and the text
//!   syntax of values on the command line;
//! * [`observer`]: a subscriber that turns callbacks into events with class, attribute and parameter
//!   names and decoded values;
//! * [`update`]: the update notice, at most one question to GitHub a day.
#![warn(missing_docs)]

pub mod model;
pub mod observer;
pub mod session;
pub mod update;
