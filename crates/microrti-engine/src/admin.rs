//! Administration actions of a host: resigning a federate and destroying a federation execution on
//! behalf of an operator.
//!
//! Each action has the semantics of the service it stands for:
//!
//! * [`Rti::admin_resign`] is Resign Federation Execution (4.12) on behalf of a joined federate, along
//!   the path of the MOM interaction `HLAresignFederationExecution` (11.3 d): the request runs through
//!   the common pre-checks, the handler of the service, the commit of its callbacks and the MOM hooks
//!   on the connection of the federate, which then gets Federate Resigned † (4.13) and stays
//!   connected. The callbacks it produces leave through [`Rti::take_ready`] and
//!   [`Rti::take_callbacks`] like any others.
//! * [`Rti::admin_destroy`] is Destroy Federation Execution (4.6). With `force`, every joined federate
//!   is resigned first, in handle order, as [`Rti::admin_resign`] does.
//!
//! The actions are not invoked by a federate: no authorization service is asked (4.1.7 is about the
//! services federates invoke). The host decides who may use them.

use microrti_core::{ExceptionKind, RtiError};
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{FederateResigned, ResignFederationExecutionRequest};

pub use microrti_fom::ResignAction;

use crate::convert;
use crate::dispatch;
use crate::federation::resign;
use crate::handles::FederateHandle;
use crate::inspect::Named;
use crate::rti::Rti;

/// The reason Federate Resigned † (4.13) gives to a federate that the administrator resigned.
pub const ADMIN_RESIGN_REASON: &str = "resigned by the administrator of the RTI";

/// The name of a resign directive in snake case, as the administration interface writes it:
/// `unconditionally_divest_attributes`, `delete_objects`, `cancel_pending_ownership_acquisitions`,
/// `delete_objects_then_divest`, `cancel_then_delete_then_divest`, `no_action`.
pub fn resign_action_name(action: ResignAction) -> &'static str {
    match action {
        ResignAction::UnconditionallyDivestAttributes => "unconditionally_divest_attributes",
        ResignAction::DeleteObjects => "delete_objects",
        ResignAction::CancelPendingOwnershipAcquisitions => "cancel_pending_ownership_acquisitions",
        ResignAction::DeleteObjectsThenDivest => "delete_objects_then_divest",
        ResignAction::CancelThenDeleteThenDivest => "cancel_then_delete_then_divest",
        ResignAction::NoAction => "no_action",
    }
}

/// The resign directive of a [`resign_action_name`]; `None` for any other text.
pub fn resign_action_from_name(name: &str) -> Option<ResignAction> {
    ResignAction::ALL.iter().copied().find(|action| resign_action_name(*action) == name)
}

/// Why an administration action was not carried out. Nothing changed, except where
/// [`AdminError::Refused`] lists federates already resigned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AdminError {
    /// There is no federation execution with this name.
    #[error("there is no federation execution named '{0}'")]
    FederationNotFound(String),
    /// No federate with this handle is joined to the federation execution.
    #[error("no federate with handle {federate} is joined to the federation execution '{federation}'")]
    FederateNotFound {
        /// Name of the federation execution.
        federation: String,
        /// The handle that was asked for.
        federate: FederateHandle,
    },
    /// Destroy Federation Execution without `force` while federates are joined (4.6,
    /// `FederatesCurrentlyJoined`).
    #[error("the federation execution '{federation}' has joined federates: {}", names(.federates))]
    FederatesCurrentlyJoined {
        /// Name of the federation execution.
        federation: String,
        /// The joined federates, in handle order.
        federates: Vec<Named<FederateHandle>>,
    },
    /// Resign Federation Execution raised an exception for a federate, for example
    /// `FederateOwnsAttributes` or `OwnershipAcquisitionPending` when the resign action does not
    /// settle what the federate owns or acquires (4.12).
    #[error("resigning federate {federate} failed with {exception}: {message}")]
    Refused {
        /// The federate that could not be resigned.
        federate: FederateHandle,
        /// The exception of the service.
        exception: ExceptionKind,
        /// Its details.
        message: String,
        /// For a forced destroy: the federates resigned before the refusal. The federation execution
        /// is not destroyed.
        resigned: Vec<FederateHandle>,
    },
}

impl AdminError {
    /// A short snake case code for the administration interface: `federation_not_found`,
    /// `federate_not_found`, `federates_currently_joined`, `conflict` (the service refused the action
    /// in the current state), or `internal` (the engine itself failed).
    pub fn code(&self) -> &'static str {
        match self {
            Self::FederationNotFound(_) => "federation_not_found",
            Self::FederateNotFound { .. } => "federate_not_found",
            Self::FederatesCurrentlyJoined { .. } => "federates_currently_joined",
            Self::Refused { exception: ExceptionKind::RTIinternalError, .. } => "internal",
            Self::Refused { .. } => "conflict",
        }
    }
}

fn names(federates: &[Named<FederateHandle>]) -> String {
    let named: Vec<String> =
        federates.iter().map(|federate| format!("{} ({})", federate.name, federate.handle)).collect();
    named.join(", ")
}

fn refused(federate: FederateHandle, error: RtiError, resigned: Vec<FederateHandle>) -> AdminError {
    AdminError::Refused { federate, exception: error.kind, message: error.message, resigned }
}

/// Administration actions (module [`crate::admin`]).
impl Rti {
    /// Resign Federation Execution (4.12) on behalf of a joined federate, with `action` as resign
    /// directive: the path of the MOM interaction `HLAresignFederationExecution`. The federate gets
    /// Federate Resigned † (4.13) with [`ADMIN_RESIGN_REASON`] and stays connected.
    ///
    /// Errors: the federation execution or the federate does not exist; [`AdminError::Refused`] with
    /// the exception of the service (the action does not settle what the federate owns or acquires).
    pub fn admin_resign(
        &mut self,
        federation: &str,
        federate: FederateHandle,
        action: ResignAction,
    ) -> Result<(), AdminError> {
        let state =
            self.federation(federation).ok_or_else(|| AdminError::FederationNotFound(federation.into()))?;
        let not_found = || AdminError::FederateNotFound { federation: federation.to_owned(), federate };
        let conn = state.federate(federate).ok_or_else(not_found)?.conn();
        // The handler resigns the federate the connection is joined as: make sure it is this one.
        let bound = self
            .connection(conn)
            .and_then(|connection| connection.membership())
            .is_some_and(|membership| membership.federation == federation && membership.federate == federate);
        if !bound {
            let message = format!("federate {federate} is not joined on its connection {conn}");
            return Err(refused(federate, RtiError::internal(message), Vec::new()));
        }
        let resign_action = convert::resign_action_to_proto(action) as i32;
        let request =
            Req::ResignFederationExecutionRequest(ResignFederationExecutionRequest { resign_action });
        match dispatch::dispatch_service(self, conn, request) {
            Resp::ExceptionData(exception) => Err(refused(federate, exception.into(), Vec::new())),
            _ => {
                // The federate did not invoke Resign Federation Execution itself (4.13).
                let notice =
                    FederateResigned { reason_for_resign_description: ADMIN_RESIGN_REASON.to_owned() };
                self.push_callback(conn, Callback::FederateResigned(notice));
                Ok(())
            }
        }
    }

    /// Destroy Federation Execution (4.6) on behalf of the administrator. Returns the federates it
    /// resigned, in handle order.
    ///
    /// * Without `force`: [`AdminError::FederatesCurrentlyJoined`], with the list, while federates are
    ///   joined.
    /// * With `force`: every joined federate is resigned with that action, in handle order, as
    ///   [`Rti::admin_resign`] does, then the federation execution is destroyed. The preconditions of
    ///   the action (4.12) are checked for every federate first, so that an action that does not settle
    ///   what one of them owns or acquires resigns nobody ([`AdminError::Refused`]).
    pub fn admin_destroy(
        &mut self,
        federation: &str,
        force: Option<ResignAction>,
    ) -> Result<Vec<FederateHandle>, AdminError> {
        let state =
            self.federation(federation).ok_or_else(|| AdminError::FederationNotFound(federation.into()))?;
        let joined: Vec<Named<FederateHandle>> = state
            .federates()
            .map(|federate| Named { handle: federate.handle(), name: federate.name().to_owned() })
            .collect();
        let mut resigned = Vec::new();
        match force {
            None if !joined.is_empty() => {
                return Err(AdminError::FederatesCurrentlyJoined {
                    federation: federation.to_owned(),
                    federates: joined,
                });
            }
            None => {}
            Some(action) => {
                for federate in &joined {
                    resign::check_preconditions(state, federate.handle, action)
                        .map_err(|error| refused(federate.handle, error, Vec::new()))?;
                }
                for federate in joined {
                    match self.admin_resign(federation, federate.handle, action) {
                        Ok(()) => resigned.push(federate.handle),
                        Err(AdminError::Refused { federate, exception, message, .. }) => {
                            return Err(AdminError::Refused { federate, exception, message, resigned });
                        }
                        Err(other) => return Err(other),
                    }
                }
            }
        }
        self.remove_federation(federation);
        Ok(resigned)
    }
}
