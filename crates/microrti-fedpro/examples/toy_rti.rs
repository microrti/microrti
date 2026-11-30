//! A toy RTI behind the Federate Protocol server role, for interoperability smoke tests with
//! third-party federate libraries while the real RTI is not available.
//!
//! It is **not** an RTI: it reads no FOM (every class, attribute and parameter name is accepted and
//! given a handle), checks no precondition and knows only the services of the scripted scenario in
//! `interop/pitch-fedpro`: connect, list / create / join / resign / destroy, name to handle look-ups,
//! publish / subscribe, register / update / delete, interactions, a synchronization point and a
//! simplistic time management (regulation and constrained are granted at once, a time advance request
//! first delivers the timestamped interactions that are due). Every other service is answered with an
//! `RTIinternalError` exception.
//!
//! ```text
//! cargo run -p microrti-fedpro --example toy_rti -- --tcp 127.0.0.1:15164 --ws 127.0.0.1:15180
//! ```
//!
//! Options: `--tcp ADDR`, `--ws ADDR`, `--tls ADDR`, `--wss ADDR` (a self-signed certificate for
//! `localhost` is generated), `--reliable-handle HEX` (wire form of the `HLAreliable` transportation
//! type handle put into callbacks, default `00000001`), `--heart SECONDS` (`RTI_TIMEOUT_HEART`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use microrti_fedpro::{
    CallbackSender, CloseReason, ListenerConfig, RtiService, Server, ServerConfig, ServerTls, SessionId,
};
use microrti_proto as pb;
use microrti_proto::call_request::CallRequest as Call;
use microrti_proto::call_response::CallResponse as Reply;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::callback_response::CallbackResponse as CallbackOutcome;
use microrti_proto::fom_module::FomModule;

/// An HLA exception: standard name and details.
type Refusal = (&'static str, String);

fn refuse<T>(name: &'static str, details: impl Into<String>) -> Result<T, Refusal> {
    Err((name, details.into()))
}

struct Instance {
    class: Bytes,
    name: String,
    owner: SessionId,
}

#[derive(Default)]
struct Federation {
    integer_time: bool,
    handles: BTreeMap<String, u32>,
    members: BTreeSet<SessionId>,
    next_federate: u32,
    next_instance: u64,
    instances: BTreeMap<u64, Instance>,
    /// Synchronization point label -> members that have not achieved it yet.
    sync_points: BTreeMap<String, BTreeSet<SessionId>>,
}

impl Federation {
    fn time_name(&self) -> &'static str {
        if self.integer_time { "HLAinteger64Time" } else { "HLAfloat64Time" }
    }

    /// The handle of a named FOM element; any name is accepted and gets the next free handle.
    fn handle(&mut self, kind: &str, scope: &[u8], name: &str) -> Bytes {
        let key = format!("{kind}/{}/{name}", hex(scope));
        let next = u32::try_from(self.handles.len()).unwrap_or(u32::MAX).saturating_add(1);
        let handle = *self.handles.entry(key).or_insert(next);
        Bytes::copy_from_slice(&handle.to_be_bytes())
    }

    fn encode_time(&self, time: i64) -> pb::LogicalTime {
        let data = if self.integer_time { time.to_be_bytes() } else { (time as f64).to_be_bytes() };
        pb::LogicalTime { data: Bytes::copy_from_slice(&data) }
    }

    fn decode_time(&self, data: &[u8]) -> Result<i64, Refusal> {
        let Ok(bytes) = <[u8; 8]>::try_from(data) else {
            return refuse("InvalidLogicalTime", format!("{} bytes instead of 8", data.len()));
        };
        Ok(if self.integer_time { i64::from_be_bytes(bytes) } else { f64::from_be_bytes(bytes) as i64 })
    }
}

#[derive(Default)]
struct Membership {
    federation: String,
    federate: u32,
    object_classes: BTreeSet<Bytes>,
    interaction_classes: BTreeSet<Bytes>,
    time: i64,
    constrained: bool,
    /// Timestamped interactions waiting for a time advance, with their timestamps.
    pending: Vec<(i64, pb::ReceiveInteractionWithTime)>,
}

struct Peer {
    callbacks: CallbackSender,
    member: Option<Membership>,
}

#[derive(Default)]
struct State {
    peers: BTreeMap<SessionId, Peer>,
    federations: BTreeMap<String, Federation>,
}

struct ToyRti {
    state: Mutex<State>,
    reliable: Bytes,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

fn federate_handle(federate: u32) -> pb::FederateHandle {
    pb::FederateHandle { data: Bytes::copy_from_slice(&federate.to_be_bytes()) }
}

fn instance_handle(instance: u64) -> pb::ObjectInstanceHandle {
    pb::ObjectInstanceHandle { data: Bytes::copy_from_slice(&instance.to_be_bytes()) }
}

fn instance_number(handle: Option<&pb::ObjectInstanceHandle>) -> Result<u64, Refusal> {
    match handle.map(|handle| <[u8; 8]>::try_from(&handle.data[..])) {
        Some(Ok(bytes)) => Ok(u64::from_be_bytes(bytes)),
        _ => refuse("ObjectInstanceNotKnown", "the object instance handle is not 8 bytes long"),
    }
}

/// Says how a FOM module was passed (12.13.3.3 a), for the log.
fn describe_module(module: Option<&pb::FomModule>) -> String {
    match module.and_then(|module| module.fom_module.as_ref()) {
        Some(FomModule::File(file)) => format!("file '{}', {} bytes", file.name, file.content.len()),
        Some(FomModule::Url(url)) => format!("URL '{url}'"),
        Some(FomModule::CompressedModule(archive)) => {
            // Local file header of the first ZIP entry: flags at 6, method at 8, name length at 26.
            let field =
                |at: usize| archive.get(at..at + 2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            let entry = match (archive.starts_with(b"PK\x03\x04"), field(6), field(8), field(26)) {
                (true, Some(flags), Some(method), Some(name_length)) => {
                    let name = archive.get(30..30 + usize::from(name_length)).unwrap_or_default();
                    format!(
                        "first entry '{}', method {method}, flags {flags:#06x}",
                        String::from_utf8_lossy(name)
                    )
                }
                _ => "not a ZIP local file header".to_owned(),
            };
            format!("ZIP archive, {} bytes, {entry}", archive.len())
        }
        None => "missing".to_owned(),
    }
}

impl State {
    fn send(&self, to: SessionId, callback: Callback) {
        if let Some(peer) = self.peers.get(&to) {
            // A closed session only means that the federate is gone.
            let _ = peer.callbacks.send(pb::CallbackRequest { callback_request: Some(callback) });
        }
    }

    fn member(&self, session: SessionId) -> Result<&Membership, Refusal> {
        match self.peers.get(&session).and_then(|peer| peer.member.as_ref()) {
            Some(member) => Ok(member),
            None => refuse("FederateNotExecutionMember", "the federate has not joined"),
        }
    }

    fn member_mut(&mut self, session: SessionId) -> Result<&mut Membership, Refusal> {
        match self.peers.get_mut(&session).and_then(|peer| peer.member.as_mut()) {
            Some(member) => Ok(member),
            None => refuse("FederateNotExecutionMember", "the federate has not joined"),
        }
    }

    fn federation_of(&mut self, session: SessionId) -> Result<&mut Federation, Refusal> {
        let name = self.member(session)?.federation.clone();
        match self.federations.get_mut(&name) {
            Some(federation) => Ok(federation),
            None => refuse("RTIinternalError", "the federation execution is gone"),
        }
    }

    /// The other members of the federation of `session` for which `wanted` holds.
    fn others(&self, session: SessionId, wanted: impl Fn(&Membership) -> bool) -> Vec<SessionId> {
        let Ok(own) = self.member(session) else { return Vec::new() };
        let mut found = Vec::new();
        for (id, peer) in &self.peers {
            if let Some(member) = &peer.member
                && *id != session
                && member.federation == own.federation
                && wanted(member)
            {
                found.push(*id);
            }
        }
        found
    }

    fn create(
        &mut self,
        name: String,
        module: Option<&pb::FomModule>,
        time: Option<&str>,
    ) -> Result<(), Refusal> {
        eprintln!("toy-rti: create '{name}', FOM module: {}", describe_module(module));
        let integer_time = match time {
            None | Some("" | "HLAfloat64Time") => false,
            Some("HLAinteger64Time") => true,
            Some(other) => return refuse("CouldNotCreateLogicalTimeFactory", other),
        };
        if self.federations.contains_key(&name) {
            return refuse("FederationExecutionAlreadyExists", name);
        }
        self.federations.insert(name, Federation { integer_time, ..Federation::default() });
        Ok(())
    }

    fn join(&mut self, session: SessionId, federation_name: String) -> Result<pb::JoinResult, Refusal> {
        if self.member(session).is_ok() {
            return refuse("FederateAlreadyExecutionMember", "already joined");
        }
        let Some(federation) = self.federations.get_mut(&federation_name) else {
            return refuse("FederationExecutionDoesNotExist", federation_name);
        };
        federation.next_federate += 1;
        federation.members.insert(session);
        let federate = federation.next_federate;
        let result = pb::JoinResult {
            federate_handle: Some(federate_handle(federate)),
            logical_time_implementation_name: federation.time_name().to_owned(),
        };
        if let Some(peer) = self.peers.get_mut(&session) {
            peer.member = Some(Membership { federation: federation_name, federate, ..Membership::default() });
        }
        Ok(result)
    }

    /// Resign, also used when a session ends: the objects of the federate are removed.
    fn resign(&mut self, session: SessionId) -> Result<(), Refusal> {
        let federate = self.member(session)?.federate;
        let federation = self.federation_of(session)?;
        federation.members.remove(&session);
        let mut owned = Vec::new();
        federation.instances.retain(|number, instance| {
            if instance.owner == session {
                owned.push((*number, instance.class.clone()));
            }
            instance.owner != session
        });
        for (number, class) in owned {
            for other in self.others(session, |member| member.object_classes.contains(&class)) {
                let removal = pb::RemoveObjectInstance {
                    object_instance: Some(instance_handle(number)),
                    user_supplied_tag: Bytes::new(),
                    producing_federate: Some(federate_handle(federate)),
                };
                self.send(other, Callback::RemoveObjectInstance(removal));
            }
        }
        if let Some(peer) = self.peers.get_mut(&session) {
            peer.member = None;
        }
        Ok(())
    }

    fn execute(&mut self, rti: &ToyRti, session: SessionId, call: Call) -> Result<Reply, Refusal> {
        let applied = || pb::ConfigurationResult {
            configuration_used: false,
            address_used: false,
            additional_settings_result_code: pb::AdditionalSettingsResultCode::SettingsIgnored as i32,
            message: "toy RTI".to_owned(),
        };
        let transportation = || Some(pb::TransportationTypeHandle { data: rti.reliable.clone() });
        Ok(match call {
            Call::ConnectRequest(_) => {
                Reply::ConnectResponse(pb::ConnectResponse { configuration_result: Some(applied()) })
            }
            Call::ConnectWithConfigurationRequest(request) => {
                eprintln!("toy-rti: connect with {:?}", request.rti_configuration);
                Reply::ConnectWithConfigurationResponse(pb::ConnectWithConfigurationResponse {
                    configuration_result: Some(applied()),
                })
            }
            Call::DisconnectRequest(_) => {
                if self.member(session).is_ok() {
                    return refuse("FederateIsExecutionMember", "resign first");
                }
                Reply::DisconnectResponse(pb::DisconnectResponse::default())
            }
            Call::ListFederationExecutionsRequest(_) => {
                let report = pb::FederationExecutionInformationSet {
                    federation_execution_information: self
                        .federations
                        .iter()
                        .map(|(name, federation)| pb::FederationExecutionInformation {
                            federation_execution_name: name.clone(),
                            logical_time_implementation_name: federation.time_name().to_owned(),
                        })
                        .collect(),
                };
                self.send(
                    session,
                    Callback::ReportFederationExecutions(pb::ReportFederationExecutions {
                        report: Some(report),
                    }),
                );
                Reply::ListFederationExecutionsResponse(pb::ListFederationExecutionsResponse::default())
            }
            Call::CreateFederationExecutionRequest(request) => {
                self.create(request.federation_name, request.fom_module.as_ref(), None)?;
                Reply::CreateFederationExecutionResponse(pb::CreateFederationExecutionResponse::default())
            }
            Call::CreateFederationExecutionWithTimeRequest(request) => {
                let time = request.logical_time_implementation_name.as_str();
                self.create(request.federation_name, request.fom_module.as_ref(), Some(time))?;
                Reply::CreateFederationExecutionWithTimeResponse(
                    pb::CreateFederationExecutionWithTimeResponse::default(),
                )
            }
            Call::DestroyFederationExecutionRequest(request) => {
                match self.federations.get(&request.federation_name) {
                    None => return refuse("FederationExecutionDoesNotExist", request.federation_name),
                    Some(federation) if !federation.members.is_empty() => {
                        return refuse("FederatesCurrentlyJoined", request.federation_name);
                    }
                    Some(_) => self.federations.remove(&request.federation_name),
                };
                Reply::DestroyFederationExecutionResponse(pb::DestroyFederationExecutionResponse::default())
            }
            Call::JoinFederationExecutionWithNameRequest(request) => {
                let result = self.join(session, request.federation_name)?;
                Reply::JoinFederationExecutionWithNameResponse(pb::JoinFederationExecutionWithNameResponse {
                    result: Some(result),
                })
            }
            Call::ResignFederationExecutionRequest(_) => {
                self.resign(session)?;
                Reply::ResignFederationExecutionResponse(pb::ResignFederationExecutionResponse::default())
            }
            Call::GetObjectClassHandleRequest(request) => {
                let data =
                    self.federation_of(session)?.handle("object class", &[], &request.object_class_name);
                Reply::GetObjectClassHandleResponse(pb::GetObjectClassHandleResponse {
                    result: Some(pb::ObjectClassHandle { data }),
                })
            }
            Call::GetAttributeHandleRequest(request) => {
                // One handle per attribute name: an inherited attribute keeps its handle in subclasses.
                let data = self.federation_of(session)?.handle("attribute", &[], &request.attribute_name);
                Reply::GetAttributeHandleResponse(pb::GetAttributeHandleResponse {
                    result: Some(pb::AttributeHandle { data }),
                })
            }
            Call::GetInteractionClassHandleRequest(request) => {
                let name = &request.interaction_class_name;
                let data = self.federation_of(session)?.handle("interaction class", &[], name);
                Reply::GetInteractionClassHandleResponse(pb::GetInteractionClassHandleResponse {
                    result: Some(pb::InteractionClassHandle { data }),
                })
            }
            Call::GetParameterHandleRequest(request) => {
                let scope = request.interaction_class.map(|class| class.data).unwrap_or_default();
                let data = self.federation_of(session)?.handle("parameter", &scope, &request.parameter_name);
                Reply::GetParameterHandleResponse(pb::GetParameterHandleResponse {
                    result: Some(pb::ParameterHandle { data }),
                })
            }
            Call::PublishObjectClassAttributesRequest(_) => {
                self.member(session)?;
                Reply::PublishObjectClassAttributesResponse(
                    pb::PublishObjectClassAttributesResponse::default(),
                )
            }
            Call::PublishInteractionClassRequest(_) => {
                self.member(session)?;
                Reply::PublishInteractionClassResponse(pb::PublishInteractionClassResponse::default())
            }
            Call::SubscribeObjectClassAttributesRequest(request) => {
                let class = request.object_class.map(|class| class.data).unwrap_or_default();
                self.member_mut(session)?.object_classes.insert(class);
                Reply::SubscribeObjectClassAttributesResponse(
                    pb::SubscribeObjectClassAttributesResponse::default(),
                )
            }
            Call::SubscribeInteractionClassRequest(request) => {
                let class = request.interaction_class.map(|class| class.data).unwrap_or_default();
                self.member_mut(session)?.interaction_classes.insert(class);
                Reply::SubscribeInteractionClassResponse(pb::SubscribeInteractionClassResponse::default())
            }
            Call::RegisterObjectInstanceRequest(request) => {
                let federate = self.member(session)?.federate;
                let class = request.object_class.map(|class| class.data).unwrap_or_default();
                let federation = self.federation_of(session)?;
                federation.next_instance += 1;
                let number = federation.next_instance;
                let name = format!("HLAobjectInstance_{number}");
                let instance = Instance { class: class.clone(), name: name.clone(), owner: session };
                federation.instances.insert(number, instance);
                for other in self.others(session, |member| member.object_classes.contains(&class)) {
                    let discovery = pb::DiscoverObjectInstance {
                        object_instance: Some(instance_handle(number)),
                        object_class: Some(pb::ObjectClassHandle { data: class.clone() }),
                        object_instance_name: name.clone(),
                        producing_federate: Some(federate_handle(federate)),
                    };
                    self.send(other, Callback::DiscoverObjectInstance(discovery));
                }
                Reply::RegisterObjectInstanceResponse(pb::RegisterObjectInstanceResponse {
                    result: Some(instance_handle(number)),
                })
            }
            Call::GetObjectInstanceNameRequest(request) => {
                let number = instance_number(request.object_instance.as_ref())?;
                match self.federation_of(session)?.instances.get(&number) {
                    Some(instance) => {
                        Reply::GetObjectInstanceNameResponse(pb::GetObjectInstanceNameResponse {
                            result: instance.name.clone(),
                        })
                    }
                    None => return refuse("ObjectInstanceNotKnown", number.to_string()),
                }
            }
            Call::UpdateAttributeValuesRequest(request) => {
                let federate = self.member(session)?.federate;
                let number = instance_number(request.object_instance.as_ref())?;
                let Some(instance) = self.federation_of(session)?.instances.get(&number) else {
                    return refuse("ObjectInstanceNotKnown", number.to_string());
                };
                let class = instance.class.clone();
                for other in self.others(session, |member| member.object_classes.contains(&class)) {
                    let reflection = pb::ReflectAttributeValues {
                        object_instance: request.object_instance.clone(),
                        attribute_values: request.attribute_values.clone(),
                        user_supplied_tag: request.user_supplied_tag.clone(),
                        transportation_type: transportation(),
                        producing_federate: Some(federate_handle(federate)),
                        optional_sent_regions: None,
                    };
                    self.send(other, Callback::ReflectAttributeValues(reflection));
                }
                Reply::UpdateAttributeValuesResponse(pb::UpdateAttributeValuesResponse::default())
            }
            Call::DeleteObjectInstanceRequest(request) => {
                let federate = self.member(session)?.federate;
                let number = instance_number(request.object_instance.as_ref())?;
                let Some(instance) = self.federation_of(session)?.instances.remove(&number) else {
                    return refuse("ObjectInstanceNotKnown", number.to_string());
                };
                for other in self.others(session, |member| member.object_classes.contains(&instance.class)) {
                    let removal = pb::RemoveObjectInstance {
                        object_instance: request.object_instance.clone(),
                        user_supplied_tag: request.user_supplied_tag.clone(),
                        producing_federate: Some(federate_handle(federate)),
                    };
                    self.send(other, Callback::RemoveObjectInstance(removal));
                }
                Reply::DeleteObjectInstanceResponse(pb::DeleteObjectInstanceResponse::default())
            }
            Call::SendInteractionRequest(request) => {
                let federate = self.member(session)?.federate;
                let class = request.interaction_class.clone().map(|class| class.data).unwrap_or_default();
                for other in self.others(session, |member| member.interaction_classes.contains(&class)) {
                    let interaction = pb::ReceiveInteraction {
                        interaction_class: request.interaction_class.clone(),
                        parameter_values: request.parameter_values.clone(),
                        user_supplied_tag: request.user_supplied_tag.clone(),
                        transportation_type: transportation(),
                        producing_federate: Some(federate_handle(federate)),
                        optional_sent_regions: None,
                    };
                    self.send(other, Callback::ReceiveInteraction(interaction));
                }
                Reply::SendInteractionResponse(pb::SendInteractionResponse::default())
            }
            Call::SendInteractionWithTimeRequest(request) => {
                let federate = self.member(session)?.federate;
                let data = request.time.as_ref().map(|time| time.data.clone()).unwrap_or_default();
                let stamp = self.federation_of(session)?.decode_time(&data)?;
                let class = request.interaction_class.clone().map(|class| class.data).unwrap_or_default();
                for other in self.others(session, |member| member.interaction_classes.contains(&class)) {
                    let constrained = self.member(other).is_ok_and(|member| member.constrained);
                    let received =
                        if constrained { pb::OrderType::Timestamp } else { pb::OrderType::Receive };
                    let interaction = pb::ReceiveInteractionWithTime {
                        interaction_class: request.interaction_class.clone(),
                        parameter_values: request.parameter_values.clone(),
                        user_supplied_tag: request.user_supplied_tag.clone(),
                        transportation_type: transportation(),
                        producing_federate: Some(federate_handle(federate)),
                        optional_sent_regions: None,
                        time: request.time.clone(),
                        sent_order_type: pb::OrderType::Timestamp as i32,
                        received_order_type: received as i32,
                        optional_retraction: None,
                    };
                    if constrained {
                        self.member_mut(other)?.pending.push((stamp, interaction));
                    } else {
                        self.send(other, Callback::ReceiveInteractionWithTime(interaction));
                    }
                }
                Reply::SendInteractionWithTimeResponse(pb::SendInteractionWithTimeResponse {
                    result: Some(pb::MessageRetractionReturn {
                        retraction_handle_is_valid: false,
                        message_retraction_handle: None,
                    }),
                })
            }
            Call::EnableTimeRegulationRequest(_) => {
                let now = self.member(session)?.time;
                let time = Some(self.federation_of(session)?.encode_time(now));
                self.send(session, Callback::TimeRegulationEnabled(pb::TimeRegulationEnabled { time }));
                Reply::EnableTimeRegulationResponse(pb::EnableTimeRegulationResponse::default())
            }
            Call::EnableTimeConstrainedRequest(_) => {
                let member = self.member_mut(session)?;
                member.constrained = true;
                let now = member.time;
                let time = Some(self.federation_of(session)?.encode_time(now));
                self.send(session, Callback::TimeConstrainedEnabled(pb::TimeConstrainedEnabled { time }));
                Reply::EnableTimeConstrainedResponse(pb::EnableTimeConstrainedResponse::default())
            }
            Call::TimeAdvanceRequestRequest(request) => {
                let data = request.time.as_ref().map(|time| time.data.clone()).unwrap_or_default();
                let target = self.federation_of(session)?.decode_time(&data)?;
                let member = self.member_mut(session)?;
                if target < member.time {
                    return refuse("LogicalTimeAlreadyPassed", target.to_string());
                }
                member.time = target;
                let mut due = Vec::new();
                member.pending.retain(|(stamp, interaction)| {
                    if *stamp <= target {
                        due.push((*stamp, interaction.clone()));
                    }
                    *stamp > target
                });
                due.sort_by_key(|(stamp, _)| *stamp);
                for (_, interaction) in due {
                    self.send(session, Callback::ReceiveInteractionWithTime(interaction));
                }
                self.send(session, Callback::TimeAdvanceGrant(pb::TimeAdvanceGrant { time: request.time }));
                Reply::TimeAdvanceRequestResponse(pb::TimeAdvanceRequestResponse::default())
            }
            Call::QueryLogicalTimeRequest(_) => {
                let now = self.member(session)?.time;
                let result = Some(self.federation_of(session)?.encode_time(now));
                Reply::QueryLogicalTimeResponse(pb::QueryLogicalTimeResponse { result })
            }
            Call::RegisterFederationSynchronizationPointRequest(request) => {
                let label = request.synchronization_point_label;
                let federation = self.federation_of(session)?;
                let members = federation.members.clone();
                federation.sync_points.insert(label.clone(), members.clone());
                self.send(
                    session,
                    Callback::SynchronizationPointRegistrationSucceeded(
                        pb::SynchronizationPointRegistrationSucceeded {
                            synchronization_point_label: label.clone(),
                        },
                    ),
                );
                for member in members {
                    let announcement = pb::AnnounceSynchronizationPoint {
                        synchronization_point_label: label.clone(),
                        user_supplied_tag: request.user_supplied_tag.clone(),
                    };
                    self.send(member, Callback::AnnounceSynchronizationPoint(announcement));
                }
                Reply::RegisterFederationSynchronizationPointResponse(
                    pb::RegisterFederationSynchronizationPointResponse::default(),
                )
            }
            Call::SynchronizationPointAchievedRequest(request) => {
                let label = request.synchronization_point_label;
                let federation = self.federation_of(session)?;
                let Some(waiting) = federation.sync_points.get_mut(&label) else {
                    return refuse("SynchronizationPointLabelNotAnnounced", label);
                };
                waiting.remove(&session);
                if waiting.is_empty() {
                    federation.sync_points.remove(&label);
                    for member in federation.members.clone() {
                        let synchronized = pb::FederationSynchronized {
                            synchronization_point_label: label.clone(),
                            failed_to_sync_set: Some(pb::FederateHandleSet::default()),
                        };
                        self.send(member, Callback::FederationSynchronized(synchronized));
                    }
                }
                Reply::SynchronizationPointAchievedResponse(
                    pb::SynchronizationPointAchievedResponse::default(),
                )
            }
            other => {
                let text = format!("{other:?}");
                let service = text.split('(').next().unwrap_or_default();
                return refuse("RTIinternalError", format!("the toy RTI does not script {service}"));
            }
        })
    }
}

impl ToyRti {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl RtiService for ToyRti {
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        eprintln!("toy-rti: session {session} opened");
        self.state().peers.insert(session, Peer { callbacks, member: None });
    }

    fn call(&self, session: SessionId, request: pb::CallRequest) -> pb::CallResponse {
        let outcome = match request.call_request {
            Some(call) => self.state().execute(self, session, call),
            None => refuse("RTIinternalError", "the call request names no service"),
        };
        let reply = outcome.unwrap_or_else(|(exception_name, details)| {
            eprintln!("toy-rti: session {session} gets exception {exception_name}: {details}");
            Reply::ExceptionData(pb::ExceptionData { exception_name: exception_name.to_owned(), details })
        });
        pb::CallResponse { call_response: Some(reply) }
    }

    fn callback_response(&self, session: SessionId, _callback: u64, response: pb::CallbackResponse) {
        if let Some(CallbackOutcome::CallbackFailed(exception)) = response.callback_response {
            eprintln!(
                "toy-rti: session {session} failed a callback with {}: {}",
                exception.exception_name, exception.details
            );
        }
    }

    fn session_closed(&self, session: SessionId, reason: CloseReason) {
        eprintln!("toy-rti: session {session} closed: {reason}");
        let mut state = self.state();
        // A federate whose session ends without a resign is resigned by the RTI (12.13.4.4).
        let _ = state.resign(session);
        state.peers.remove(&session);
    }
}

/// The command line: listeners, the transportation type handle and `RTI_TIMEOUT_HEART`.
fn configuration() -> Result<(ServerConfig, Bytes), String> {
    let mut listeners = Vec::new();
    let mut reliable = vec![0, 0, 0, 1];
    let mut heart = None;
    let mut tls: Option<ServerTls> = None;
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        let value = args.next().ok_or_else(|| format!("{option} needs a value"))?;
        let address = || value.parse::<SocketAddr>().map_err(|error| format!("{option} {value}: {error}"));
        let mut certificate = || match &tls {
            Some(material) => Ok(material.clone()),
            None => {
                let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
                let generated =
                    rcgen::generate_simple_self_signed(names).map_err(|error| error.to_string())?;
                let material =
                    ServerTls::from_pem(generated.cert.pem(), generated.signing_key.serialize_pem());
                tls = Some(material.clone());
                Ok::<_, String>(material)
            }
        };
        match option.as_str() {
            "--tcp" => listeners.push(ListenerConfig::tcp(address()?)),
            "--ws" => listeners.push(ListenerConfig::ws(address()?)),
            "--tls" => listeners.push(ListenerConfig::tls(address()?, certificate()?)),
            "--wss" => listeners.push(ListenerConfig::wss(address()?, certificate()?)),
            "--reliable-handle" => {
                reliable = unhex(&value).ok_or_else(|| format!("{option} {value}: not hexadecimal"))?;
            }
            "--heart" => {
                let seconds = value.parse::<u64>().map_err(|error| format!("{option} {value}: {error}"))?;
                heart = Some(Duration::from_secs(seconds));
            }
            _ => return Err(format!("unknown option {option}")),
        }
    }
    if listeners.is_empty() {
        listeners.push(ListenerConfig::tcp(SocketAddr::from(([127, 0, 0, 1], 15164))));
    }
    let mut config = ServerConfig::new(listeners);
    if let Some(heart) = heart {
        config.rti_timeout_heart = heart;
    }
    Ok((config, Bytes::from(reliable)))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (config, reliable) = configuration()?;
    let server = Server::bind(config).await?;
    for address in server.local_addrs() {
        eprintln!("toy-rti: listening on {address}");
    }
    let service = Arc::new(ToyRti { state: Mutex::new(State::default()), reliable });
    server.serve(service).await?;
    Ok(())
}
