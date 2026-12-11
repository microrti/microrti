//! The library behind `microrti-cli`, the administration and supervision tool of the MicroRTI server.
//!
//! The binary `microrti-cli` is a client of the administration API of the server (the `[admin]`
//! listener): it reads the state of the server, its sessions, federations and federates, follows its
//! event log and the traffic of a federation, and runs the few administrative actions, without ever
//! joining a federation. `ping --fedpro` opens one Federate Protocol session (IEEE Std 1516.1-2025,
//! 12.13) without joining, to check a Federate Protocol listener.
//!
//! The library holds what the tool is made of; the example federates of `microrti-examples` use its
//! `session` module too:
//!
//! * [`admin`]: the client of the administration API, its errors and exit statuses, streams and text
//!   output;
//! * [`output`]: what the tools write on their standard output and standard error;
//! * [`session`]: the command line options of a federate, the connection to the RTI with its queue of
//!   callbacks, signal handling and exit codes;
//! * [`update`]: the update notice, at most one question to GitHub a day.
//!
//! The commands themselves (`src/main.rs`, `src/commands.rs`, `src/describe.rs`) belong to the binary.
#![warn(missing_docs)]
// `output` is the one place that writes there.
#![warn(clippy::print_stdout, clippy::print_stderr)]

pub mod admin;
pub mod output;
pub mod session;
pub mod update;
