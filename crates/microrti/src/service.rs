//! The engine behind the Federate Protocol: [`RtiService`] implemented on a shared [`Rti`].
//!
//! Every session of the protocol server is one connection of the engine. A call locks the engine, runs
//! the service and takes the callbacks it produced for any connection; the lock is released before the
//! callbacks are handed to the sessions (see [`crate::outbox`]).
//!
//! The service also keeps the books the server reports and logs: which sessions are connected, which are
//! joined to which federation execution, which federation executions exist. It learns this from the
//! requests, responses and callbacks that pass through, looking only at the alternatives of the few
//! services concerned. The engine is asked two things only: after a join, the name of the federate, which
//! the RTI chooses when the federate gives none (4.11); after Request Federation Restore, why the restore
//! failed, which no callback tells (4.28, 4.32).
//!
//! The FOM modules and MIMs a Create or Join Federation Execution names by URL are read by the
//! [`FomUrlReader`], never by the engine nor by a thread of the server: the session awaits them without a
//! thread ([`CallOutcome::Pending`]), the engine lock is free meanwhile, and the limits of the reader
//! (calls reading at once, URLs and bytes per call, one time limit per call) bound what federates can
//! make the RTI do. A federate that sends its modules by content never waits for a download.
//!
//! With the administration API on, what happens is also recorded in its event log ([`EventLog`]), outside
//! every lock, and every engine call, tick and session end counts in the revision the API reports.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use microrti_engine::{AdminError, ConnId, Rti, meta};
use microrti_fedpro::{
    CallOutcome, CallbackSender, CloseReason, PendingResponse, RtiService, ServerHandle, SessionId,
};
use microrti_fom::{FomUrlContents, FomUrlRead, FomUrlReader, mask_credentials};
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::callback_response::CallbackResponse as CallbackOutcome;
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse, ExceptionData};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::admin::{EventDraft, EventKind, EventLog, FederateRef, Hint, Joined, Taps, exception_hint};
use crate::host_names::{FederateHostNames, HostResolver};
use crate::outbox::Outbox;
use crate::session_ids::{PublicSession, SessionIds};
use crate::text::{clipped, clipped_name};

/// What a request means for the books, extracted before the engine consumes the request.
enum Observed {
    Connect,
    Disconnect,
    Create(Creation),
    Destroy(String),
    /// `federate` is the name in the request, empty when there is none, until the engine tells; `handle`
    /// and `join_milliseconds` are known once it has succeeded.
    Join {
        federation: String,
        federate: String,
        federate_type: String,
        handle: Option<u32>,
        join_milliseconds: Option<u64>,
    },
    /// The resign action of the request, in the snake case of the API.
    Resign(Option<&'static str>),
    /// Request Federation Save (4.19).
    Save(String),
    /// Request Federation Restore (4.27); `error` is why it failed, once the engine has told.
    Restore {
        label: String,
        error: Option<String>,
    },
    /// A request to advance the logical time (8.8 to 8.12).
    Advance,
    Other,
}

/// A Create Federation Execution, as the event log tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Creation {
    federation: String,
    /// The time representation named, or the default `HLAfloat64Time`.
    time_representation: String,
    /// The designators of the FOM modules (and of the MIM), credentials of URLs masked.
    modules: Vec<String>,
}

/// The designators of FOM modules: the URL (credentials masked) or the file name; a module sent as a Zip
/// archive has none.
fn designators(modules: &[microrti_proto::FomModule]) -> Vec<String> {
    use microrti_proto::fom_module::FomModule as Form;
    modules
        .iter()
        .map(|module| match &module.fom_module {
            Some(Form::Url(url)) => mask_credentials(url).into_owned(),
            Some(Form::File(file)) => file.name.clone(),
            Some(Form::CompressedModule(_)) => "(compressed module)".to_owned(),
            None => "(empty)".to_owned(),
        })
        .collect()
}

fn creation(
    federation: &str,
    modules: &[microrti_proto::FomModule],
    mim: Option<&microrti_proto::FomModule>,
    time: Option<&str>,
) -> Observed {
    let mut designators = designators(modules);
    if let Some(mim) = mim {
        designators.extend(
            self::designators(std::slice::from_ref(mim)).into_iter().map(|mim| format!("{mim} (MIM)")),
        );
    }
    Observed::Create(Creation {
        federation: federation.to_owned(),
        time_representation: time.filter(|name| !name.is_empty()).unwrap_or("HLAfloat64Time").to_owned(),
        modules: designators,
    })
}

/// The federation execution a call names, for the events of a failure and the readings of FOM modules.
fn named_federation(observed: &Observed) -> Option<String> {
    match observed {
        Observed::Create(creation) => Some(creation.federation.clone()),
        Observed::Destroy(federation) | Observed::Join { federation, .. } => Some(federation.clone()),
        _ => None,
    }
}

/// A Create or Join Federation Execution reading its FOM modules named by URL.
#[derive(Clone, Debug)]
pub(crate) struct ReadingBook {
    pub(crate) service: &'static str,
    pub(crate) federation: Option<String>,
    pub(crate) urls: Vec<String>,
    pub(crate) started: Instant,
}

/// The resign action of the API (snake case) for the value of the request.
fn resign_action(value: i32) -> Option<&'static str> {
    use microrti_proto::ResignAction as A;
    Some(match A::try_from(value).ok()? {
        A::UnconditionallyDivestAttributes => "unconditionally_divest_attributes",
        A::DeleteObjects => "delete_objects",
        A::CancelPendingOwnershipAcquisitions => "cancel_pending_ownership_acquisitions",
        A::DeleteObjectsThenDivest => "delete_objects_then_divest",
        A::CancelThenDeleteThenDivest => "cancel_then_delete_then_divest",
        A::NoAction => "no_action",
    })
}

/// The federate handle a successful Join Federation Execution answered: the engine encodes it on four
/// bytes, big-endian (see docs/ARCHITECTURE.md, "Handles on the wire").
fn joined_handle(response: &CallResponse) -> Option<u32> {
    let result = match &response.call_response {
        Some(Response::JoinFederationExecutionResponse(r)) => r.result.as_ref(),
        Some(Response::JoinFederationExecutionWithNameResponse(r)) => r.result.as_ref(),
        Some(Response::JoinFederationExecutionWithModulesResponse(r)) => r.result.as_ref(),
        Some(Response::JoinFederationExecutionWithNameAndModulesResponse(r)) => r.result.as_ref(),
        _ => None,
    }?;
    federate_handle(result.federate_handle.as_ref())
}

fn federate_handle(handle: Option<&microrti_proto::FederateHandle>) -> Option<u32> {
    Some(u32::from_be_bytes(handle?.data.as_ref().try_into().ok()?))
}

fn observe(request: &Request) -> Observed {
    fn set(modules: &Option<microrti_proto::FomModuleSet>) -> &[microrti_proto::FomModule] {
        modules.as_ref().map_or(&[], |set| set.fom_module.as_slice())
    }
    let join = |federation: &str, federate: &str, federate_type: &str| Observed::Join {
        federation: federation.to_owned(),
        federate: federate.to_owned(),
        federate_type: federate_type.to_owned(),
        handle: None,
        join_milliseconds: None,
    };
    match request {
        Request::ConnectRequest(_)
        | Request::ConnectWithCredentialsRequest(_)
        | Request::ConnectWithConfigurationRequest(_)
        | Request::ConnectWithConfigurationAndCredentialsRequest(_) => Observed::Connect,
        Request::DisconnectRequest(_) => Observed::Disconnect,
        Request::CreateFederationExecutionRequest(r) => {
            creation(&r.federation_name, r.fom_module.as_slice(), None, None)
        }
        Request::CreateFederationExecutionWithTimeRequest(r) => creation(
            &r.federation_name,
            r.fom_module.as_slice(),
            None,
            Some(&r.logical_time_implementation_name),
        ),
        Request::CreateFederationExecutionWithModulesRequest(r) => {
            creation(&r.federation_name, set(&r.fom_modules), None, None)
        }
        Request::CreateFederationExecutionWithModulesAndTimeRequest(r) => {
            creation(&r.federation_name, set(&r.fom_modules), None, Some(&r.logical_time_implementation_name))
        }
        Request::CreateFederationExecutionWithMimRequest(r) => {
            creation(&r.federation_name, set(&r.fom_modules), r.mim_module.as_ref(), None)
        }
        Request::CreateFederationExecutionWithMimAndTimeRequest(r) => creation(
            &r.federation_name,
            set(&r.fom_modules),
            r.mim_module.as_ref(),
            Some(&r.logical_time_implementation_name),
        ),
        Request::DestroyFederationExecutionRequest(r) => Observed::Destroy(r.federation_name.clone()),
        Request::JoinFederationExecutionRequest(r) => join(&r.federation_name, "", &r.federate_type),
        Request::JoinFederationExecutionWithModulesRequest(r) => {
            join(&r.federation_name, "", &r.federate_type)
        }
        Request::JoinFederationExecutionWithNameRequest(r) => {
            join(&r.federation_name, &r.federate_name, &r.federate_type)
        }
        Request::JoinFederationExecutionWithNameAndModulesRequest(r) => {
            join(&r.federation_name, &r.federate_name, &r.federate_type)
        }
        Request::ResignFederationExecutionRequest(r) => Observed::Resign(resign_action(r.resign_action)),
        Request::RequestFederationSaveRequest(r) => Observed::Save(r.label.clone()),
        Request::RequestFederationSaveWithTimeRequest(r) => Observed::Save(r.label.clone()),
        Request::RequestFederationRestoreRequest(r) => {
            Observed::Restore { label: r.label.clone(), error: None }
        }
        Request::TimeAdvanceRequestRequest(_)
        | Request::TimeAdvanceRequestAvailableRequest(_)
        | Request::NextMessageRequestRequest(_)
        | Request::NextMessageRequestAvailableRequest(_)
        | Request::FlushQueueRequestRequest(_) => Observed::Advance,
        _ => Observed::Other,
    }
}

/// A Join Federation Execution as its trace shows it: the modules by their designators, without their
/// content. `None` for another request.
fn join_alone(request: &CallRequest) -> Option<CallRequest> {
    use microrti_proto::fom_module::FomModule as Form;
    let light = |module: &mut microrti_proto::FomModule| match &mut module.fom_module {
        Some(Form::File(file)) => {
            file.name = format!("{} ({} octets)", file.name, file.content.len());
            file.content = Default::default();
        }
        Some(Form::CompressedModule(content)) => {
            let name = format!("(Zip archive, {} octets)", content.len());
            let file = microrti_proto::FileFomModule { name, content: Default::default() };
            module.fom_module = Some(Form::File(file));
        }
        Some(Form::Url(url)) => *url = mask_credentials(url).into_owned(),
        None => {}
    };
    let mut join = match request.call_request.as_ref()? {
        Request::JoinFederationExecutionRequest(_)
        | Request::JoinFederationExecutionWithNameRequest(_)
        | Request::JoinFederationExecutionWithModulesRequest(_)
        | Request::JoinFederationExecutionWithNameAndModulesRequest(_) => request.clone(),
        _ => return None,
    };
    let modules = match &mut join.call_request {
        Some(Request::JoinFederationExecutionWithModulesRequest(r)) => r.additional_fom_modules.as_mut(),
        Some(Request::JoinFederationExecutionWithNameAndModulesRequest(r)) => {
            r.additional_fom_modules.as_mut()
        }
        _ => None,
    };
    modules.into_iter().flat_map(|set| &mut set.fom_module).for_each(light);
    Some(join)
}

/// Something worth a line in the log, and an event of the event log of the administration API; emitted once
/// the locks are released.
#[derive(Debug, PartialEq, Eq)]
enum Event {
    Connected,
    Disconnected,
    ConnectionLost,
    FederationCreated(Creation),
    FederationDestroyed(String),
    Joined(Membership),
    Resigned {
        member: Membership,
        by_rti: bool,
        /// Resigned by the administrator through the administration API.
        by_admin: bool,
        /// The resign action the federate (or the administrator) asked for; `None` when the RTI resigned it.
        action: Option<&'static str>,
    },
    /// `cause`: why, when the RTI knows.
    FederateLost {
        member: Membership,
        cause: Option<String>,
    },
    /// The restore a federate requested was refused or could not be carried out.
    RestoreFailed {
        member: Membership,
        label: String,
        reason: String,
    },
    /// The events below go to the event log only: the log has its own lines for them, or none.
    SessionOpened {
        /// `tcp`, `tls`, `ws` or `wss`, as the session layer tells it.
        transport: Option<&'static str>,
    },
    SessionClosed {
        reason: String,
        lost: bool,
        /// The federate that was joined on it.
        member: Option<Membership>,
    },
    /// Connect refused by the authorization service (4.1.7).
    ConnectRefused {
        exception: String,
        details: String,
    },
    ServiceException {
        member: Option<Membership>,
        /// The federation execution the call is about, when it names one.
        federation: Option<String>,
        /// The method of the Java API.
        service: &'static str,
        exception: String,
        details: String,
        /// The same failure of the same session since the last event about it, this one included.
        count: u64,
    },
    FomUrlRead {
        service: &'static str,
        urls: Vec<String>,
    },
    FomUrlFailed {
        federation: Option<String>,
        urls: Vec<String>,
        error: String,
    },
    SaveRequested {
        member: Membership,
        label: String,
    },
    RestoreRequested {
        member: Membership,
        label: String,
    },
    SyncPointRegistered {
        member: Membership,
        label: String,
    },
    /// Every federate has reached a synchronization point.
    Synchronized {
        federation: String,
        label: String,
        unsuccessful: Vec<u32>,
    },
    /// How a federation save or a federation restore ended, for the federation execution as a whole.
    Ended {
        federation: String,
        operation: Operation,
        label: String,
        /// Why it failed; `None` when it succeeded.
        failure: Option<String>,
    },
}

/// What [`Event::Ended`] ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Save,
    Restore,
}

impl Operation {
    const fn name(self) -> &'static str {
        match self {
            Operation::Save => "save",
            Operation::Restore => "restore",
        }
    }
}

impl Event {
    fn log(&self, session: PublicSession) {
        match self {
            Event::Connected => info!(%session, "federate connected"),
            Event::Disconnected => info!(%session, "federate disconnected"),
            Event::ConnectionLost => info!(%session, "the RTI ended the connection of the federate"),
            Event::FederationCreated(Creation { federation, .. }) => {
                info!(%session, %federation, "federation execution created");
            }
            Event::FederationDestroyed(federation) => {
                info!(%session, %federation, "federation execution destroyed");
            }
            Event::Joined(Membership { federation, federate, federate_type, .. }) => {
                info!(%session, %federation, %federate, %federate_type, "federate joined");
            }
            Event::Resigned {
                member: Membership { federation, federate, federate_type, .. },
                by_rti: false,
                ..
            } => {
                info!(%session, %federation, %federate, %federate_type, "federate resigned");
            }
            Event::Resigned {
                member: Membership { federation, federate, federate_type, .. },
                by_rti: true,
                ..
            } => {
                info!(%session, %federation, %federate, %federate_type, "federate resigned by the RTI");
            }
            Event::FederateLost {
                member: Membership { federation, federate, federate_type, .. }, ..
            } => {
                warn!(%session, %federation, %federate, %federate_type, "federate lost");
            }
            Event::RestoreFailed { member: Membership { federation, federate, .. }, label, reason } => {
                warn!(%session, %federation, %federate, %label, %reason, "federation restore failed");
            }
            Event::Ended { federation, operation, label, failure: None } => {
                info!(%federation, %label, "federation {} completed", operation.name());
            }
            Event::Ended { federation, operation, label, failure: Some(reason) } => {
                warn!(%federation, %label, %reason, "federation {} failed", operation.name());
            }
            Event::SessionOpened { .. }
            | Event::SessionClosed { .. }
            | Event::ConnectRefused { .. }
            | Event::ServiceException { .. }
            | Event::FomUrlRead { .. }
            | Event::FomUrlFailed { .. }
            | Event::SaveRequested { .. }
            | Event::SyncPointRegistered { .. }
            | Event::Synchronized { .. }
            | Event::RestoreRequested { .. } => {}
        }
    }

    /// The event of the event log, `None` for what the contract does not list (Connect and Disconnect).
    fn draft(&self, origin: &Origin, session: PublicSession) -> Option<EventDraft> {
        let mut draft = match self {
            Event::Connected | Event::Disconnected | Event::ConnectionLost => return None,
            Event::SessionOpened { transport } => {
                EventDraft::new(EventKind::SessionOpened, format!("session {session} opened"))
                    .detail("transport", *transport)
                    .detail("peer", origin.peer.map(|peer| peer.to_string()))
            }
            Event::SessionClosed { reason, lost, member } => {
                let mut draft = if *lost {
                    EventDraft::new(EventKind::SessionLost, format!("session {session} lost: {reason}"))
                        .detail("cause", reason.clone())
                } else {
                    EventDraft::new(EventKind::SessionClosed, format!("session {session} closed: {reason}"))
                        .detail("reason", reason.clone())
                };
                if let Some(member) = member {
                    draft = draft.member(member);
                }
                draft
            }
            Event::ConnectRefused { exception, details } => EventDraft::new(
                EventKind::ConnectRefused,
                format!("Connect refused by the authorization service: {exception}"),
            )
            .detail("reason", format!("{exception}: {details}"))
            .hinted(exception_hint(exception)),
            Event::FederationCreated(Creation { federation, time_representation, modules }) => {
                let mut draft = EventDraft::new(
                    EventKind::FederationCreated,
                    format!("federation execution {federation} created"),
                )
                .detail("time_representation", time_representation.clone())
                .detail("modules", modules.clone());
                draft.federation = Some(federation.clone());
                draft
            }
            Event::FederationDestroyed(federation) => {
                let mut draft = EventDraft::new(
                    EventKind::FederationDestroyed,
                    format!("federation execution {federation} destroyed"),
                );
                draft.federation = Some(federation.clone());
                draft
            }
            Event::Joined(member) => EventDraft::new(
                EventKind::FederateJoined,
                format!(
                    "federate {} (type {}) joined {}",
                    member.federate, member.federate_type, member.federation
                ),
            )
            .detail("federate_type", member.federate_type.clone())
            .detail("join_milliseconds", member.join_milliseconds)
            .member(member),
            Event::Resigned { member, by_rti, by_admin, action } => EventDraft::new(
                EventKind::FederateResigned,
                format!("federate {} resigned from {}", member.federate, member.federation),
            )
            .detail("resign_action", *action)
            .detail("by_rti", *by_rti)
            .detail("by_admin", *by_admin)
            .member(member),
            Event::FederateLost { member, cause } => EventDraft::new(
                EventKind::FederateLost,
                format!("federate {} of {} lost", member.federate, member.federation),
            )
            .detail("cause", cause.clone())
            .member(member),
            Event::RestoreFailed { member, label, reason } => EventDraft::new(
                EventKind::RestoreFailed,
                format!("federation restore {label} of {} failed: {reason}", member.federation),
            )
            .detail("label", label.clone())
            .detail("reason", reason.clone())
            .member(member),
            Event::ServiceException { member, federation, service, exception, details, count } => {
                let service = api_service_name(service);
                let mut draft = EventDraft::new(
                    EventKind::ServiceException,
                    format!("{service} raised {exception}: {details}"),
                )
                .detail("service", service.clone())
                .detail("exception", exception.clone())
                .detail("message", details.clone())
                .detail("count", *count)
                .hinted(exception_hint(exception));
                if let Some(member) = member {
                    draft = draft.member(member);
                }
                if draft.federation.is_none() {
                    draft.federation.clone_from(federation);
                }
                draft
            }
            Event::FomUrlRead { service, urls } => EventDraft::new(
                EventKind::FomUrlRead,
                format!("{service} names {} FOM module(s) by URL; the RTI reads them", urls.len()),
            )
            .detail("urls", urls.clone()),
            Event::FomUrlFailed { federation, urls, error } => {
                let mut draft = EventDraft::new(
                    EventKind::FomUrlFailed,
                    format!("a FOM module named by URL failed: {error}"),
                )
                .detail("url", if urls.len() == 1 { Value::from(urls[0].clone()) } else { Value::Null })
                .detail("urls", urls.clone())
                .detail("error", error.clone());
                draft.federation.clone_from(federation);
                draft.hint = Some(
                    "check that the RTI can read the URL (fom_urls, fom_url_directory, fom_url_timeout), or send the \
                     content of the module"
                        .to_owned(),
                );
                draft
            }
            Event::SaveRequested { member, label } => EventDraft::new(
                EventKind::SaveRequested,
                format!(
                    "federate {} requested the federation save {label} of {}",
                    member.federate, member.federation
                ),
            )
            .detail("label", label.clone())
            .member(member),
            Event::RestoreRequested { member, label } => EventDraft::new(
                EventKind::RestoreRequested,
                format!(
                    "federate {} requested the federation restore {label} of {}",
                    member.federate, member.federation
                ),
            )
            .detail("label", label.clone())
            .member(member),
            Event::SyncPointRegistered { member, label } => EventDraft::new(
                EventKind::SyncPointRegistered,
                format!(
                    "federate {} registered the synchronization point {label} of {}",
                    member.federate, member.federation
                ),
            )
            .detail("label", label.clone())
            .member(member),
            Event::Synchronized { federation, label, unsuccessful } => {
                let mut draft = EventDraft::new(
                    EventKind::SyncPointSynchronized,
                    format!("federation execution {federation} synchronized at {label}"),
                )
                .detail("label", label.clone())
                .detail("unsuccessful", unsuccessful.clone());
                // As for the end of a save: it is about no federate in particular.
                draft.federation = Some(federation.clone());
                return Some(draft);
            }
            Event::Ended { federation, operation, label, failure } => {
                let (kind, outcome) = match (operation, failure) {
                    (Operation::Save, None) => (EventKind::SaveCompleted, "completed".to_owned()),
                    (Operation::Restore, None) => (EventKind::RestoreCompleted, "completed".to_owned()),
                    (Operation::Save, Some(reason)) => (EventKind::SaveFailed, format!("failed: {reason}")),
                    (Operation::Restore, Some(reason)) => {
                        (EventKind::RestoreFailed, format!("failed: {reason}"))
                    }
                };
                let name = operation.name();
                let mut draft =
                    EventDraft::new(kind, format!("federation {name} {label} of {federation} {outcome}"))
                        .detail("label", label.clone())
                        .detail("reason", failure.clone());
                // It is about every federate of the federation execution, not about the first one told.
                draft.federation = Some(federation.clone());
                return Some(draft);
            }
        };
        draft.session = Some(session.to_string());
        draft.host = origin.peer.map(|peer| peer.ip().to_string());
        Some(draft)
    }
}

/// The name of a service in the API: its method in the Java API with a capital, `JoinFederationExecution`,
/// the same for all its overloads.
pub(crate) fn api_service_name(method: &str) -> String {
    let mut characters = method.chars();
    characters
        .next()
        .map_or_else(String::new, |first| first.to_ascii_uppercase().to_string() + characters.as_str())
}

trait DraftExt {
    fn member(self, member: &Membership) -> Self;
    fn hinted(self, hint: Option<Hint>) -> Self;
}

impl DraftExt for EventDraft {
    fn member(mut self, member: &Membership) -> Self {
        self.federation = Some(member.federation.clone());
        self.federate = Some(FederateRef { handle: member.handle, name: member.federate.clone() });
        self
    }

    fn hinted(mut self, hint: Option<Hint>) -> Self {
        self.hint = hint.map(|hint| hint.text.to_owned());
        self.command = hint.and_then(|hint| hint.command).map(str::to_owned);
        self
    }
}

/// Where an event comes from: the session, and the address its federate connected from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Origin {
    session: SessionId,
    /// The engine connection of the session, while it is known.
    conn: Option<ConnId>,
    peer: Option<std::net::SocketAddr>,
}

/// The events of one entry point, noted under the locks and emitted after.
type Noted = Vec<(Origin, Event)>;

/// A joined federate, as the log names it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Membership {
    federation: String,
    /// The federate name, the one the RTI chose when the federate gave none.
    federate: String,
    federate_type: String,
    /// The federate handle the join answered, or the one a federation restore gave since (4.30).
    handle: Option<u32>,
    /// How long the Join Federation Execution took, reading of FOM modules named by URL included.
    join_milliseconds: Option<u64>,
    /// The number of the membership among all those the server saw begin: what the server keeps about a
    /// federate beyond these books is kept under it, since the handle changes with a restore.
    join: u64,
}

struct SessionEntry {
    conn: ConnId,
    /// The id the server shows for the session ([`crate::session_ids`]).
    public: PublicSession,
    callbacks: CallbackSender,
    /// The Connect service has succeeded and Disconnect has not.
    connected: bool,
    membership: Option<Membership>,
    /// When the federate of the membership joined.
    joined_at: Option<SystemTime>,
    /// Time Advance Grant callbacks sent to the federate of the membership.
    grants: u64,
    /// Since when that federate is in the Time Granted or Time Advancing state it is in: its last grant or
    /// its last request, its join before.
    state_since: Option<SystemTime>,
    /// The last exceptions raised to the calls of the federate of the membership, oldest first, and how
    /// many in all.
    exceptions: VecDeque<ExceptionRecord>,
    exception_count: u64,
}

/// Exceptions kept per federate.
const EXCEPTIONS_KEPT: usize = 100;

/// One exception raised to a call of a joined federate.
#[derive(Clone, Debug)]
pub(crate) struct ExceptionRecord {
    pub(crate) time: SystemTime,
    pub(crate) service: String,
    pub(crate) exception: String,
    pub(crate) message: String,
}

impl SessionEntry {
    fn new(conn: ConnId, public: PublicSession, callbacks: CallbackSender) -> SessionEntry {
        SessionEntry {
            conn,
            public,
            callbacks,
            connected: false,
            membership: None,
            joined_at: None,
            grants: 0,
            state_since: None,
            exceptions: VecDeque::new(),
            exception_count: 0,
        }
    }

    fn note_exception(&mut self, service: String, exception: &str, message: &str) {
        if self.exceptions.len() == EXCEPTIONS_KEPT {
            self.exceptions.pop_front();
        }
        self.exceptions.push_back(ExceptionRecord {
            time: SystemTime::now(),
            service,
            exception: exception.to_owned(),
            message: clipped(message),
        });
        self.exception_count += 1;
    }
}

/// Lost federates kept per federation execution.
const LOST_FEDERATES: usize = 1000;

/// What the server keeps about a federation execution, beyond the engine.
#[derive(Clone, Debug)]
pub(crate) struct FederationBook {
    pub(crate) created_at: SystemTime,
    /// The session and the address of the federate that created it.
    pub(crate) created_by: Option<(PublicSession, Option<IpAddr>)>,
    /// The federates lost, oldest first, at most [`LOST_FEDERATES`].
    pub(crate) lost: VecDeque<LostFederate>,
    /// The federation save under way, from its request to its end.
    pub(crate) saving: Option<UnderWay>,
    /// The federation restore under way.
    pub(crate) restoring: Option<UnderWay>,
    /// The labels of the synchronization points that are registered and not synchronized yet.
    sync_points: BTreeSet<String>,
}

/// A federation save or restore under way.
#[derive(Clone, Debug)]
pub(crate) struct UnderWay {
    pub(crate) label: String,
    /// When it was requested.
    pub(crate) since: SystemTime,
}

impl UnderWay {
    fn now(label: &str) -> UnderWay {
        UnderWay { label: label.to_owned(), since: SystemTime::now() }
    }
}

impl FederationBook {
    /// The end of a federation save or restore; `None` when none is under way. Every federate is told
    /// (4.23, 4.32): the first one told ends it.
    fn end(&mut self, federation: &str, operation: Operation, failure: Option<String>) -> Option<Event> {
        let under_way = match operation {
            Operation::Save => &mut self.saving,
            Operation::Restore => &mut self.restoring,
        };
        let label = under_way.take()?.label;
        Some(Event::Ended { federation: federation.to_owned(), operation, label, failure })
    }
}

/// A federate lost (4.1.6), as the server saw it go.
#[derive(Clone, Debug)]
pub(crate) struct LostFederate {
    pub(crate) handle: Option<u32>,
    pub(crate) name: String,
    pub(crate) federate_type: String,
    pub(crate) host: Option<IpAddr>,
    pub(crate) lost_at: SystemTime,
    pub(crate) cause: Option<String>,
}

/// A session as the server books it.
#[derive(Clone, Debug)]
pub(crate) struct SessionBook {
    pub(crate) session: SessionId,
    pub(crate) public: PublicSession,
    pub(crate) conn: ConnId,
    pub(crate) peer: Option<SocketAddr>,
    pub(crate) connected: bool,
    /// The federation, handle and name of the federate joined on the session.
    pub(crate) federate: Option<(String, Option<u32>, String)>,
    /// The number of the membership of that federate, which stays the same when a restore gives it another
    /// handle.
    pub(crate) join: u64,
    pub(crate) joined_at: Option<SystemTime>,
    pub(crate) grants: u64,
    /// Since when the federate is in the time advance state it is in.
    pub(crate) state_since: Option<SystemTime>,
}

/// A read-only view of the books of the server, taken under its lock ([`EngineService::read`]).
pub(crate) struct Books<'a> {
    registry: &'a Registry,
}

impl Books<'_> {
    pub(crate) fn federation(&self, name: &str) -> Option<FederationBook> {
        self.registry.federation_books.get(name).cloned()
    }

    fn book(&self, session: SessionId, entry: &SessionEntry) -> SessionBook {
        SessionBook {
            session,
            public: entry.public,
            conn: entry.conn,
            peer: entry.callbacks.peer_addr(),
            connected: entry.connected,
            federate: entry
                .membership
                .as_ref()
                .map(|member| (member.federation.clone(), member.handle, member.federate.clone())),
            join: entry.membership.as_ref().map_or(0, |member| member.join),
            joined_at: entry.joined_at,
            grants: entry.grants,
            state_since: entry.state_since,
        }
    }

    /// Every session, in the order of their public ids.
    pub(crate) fn sessions(&self) -> Vec<SessionBook> {
        let registry = self.registry;
        registry
            .by_public
            .values()
            .filter_map(|session| Some(self.book(*session, registry.sessions.get(session)?)))
            .collect()
    }

    /// The session of an engine connection.
    pub(crate) fn of_conn(&self, conn: ConnId) -> Option<SessionBook> {
        let session = self.registry.by_conn.get(&conn)?;
        Some(self.book(*session, self.registry.sessions.get(session)?))
    }

    /// The session with this public id.
    pub(crate) fn of_public(&self, public: PublicSession) -> Option<SessionBook> {
        let session = self.registry.by_public.get(&public)?;
        Some(self.book(*session, self.registry.sessions.get(session)?))
    }

    /// The last exceptions of a joined federate, newest first, and how many it got in all.
    pub(crate) fn exceptions(&self, federation: &str, handle: u32) -> Option<(Vec<ExceptionRecord>, u64)> {
        self.registry.sessions.values().find_map(|entry| {
            let member = entry.membership.as_ref()?;
            (member.federation == federation && member.handle == Some(handle))
                .then(|| (entry.exceptions.iter().rev().cloned().collect(), entry.exception_count))
        })
    }

    /// The calls reading FOM modules named by URL, with the public id of their session.
    pub(crate) fn readings(&self) -> Vec<(PublicSession, ReadingBook)> {
        self.registry
            .reading
            .iter()
            .filter_map(|(session, book)| Some((self.registry.sessions.get(session)?.public, book.clone())))
            .collect()
    }

    /// The sessions of the federates joined to a federation execution, by the handles of these.
    pub(crate) fn of_federation(&self, federation: &str) -> BTreeMap<u32, SessionBook> {
        self.registry
            .sessions
            .iter()
            .filter_map(|(session, entry)| {
                let member = entry.membership.as_ref().filter(|member| member.federation == federation)?;
                Some((member.handle?, self.book(*session, entry)))
            })
            .collect()
    }

    /// The numbers of the server.
    pub(crate) fn status(&self) -> StatusSnapshot {
        status_of(self.registry)
    }

    /// The session of a joined federate.
    pub(crate) fn of_federate(&self, federation: &str, handle: u32) -> Option<SessionBook> {
        self.registry.sessions.iter().find_map(|(session, entry)| {
            let member = entry.membership.as_ref()?;
            (member.federation == federation && member.handle == Some(handle))
                .then(|| self.book(*session, entry))
        })
    }
}

#[derive(Default)]
struct Registry {
    sessions: BTreeMap<SessionId, SessionEntry>,
    by_conn: BTreeMap<ConnId, SessionId>,
    by_public: BTreeMap<PublicSession, SessionId>,
    federations: BTreeSet<String>,
    federation_books: BTreeMap<String, FederationBook>,
    /// The connections whose federate the administrator is resigning, with the resign action.
    admin_resigns: BTreeMap<ConnId, &'static str>,
    /// The calls reading FOM modules named by URL, by session.
    reading: BTreeMap<SessionId, ReadingBook>,
    /// Connections for which the engine waits for the outcome of a callback (MOM service reports).
    awaited: BTreeSet<ConnId>,
    sessions_opened: u64,
    sessions_lost: u64,
    calls: u64,
    callbacks: u64,
    /// The memberships that began ([`Membership::join`]).
    joins: u64,
}

impl Registry {
    /// Where the events of a session come from.
    fn origin(&self, session: SessionId) -> Origin {
        let entry = self.sessions.get(&session);
        Origin {
            session,
            conn: entry.map(|entry| entry.conn),
            peer: entry.and_then(|entry| entry.callbacks.peer_addr()),
        }
    }

    /// Books the effect of a service that succeeded.
    fn apply(&mut self, session: SessionId, observed: Observed, events: &mut Noted) {
        let origin = self.origin(session);
        let mut note = |event| events.push((origin, event));
        match observed {
            Observed::Other => {}
            Observed::Create(creation) => {
                self.federations.insert(creation.federation.clone());
                let created_by = self
                    .sessions
                    .get(&session)
                    .map(|entry| (entry.public, origin.peer.map(|peer| peer.ip())));
                let book = FederationBook {
                    created_at: SystemTime::now(),
                    created_by,
                    lost: VecDeque::new(),
                    saving: None,
                    restoring: None,
                    sync_points: BTreeSet::new(),
                };
                self.federation_books.insert(creation.federation.clone(), book);
                note(Event::FederationCreated(creation));
            }
            Observed::Destroy(federation) => {
                self.federations.remove(&federation);
                self.federation_books.remove(&federation);
                note(Event::FederationDestroyed(federation));
            }
            Observed::Connect
            | Observed::Disconnect
            | Observed::Join { .. }
            | Observed::Resign(_)
            | Observed::Save(_)
            | Observed::Advance
            | Observed::Restore { .. } => {
                let Some(entry) = self.sessions.get_mut(&session) else { return };
                match observed {
                    Observed::Connect => {
                        entry.connected = true;
                        note(Event::Connected);
                    }
                    Observed::Disconnect => {
                        if let Some(member) = entry.membership.take() {
                            note(Event::Resigned { member, by_rti: true, by_admin: false, action: None });
                        }
                        if std::mem::take(&mut entry.connected) {
                            note(Event::Disconnected);
                        }
                    }
                    Observed::Join { federation, federate, federate_type, handle, join_milliseconds } => {
                        self.joins += 1;
                        let join = self.joins;
                        let member = Membership {
                            federation,
                            federate,
                            federate_type,
                            handle,
                            join_milliseconds,
                            join,
                        };
                        entry.membership = Some(member.clone());
                        entry.joined_at = Some(SystemTime::now());
                        entry.state_since = entry.joined_at;
                        entry.grants = 0;
                        entry.exceptions.clear();
                        entry.exception_count = 0;
                        note(Event::Joined(member));
                    }
                    Observed::Resign(action) => {
                        if let Some(member) = entry.membership.take() {
                            note(Event::Resigned { member, by_rti: false, by_admin: false, action });
                        }
                    }
                    Observed::Save(label) => {
                        if let Some(member) = entry.membership.clone() {
                            if let Some(book) = self.federation_books.get_mut(&member.federation) {
                                book.saving = Some(UnderWay::now(&label));
                            }
                            note(Event::SaveRequested { member, label });
                        }
                    }
                    Observed::Restore { label, error: Some(reason) } => {
                        if let Some(member) = entry.membership.clone() {
                            note(Event::RestoreFailed { member, label, reason });
                        }
                    }
                    Observed::Restore { label, error: None } => {
                        if let Some(member) = entry.membership.clone() {
                            if let Some(book) = self.federation_books.get_mut(&member.federation) {
                                // It takes the place of a save that no federate was instructed to yet.
                                book.saving = None;
                                book.restoring = Some(UnderWay::now(&label));
                            }
                            note(Event::RestoreRequested { member, label });
                        }
                    }
                    Observed::Advance => entry.state_since = Some(SystemTime::now()),
                    Observed::Create(_) | Observed::Destroy(_) | Observed::Other => {}
                }
            }
        }
    }

    /// Books the callbacks that end a membership or a connection on the initiative of the RTI.
    fn note_callbacks(&mut self, session: SessionId, callbacks: &[CallbackRequest], events: &mut Noted) {
        self.callbacks += callbacks.len() as u64;
        let origin = self.origin(session);
        let mut lost_members = Vec::new();
        self.note_session_callbacks(session, origin, callbacks, events, &mut lost_members);
        for (member, cause) in lost_members {
            self.record_lost(&member, origin.peer, cause);
        }
    }

    /// Keeps a lost federate in the history of its federation execution.
    fn record_lost(&mut self, member: &Membership, peer: Option<SocketAddr>, cause: Option<String>) {
        let Some(book) = self.federation_books.get_mut(&member.federation) else { return };
        if book.lost.len() == LOST_FEDERATES {
            book.lost.pop_front();
        }
        book.lost.push_back(LostFederate {
            handle: member.handle,
            name: clipped_name(&member.federate),
            federate_type: clipped(&member.federate_type),
            host: peer.map(|peer| peer.ip()),
            lost_at: SystemTime::now(),
            cause: cause.as_deref().map(clipped),
        });
    }

    fn note_session_callbacks(
        &mut self,
        session: SessionId,
        origin: Origin,
        callbacks: &[CallbackRequest],
        events: &mut Noted,
        lost_members: &mut Vec<(Membership, Option<String>)>,
    ) {
        let Some(entry) = self.sessions.get_mut(&session) else { return };
        for callback in callbacks {
            match &callback.callback_request {
                Some(Callback::TimeAdvanceGrant(_)) => {
                    entry.grants += 1;
                    entry.state_since = Some(SystemTime::now());
                }
                Some(Callback::FlushQueueGrant(_)) => entry.state_since = Some(SystemTime::now()),
                Some(Callback::FederateResigned(_)) => {
                    if let Some(member) = entry.membership.take() {
                        // Resigned by the administrator, with this action, or by the RTI on its own.
                        let action = self.admin_resigns.remove(&entry.conn);
                        let event =
                            Event::Resigned { member, by_rti: true, by_admin: action.is_some(), action };
                        events.push((origin, event));
                    }
                }
                Some(Callback::InitiateFederateRestore(restore)) => {
                    // The federate is from now on the saved one it takes over (4.30), whatever the end of
                    // the restore: the RTI does not go back on it. This is seen with the engine locked,
                    // in the call that did it.
                    if let Some(member) = &mut entry.membership {
                        member.federate.clone_from(&restore.federate_name);
                        member.handle = federate_handle(restore.post_restore_federate_handle.as_ref());
                    }
                    entry.state_since = Some(SystemTime::now());
                }
                Some(Callback::ConnectionLost(lost)) => {
                    if let Some(member) = entry.membership.take() {
                        let cause = Some(lost.fault_description.clone()).filter(|cause| !cause.is_empty());
                        lost_members.push((member.clone(), cause.clone()));
                        events.push((origin, Event::FederateLost { member, cause }));
                    }
                    if std::mem::take(&mut entry.connected) {
                        events.push((origin, Event::ConnectionLost));
                    }
                }
                Some(Callback::SynchronizationPointRegistrationSucceeded(registered)) => {
                    let label = registered.synchronization_point_label.clone();
                    if let Some(member) = entry.membership.clone()
                        && let Some(book) = self.federation_books.get_mut(&member.federation)
                    {
                        book.sync_points.insert(label.clone());
                        events.push((origin, Event::SyncPointRegistered { member, label }));
                    }
                }
                Some(Callback::FederationSynchronized(synchronized)) => {
                    // Every member is told (4.18): the first one told is the one that counts.
                    let label = &synchronized.synchronization_point_label;
                    if let Some(member) = &entry.membership
                        && let Some(book) = self.federation_books.get_mut(&member.federation)
                        && book.sync_points.remove(label)
                    {
                        let failed = synchronized.failed_to_sync_set.as_ref();
                        let event = Event::Synchronized {
                            federation: member.federation.clone(),
                            label: label.clone(),
                            unsuccessful: failed
                                .into_iter()
                                .flat_map(|set| &set.federate_handle)
                                .filter_map(|handle| federate_handle(Some(handle)))
                                .collect(),
                        };
                        events.push((origin, event));
                    }
                }
                other => {
                    if let Some((operation, failure)) = other.as_ref().and_then(ending)
                        && let Some(member) = &entry.membership
                        && let Some(book) = self.federation_books.get_mut(&member.federation)
                        && let Some(event) = book.end(&member.federation, operation, failure)
                    {
                        events.push((origin, event));
                    }
                }
            }
        }
    }

    /// After federates left: the saves and restores that ended with nobody left to be told, in the
    /// federation executions of those federates.
    fn note_abandoned(&mut self, rti: &Rti, events: &mut Noted) {
        let left: Vec<(Origin, String)> = events
            .iter()
            .filter_map(|(origin, event)| match event {
                Event::Resigned { member, .. } | Event::FederateLost { member, .. } => {
                    Some((*origin, member.federation.clone()))
                }
                _ => None,
            })
            .collect();
        for (origin, federation) in left {
            let Some(book) = self.federation_books.get_mut(&federation) else { continue };
            if book.saving.is_none() && book.restoring.is_none() {
                continue;
            }
            let view = rti.inspect_federation(&federation);
            let saving = view.as_ref().is_some_and(|view| view.save.in_progress.is_some());
            let restoring = view.as_ref().is_some_and(|view| view.restore.in_progress.is_some());
            for (operation, under_way) in [(Operation::Save, saving), (Operation::Restore, restoring)] {
                let reason = || Some("the federates that took part are gone".to_owned());
                if !under_way && let Some(event) = book.end(&federation, operation, reason()) {
                    events.push((origin, event));
                }
            }
        }
    }
}

/// What a callback tells of the end of a federation save (4.23) or of a federation restore (4.32): which
/// of them, and the reason of a failure.
fn ending(callback: &Callback) -> Option<(Operation, Option<String>)> {
    let reason = |name: &str| Some(name.to_ascii_lowercase());
    match callback {
        Callback::FederationSaved(_) => Some((Operation::Save, None)),
        Callback::FederationNotSaved(told) => Some((Operation::Save, reason(told.reason().as_str_name()))),
        Callback::FederationRestored(_) => Some((Operation::Restore, None)),
        Callback::FederationNotRestored(told) => {
            Some((Operation::Restore, reason(told.reason().as_str_name())))
        }
        _ => None,
    }
}

/// The exceptions of a service refused by the authorization service (4.1.7; 4.2.5 a and b).
fn is_authorization_refusal(exception_name: &str) -> bool {
    matches!(exception_name, "Unauthorized" | "InvalidCredentials")
}

fn internal_error(details: &str) -> CallResponse {
    let exception =
        ExceptionData { exception_name: "RTIinternalError".to_owned(), details: details.to_owned() };
    CallResponse { call_response: Some(Response::ExceptionData(exception)) }
}

/// The [`RtiService`] of the server: one engine shared by all sessions.
pub(crate) struct EngineService {
    rti: Arc<Mutex<Rti>>,
    /// Lock order: `rti` first, then `registry`.
    registry: Mutex<Registry>,
    outbox: Outbox<CallbackSender>,
    /// `Registry::awaited` is not empty. Callback responses outnumber the calls by far and the engine
    /// wants very few of them: this spares the others both locks.
    outcomes_awaited: AtomicBool,
    /// Reads the FOM modules and MIMs that federates name by URL, on threads of its own.
    fom_urls: FomUrlReader,
    /// The service itself, for the calls that finish after their thread was given back.
    me: Weak<EngineService>,
    /// Grows with every engine call, tick and session end; changed with both locks held, so that a reader
    /// holding either sees it agree with what it reads.
    revision: AtomicU64,
    /// The event log of the administration API, when it is on.
    events: Option<Arc<EventLog>>,
    /// The key of the public session ids, the only ids the server shows.
    ids: Arc<SessionIds>,
    /// The session layer, for what the events say of a session (its transport).
    sessions: Option<ServerHandle>,
    /// The traces, the traffic and the last values of the administration API, when it is on.
    taps: Option<Arc<Taps>>,
    /// When the last `service_exception` event of each session, service and exception was recorded, and
    /// how many of the same failure were not.
    exception_events: Mutex<BTreeMap<FailureKey, (Instant, u64)>>,
    /// Names the computer of a federate when its session opens (MOM `HLAfederateHost`, Table 19).
    host_names: Mutex<Arc<HostResolver>>,
}

/// A failure, for the throttling of `service_exception` events: the session, the service, the exception.
type FailureKey = (PublicSession, &'static str, String);

/// Why an action of the administrator is not done.
#[derive(Debug)]
pub(crate) enum ActionError {
    /// What it is about has been replaced since the administrator saw it.
    Another,
    /// The engine refuses.
    Refused(AdminError),
}

impl From<AdminError> for ActionError {
    fn from(error: AdminError) -> ActionError {
        ActionError::Refused(error)
    }
}

/// One `service_exception` event per session, service and exception in this time; the others are counted.
const EXCEPTION_EVENT_INTERVAL: Duration = Duration::from_secs(10);

/// Failures tracked for the throttling of `service_exception` events before the old ones are forgotten.
const EXCEPTION_EVENT_KEYS: usize = 10_000;

impl EngineService {
    pub(crate) fn start(
        rti: Rti,
        fom_urls: FomUrlReader,
        events: Option<Arc<EventLog>>,
        ids: Arc<SessionIds>,
        sessions: Option<ServerHandle>,
        taps: Option<Arc<Taps>>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| EngineService {
            rti: Arc::new(Mutex::new(rti)),
            registry: Mutex::new(Registry::default()),
            outbox: Outbox::new(),
            outcomes_awaited: AtomicBool::new(false),
            fom_urls,
            me: me.clone(),
            revision: AtomicU64::new(0),
            events,
            ids,
            sessions,
            taps,
            exception_events: Mutex::new(BTreeMap::new()),
            host_names: Mutex::new(Arc::new(HostResolver::new(FederateHostNames::default()))),
        })
    }

    /// Where the sessions opened from now on take `HLAfederateHost` from.
    pub(crate) fn set_federate_host_names(&self, names: FederateHostNames) {
        *self.host_names.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(HostResolver::new(names));
    }

    /// One more engine call, tick or session end. Called with both locks held.
    fn advance(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// The revision the administration API reports.
    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Reads the engine and the books of the server at one instant, under both locks, with the revision
    /// they belong to. `read` must only copy what it needs: every federate waits meanwhile.
    pub(crate) fn read<T>(&self, read: impl FnOnce(&Rti, &Books<'_>) -> T) -> (T, u64) {
        let rti = self.lock_rti();
        let registry = self.lock_registry();
        let value = read(&rti, &Books { registry: &registry });
        (value, self.revision())
    }

    /// Whether a `service_exception` event is due for this failure, and then how many it stands for; the
    /// event log gets at most one per session, service and exception every ten seconds.
    fn exception_event_due(
        &self,
        session: PublicSession,
        service: &'static str,
        exception: &str,
    ) -> Option<u64> {
        let now = Instant::now();
        let mut throttles = self.exception_events.lock().unwrap_or_else(PoisonError::into_inner);
        if throttles.len() >= EXCEPTION_EVENT_KEYS {
            throttles.retain(|_, (last, _)| now.duration_since(*last) < EXCEPTION_EVENT_INTERVAL);
        }
        let key = (session, service, exception.to_owned());
        match throttles.get_mut(&key) {
            Some((last, held)) if now.duration_since(*last) < EXCEPTION_EVENT_INTERVAL => {
                *held += 1;
                None
            }
            Some((last, held)) => {
                let count = *held + 1;
                (*last, *held) = (now, 0);
                Some(count)
            }
            None => {
                throttles.insert(key, (now, 0));
                Some(1)
            }
        }
    }

    /// Resign Federation Execution (4.12) on behalf of a federate, for the administrator; the callbacks
    /// it produces leave as after a call, and the event says `by_admin`. Nothing is done when the federate
    /// with this handle is not the one that is `meant`, by its name.
    pub(crate) fn admin_resign(
        &self,
        federation: &str,
        federate: u32,
        meant: Option<&str>,
        action: microrti_engine::admin::ResignAction,
    ) -> Result<(), ActionError> {
        let name = microrti_engine::admin::resign_action_name(action);
        let is_meant = |books: &Books<'_>| {
            let Some(meant) = meant else { return true };
            // Without any such federate, the engine says so.
            let joined = books.of_federate(federation, federate).and_then(|book| book.federate);
            joined.is_none_or(|(_, _, name)| name == meant)
        };
        self.administer(federation, Some(federate), name, is_meant, |rti| {
            rti.admin_resign(federation, microrti_engine::handles::FederateHandle(federate), action)
        })?;
        Ok(())
    }

    /// Destroy Federation Execution (4.6) for the administrator, with `force` resigning every joined
    /// federate first; the handles of the federates resigned. Nothing is done when the federation execution
    /// of this name is not the one that is `meant`, by when it was created.
    pub(crate) fn admin_destroy(
        &self,
        federation: &str,
        meant: impl Fn(SystemTime) -> bool,
        force: Option<microrti_engine::admin::ResignAction>,
    ) -> Result<Vec<u32>, ActionError> {
        let name = force.map_or("no_action", microrti_engine::admin::resign_action_name);
        let is_meant =
            |books: &Books<'_>| books.federation(federation).is_none_or(|book| meant(book.created_at));
        let resigned =
            self.administer(federation, None, name, is_meant, |rti| rti.admin_destroy(federation, force))?;
        info!(%federation, "federation execution destroyed by the administrator");
        Ok(resigned.into_iter().map(|handle| handle.0).collect())
    }

    /// Runs an action of the administrator on the engine, the federates it may resign marked (those of
    /// `federation`, or the one with handle `federate`), then delivers and books what it produced. Between
    /// `is_meant`, which says whether what the administrator saw is still there, and the action, nothing
    /// else happens.
    fn administer<T>(
        &self,
        federation: &str,
        federate: Option<u32>,
        action: &'static str,
        is_meant: impl FnOnce(&Books<'_>) -> bool,
        run: impl FnOnce(&mut Rti) -> Result<T, AdminError>,
    ) -> Result<T, ActionError> {
        let mut events = Vec::new();
        let outcome = {
            let mut rti = self.lock_rti();
            let marked: Vec<ConnId> = {
                let mut registry = self.lock_registry();
                if !is_meant(&Books { registry: &registry }) {
                    return Err(ActionError::Another);
                }
                let conns: Vec<ConnId> = registry
                    .sessions
                    .values()
                    .filter(|entry| {
                        entry.membership.as_ref().is_some_and(|member| {
                            member.federation == federation
                                && federate.is_none_or(|handle| member.handle == Some(handle))
                        })
                    })
                    .map(|entry| entry.conn)
                    .collect();
                for conn in &conns {
                    registry.admin_resigns.insert(*conn, action);
                }
                conns
            };
            let outcome = run(&mut rti);
            let mut registry = self.lock_registry();
            self.advance();
            self.collect(&mut rti, &mut registry, &mut events);
            // What the action did not resign is not marked any more.
            for conn in marked {
                registry.admin_resigns.remove(&conn);
            }
            // Before anybody creates another one of this name.
            if outcome.is_ok() && rti.federation_fdd(federation).is_none() {
                registry.federations.remove(federation);
                registry.federation_books.remove(federation);
                if let Some(taps) = &self.taps {
                    taps.federation_gone(federation);
                }
            }
            outcome
        };
        self.finish(events);
        Ok(outcome?)
    }

    /// The id the server shows for a session.
    pub(crate) fn public(&self, session: SessionId) -> PublicSession {
        self.ids.public(session)
    }

    /// The federate joined on a session, with its federation execution.
    pub(crate) fn federate_on(&self, session: SessionId) -> Option<(String, FederateRef)> {
        let registry = self.lock_registry();
        let member = registry.sessions.get(&session)?.membership.as_ref()?;
        let federate = FederateRef { handle: member.handle, name: member.federate.clone() };
        Some((member.federation.clone(), federate))
    }

    /// The status and the revision it belongs to, read together.
    pub(crate) fn stamped_snapshot(&self) -> (StatusSnapshot, u64) {
        let registry = self.lock_registry();
        (status_of(&registry), self.revision())
    }

    pub(crate) fn engine(&self) -> Arc<Mutex<Rti>> {
        Arc::clone(&self.rti)
    }

    fn lock_rti(&self) -> MutexGuard<'_, Rti> {
        self.rti.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the callbacks the engine has ready and stages them for their sessions. Called with the
    /// engine lock held, which is what keeps the callbacks of each connection in order.
    fn collect(&self, rti: &mut Rti, registry: &mut Registry, events: &mut Noted) {
        for conn in rti.take_ready() {
            let callbacks = rti.take_callbacks(conn);
            if let Some(taps) = &self.taps {
                taps.callbacks(rti, conn, &callbacks);
            }
            let Some(session) = registry.by_conn.get(&conn).copied() else { continue };
            // Set before the callbacks leave, so before any of them can be answered.
            if rti.awaits_callback_response(conn) && registry.awaited.insert(conn) {
                self.outcomes_awaited.store(true, Ordering::Release);
            }
            let noted = events.len();
            registry.note_callbacks(session, &callbacks, events);
            for (_, event) in &mut events[noted..] {
                // The callback says that the RTI could not write the save, not why.
                if let Event::Ended { operation: Operation::Save, failure: Some(reason), .. } = event
                    && reason == "rti_unable_to_save"
                    && let Some(error) = rti.save_error(conn)
                {
                    *reason = format!("{reason}: {error}");
                }
            }
            if let Some(entry) = registry.sessions.get(&session) {
                self.outbox.stage(entry.callbacks.clone(), callbacks);
            }
        }
        registry.note_abandoned(rti, events);
        for (_, event) in events.iter() {
            // The federation execution is back where it was at the save (4.1.2).
            if let Event::RestoreRequested { member, .. } = event {
                if let Some(taps) = &self.taps {
                    taps.forget_values(&member.federation);
                }
                if let Some(book) = registry.federation_books.get_mut(&member.federation) {
                    let points = rti.inspect_sync_points(&member.federation).unwrap_or_default();
                    book.sync_points = points.into_iter().map(|point| point.label).collect();
                }
            }
        }
    }

    /// The address the session was created from.
    fn peer_of(&self, session: SessionId) -> Option<std::net::SocketAddr> {
        self.lock_registry().sessions.get(&session).and_then(|entry| entry.callbacks.peer_addr())
    }

    /// The engine waits for no callback outcome of `conn` any more.
    fn no_outcome_awaited(&self, registry: &mut Registry, conn: ConnId) {
        if registry.awaited.remove(&conn) && registry.awaited.is_empty() {
            self.outcomes_awaited.store(false, Ordering::Release);
        }
    }

    /// The part of every entry point that runs without the engine lock: hand the staged callbacks to
    /// the sessions, write the log and the event log.
    fn finish(&self, events: Noted) {
        self.outbox.flush();
        for (origin, event) in events {
            if let Some(taps) = &self.taps {
                match &event {
                    // The trace of a federate ends with its membership.
                    Event::Resigned { member, .. } | Event::FederateLost { member, .. } => {
                        if let Some(conn) = origin.conn {
                            taps.forget_federate(conn, member.join);
                        }
                    }
                    Event::FederationDestroyed(federation) => taps.federation_gone(federation),
                    _ => {}
                }
            }
            let public = self.ids.public(origin.session);
            event.log(public);
            if let Some(log) = &self.events
                && let Some(draft) = event.draft(&origin, public)
            {
                log.record(draft);
            }
        }
    }

    /// The periodic work of the engine (MOM reports, update rates), then the callbacks it produced.
    pub(crate) fn tick(&self) {
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            rti.tick(Instant::now());
            let mut registry = self.lock_registry();
            self.advance();
            self.collect(&mut rti, &mut registry, &mut events);
        }
        self.finish(events);
    }

    pub(crate) fn snapshot(&self) -> StatusSnapshot {
        status_of(&self.lock_registry())
    }
}

fn status_of(registry: &Registry) -> StatusSnapshot {
    StatusSnapshot {
        sessions: registry.sessions.len(),
        connected: registry.sessions.values().filter(|entry| entry.connected).count(),
        federates: registry.sessions.values().filter(|entry| entry.membership.is_some()).count(),
        federations: registry.federations.iter().cloned().collect(),
        session_ids: registry.by_public.keys().map(|session| session.get()).collect(),
        sessions_opened: registry.sessions_opened,
        sessions_lost: registry.sessions_lost,
        calls: registry.calls,
        callbacks: registry.callbacks,
    }
}

/// How long a session waits beyond the time limit of the reader before it gives the reading up.
const READER_GRACE: Duration = Duration::from_secs(1);

/// A call, as [`EngineService::begin`] leaves it for [`EngineService::complete`].
struct Call {
    session: SessionId,
    conn: ConnId,
    observed: Observed,
    service: &'static str,
    /// The method of the service in the Java API (`joinFederationExecution`), the same for its overloads.
    method: &'static str,
    request: CallRequest,
    /// When the call reached the server.
    started: Instant,
    /// The URLs read for it, as shown in the log; empty when it names none.
    urls: Vec<String>,
}

/// What [`EngineService::begin`] did with a call.
enum Begun {
    /// Executed.
    Done(CallResponse),
    /// It needs the FOM modules it names by URL, which the reader is reading.
    Reading(Box<Pending>),
}

struct Pending {
    call: Call,
    read: FomUrlRead,
}

/// A pending call the session abandoned: the flag `complete` reads under the engine lock, and the wake-up
/// of the future while it waits for the reader.
#[derive(Default)]
struct Abandoned {
    flag: AtomicBool,
    woken: tokio::sync::Notify,
}

/// Marks a call abandoned when dropped, unless disarmed.
struct Abandon(Arc<Abandoned>);

impl Abandon {
    fn disarm(self) {
        std::mem::forget(self);
    }
}

impl Drop for Abandon {
    fn drop(&mut self) {
        self.0.flag.store(true, Ordering::Release);
    }
}

/// The response to a call abandoned before its execution began.
fn abandoned_call() -> CallResponse {
    internal_error("the call was abandoned: the session ends before it could be executed")
}

/// How many modules the request names by URL (MIM included), counted without keeping anything.
fn url_modules(request: &CallRequest) -> usize {
    use microrti_proto::FomModuleSet;
    use microrti_proto::fom_module::FomModule as Form;
    let set = |modules: &Option<FomModuleSet>| modules.as_ref().map_or(0, |set| count(&set.fom_module));
    fn count(modules: &[microrti_proto::FomModule]) -> usize {
        modules.iter().filter(|module| matches!(module.fom_module, Some(Form::Url(_)))).count()
    }
    match &request.call_request {
        Some(Request::CreateFederationExecutionRequest(r)) => count(r.fom_module.as_slice()),
        Some(Request::CreateFederationExecutionWithTimeRequest(r)) => count(r.fom_module.as_slice()),
        Some(Request::CreateFederationExecutionWithModulesRequest(r)) => set(&r.fom_modules),
        Some(Request::CreateFederationExecutionWithModulesAndTimeRequest(r)) => set(&r.fom_modules),
        Some(Request::CreateFederationExecutionWithMimRequest(r)) => {
            count(r.mim_module.as_slice()) + set(&r.fom_modules)
        }
        Some(Request::CreateFederationExecutionWithMimAndTimeRequest(r)) => {
            count(r.mim_module.as_slice()) + set(&r.fom_modules)
        }
        Some(Request::JoinFederationExecutionWithModulesRequest(r)) => set(&r.additional_fom_modules),
        Some(Request::JoinFederationExecutionWithNameAndModulesRequest(r)) => set(&r.additional_fom_modules),
        _ => 0,
    }
}

/// At most this many characters of a URL in the log.
const LOGGED_URL: usize = 200;

impl EngineService {
    /// Executes a call, or, when it needs FOM modules named by URL and goes as far as them, starts reading
    /// them and leaves it pending. Under one lock of the engine: the URLs the call needs (none when it
    /// fails before its modules: not connected, unauthorized...) and, when there is none, the call itself.
    fn begin(&self, session: SessionId, request: CallRequest) -> Begun {
        let Some(conn) = self.lock_registry().sessions.get(&session).map(|entry| entry.conn) else {
            return Begun::Done(internal_error("the session is not known to the RTI"));
        };
        let (observed, service, method) = match &request.call_request {
            Some(request) => {
                let meta = meta::meta_of(request);
                (observe(request), meta.name, meta.java_method)
            }
            None => (Observed::Other, "(no service)", "(no service)"),
        };
        let call = Call {
            session,
            conn,
            observed,
            service,
            method,
            request,
            started: Instant::now(),
            urls: Vec::new(),
        };
        let rti = self.lock_rti();
        let urls = rti.fom_urls_to_read(conn, &call.request);
        if urls.is_empty() {
            return Begun::Done(self.execute(rti, call, None));
        }
        drop(rti);
        // Read by the threads of the reader, never by those of the server; the engine then judges the
        // call on its state at that time.
        // The number of URLs, and those the reader will look at: never the whole list a federate may send.
        let shown: Vec<String> = urls
            .iter()
            .take(FomUrlReader::MAX_URLS)
            .map(|url| {
                let masked = mask_credentials(url);
                match masked.char_indices().nth(LOGGED_URL) {
                    Some((end, _)) => format!("{}...", &masked[..end]),
                    None => masked.into_owned(),
                }
            })
            .collect();
        // Counted here, outside the engine lock, which looked at the first URLs only.
        let count = url_modules(&call.request);
        let public = self.ids.public(session);
        info!(session = %public, service, count, urls = %shown.join(" "), "reading the FOM modules named by URL");
        if let Some(log) = &self.events {
            let origin = self.lock_registry().origin(session);
            let event = Event::FomUrlRead { service, urls: shown.clone() };
            if let Some(draft) = event.draft(&origin, public) {
                log.record(draft);
            }
        }
        let mut call = call;
        call.urls = shown;
        let book = ReadingBook {
            service: call.method,
            federation: named_federation(&call.observed),
            urls: call.urls.clone(),
            started: call.started,
        };
        self.lock_registry().reading.insert(session, book);
        Begun::Reading(Box::new(Pending { call, read: self.fom_urls.start(urls) }))
    }

    /// Executes a call with what was read for it, unless it was abandoned before: the flag is read under
    /// the engine lock, so the call is either executed and answered, or neither.
    fn complete(&self, call: Call, contents: FomUrlContents, abandoned: &AtomicBool) -> CallResponse {
        let rti = self.lock_rti();
        let known = {
            let mut registry = self.lock_registry();
            registry.reading.remove(&call.session);
            registry.sessions.contains_key(&call.session)
        };
        if abandoned.load(Ordering::Acquire) || !known {
            return abandoned_call();
        }
        self.execute(rti, call, Some(contents))
    }

    /// Executes a call under the engine lock `rti`, then books, delivers and logs what it did.
    fn execute(
        &self,
        mut rti: MutexGuard<'_, Rti>,
        call: Call,
        contents: Option<FomUrlContents>,
    ) -> CallResponse {
        let Call { session, conn, mut observed, service, method, request, started, urls } = call;
        let mut events = Vec::new();
        // The federation execution the call names, for the events of a failure.
        let named_federation = named_federation(&observed);
        let (response, detail) = {
            let interest = match (&self.taps, &request.call_request) {
                (Some(taps), Some(alternative)) => {
                    taps.before_call(&rti, conn, &request, method, meta::meta_of(alternative).group)
                }
                _ => None,
            };
            // The join of a federate that a trace rule is for is traced, as its next calls are.
            let joining =
                self.taps.as_ref().filter(|taps| taps.rules.any()).and_then(|_| join_alone(&request));
            let called = Instant::now();
            let response = match contents {
                None => rti.call(conn, request),
                Some(contents) => rti.call_with_fom_urls(conn, request, contents),
            };
            if let (Some(taps), Some(interest)) = (&self.taps, interest) {
                taps.after_call(&rti, interest, &response, api_service_name(method));
            }
            // The full message of an exception about a module read by URL, which the federate got
            // without a quote of the module: for the log only.
            let detail = rti.fom_url_detail().map(str::to_owned);
            let succeeded = !matches!(response.call_response, Some(Response::ExceptionData(_)) | None);
            if succeeded {
                match &mut observed {
                    Observed::Join { federate, handle, join_milliseconds, .. } => {
                        if let Some(name) = rti.federate_name(conn) {
                            name.clone_into(federate);
                        }
                        *handle = joined_handle(&response);
                        *join_milliseconds = Some(started.elapsed().as_millis() as u64);
                    }
                    // The callbacks of a failed restore carry no reason: the log tells it.
                    Observed::Restore { error, .. } => *error = rti.restore_error(conn).map(str::to_owned),
                    _ => {}
                }
            }
            let mut registry = self.lock_registry();
            registry.calls += 1;
            self.advance();
            if succeeded {
                registry.apply(session, observed, &mut events);
                if let (Some(taps), Some(request)) = (&self.taps, joining)
                    && let Some(member) =
                        registry.sessions.get(&session).and_then(|entry| entry.membership.as_ref())
                    && let Some(federate) = member.handle
                {
                    let joined = Joined {
                        join: member.join,
                        federation: &member.federation,
                        federate,
                        name: &member.federate,
                        federate_type: &member.federate_type,
                    };
                    taps.joined(conn, &joined, request, &response, called.elapsed());
                }
            } else if self.events.is_some()
                && let Some(Response::ExceptionData(exception)) = &response.call_response
            {
                // For the event log only: what failed, and for whom.
                let origin = registry.origin(session);
                let (name, details) = (exception.exception_name.clone(), exception.details.clone());
                let member = match registry.sessions.get_mut(&session) {
                    Some(entry) => {
                        // The last exceptions of a joined federate (`…/exceptions`).
                        if entry.membership.is_some() {
                            entry.note_exception(api_service_name(method), &name, &details);
                        }
                        entry.membership.clone()
                    }
                    None => None,
                };
                if matches!(observed, Observed::Connect) && is_authorization_refusal(&name) {
                    events.push((
                        origin,
                        Event::ConnectRefused { exception: name.clone(), details: details.clone() },
                    ));
                } else if let Some(count) = self.exception_event_due(self.ids.public(session), method, &name)
                {
                    events.push((
                        origin,
                        Event::ServiceException {
                            member,
                            federation: named_federation.clone(),
                            service: method,
                            exception: name.clone(),
                            details: details.clone(),
                            count,
                        },
                    ));
                }
                if !urls.is_empty() && (name.starts_with("CouldNotOpen") || name.starts_with("ErrorReading"))
                {
                    // What the federate was told, never the full message of the log, which may quote the
                    // module read by URL.
                    let error = details;
                    events.push((origin, Event::FomUrlFailed { federation: named_federation, urls, error }));
                }
            }
            self.collect(&mut rti, &mut registry, &mut events);
            drop(registry);
            drop(rti);
            (response, detail)
        };
        self.finish(events);
        if let Some(Response::ExceptionData(exception)) = &response.call_response {
            let public = self.ids.public(session);
            if is_authorization_refusal(&exception.exception_name) {
                // 4.1.7: Connect, Create, Join or Destroy refused for the credentials of the federate.
                let peer =
                    self.peer_of(session).map_or_else(|| "unknown".to_owned(), |peer| peer.to_string());
                warn!(
                    session = %public, %peer, service, exception = %exception.exception_name,
                    details = %exception.details, "authorization refused"
                );
            } else {
                debug!(
                    session = %public, service, exception = %exception.exception_name, details = %exception.details,
                    "service raised an exception"
                );
            }
            if let Some(detail) = detail {
                debug!(session = %public, service, %detail, "the module named by URL in full");
            }
        }
        response
    }
}

impl RtiService for EngineService {
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        // MOM (HLAfederateHost, Table 19): the name of the computer the session comes from, or its address.
        // Asked before the engine lock is taken, and waited for a bounded time: the federate waits, no one
        // else does.
        let host_names = Arc::clone(&self.host_names.lock().unwrap_or_else(PoisonError::into_inner));
        let host = host_names.host_of(callbacks.peer_addr());
        let conn = {
            let mut rti = self.lock_rti();
            let conn = rti.open_connection_from(host);
            // 12.13.4.6 b) 5: the federate answers every callback, and `callback_response` tells the
            // engine what it needs of that.
            rti.expect_callback_responses(conn);
            let mut registry = self.lock_registry();
            let public = self.ids.public(session);
            registry.sessions.insert(session, SessionEntry::new(conn, public, callbacks));
            registry.by_conn.insert(conn, session);
            registry.by_public.insert(public, session);
            registry.sessions_opened += 1;
            self.advance();
            (conn, registry.origin(session))
        };
        let (conn, origin) = conn;
        let public = self.ids.public(session);
        info!(session = %public, connection = conn, "session opened");
        if let Some(log) = &self.events {
            // The session layer knows the session already; its lock is not held while it tells us.
            let transport = self.sessions.as_ref().and_then(|sessions| sessions.session_info(session));
            let transport = transport.map(|info| info.transport.scheme());
            if let Some(draft) = (Event::SessionOpened { transport }).draft(&origin, public) {
                log.record(draft);
            }
        }
    }

    fn call(&self, session: SessionId, request: CallRequest) -> CallResponse {
        match self.begin(session, request) {
            Begun::Done(response) => response,
            Begun::Reading(reading) => {
                let contents = reading.read.wait();
                self.complete(reading.call, contents, &AtomicBool::new(false))
            }
        }
    }

    fn begin_call(&self, session: SessionId, request: CallRequest) -> CallOutcome {
        let reading = match self.begin(session, request) {
            Begun::Done(response) => return CallOutcome::Ready(response),
            Begun::Reading(reading) => reading,
        };
        let Some(service) = self.me.upgrade() else {
            return CallOutcome::Ready(internal_error("the RTI is stopping"));
        };
        // Abandoned (the federate terminates its session, or the session ends): a call whose execution
        // has not begun is not executed any more and says so; one being executed gives its response.
        let abandoned = Arc::new(Abandoned::default());
        let request = Arc::clone(&abandoned);
        let abandon = move || {
            request.flag.store(true, Ordering::Release);
            request.woken.notify_one();
        };
        CallOutcome::Pending(PendingResponse::new(
            async move {
                // Dropped before the end (the session ended): the same as abandoned.
                let guard = Abandon(Arc::clone(&abandoned));
                let Pending { call, mut read } = *reading;
                let call_session = call.session;
                // The reader gives up at its time limit; a reader stuck where nothing interrupts it is
                // given up a second later.
                let limit = tokio::time::Instant::from_std(read.deadline() + READER_GRACE);
                let read_in_time = tokio::select! {
                    biased;
                    () = abandoned.woken.notified() => {
                        service.lock_registry().reading.remove(&call_session);
                        return abandoned_call();
                    }
                    read_in_time = tokio::time::timeout_at(limit, &mut read) => read_in_time.ok(),
                };
                let contents = match read_in_time {
                    Some(contents) => contents,
                    None => read.give_up(),
                };
                let state = Arc::clone(&abandoned);
                let finished =
                    tokio::task::spawn_blocking(move || service.complete(call, contents, &state.flag)).await;
                guard.disarm();
                finished.unwrap_or_else(|_| internal_error("the RTI failed to execute the service"))
            },
            abandon,
        ))
    }

    fn callback_response(&self, session: SessionId, callback: u64, response: CallbackResponse) {
        if let Some(CallbackOutcome::CallbackFailed(failure)) = &response.callback_response {
            debug!(
                session = %self.ids.public(session), callback, exception = %failure.exception_name,
                details = %failure.details,
                "the federate reported a failed callback"
            );
        }
        if !self.outcomes_awaited.load(Ordering::Acquire) {
            return;
        }
        // MOM (11.5, Table 18): the service report about a callback tells its outcome.
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            let mut registry = self.lock_registry();
            let Some(conn) = registry.sessions.get(&session).map(|entry| entry.conn) else { return };
            rti.callback_response(conn, callback, response);
            self.advance();
            if !rti.awaits_callback_response(conn) {
                self.no_outcome_awaited(&mut registry, conn);
            }
            self.collect(&mut rti, &mut registry, &mut events);
        }
        self.finish(events);
    }

    fn session_closed(&self, session: SessionId, reason: CloseReason) {
        let public = self.ids.public(session);
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            let mut registry = self.lock_registry();
            let origin = registry.origin(session);
            let Some(entry) = registry.sessions.remove(&session) else { return };
            registry.by_conn.remove(&entry.conn);
            registry.by_public.remove(&entry.public);
            registry.reading.remove(&session);
            if let (Some(taps), Some(member)) = (&self.taps, &entry.membership) {
                taps.forget_federate(entry.conn, member.join);
            }
            self.advance();
            self.no_outcome_awaited(&mut registry, entry.conn);
            if let CloseReason::Lost(cause) = &reason {
                // 4.1.6: the federate is lost; the engine resigns it and tells the others.
                registry.sessions_lost += 1;
                rti.connection_lost(entry.conn, &cause.to_string());
            }
            rti.close_connection(entry.conn);
            let member = entry.membership;
            if let Some(member) = member.clone() {
                registry.record_lost(&member, origin.peer, Some(reason.to_string()));
                events.push((origin, Event::FederateLost { member, cause: Some(reason.to_string()) }));
            }
            // What the departure produced for the other federates.
            self.collect(&mut rti, &mut registry, &mut events);
            let lost = !matches!(reason, CloseReason::Terminated);
            events.push((origin, Event::SessionClosed { reason: reason.to_string(), lost, member }));
        }
        match &reason {
            CloseReason::Terminated => info!(session = %public, "session closed by the federate"),
            CloseReason::Lost(cause) => warn!(session = %public, %cause, "session lost"),
            // A reason a later version of microrti-fedpro may add: the session is over all the same, and
            // the engine resigns a federate still joined (`close_connection`).
            other => warn!(session = %public, reason = %other, "session ended"),
        }
        self.finish(events);
    }
}

/// Numbers the server knows about itself, taken at one instant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusSnapshot {
    /// Sessions that exist, connected at the transport level or waiting to be resumed.
    pub sessions: usize,
    /// Sessions whose federate has completed the Connect service (4.2) and not Disconnect.
    pub connected: usize,
    /// Sessions whose federate is joined to a federation execution.
    pub federates: usize,
    /// Names of the federation executions created through this server and not destroyed, sorted.
    pub federations: Vec<String>,
    /// The public ids of the sessions (the ids the log and the administration API show, never the
    /// session identifiers of the Federate Protocol), ascending.
    pub session_ids: Vec<u64>,
    /// Sessions opened since the server started.
    pub sessions_opened: u64,
    /// Sessions that ended without the federate asking for it (purged, fatal error, shutdown).
    pub sessions_lost: u64,
    /// Service calls executed since the server started.
    pub calls: u64,
    /// Callbacks handed to sessions since the server started.
    pub callbacks: u64,
}

/// Inspects a running server. Cheap to clone; stays usable (with the last numbers) after the server
/// has stopped.
#[derive(Clone)]
pub struct ServerStatus {
    service: Arc<EngineService>,
}

impl std::fmt::Debug for ServerStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl ServerStatus {
    pub(crate) fn new(service: Arc<EngineService>) -> Self {
        ServerStatus { service }
    }

    /// The service the status reads.
    pub(crate) fn service(&self) -> &EngineService {
        &self.service
    }

    /// All the numbers at one instant.
    pub fn snapshot(&self) -> StatusSnapshot {
        self.service.snapshot()
    }

    /// Number of sessions that exist.
    pub fn session_count(&self) -> usize {
        self.snapshot().sessions
    }

    /// Number of federates in the Connected state (4.2).
    pub fn connected_count(&self) -> usize {
        self.snapshot().connected
    }

    /// Number of joined federates.
    pub fn federate_count(&self) -> usize {
        self.snapshot().federates
    }

    /// Number of federation executions.
    pub fn federation_count(&self) -> usize {
        self.snapshot().federations.len()
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
