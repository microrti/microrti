//! One connection of a federate to the RTI: a Federate Protocol session or an embedded link.
//!
//! A connection follows the federate lifetime of 4.1.1: not connected, connected (after the Connect
//! service), joined (after Join Federation Execution).

use std::collections::VecDeque;

use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{CallbackRequest, Credentials, RtiConfiguration};

use crate::auth;
use crate::handles::FederateHandle;
use crate::mom::{CallbackReport, Origin};

/// Identifies a connection of an [`Rti`](crate::Rti). Identifiers start at 1 and are never reused.
pub type ConnId = u64;

/// The federation execution a connection is joined to and its federate handle there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Membership {
    /// Name of the federation execution (the key of the federation directory).
    pub(crate) federation: String,
    /// Handle of the joined federate in that federation execution.
    pub(crate) federate: FederateHandle,
}

/// State of one connection.
#[derive(Debug)]
pub(crate) struct Connection {
    connected: bool,
    credentials: Credentials,
    /// What MOM tells about the federate behind the connection (clause 11).
    origin: Origin,
    membership: Option<Membership>,
    outbox: Vec<CallbackRequest>,
    /// The host tells the outcome of the callbacks of this connection (`Rti::callback_response`).
    expects_answers: bool,
    /// Callbacks taken from the outbox so far: the position of the next one.
    taken: u64,
    /// MOM (11.5): the service reports that wait for the outcome of a callback still in the outbox,
    /// with the index of the callback there, ascending.
    outbox_reports: Vec<(usize, CallbackReport)>,
    /// The same for the callbacks that were taken, with the position of the callback, ascending.
    awaited_reports: VecDeque<(u64, CallbackReport)>,
}

// `join` is the frame for Join Federation Execution, which is not implemented yet.
#[allow(dead_code)]
impl Connection {
    /// A new connection in the Not Connected state, of a federate that executes on `host` (empty when
    /// that is not known).
    pub(crate) fn new(host: String) -> Self {
        Self {
            connected: false,
            credentials: auth::no_credentials(),
            origin: Origin { host, ..Origin::default() },
            membership: None,
            outbox: Vec::new(),
            expects_answers: false,
            taken: 0,
            outbox_reports: Vec::new(),
            awaited_reports: VecDeque::new(),
        }
    }

    /// Will the host tell the outcome of the callbacks of this connection?
    pub(crate) fn expects_answers(&self) -> bool {
        self.expects_answers
    }

    /// The host will tell the outcome of every callback of this connection.
    pub(crate) fn expect_answers(&mut self) {
        self.expects_answers = true;
    }

    /// True once the Connect service has completed (and until Disconnect or a lost connection).
    pub(crate) fn is_connected(&self) -> bool {
        self.connected
    }

    /// The credentials given to the Connect service; `HLAnoCredentials` when there were none (12.5).
    pub(crate) fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// What MOM tells about the federate behind the connection.
    pub(crate) fn origin(&self) -> &Origin {
        &self.origin
    }

    /// Keeps the configuration supplied to the Connect service (4.2) for the service report log.
    pub(crate) fn set_configuration(&mut self, configuration: Option<RtiConfiguration>) {
        self.origin.configuration = configuration;
    }

    /// The federation execution the connection is joined to, if any.
    pub(crate) fn membership(&self) -> Option<&Membership> {
        self.membership.as_ref()
    }

    /// Enters the Connected state and keeps the credentials for the later authorization checks. What is
    /// left in the outbox from before (the Connection Lost notification of the previous connection) is
    /// dropped: delivered now, it would wrongly end the new connection on the federate side.
    pub(crate) fn connect(&mut self, credentials: Credentials) {
        self.connected = true;
        self.credentials = credentials;
        self.outbox.clear();
        self.forget_reports();
    }

    /// Enters the Not Connected state: forgets the credentials and drops the callbacks not yet taken.
    pub(crate) fn disconnect(&mut self) {
        self.connected = false;
        self.credentials = auth::no_credentials();
        self.origin.configuration = None;
        self.membership = None;
        self.outbox.clear();
        self.forget_reports();
    }

    /// Enters the Joined state.
    pub(crate) fn join(&mut self, membership: Membership) {
        self.membership = Some(membership);
    }

    /// Leaves the Joined state and returns what the connection was joined to. The service reports that
    /// wait for the outcome of a callback are about a joined federate (11.5) and are dropped.
    pub(crate) fn leave(&mut self) -> Option<Membership> {
        self.forget_reports();
        self.membership.take()
    }

    fn forget_reports(&mut self) {
        self.outbox_reports.clear();
        self.awaited_reports.clear();
    }

    /// Appends a callback to the outbox.
    pub(crate) fn push(&mut self, callback: Callback) {
        self.outbox.push(CallbackRequest { callback_request: Some(callback) });
    }

    /// Appends a callback whose service report waits for its outcome.
    pub(crate) fn push_reported(&mut self, callback: Callback, report: CallbackReport) {
        self.outbox_reports.push((self.outbox.len(), report));
        self.push(callback);
    }

    /// Takes all queued callbacks in delivery order.
    pub(crate) fn take_outbox(&mut self) -> Vec<CallbackRequest> {
        let first = self.taken;
        self.taken += self.outbox.len() as u64;
        let reports = self.outbox_reports.drain(..).map(|(index, report)| (first + index as u64, report));
        self.awaited_reports.extend(reports);
        std::mem::take(&mut self.outbox)
    }

    /// Does a service report wait for the outcome of a callback that was taken?
    pub(crate) fn awaits_answer(&self) -> bool {
        !self.awaited_reports.is_empty()
    }

    /// The host learned the outcome of the callback taken at `position` (from zero). Returns the
    /// service reports that can be made now, oldest first: those of the older callbacks that will not
    /// be answered any more, each with `false`, then the one of this callback, with `true`.
    pub(crate) fn settle_callback(&mut self, position: u64) -> Vec<(CallbackReport, bool)> {
        let mut settled = Vec::new();
        while let Some((awaited, _)) = self.awaited_reports.front()
            && *awaited <= position
        {
            if let Some((awaited, report)) = self.awaited_reports.pop_front() {
                settled.push((report, awaited == position));
            }
        }
        settled
    }
}
