//! Handlers of the federate-initiated services: one module per service group, one function per
//! `CallRequest` alternative, named after the request in snake case without the `Request` suffix.
//!
//! `dispatch` runs the common pre-checks (not connected, not an execution member, save / restore in
//! progress) before a handler is called. A handler validates its arguments in the precedence order of the
//! exception list of its clause and leaves no partial effect behind when it returns an error.

pub(crate) mod ddm;
pub(crate) mod declaration;
pub(crate) mod federation;
pub(crate) mod object;
pub(crate) mod ownership;
pub(crate) mod support;
pub(crate) mod time;
