//! The `HLAmanager.HLAfederate` object of every joined federate (11.2 a, Tables 8 and 19).
//!
//! Three kinds of attribute, as the MIM declares their update type:
//!
//! * static: the identity of the federate, supplied on request (6.21, 9.13);
//! * conditional: a value that follows a service invocation (temporal state, save and restore state,
//!   switches). Nothing is hooked into those services. A federate whose values may have changed is
//!   marked: every federate after a federation management service, the caller of a time management or
//!   support service, the receiver of a grant or of a save or restore callback, the subject of a MOM
//!   interaction. After the service the
//!   marked federates are compared with what was last reflected and the differences are updated
//!   ([`Federation::refresh_mom_federates`]);
//! * periodic: counters and time values, updated every `HLAreportPeriod` seconds of wall-clock time by
//!   the tick of `adjust.rs`, which owns the period (`HLAsetTiming`).
//!
//! Counters. The sending side is counted where the service is performed (`objects.rs`, `directed.rs`);
//! reflections, discoveries and removals where a callback leaves the federation execution for its
//! federate (`take_staged_deliveries`), received interactions where time management accepts the message
//! for delivery (`TimeHooks::prepare_delivery`), the one point that still has the sent class. A message
//! that waits in a queue is not counted yet. All of it
//! is [`FederateObjects`], a field of `Federation` and with it part of a snapshot.
//!
//! The object instances a federate has updated or reflected are kept one by one while they exist, and as a
//! number per class afterwards (`touched.rs`, [`Federation::forget_departed_instances`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use microrti_encoding::fom::Value;
use microrti_fom::ResignAction;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::objects::MomObject;
use super::touched::TouchedInstances;
use crate::federation::Federation;
use crate::federation::switches::FederateSwitches;
use crate::handles::{
    FederateHandle, InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle, TransportationTypeHandle,
};
use crate::meta::{ServiceGroup, ServiceMeta};

const UNICODE: &str = "HLAunicodeString";
const BOOLEAN: &str = "HLAboolean";
const SWITCH: &str = "HLAswitch";
const COUNT: &str = "HLAcount";
const TIME: &str = "HLAlogicalTime";

/// Counts per transportation type and class, as the reports of Table 18 give them.
pub(super) type CountsBy<C> = BTreeMap<(TransportationTypeHandle, C), u64>;

/// The values of the conditional attributes of one federate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Conditional {
    constrained: bool,
    regulating: bool,
    asynchronous_delivery: bool,
    /// Enumerator value of `HLAfederateState`.
    state: i32,
    advancing: bool,
    switches: FederateSwitches,
}

impl Conditional {
    /// The attributes whose value differs between the two.
    fn changes(&self, earlier: &Self) -> Vec<&'static str> {
        let (now, then) = (&self.switches, &earlier.switches);
        [
            (self.constrained != earlier.constrained, "HLAtimeConstrained"),
            (self.regulating != earlier.regulating, "HLAtimeRegulating"),
            (self.asynchronous_delivery != earlier.asynchronous_delivery, "HLAasynchronousDelivery"),
            (self.state != earlier.state, "HLAfederateState"),
            (self.advancing != earlier.advancing, "HLAtimeManagerState"),
            (
                now.object_class_relevance_advisory != then.object_class_relevance_advisory,
                "HLAobjectClassRelevanceAdvisory",
            ),
            (
                now.attribute_relevance_advisory != then.attribute_relevance_advisory,
                "HLAattributeRelevanceAdvisory",
            ),
            (now.attribute_scope_advisory != then.attribute_scope_advisory, "HLAattributeScopeAdvisory"),
            (
                now.interaction_relevance_advisory != then.interaction_relevance_advisory,
                "HLAinteractionRelevanceAdvisory",
            ),
            (
                now.convey_region_designator_sets != then.convey_region_designator_sets,
                "HLAconveyRegionDesignatorSets",
            ),
            (now.automatic_resign_directive != then.automatic_resign_directive, "HLAautomaticResignAction"),
            (now.service_reporting != then.service_reporting, "HLAserviceReporting"),
            (now.exception_reporting != then.exception_reporting, "HLAexceptionReporting"),
            (
                now.send_service_reports_to_file != then.send_service_reports_to_file,
                "HLAsendServiceReportsToFile",
            ),
        ]
        .into_iter()
        .filter_map(|(changed, name)| changed.then_some(name))
        .collect()
    }
}

/// What MOM keeps about one joined federate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FederateRecord {
    /// The conditional values as they were last reflected; `None` until the first comparison.
    reflected: Option<Conditional>,
    /// Wall-clock time in the Time Granted and Time Advancing states, each since the last update of
    /// its attribute.
    granted: Duration,
    advancing: Duration,
    /// Successful Update Attribute Values invocations, and per transportation type and registered class.
    pub(super) updates_sent: u64,
    pub(super) updates_by: CountsBy<ObjectClassHandle>,
    /// The object instances the federate has updated.
    pub(super) instances_updated: TouchedInstances,
    /// Reflect Attribute Values † invocations, and per transportation type and registered class.
    pub(super) reflections_received: u64,
    pub(super) reflections_by: CountsBy<ObjectClassHandle>,
    /// The object instances the federate has reflected.
    pub(super) instances_reflected: TouchedInstances,
    /// Interactions per transportation type and sent class.
    pub(super) interactions_sent: CountsBy<InteractionClassHandle>,
    pub(super) interactions_received: CountsBy<InteractionClassHandle>,
    pub(super) directed_sent: CountsBy<InteractionClassHandle>,
    pub(super) directed_received: CountsBy<InteractionClassHandle>,
    deleted: u64,
    removed: u64,
    registered: u64,
    discovered: u64,
}

fn total<C>(counts: &CountsBy<C>) -> u64 {
    counts.values().sum()
}

/// The MOM state behind the HLAfederate objects of a federation execution.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct FederateObjects {
    records: BTreeMap<FederateHandle, FederateRecord>,
    /// The federates whose conditional attributes may have changed since the last comparison.
    #[serde(skip)]
    marked: BTreeSet<FederateHandle>,
    /// The wall-clock time of the federation execution up to which the temporal states are accounted;
    /// `None` after a restore, which does not roll the wall clock back.
    #[serde(skip)]
    accounted: Option<Duration>,
    /// What the running service performed, counted when its callbacks are committed.
    #[serde(skip)]
    staged: Vec<Sent>,
    /// The object instances that left the federation execution since the last commit.
    #[serde(skip)]
    departed: Vec<ObjectInstanceHandle>,
    /// The federates whose tables may name object instances that left the federation execution earlier.
    #[serde(skip)]
    behind: BTreeSet<FederateHandle>,
}

/// Something a federate did that a counter follows. It is staged like the callbacks of the service: a
/// service that answers with an exception was not successfully invoked and counts for nothing.
#[derive(Clone, Debug)]
enum Sent {
    Registration(FederateHandle),
    Deletion(FederateHandle),
    Update {
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        class: ObjectClassHandle,
        transportations: BTreeSet<TransportationTypeHandle>,
    },
    Interaction {
        sender: FederateHandle,
        class: InteractionClassHandle,
        transportation: TransportationTypeHandle,
        directed: bool,
    },
}

// The marks and the tick instant are transient: they say nothing about the federation execution.
impl PartialEq for FederateObjects {
    fn eq(&self, other: &Self) -> bool {
        self.records == other.records
    }
}

impl FederateObjects {
    fn record(&mut self, federate: FederateHandle) -> &mut FederateRecord {
        self.records.entry(federate).or_default()
    }

    /// What is kept about a federate; `None` when nothing was ever counted for it.
    pub(super) fn get(&self, federate: FederateHandle) -> Option<&FederateRecord> {
        self.records.get(&federate)
    }

    /// The conditional attributes of the federate are compared after the running service.
    pub(super) fn mark(&mut self, federate: FederateHandle) {
        self.marked.insert(federate);
    }

    /// Register Object Instance, with or without regions (6.8, 9.5), is performed for the federate.
    pub(crate) fn count_registration(&mut self, federate: FederateHandle) {
        self.staged.push(Sent::Registration(federate));
    }

    /// Delete Object Instance (6.16) is performed for a federate; `None` is the RTI.
    pub(crate) fn count_deletion(&mut self, deleter: Option<FederateHandle>) {
        self.staged.extend(deleter.map(Sent::Deletion));
    }

    /// Update Attribute Values (6.10) is performed: one invocation, counted once for every
    /// transportation type its passels use.
    pub(crate) fn count_update(
        &mut self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        class: ObjectClassHandle,
        transportations: BTreeSet<TransportationTypeHandle>,
    ) {
        self.staged.push(Sent::Update { sender, instance, class, transportations });
    }

    /// An object instance left the federation execution: after the running service it is only counted.
    pub(crate) fn instance_departed(&mut self, instance: ObjectInstanceHandle) {
        self.departed.push(instance);
    }

    /// Federation restore: the tables are the ones of the save, written by an RTI that may have kept the
    /// object instances that were gone.
    pub(super) fn compare_all_instances(&mut self) {
        self.behind = self.records.keys().copied().collect();
    }

    /// Send Interaction, with or without regions (6.12, 9.12), is performed.
    pub(crate) fn count_interaction(
        &mut self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        transportation: TransportationTypeHandle,
    ) {
        self.staged.push(Sent::Interaction { sender, class, transportation, directed: false });
    }

    /// Send Directed Interaction (6.14) is performed.
    pub(crate) fn count_directed_interaction(
        &mut self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        transportation: TransportationTypeHandle,
    ) {
        self.staged.push(Sent::Interaction { sender, class, transportation, directed: true });
    }

    /// A Receive Interaction † or Receive Directed Interaction † invocation was accepted for the
    /// federate (it passed the subscriptions of the moment of receipt), counted by the class
    /// [`sent_interaction`] read before the received class replaced it.
    pub(crate) fn count_received_interaction(
        &mut self,
        receiver: FederateHandle,
        sent: Option<SentInteraction>,
    ) {
        let Some((directed, key)) = sent else { return };
        let record = self.record(receiver);
        let counts = if directed { &mut record.directed_received } else { &mut record.interactions_received };
        *counts.entry(key).or_default() += 1;
    }

    /// The running service succeeded: what it performed is counted.
    fn commit(&mut self) {
        for sent in std::mem::take(&mut self.staged) {
            match sent {
                Sent::Registration(federate) => self.record(federate).registered += 1,
                Sent::Deletion(federate) => self.record(federate).deleted += 1,
                Sent::Update { sender, instance, class, transportations } => {
                    let record = self.record(sender);
                    record.updates_sent += 1;
                    record.instances_updated.insert(instance, class);
                    for transportation in transportations {
                        *record.updates_by.entry((transportation, class)).or_default() += 1;
                    }
                }
                Sent::Interaction { sender, class, transportation, directed } => {
                    let record = self.record(sender);
                    let counts =
                        if directed { &mut record.directed_sent } else { &mut record.interactions_sent };
                    *counts.entry((transportation, class)).or_default() += 1;
                }
            }
        }
    }

    /// The running service answered with an exception: it counts for nothing.
    pub(crate) fn discard(&mut self) {
        self.staged.clear();
    }
}

/// Whether an interaction is directed, its transportation type and its class.
pub(crate) type SentInteraction = (bool, (TransportationTypeHandle, InteractionClassHandle));

/// What the counters keep of an interaction callback as the sending service built it: the class is
/// still the sent class (6.1.7). `None` for any other callback.
pub(crate) fn sent_interaction(callback: &Callback) -> Option<SentInteraction> {
    let (directed, class, transportation) = match callback {
        Callback::ReceiveInteraction(m) => (false, &m.interaction_class, &m.transportation_type),
        Callback::ReceiveInteractionWithTime(m) => (false, &m.interaction_class, &m.transportation_type),
        Callback::ReceiveDirectedInteraction(m) => (true, &m.interaction_class, &m.transportation_type),
        Callback::ReceiveDirectedInteractionWithTime(m) => {
            (true, &m.interaction_class, &m.transportation_type)
        }
        _ => return None,
    };
    let class = InteractionClassHandle::from_proto(class.as_ref())?;
    Some((directed, (TransportationTypeHandle::from_proto(transportation.as_ref())?, class)))
}

fn switch(enabled: bool) -> Option<(&'static str, Value)> {
    Some((SWITCH, Value::enumerator_value(i32::from(enabled))))
}

fn boolean(value: bool) -> Option<(&'static str, Value)> {
    Some((BOOLEAN, Value::enumerator_value(i32::from(value))))
}

/// A count as `HLAcount`, which is a 32-bit signed integer: a larger count stays at its maximum.
pub(super) fn count_value(count: u64) -> Value {
    Value::integer(i32::try_from(count).unwrap_or(i32::MAX))
}

fn count(value: u64) -> Option<(&'static str, Value)> {
    Some((COUNT, count_value(value)))
}

fn milliseconds(duration: Duration) -> Option<(&'static str, Value)> {
    Some(("HLAmsec", Value::integer(i32::try_from(duration.as_millis()).unwrap_or(i32::MAX))))
}

/// Enumerator value of `HLAresignAction` (Table 14).
fn resign_action_value(action: ResignAction) -> i32 {
    match action {
        ResignAction::UnconditionallyDivestAttributes => 0,
        ResignAction::DeleteObjects => 1,
        ResignAction::CancelPendingOwnershipAcquisitions => 2,
        ResignAction::DeleteObjectsThenDivest => 3,
        ResignAction::CancelThenDeleteThenDivest => 4,
        ResignAction::NoAction => 5,
    }
}

/// The MIM data type and the current value of a predefined attribute of the HLAfederate object of
/// `subject`, by attribute name: the delegate of `Federation::mom_attribute_value`. A value the federate
/// does not have (11.4.1 d 1) is an empty array.
pub(super) fn attribute_value(
    federation: &Federation,
    subject: FederateHandle,
    name: &str,
) -> Option<(&'static str, Value)> {
    let federate = federation.federate(subject)?;
    let empty = FederateRecord::default();
    let record = federation.mom_federates.get(subject).unwrap_or(&empty);
    let time = || federation.time_status(subject);
    let undefined = || Value::bytes(Vec::new());
    match name {
        // Static.
        "HLAfederateHandle" => Some(("HLAfederateHandle", Value::handle(subject.encode().to_vec()))),
        "HLAfederateName" => Some((UNICODE, Value::string(federate.name()))),
        "HLAfederateType" => Some((UNICODE, Value::string(federate.federate_type()))),
        // What the host of the engine said when it opened the connection; empty when it said nothing.
        "HLAfederateHost" => Some((UNICODE, Value::string(federation.mom_federate_host(subject)))),
        "HLARTIversion" => Some((UNICODE, Value::string(env!("CARGO_PKG_VERSION")))),
        "HLAFOMmoduleDesignatorList" => {
            let designators = federation.federate_module_designators(subject);
            Some(("HLAmoduleDesignatorList", Value::array(designators.into_iter().map(Value::string))))
        }
        // Conditional.
        "HLAtimeConstrained" => boolean(time()?.constrained),
        "HLAtimeRegulating" => boolean(time()?.regulating),
        "HLAasynchronousDelivery" => boolean(time()?.asynchronous_delivery),
        "HLAfederateState" => {
            let state = federation.coordination.federate_state(subject).mom_value();
            Some(("HLAfederateState", Value::enumerator_value(state)))
        }
        "HLAtimeManagerState" => {
            Some(("HLAtimeState", Value::enumerator_value(i32::from(time()?.advancing.is_some()))))
        }
        "HLAobjectClassRelevanceAdvisory" => switch(federate.switches.object_class_relevance_advisory),
        "HLAattributeRelevanceAdvisory" => switch(federate.switches.attribute_relevance_advisory),
        "HLAattributeScopeAdvisory" => switch(federate.switches.attribute_scope_advisory),
        "HLAinteractionRelevanceAdvisory" => switch(federate.switches.interaction_relevance_advisory),
        "HLAconveyRegionDesignatorSets" => switch(federate.switches.convey_region_designator_sets),
        "HLAautomaticResignAction" => {
            let action = resign_action_value(federate.switches.automatic_resign_directive);
            Some(("HLAresignAction", Value::enumerator_value(action)))
        }
        "HLAserviceReporting" => switch(federate.switches.service_reporting),
        "HLAexceptionReporting" => switch(federate.switches.exception_reporting),
        "HLAsendServiceReportsToFile" => switch(federate.switches.send_service_reports_to_file),
        // The designator of the service report log once it is open (11.5.2, `report_log.rs`).
        "HLAreportServiceFile" => {
            let designator = federation.mom_service.logs.designator(subject).unwrap_or_default();
            Some((UNICODE, Value::string(designator)))
        }
        // Periodic.
        "HLAlogicalTime" => Some((TIME, Value::bytes(time()?.logical_time.encode().to_vec()))),
        "HLAlookahead" => {
            let lookahead = time()?.lookahead.map(|lookahead| Value::bytes(lookahead.encode().to_vec()));
            Some(("HLAtimeInterval", lookahead.unwrap_or_else(undefined)))
        }
        "HLAGALT" => {
            Some((TIME, time()?.galt.map_or_else(undefined, |galt| Value::bytes(galt.encode().to_vec()))))
        }
        "HLALITS" => {
            Some((TIME, time()?.lits.map_or_else(undefined, |lits| Value::bytes(lits.encode().to_vec()))))
        }
        "HLAROlength" => count(time()?.receive_order_queue as u64),
        "HLATSOlength" => count(time()?.timestamp_order_queue as u64),
        "HLAreflectionsReceived" => count(record.reflections_received),
        "HLAupdatesSent" => count(record.updates_sent),
        "HLAinteractionsReceived" => count(total(&record.interactions_received)),
        "HLAinteractionsSent" => count(total(&record.interactions_sent)),
        "HLAdirectedInteractionsReceived" => count(total(&record.directed_received)),
        "HLAdirectedInteractionsSent" => count(total(&record.directed_sent)),
        "HLAobjectInstancesThatCanBeDeleted" => count(federation.deletable_instances(subject).values().sum()),
        "HLAobjectInstancesUpdated" => count(record.instances_updated.count()),
        "HLAobjectInstancesReflected" => count(record.instances_reflected.count()),
        "HLAobjectInstancesDeleted" => count(record.deleted),
        "HLAobjectInstancesRemoved" => count(record.removed),
        "HLAobjectInstancesRegistered" => count(record.registered),
        "HLAobjectInstancesDiscovered" => count(record.discovered),
        "HLAtimeGrantedTime" => milliseconds(record.granted),
        "HLAtimeAdvancingTime" => milliseconds(record.advancing),
        _ => None,
    }
}

impl Federation {
    /// The counters of the HLAfederate object of a federate, as the administration inspection shows
    /// them: the values of the periodic attributes, without the 32-bit limit of `HLAcount`.
    pub(crate) fn mom_counters(&self, federate: FederateHandle) -> crate::inspect::FederateCounters {
        let empty = FederateRecord::default();
        let record = self.mom_federates.get(federate).unwrap_or(&empty);
        crate::inspect::FederateCounters {
            updates_sent: record.updates_sent,
            reflections_received: record.reflections_received,
            interactions_sent: total(&record.interactions_sent),
            interactions_received: total(&record.interactions_received),
            directed_interactions_sent: total(&record.directed_sent),
            directed_interactions_received: total(&record.directed_received),
            objects_registered: record.registered,
            objects_discovered: record.discovered,
            objects_updated: record.instances_updated.count(),
            objects_reflected: record.instances_reflected.count(),
            objects_deleted: record.deleted,
            objects_removed: record.removed,
            objects_deletable: self.deletable_instances(federate).values().sum(),
        }
    }

    /// The object instances whose `HLAprivilegeToDeleteObject` the federate owns, counted by registered
    /// class.
    pub(super) fn deletable_instances(&self, federate: FederateHandle) -> BTreeMap<ObjectClassHandle, u64> {
        let mut counts = BTreeMap::new();
        let Some(privilege) = self.privilege_to_delete() else { return counts };
        for object in self.objects.iter().filter(|object| object.is_owned_by(federate, privilege)) {
            *counts.entry(object.class()).or_default() += 1;
        }
        counts
    }

    /// Delivery chokepoint, at the commit of a service: counts what the service performed and what the
    /// federates are invoked with, and marks the federates whose
    /// temporal, save or restore state a callback changes.
    pub(crate) fn mom_count_deliveries(&mut self, leaving: &[(FederateHandle, Callback)]) {
        self.mom_federates.commit();
        for (to, callback) in leaving {
            let (instance, transportation) = match callback {
                Callback::ReflectAttributeValues(m) => (&m.object_instance, &m.transportation_type),
                Callback::ReflectAttributeValuesWithTime(m) => (&m.object_instance, &m.transportation_type),
                Callback::DiscoverObjectInstance(_) => {
                    self.mom_federates.record(*to).discovered += 1;
                    continue;
                }
                Callback::RemoveObjectInstance(_) | Callback::RemoveObjectInstanceWithTime(_) => {
                    self.mom_federates.record(*to).removed += 1;
                    continue;
                }
                Callback::TimeAdvanceGrant(_)
                | Callback::FlushQueueGrant(_)
                | Callback::TimeRegulationEnabled(_)
                | Callback::TimeConstrainedEnabled(_)
                | Callback::InitiateFederateSave(_)
                | Callback::InitiateFederateSaveWithTime(_)
                | Callback::FederationSaved(_)
                | Callback::FederationNotSaved(_)
                | Callback::RequestFederationRestoreSucceeded(_)
                | Callback::FederationRestoreBegun(_)
                | Callback::FederationRestored(_)
                | Callback::FederationNotRestored(_) => {
                    self.mom_federates.mark(*to);
                    continue;
                }
                _ => continue,
            };
            let record = self.mom_federates.records.entry(*to).or_default();
            record.reflections_received += 1;
            let Some(instance) = ObjectInstanceHandle::from_proto(instance.as_ref()) else { continue };
            // The registered class is remembered: the instance may be gone when a held callback leaves.
            let class = match record.instances_reflected.class_of(instance) {
                Some(class) => class,
                None => {
                    let Some(object) = self.objects.get(instance) else { continue };
                    record.instances_reflected.insert(instance, object.class());
                    object.class()
                }
            };
            if let Some(transportation) = TransportationTypeHandle::from_proto(transportation.as_ref()) {
                *record.reflections_by.entry((transportation, class)).or_default() += 1;
            }
        }
        self.forget_departed_instances();
    }

    /// The object instances that left the federation execution become a number per class in what is kept
    /// about each federate. No service updates them any more, and time management delivers a queued
    /// reflection only to a federate that knows its object instance; the reflections that wait for the end
    /// of a save or of a restore were let through before, though, and leave afterwards all the same
    /// (`hold.rs`). A federate for which something waits there keeps its tables until nothing does.
    fn forget_departed_instances(&mut self) {
        let departed = std::mem::take(&mut self.mom_federates.departed);
        let FederateObjects { records, behind, .. } = &mut self.mom_federates;
        if departed.is_empty() && behind.is_empty() {
            return;
        }
        for (federate, record) in records.iter_mut() {
            let tables = [&mut record.instances_updated, &mut record.instances_reflected];
            if self.hold.waiting(*federate) > 0 {
                if !departed.is_empty() {
                    behind.insert(*federate);
                }
            } else if behind.remove(federate) {
                for table in tables {
                    table.forget_unless(|instance| self.objects.get(instance).is_some());
                }
            } else {
                for table in tables {
                    departed.iter().for_each(|instance| table.forget(*instance));
                }
            }
        }
        behind.retain(|federate| records.contains_key(federate));
    }

    fn mom_conditional(&self, federate: FederateHandle) -> Option<Conditional> {
        let switches = self.federate(federate)?.switches;
        let time = self.time_status(federate)?;
        Some(Conditional {
            constrained: time.constrained,
            regulating: time.regulating,
            asynchronous_delivery: time.asynchronous_delivery,
            state: self.coordination.federate_state(federate).mom_value(),
            advancing: time.advancing.is_some(),
            switches,
        })
    }

    /// Compares the conditional attributes of the marked federates with what was last reflected and
    /// updates the ones that changed (Table 8, update type Conditional). A federate that is seen for
    /// the first time has just joined: its `HLAfederateState` is updated, as the MIM asks for Join
    /// Federation Execution. Records of federates that left are dropped.
    pub(crate) fn refresh_mom_federates(&mut self) {
        if self.mom_federates.records.len() > self.federate_count() {
            let joined: BTreeSet<FederateHandle> =
                self.federates().map(|federate| federate.handle()).collect();
            self.mom_federates.records.retain(|federate, _| joined.contains(federate));
        }
        for federate in std::mem::take(&mut self.mom_federates.marked) {
            let Some(current) = self.mom_conditional(federate) else { continue };
            let record = self.mom_federates.record(federate);
            let changed = match record.reflected.replace(current) {
                Some(earlier) => current.changes(&earlier),
                None => vec!["HLAfederateState"],
            };
            if !changed.is_empty() {
                self.update_mom_object(MomObject::Federate(federate), &changed);
            }
        }
    }

    /// Marks every joined federate: a federation management service can change the state of all.
    fn mark_all_mom_federates(&mut self) {
        let joined: Vec<FederateHandle> = self.federates().map(|federate| federate.handle()).collect();
        self.mom_federates.marked.extend(joined);
    }

    /// Hook of `receive_mom_interaction`: an interaction of `HLAmanager.HLAfederate` may act on the
    /// federate its `HLAfederate` parameter names (HLAadjust, HLAservice), so that federate is compared
    /// after the service that sent the interaction.
    pub(crate) fn mom_federate_addressed(&mut self, subject: Option<FederateHandle>) {
        if let Some(subject) = subject {
            self.mom_federates.mark(subject);
        }
    }

    /// Wall-clock work, before the periodic updates of a tick: accounts the time since the last tick to
    /// the temporal state each federate is in (`HLAtimeGrantedTime`, `HLAtimeAdvancingTime`).
    pub(super) fn mom_account_wall_clock(&mut self) {
        let now = self.wall_clock();
        let elapsed =
            self.mom_federates.accounted.replace(now).map_or(Duration::ZERO, |last| now.saturating_sub(last));
        if elapsed.is_zero() {
            return;
        }
        let joined: Vec<FederateHandle> = self.federates().map(|federate| federate.handle()).collect();
        for federate in joined {
            let advancing = self.is_time_advancing(federate);
            let record = self.mom_federates.record(federate);
            if advancing {
                record.advancing += elapsed;
            } else {
                record.granted += elapsed;
            }
        }
    }

    /// `HLAtimeGrantedTime` or `HLAtimeAdvancingTime` of the federate was just updated, periodically or
    /// on request (6.21, 9.13): each duration counts from the last update of its own attribute
    /// (Table 19).
    pub(super) fn mom_durations_updated(&mut self, federate: FederateHandle, granted: bool, advancing: bool) {
        if !(granted || advancing) {
            return;
        }
        let record = self.mom_federates.record(federate);
        if granted {
            record.granted = Duration::ZERO;
        }
        if advancing {
            record.advancing = Duration::ZERO;
        }
    }
}

/// Part of `mom::service_invoked`: marks the federates the service can have changed and updates the
/// conditional attributes that differ. `caller` is the federate that invoked the service when it is
/// joined to `federation` now; the federates marked by the callbacks of a service are compared
/// whoever invoked it. `dispatch` commits what is staged here.
pub(super) fn service_invoked(
    federation: &mut Federation,
    caller: Option<FederateHandle>,
    meta: &ServiceMeta,
    response: &Resp,
) {
    if !matches!(response, Resp::ExceptionData(_)) {
        match (meta.group, caller) {
            (ServiceGroup::FederationManagement, _) => federation.mark_all_mom_federates(),
            (ServiceGroup::TimeManagement | ServiceGroup::SupportServices, Some(caller)) => {
                federation.mom_federates.mark(caller);
            }
            _ => {}
        }
    }
    if !federation.mom_federates.marked.is_empty() {
        federation.refresh_mom_federates();
    }
}

#[cfg(test)]
mod tests {
    use microrti_core::TimeKind;
    use microrti_fom::Fdd;

    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    /// Federate `a` registers and updates that many Sodas, which `b` reflects.
    fn sodas(f: &mut Federation, [a, b]: [FederateHandle; 2], count: usize) -> Vec<ObjectInstanceHandle> {
        let soda = class(f, "Food.Drink.Soda");
        let cups = attributes(f, soda, &["NumberCups"]);
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).expect("subscribe");
        let values = cups.iter().map(|cups| (*cups, bytes::Bytes::from_static(b"3"))).collect();
        let register = |_| {
            let instance = registered(f, a, "Food.Drink.Soda", &["NumberCups"]);
            f.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), None);
            f.take_staged_deliveries();
            instance
        };
        (0..count).map(register).collect()
    }

    /// What is kept one by one and what is counted, of the updates of `a` and of the reflections of `b`.
    fn tables(f: &Federation, [a, b]: [FederateHandle; 2]) -> [(usize, u64); 2] {
        let of = |table: &TouchedInstances| (table.kept(), table.count());
        let record = |federate| f.mom_federates.get(federate).expect("counted");
        [of(&record(a).instances_updated), of(&record(b).instances_reflected)]
    }

    #[test]
    fn what_is_kept_about_updated_and_reflected_instances_is_bounded_by_the_ones_that_exist() {
        let (mut f, [a, b, _]) = restaurant();
        let instances = sodas(&mut f, [a, b], 20);
        assert_eq!(tables(&f, [a, b]), [(20, 20); 2]);
        for (deleted, instance) in (1..).zip(&instances[..17]) {
            f.delete_object_instance(*instance, Some(a), &bytes::Bytes::new(), None);
            f.take_staged_deliveries();
            assert_eq!(tables(&f, [a, b]), [(20 - deleted, 20); 2]);
        }
    }

    /// 0.8.1 and before kept every object instance and saved them so: the format is the same.
    #[test]
    fn a_save_that_names_deleted_instances_is_restored_with_the_same_counts() {
        let (mut f, [a, b, _]) = restaurant();
        let instances = sodas(&mut f, [a, b], 5);
        for instance in &instances[..3] {
            f.delete_object_instance(*instance, Some(a), &bytes::Bytes::new(), None);
        }
        f.take_staged_deliveries();
        assert_eq!(tables(&f, [a, b]), [(2, 5); 2]);
        let class = class(&f, "Food.Drink.Soda");
        for federate in [a, b] {
            let record = f.mom_federates.record(federate);
            for table in [&mut record.instances_updated, &mut record.instances_reflected] {
                if table.count() > 0 {
                    *table = TouchedInstances::default();
                    instances.iter().for_each(|instance| table.insert(*instance, class));
                }
            }
        }
        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let mut restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(tables(&restored, [a, b]), [(5, 5); 2], "as it was saved");
        restored.keep_mom_of(&f, &[(a, a), (b, b)]);
        restored.take_staged_deliveries();
        assert_eq!(tables(&restored, [a, b]), [(2, 5); 2]);
    }

    #[test]
    fn a_snapshot_keeps_the_counters_and_drops_the_transient_parts() {
        let mut f = Federation::new("F", TimeKind::Float64, Fdd::with_standard_mim());
        let mut join = |name: &str, conn| {
            f.add_federate(Some(name.into()), "test".into(), conn, Vec::new()).expect("join")
        };
        let (a, b) = (join("a", 1), join("b", 2));
        f.mom_account_wall_clock();
        f.advance_wall_clock(Duration::from_millis(1500));
        f.mom_account_wall_clock();
        f.mom_federates.count_registration(a);
        f.mom_federates.commit();
        f.mom_federates.count_registration(b);
        f.mom_federates.mark(b);
        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert!(restored == f, "the transient parts do not count");
        let record = restored.mom_federates.get(a).expect("a was counted");
        assert_eq!((record.registered, record.granted), (1, Duration::from_millis(1500)));
        assert!(restored.mom_federates.marked.is_empty() && restored.mom_federates.staged.is_empty());
        assert!(restored.mom_federates.accounted.is_none());
        assert_eq!(restored.mom_federates.get(b).map_or(0, |record| record.registered), 0);
    }
}
