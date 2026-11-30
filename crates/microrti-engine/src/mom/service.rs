//! The interactions `HLAmanager.HLAfederate.HLAservice.*` (11.3 d, Tables 18 and 20): a federate has
//! the RTI invoke a service on behalf of another joined federate.
//!
//! Nothing of a service is implemented here. An interaction is turned into the `CallRequest` the
//! designated federate would have sent, and that request runs through `dispatch` on the connection of
//! that federate: the common pre-checks (membership, save and restore in progress), the handler of
//! the service, the commit of its callbacks and the MOM hooks are the ones of an ordinary invocation.
//! What the service answers is dropped (the retraction designator of a deletion included), except an
//! exception, which becomes `HLAreportMOMexception`.
//!
//! # Two steps
//!
//! 1. [`receive`] runs inside Send Interaction (6.12) of the sending federate, with the federation
//!    execution only. It reads the parameters with the decoder of every MOM interaction
//!    (`parameters.rs`) and queues the request. A parameter that is required and missing, or that
//!    cannot be decoded, is a fault, reported at once.
//! 2. [`run_pending`] runs from `mom::service_invoked`, after Send Interaction has been committed: it
//!    needs the whole `Rti`, because a handler works on a connection. An interaction whose Send
//!    Interaction was refused is never executed.
//!
//! The queue is transient: no service runs across a federation save, so it is not part of a snapshot.
//!
//! # Parameters and service arguments (11.4.1 l)
//!
//! A parameter that stands for an optional argument may be left out:
//!
//! | Interaction | Parameter left out |
//! | --- | --- |
//! | `HLAunpublishObjectClassAttributes`, `HLAunsubscribeObjectClassAttributes` | `HLAattributeList`: the whole class (5.3, 5.9) |
//! | `HLAunpublishObjectClassDirectedInteractions`, `HLAunsubscribeObjectClassDirectedInteractions` | `HLAinteractionClassList`: every directed interaction of the class (5.7, 5.13) |
//! | `HLAsubscribeObjectClassAttributes`, `HLAsubscribeInteractionClass` | `HLAactive`: an active subscription (5.8, 5.10) |
//! | `HLAdeleteObjectInstance` | `HLAtimeStamp`, or an empty one: no timestamp (6.16) |
//!
//! Arguments the MIM has no parameter for take the value of the plain service: Synchronization Point
//! Achieved succeeds (4.17), a subscription has no update rate designator (5.8), the divestiture has
//! an empty tag (7.2). Table 20 lists `HLAuniversal` for
//! `HLAsubscribeObjectClassDirectedInteractions` but the MIM document has no such parameter: it is
//! honoured when the FDD of the federation execution defines it (a MIM extension), and the
//! subscription is by ownership otherwise (5.12).
//!
//! Handles, logical times and lookaheads are handed to the service as the octets the interaction
//! carries: the handler decodes them and answers with the exception its clause has for a bad one.

use bytes::Bytes;
use microrti_proto as proto;
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::exceptions::report_mom_exception;
use super::parameters::{Decoded, Fault, Received, not_joined, required};
use crate::conn::ConnId;
use crate::dispatch::{self, CallerState, Ctx};
use crate::federation::Federation;
use crate::handles::{FederateHandle, InteractionClassHandle};
use crate::meta::ServiceMeta;
use crate::rti::Rti;

/// Prefix of the fully qualified names of the classes of this family.
pub(crate) const FAMILY: &str = "HLAinteractionRoot.HLAmanager.HLAfederate.HLAservice.";

const SAVE_BEGUN: &str = "HLAfederateSaveBegun";
const SAVE_COMPLETE: &str = "HLAfederateSaveComplete";
const RESTORE_COMPLETE: &str = "HLAfederateRestoreComplete";

/// A service the RTI is to invoke on behalf of a federate.
#[derive(Clone, Debug)]
pub(crate) struct Invocation {
    /// The federate that sent the interaction: it is named in the report of a failure.
    sender: FederateHandle,
    /// The federate on whose behalf the service runs.
    target: FederateHandle,
    /// Fully qualified name of the MIM class of the interaction.
    class: String,
    request: Req,
}

/// What the MOM components of this agent keep in a federation execution between two steps of one
/// service invocation. It is not state of the federation execution: it is left out of snapshots and
/// of comparisons.
#[derive(Clone, Debug, Default)]
pub(crate) struct Transient {
    /// The service interactions the running Send Interaction has received.
    pending: Vec<Invocation>,
    /// The values of the HLAfederation attributes the subscribers were last told.
    pub(super) reflected: super::federation_object::Reflected,
    /// Where the joined federates come from and their service report logs (11.5.2).
    pub(super) logs: super::report_log::Logs,
}

impl PartialEq for Transient {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The RTI receives an interaction of a class of this family, or of an extension subclass of one
/// (11.3.1 b): the request is queued for [`run_pending`]; an unusable parameter is a fault.
pub(super) fn receive(
    federation: &mut Federation,
    sender: FederateHandle,
    received: &Received,
) -> Decoded<()> {
    // A class the MIM does not have under HLAservice is not acted upon (11.3.1 c).
    let Some(service) = received.leaf(FAMILY) else { return Ok(()) };
    let target = federation.mom_subject(received)?;
    if let Some(request) = request(received, service)? {
        let class = received.class().to_owned();
        federation.mom_service.pending.push(Invocation { sender, target, class, request });
    }
    Ok(())
}

/// Simple name of the MIM class of this family that `class` is or extends.
fn service_of(federation: &Federation, class: InteractionClassHandle) -> Option<&str> {
    let name = federation.fdd().interaction_class_name(class.into())?;
    name.strip_prefix(FAMILY)?.split('.').next()
}

/// Send Interaction is allowed for `HLAfederateSaveBegun` and `HLAfederateSaveComplete` while a
/// federation save is in progress for the sender, and for `HLAfederateRestoreComplete` during a
/// restore (6.12, 11.4.2): the common pre-checks see the state without what the class lets through.
pub(crate) fn relax_precheck(rti: &Rti, conn: ConnId, request: &Req, state: CallerState) -> CallerState {
    if !(state.save_in_progress || state.restore_in_progress) {
        return state;
    }
    let class = match request {
        Req::SendInteractionRequest(request) => request.interaction_class.as_ref(),
        Req::SendInteractionWithTimeRequest(request) => request.interaction_class.as_ref(),
        _ => return state,
    };
    let service = rti
        .connection(conn)
        .and_then(|connection| connection.membership())
        .and_then(|membership| rti.federation(&membership.federation))
        .zip(InteractionClassHandle::from_proto(class))
        .and_then(|(federation, class)| service_of(federation, class));
    match service {
        Some(SAVE_BEGUN | SAVE_COMPLETE) => CallerState { save_in_progress: false, ..state },
        Some(RESTORE_COMPLETE) => CallerState { restore_in_progress: false, ..state },
        _ => state,
    }
}

/// Runs the services queued by the Send Interaction that has just been committed; drops them when it
/// was refused. Called for every service invocation, so the test for "nothing to do" comes first.
pub(crate) fn run_pending(ctx: &mut Ctx<'_>, meta: &ServiceMeta, response: &Resp) {
    if !matches!(meta.clause, "6.12" | "9.12") {
        return;
    }
    let Ok(membership) = ctx.membership() else { return };
    let name = membership.federation.clone();
    let Some(federation) = ctx.rti.federation_mut(&name) else { return };
    let pending = std::mem::take(&mut federation.mom_service.pending);
    if matches!(response, Resp::ExceptionData(_)) {
        return;
    }
    for invocation in pending {
        run(ctx.rti, &name, invocation);
    }
}

/// One service on behalf of its federate, as if that federate had invoked it (11.3 d).
fn run(rti: &mut Rti, federation: &str, invocation: Invocation) {
    let Invocation { sender, target, class, request } = invocation;
    // An earlier interaction of the same Send Interaction cannot have resigned the federate, but the
    // look-up costs nothing and a missing federate must not reach a handler.
    let conn = rti.federation(federation).and_then(|state| state.federate(target)).map(|f| f.conn());
    let Some(conn) = conn else {
        if let Some(state) = rti.federation_mut(federation) {
            report_mom_exception(state, sender, &class, &not_joined(target));
        }
        return;
    };
    let resigns = matches!(request, Req::ResignFederationExecutionRequest(_));
    match dispatch::dispatch_service(rti, conn, request) {
        Resp::ExceptionData(exception) => {
            let problem = format!("{}: {}", exception.exception_name, exception.details);
            if let Some(state) = rti.federation_mut(federation) {
                // Staged in the federation execution of the sender; `dispatch` commits it after the
                // hook that called this function.
                report_mom_exception(state, sender, &class, &problem);
            }
        }
        _ if resigns => {
            // The federate did not invoke Resign Federation Execution itself (4.13).
            let reason = format!(
                "resigned by federate {sender} with the MOM interaction HLAresignFederationExecution"
            );
            let notice = proto::FederateResigned { reason_for_resign_description: reason };
            rti.push_callback(conn, Callback::FederateResigned(notice));
        }
        _ => {}
    }
}

/// The `CallRequest` of the interaction; `None` for a class the MIM does not define.
fn request(a: &Received, service: &str) -> Decoded<Option<Req>> {
    use proto::*;
    const CLASS: &str = "HLAobjectClass";
    const INSTANCE: &str = "HLAobjectInstance";
    const INTERACTION: &str = "HLAinteractionClass";
    const TRANSPORTATION: &str = "HLAtransportation";
    const LOOKAHEAD: &str = "HLAlookahead";
    const TIME: &str = "HLAtimeStamp";
    const SUCCESS: &str = "HLAsuccessIndicator";
    let object_class =
        || -> Decoded<Option<ObjectClassHandle>> { Ok(Some(ObjectClassHandle { data: a.octets(CLASS)? })) };
    let instance = || -> Decoded<Option<ObjectInstanceHandle>> {
        Ok(Some(ObjectInstanceHandle { data: a.octets(INSTANCE)? }))
    };
    let interaction = || -> Decoded<Option<InteractionClassHandle>> {
        Ok(Some(InteractionClassHandle { data: a.octets(INTERACTION)? }))
    };
    let transportation = || -> Decoded<Option<TransportationTypeHandle>> {
        Ok(Some(TransportationTypeHandle { data: a.octets(TRANSPORTATION)? }))
    };
    let attributes = |list: Vec<Bytes>| {
        Some(AttributeHandleSet {
            attribute_handle: list.into_iter().map(|data| AttributeHandle { data }).collect(),
        })
    };
    let interactions = |list: Vec<Bytes>| {
        Some(InteractionClassHandleSet {
            interaction_class_handle: list.into_iter().map(|data| InteractionClassHandle { data }).collect(),
        })
    };
    let attribute_list = || a.list("HLAattributeList", "HLAattributeHandleList");
    let interaction_list = || a.list("HLAinteractionClassList", "HLAinteractionClassHandleList");
    let time = || -> Decoded<Option<LogicalTime>> { Ok(Some(LogicalTime { data: a.octets(TIME)? })) };
    let lookahead = || -> Decoded<Option<LogicalTimeInterval>> {
        Ok(Some(LogicalTimeInterval { data: a.octets(LOOKAHEAD)? }))
    };
    let request = match service {
        "HLAresignFederationExecution" => {
            let resign_action = a.enumerator_number("HLAresignAction", "HLAresignAction")?;
            Req::ResignFederationExecutionRequest(ResignFederationExecutionRequest { resign_action })
        }
        "HLAsynchronizationPointAchieved" => {
            Req::SynchronizationPointAchievedRequest(SynchronizationPointAchievedRequest {
                synchronization_point_label: a.text("HLAlabel")?,
                successfully: true,
            })
        }
        SAVE_BEGUN => Req::FederateSaveBegunRequest(FederateSaveBegunRequest {}),
        SAVE_COMPLETE => match a.boolean(SUCCESS)? {
            Some(true) => Req::FederateSaveCompleteRequest(FederateSaveCompleteRequest {}),
            Some(false) => Req::FederateSaveNotCompleteRequest(FederateSaveNotCompleteRequest {}),
            None => return required(None, SUCCESS),
        },
        RESTORE_COMPLETE => match a.boolean(SUCCESS)? {
            Some(true) => Req::FederateRestoreCompleteRequest(FederateRestoreCompleteRequest {}),
            Some(false) => Req::FederateRestoreNotCompleteRequest(FederateRestoreNotCompleteRequest {}),
            None => return required(None, SUCCESS),
        },
        "HLApublishObjectClassAttributes" => {
            Req::PublishObjectClassAttributesRequest(PublishObjectClassAttributesRequest {
                object_class: object_class()?,
                attributes: attributes(required(attribute_list()?, "HLAattributeList")?),
            })
        }
        "HLAunpublishObjectClassAttributes" => match attribute_list()? {
            Some(list) => Req::UnpublishObjectClassAttributesRequest(UnpublishObjectClassAttributesRequest {
                object_class: object_class()?,
                attributes: attributes(list),
            }),
            None => Req::UnpublishObjectClassRequest(UnpublishObjectClassRequest {
                object_class: object_class()?,
            }),
        },
        "HLApublishInteractionClass" => Req::PublishInteractionClassRequest(PublishInteractionClassRequest {
            interaction_class: interaction()?,
        }),
        "HLAunpublishInteractionClass" => {
            Req::UnpublishInteractionClassRequest(UnpublishInteractionClassRequest {
                interaction_class: interaction()?,
            })
        }
        "HLApublishObjectClassDirectedInteractions" => Req::PublishObjectClassDirectedInteractionsRequest(
            PublishObjectClassDirectedInteractionsRequest {
                object_class: object_class()?,
                interaction_classes: interactions(required(interaction_list()?, "HLAinteractionClassList")?),
            },
        ),
        "HLAunpublishObjectClassDirectedInteractions" => match interaction_list()? {
            Some(list) => Req::UnpublishObjectClassDirectedInteractionsWithSetRequest(
                UnpublishObjectClassDirectedInteractionsWithSetRequest {
                    object_class: object_class()?,
                    interaction_classes: interactions(list),
                },
            ),
            None => Req::UnpublishObjectClassDirectedInteractionsRequest(
                UnpublishObjectClassDirectedInteractionsRequest { object_class: object_class()? },
            ),
        },
        "HLAsubscribeObjectClassAttributes" => {
            let object_class = object_class()?;
            let attributes = attributes(required(attribute_list()?, "HLAattributeList")?);
            if a.boolean("HLAactive")?.unwrap_or(true) {
                Req::SubscribeObjectClassAttributesRequest(SubscribeObjectClassAttributesRequest {
                    object_class,
                    attributes,
                })
            } else {
                Req::SubscribeObjectClassAttributesPassivelyRequest(
                    SubscribeObjectClassAttributesPassivelyRequest { object_class, attributes },
                )
            }
        }
        "HLAunsubscribeObjectClassAttributes" => match attribute_list()? {
            Some(list) => {
                Req::UnsubscribeObjectClassAttributesRequest(UnsubscribeObjectClassAttributesRequest {
                    object_class: object_class()?,
                    attributes: attributes(list),
                })
            }
            None => Req::UnsubscribeObjectClassRequest(UnsubscribeObjectClassRequest {
                object_class: object_class()?,
            }),
        },
        "HLAsubscribeInteractionClass" => {
            let interaction_class = interaction()?;
            if a.boolean("HLAactive")?.unwrap_or(true) {
                Req::SubscribeInteractionClassRequest(SubscribeInteractionClassRequest { interaction_class })
            } else {
                Req::SubscribeInteractionClassPassivelyRequest(SubscribeInteractionClassPassivelyRequest {
                    interaction_class,
                })
            }
        }
        "HLAunsubscribeInteractionClass" => {
            Req::UnsubscribeInteractionClassRequest(UnsubscribeInteractionClassRequest {
                interaction_class: interaction()?,
            })
        }
        "HLAsubscribeObjectClassDirectedInteractions" => {
            let object_class = object_class()?;
            let interaction_classes = interactions(required(interaction_list()?, "HLAinteractionClassList")?);
            if a.boolean("HLAuniversal")?.unwrap_or(false) {
                Req::SubscribeObjectClassDirectedInteractionsUniversallyRequest(
                    SubscribeObjectClassDirectedInteractionsUniversallyRequest {
                        object_class,
                        interaction_classes,
                    },
                )
            } else {
                Req::SubscribeObjectClassDirectedInteractionsRequest(
                    SubscribeObjectClassDirectedInteractionsRequest { object_class, interaction_classes },
                )
            }
        }
        "HLAunsubscribeObjectClassDirectedInteractions" => match interaction_list()? {
            Some(list) => Req::UnsubscribeObjectClassDirectedInteractionsWithSetRequest(
                UnsubscribeObjectClassDirectedInteractionsWithSetRequest {
                    object_class: object_class()?,
                    interaction_classes: interactions(list),
                },
            ),
            None => Req::UnsubscribeObjectClassDirectedInteractionsRequest(
                UnsubscribeObjectClassDirectedInteractionsRequest { object_class: object_class()? },
            ),
        },
        "HLAdeleteObjectInstance" => {
            let object_instance = instance()?;
            let user_supplied_tag = a.octets("HLAtag")?;
            match a.optional_octets(TIME)?.filter(|time| !time.is_empty()) {
                None => Req::DeleteObjectInstanceRequest(DeleteObjectInstanceRequest {
                    object_instance,
                    user_supplied_tag,
                }),
                Some(data) => Req::DeleteObjectInstanceWithTimeRequest(DeleteObjectInstanceWithTimeRequest {
                    object_instance,
                    user_supplied_tag,
                    time: Some(LogicalTime { data }),
                }),
            }
        }
        "HLAlocalDeleteObjectInstance" => {
            Req::LocalDeleteObjectInstanceRequest(LocalDeleteObjectInstanceRequest {
                object_instance: instance()?,
            })
        }
        "HLArequestAttributeTransportationTypeChange" => {
            Req::RequestAttributeTransportationTypeChangeRequest(
                RequestAttributeTransportationTypeChangeRequest {
                    object_instance: instance()?,
                    attributes: attributes(required(attribute_list()?, "HLAattributeList")?),
                    transportation_type: transportation()?,
                },
            )
        }
        "HLArequestInteractionTransportationTypeChange" => {
            Req::RequestInteractionTransportationTypeChangeRequest(
                RequestInteractionTransportationTypeChangeRequest {
                    interaction_class: interaction()?,
                    transportation_type: transportation()?,
                },
            )
        }
        "HLAunconditionalAttributeOwnershipDivestiture" => {
            Req::UnconditionalAttributeOwnershipDivestitureRequest(
                UnconditionalAttributeOwnershipDivestitureRequest {
                    object_instance: instance()?,
                    attributes: attributes(required(attribute_list()?, "HLAattributeList")?),
                    user_supplied_tag: Bytes::new(),
                },
            )
        }
        "HLAenableTimeRegulation" => {
            Req::EnableTimeRegulationRequest(EnableTimeRegulationRequest { lookahead: lookahead()? })
        }
        "HLAdisableTimeRegulation" => Req::DisableTimeRegulationRequest(DisableTimeRegulationRequest {}),
        "HLAenableTimeConstrained" => Req::EnableTimeConstrainedRequest(EnableTimeConstrainedRequest {}),
        "HLAdisableTimeConstrained" => Req::DisableTimeConstrainedRequest(DisableTimeConstrainedRequest {}),
        "HLAtimeAdvanceRequest" => {
            Req::TimeAdvanceRequestRequest(TimeAdvanceRequestRequest { time: time()? })
        }
        "HLAtimeAdvanceRequestAvailable" => {
            Req::TimeAdvanceRequestAvailableRequest(TimeAdvanceRequestAvailableRequest { time: time()? })
        }
        "HLAnextMessageRequest" => {
            Req::NextMessageRequestRequest(NextMessageRequestRequest { time: time()? })
        }
        "HLAnextMessageRequestAvailable" => {
            Req::NextMessageRequestAvailableRequest(NextMessageRequestAvailableRequest { time: time()? })
        }
        "HLAflushQueueRequest" => Req::FlushQueueRequestRequest(FlushQueueRequestRequest { time: time()? }),
        "HLAenableAsynchronousDelivery" => {
            Req::EnableAsynchronousDeliveryRequest(EnableAsynchronousDeliveryRequest {})
        }
        "HLAdisableAsynchronousDelivery" => {
            Req::DisableAsynchronousDeliveryRequest(DisableAsynchronousDeliveryRequest {})
        }
        "HLAmodifyLookahead" => {
            Req::ModifyLookaheadRequest(ModifyLookaheadRequest { lookahead: lookahead()? })
        }
        "HLAchangeAttributeOrderType" => {
            Req::ChangeAttributeOrderTypeRequest(ChangeAttributeOrderTypeRequest {
                object_instance: instance()?,
                attributes: attributes(required(attribute_list()?, "HLAattributeList")?),
                order_type: order_type(a)?,
            })
        }
        "HLAchangeInteractionOrderType" => {
            Req::ChangeInteractionOrderTypeRequest(ChangeInteractionOrderTypeRequest {
                interaction_class: interaction()?,
                order_type: order_type(a)?,
            })
        }
        _ => return Ok(None),
    };
    Ok(Some(request))
}

/// `HLAsendOrder`: the enumerators of `HLAorderType` are 1 and 2 in the MIM, 0 and 1 in the Federate
/// Protocol. The services have no exception for another number (8.24, 8.26): it is a parameter that is
/// not correctly formatted.
fn order_type(a: &Received) -> Decoded<i32> {
    const PARAMETER: &str = "HLAsendOrder";
    match a.enumerator_number(PARAMETER, "HLAorderType")? {
        1 => Ok(proto::OrderType::Receive as i32),
        2 => Ok(proto::OrderType::Timestamp as i32),
        other => Err(Fault::Parameter(format!(
            "parameter {PARAMETER} is not an enumerator of HLAorderType: {other}"
        ))),
    }
}
