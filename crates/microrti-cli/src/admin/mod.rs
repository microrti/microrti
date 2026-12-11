//! The client side of the administration API of the MicroRTI server (`[admin]` listener): HTTP with a
//! bearer token, JSON answers in an envelope, coded errors, and streams.
//!
//! The API reads the state of the server without joining any federation, so nothing here can disturb a
//! simulation. Its actions (resign a federate, destroy a federation, close a session, stop the server)
//! have the semantics of the HLA service they stand for.
//!
//! * [`client`]: the connection to the API, the envelope, lists and errors;
//! * [`failure`]: the exit statuses of `microrti-cli` and the errors in the shape of the API;
//! * [`json`]: JSON that keeps the order of keys;
//! * [`stream`]: streams and polled resources, bounded by time, count or signal;
//! * [`text`]: tables, `key: value` blocks and decoded values;
//! * [`token`]: the bearer token, and the one a server on this host left for its user.

pub mod client;
pub mod failure;
pub mod json;
pub mod stream;
pub mod text;
pub mod token;

pub use client::{AdminClient, ClientOptions, Envelope, Query, Reply};
pub use failure::{Exit, Failure};
pub use json::Node;
pub use token::Token;
