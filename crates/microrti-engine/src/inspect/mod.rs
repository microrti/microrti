//! Read-only inspection of the engine, for the administration interface of a host.
//!
//! The methods are on [`Rti`](crate::Rti) (`inspect_*`, the look-ups and [`Rti::inspect_all`]); this
//! module holds what they return. Every view is a copy, taken under `&self`: a host takes it while it
//! holds the engine and serializes it afterwards. Nothing here changes the engine, reads a clock or
//! does I/O, and nothing is kept for later: what the engine does not hold already (join times, lost
//! federates, rates) belongs to the host.
//!
//! # Order and shape
//!
//! * Lists are in ascending handle order (federates, objects, regions, classes, attributes), or in the
//!   order of the names (federation executions, synchronization point labels), or in load order (FOM
//!   modules). The same engine state always gives the same view.
//! * Every type implements `serde::Serialize`. Field names are in snake case, enumerations are snake
//!   case strings, user-supplied tags are lowercase hexadecimal strings.
//! * Handles of 32 bits (federates, classes, attributes, parameters, dimensions) are numbers. Handles of
//!   64 bits (object instances, regions) are strings of decimal digits, as in the JSON mapping of
//!   protobuf: a reader that holds numbers as doubles, JavaScript among them, is exact only up to 2^53,
//!   and MOM object instances have handles from 2^63 on ([`wide`]).
//! * A logical time is a [`TimeValue`]: a string of decimal digits for `HLAinteger64Time`, for the same
//!   reason as the handles of 64 bits (a time in nanoseconds since 1970 passes 2^53), a number for
//!   `HLAfloat64Time`, which every reader holds exactly. A bound that is undefined or infinite (GALT without regulating federate, LITS
//!   with nothing queued) is `None`.
//! * A federation execution or a handle that does not exist gives `None`, never a panic.
//!
//! [`Rti::inspect_all`]: crate::Rti::inspect_all

mod views;

use bytes::Bytes;
use microrti_core::{LogicalTime, LogicalTimeInterval};
use serde::{Deserialize, Serialize, Serializer};

use crate::conn::ConnId;
use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle,
    ObjectInstanceHandle, RegionHandle,
};

/// Serialization of the 64-bit handles of the views as strings of decimal digits (see the module
/// documentation). Only the views use it: the handles themselves keep their numeric form, which saved
/// state relies on.
pub mod wide {
    use serde::Serializer;

    use crate::handles::{ObjectInstanceHandle, RegionHandle};

    /// A handle of 64 bits.
    pub trait Wide: Copy {
        /// The numeric value.
        fn wide(self) -> u64;
    }

    impl Wide for ObjectInstanceHandle {
        fn wide(self) -> u64 {
            self.value()
        }
    }

    impl Wide for RegionHandle {
        fn wide(self) -> u64 {
            self.value()
        }
    }

    /// `"9223372036854775808"`.
    pub fn serialize<H: Wide, S: Serializer>(handle: &H, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&handle.wide())
    }

    /// The same, or `null`.
    pub fn option<H: Wide, S: Serializer>(handle: &Option<H>, serializer: S) -> Result<S::Ok, S::Error> {
        match handle {
            Some(handle) => serializer.collect_str(&handle.wide()),
            None => serializer.serialize_none(),
        }
    }
}

/// The version of the HLA standard this engine implements, as the inspection reports it.
pub const HLA_VERSION: &str = "1516-2025";

/// A logical time or a lookahead: an integer for `HLAinteger64Time`, a float for `HLAfloat64Time`. The
/// integer serializes as a string of decimal digits, the float as a bare number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimeValue {
    /// An `HLAinteger64Time` value or `HLAinteger64Interval`.
    Integer(i64),
    /// An `HLAfloat64Time` value or `HLAfloat64Interval`.
    Float(f64),
}

impl TimeValue {
    /// A bound: `None` for the final time of the representation, which stands for "no bound".
    pub(crate) fn bound(time: LogicalTime) -> Option<Self> {
        (!time.is_final()).then(|| Self::from(time))
    }
}

impl Serialize for TimeValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Integer(value) => serializer.collect_str(value),
            Self::Float(value) => serializer.serialize_f64(*value),
        }
    }
}

impl From<LogicalTime> for TimeValue {
    fn from(time: LogicalTime) -> Self {
        match time {
            LogicalTime::Integer64(value) => Self::Integer(value),
            LogicalTime::Float64(value) => Self::Float(value),
        }
    }
}

impl From<LogicalTimeInterval> for TimeValue {
    fn from(interval: LogicalTimeInterval) -> Self {
        match interval {
            LogicalTimeInterval::Integer64(value) => Self::Integer(value),
            LogicalTimeInterval::Float64(value) => Self::Float(value),
        }
    }
}

/// A handle with the name the FDD or the federation execution gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Named<H> {
    /// The handle, as the engine numbers it.
    pub handle: H,
    /// The name: the fully qualified name of a class, the name of an attribute, a parameter or a
    /// dimension, the name of a federate. Empty when the FDD has no such handle.
    pub name: String,
}

/// Serializes octets as lowercase hexadecimal text.
fn hex<S: Serializer>(bytes: &Bytes, serializer: S) -> Result<S::Ok, S::Error> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes.iter() {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    serializer.serialize_str(&text)
}

// ---------------------------------------------------------------------------------------------------
// federation executions

/// One federation execution in the list of [`Rti::inspect_federations`](crate::Rti::inspect_federations).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederationSummary {
    /// Name of the federation execution.
    pub name: String,
    /// `HLAinteger64Time` or `HLAfloat64Time`, fixed at creation (4.5).
    pub time_representation: String,
    /// Number of joined federates.
    pub federates: usize,
}

/// One federation execution, [`Rti::inspect_federation`](crate::Rti::inspect_federation).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FederationView {
    /// Name of the federation execution.
    pub name: String,
    /// `HLAinteger64Time` or `HLAfloat64Time`.
    pub time_representation: String,
    /// [`HLA_VERSION`].
    pub hla_version: String,
    /// Designator of the MIM (MOM `HLAMIMdesignator`).
    pub mim: String,
    /// The MIM and the FOM modules of the FDD, in load order (4.1.4.2).
    pub modules: Vec<ModuleView>,
    /// The federation execution-wide switches (10.52 to 10.56).
    pub switches: FederationSwitchesView,
    /// The Automatic Resign Directive of the FDD, which every federate starts with (10.44); snake
    /// case, see [`resign_action_name`](crate::admin::resign_action_name).
    pub automatic_resign_action: String,
    /// The joined federates in handle order.
    pub federates: Vec<FederateIdentity>,
    /// Federation save: in progress, last, next (as MOM gives the last and the next).
    pub save: SaveView,
    /// Federation restore in progress.
    pub restore: RestoreView,
    /// Number of registered synchronization points.
    pub sync_points: usize,
    /// Number of object instances, those of the MOM included.
    pub objects: usize,
    /// Number of regions.
    pub regions: usize,
}

/// The switches that have one value for the whole federation execution (10.52 to 10.56).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FederationSwitchesView {
    /// Auto-Provide Switch (10.52).
    pub auto_provide: bool,
    /// Advisories Use Known Class Switch (10.54).
    pub advisories_use_known_class: bool,
    /// Delay Subscription Evaluation Switch (10.53).
    pub delay_subscription_evaluation: bool,
    /// Non-Regulated Grant Switch (10.56).
    pub non_regulated_grant: bool,
    /// Allow Relaxed DDM Switch (10.55).
    pub allow_relaxed_ddm: bool,
}

/// One module of the FDD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModuleView {
    /// Position in load order, from zero; the MIM is first. The argument of
    /// [`Rti::fom_module`](crate::Rti::fom_module).
    pub index: usize,
    /// Designator as supplied (4.1.4.2).
    pub designator: String,
    /// Which service brought the module.
    pub brought_by: BroughtBy,
    /// Whether this is the MIM.
    pub is_mim: bool,
    /// Whether the module added or modified something (MOM `HLAFOMmoduleDesignatorList`, 4.1.4.2).
    pub contributed: bool,
    /// Size of the document as received, in bytes.
    pub bytes: usize,
}

/// The service that brought a module into the FDD.
///
/// The engine keeps, for the federation execution, the designators supplied at its creation and, for
/// each joined federate, the designators it supplied (4.1.4.2 b); it does not keep which federate first
/// loaded a module. So `federate` is, for [`ModuleService::Create`], the joined federate on the
/// connection that created the federation execution, and for [`ModuleService::Join`] the joined
/// federate with the lowest handle that supplied the designator. It is `None` when no joined federate
/// qualifies (the federate has resigned).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct BroughtBy {
    /// Create or Join Federation Execution.
    pub service: ModuleService,
    /// The federate, see [`BroughtBy`].
    pub federate: Option<FederateHandle>,
}

/// Create Federation Execution (the MIM and the FOM modules of 4.5) or Join Federation Execution (the
/// additional FOM modules of 4.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleService {
    /// Create Federation Execution (4.5).
    Create,
    /// Join Federation Execution (4.11).
    Join,
}

/// Who a joined federate is and where it comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederateIdentity {
    /// Federate handle.
    pub handle: FederateHandle,
    /// Federate name.
    pub name: String,
    /// Federate type as given to Join Federation Execution.
    #[serde(rename = "type")]
    pub federate_type: String,
    /// The host given to [`Rti::open_connection_from`](crate::Rti::open_connection_from) (MOM
    /// `HLAfederateHost`); `None` when the host gave none.
    pub host: Option<String>,
    /// The connection the federate is joined on: the host maps it to its session.
    pub connection: ConnId,
}

/// Federation save of a federation execution.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SaveView {
    /// The requested or running save; `None` when there is none.
    pub in_progress: Option<SaveInProgress>,
    /// The last save that succeeded (MOM `HLAlastSaveName`, `HLAlastSaveTime`).
    pub last: Option<SaveRecordView>,
    /// The requested save that has not ended (MOM `HLAnextSaveName`, `HLAnextSaveTime`).
    pub next: Option<SaveRecordView>,
}

/// The requested or running federation save (4.19 to 4.23).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SaveInProgress {
    /// Federation save label.
    pub label: String,
    /// Timestamp of the request; `None` for a save without timestamp.
    pub time: Option<TimeValue>,
    /// Requested, in progress, or failing.
    pub state: ProgressState,
    /// Number of federates instructed to save that were not told how the save ended.
    pub instructed: usize,
    /// The federates the save waits for, in ascending handle order: those that have not reported the end
    /// of their save (4.22), among the instructed ones once the save is failing, among all the joined ones
    /// before.
    pub unfinished: Vec<FederateHandle>,
    /// Why the save cannot succeed any more, as the `SaveFailureReason` of Federation Not Saved (4.23) in
    /// snake case (`federate_resigned_during_save`...); `None` while it can.
    pub failure: Option<String>,
}

/// Label and timestamp of a federation save.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SaveRecordView {
    /// Federation save label.
    pub label: String,
    /// Timestamp; `None` for a save without timestamp.
    pub time: Option<TimeValue>,
}

/// Federation restore of a federation execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RestoreView {
    /// The restore under way; `None` when there is none.
    pub in_progress: Option<RestoreInProgress>,
}

/// The federation restore under way (4.27 to 4.32).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RestoreInProgress {
    /// Label of the save being restored.
    pub label: String,
    /// In progress or failing.
    pub state: ProgressState,
    /// The federates that have not reported the end of their restore (4.31), in ascending handle order.
    pub unfinished: Vec<FederateHandle>,
    /// Why the restore cannot succeed any more, as the `RestoreFailureReason` of Federation Not
    /// Restored (4.32) in snake case; `None` while it can.
    pub failure: Option<String>,
}

/// Where a federation save or restore stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressState {
    /// A save is requested and no federate was instructed yet.
    Requested,
    /// Federates are saving or restoring.
    InProgress,
    /// The save or restore cannot succeed any more and waits for the federates still taking part.
    Failing,
}

// ---------------------------------------------------------------------------------------------------
// time management

/// The temporal state of one joined federate (clause 8, MOM `HLAfederate` attributes).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TimeRow {
    /// Federate handle.
    pub handle: FederateHandle,
    /// Federate name.
    pub name: String,
    /// Time-regulating (8.2).
    pub regulating: bool,
    /// Enable Time Regulation was invoked and not honoured yet.
    pub regulation_pending: bool,
    /// Time-constrained (8.5).
    pub constrained: bool,
    /// Enable Time Constrained was invoked and not honoured yet.
    pub constrained_pending: bool,
    /// Logical time of the federate (`HLAlogicalTime`).
    pub logical_time: TimeValue,
    /// Lookahead while regulating (`HLAlookahead`).
    pub lookahead: Option<TimeValue>,
    /// GALT (`HLAGALT`); `None` when undefined or unbounded.
    pub galt: Option<TimeValue>,
    /// LITS (`HLALITS`); `None` when undefined or unbounded.
    pub lits: Option<TimeValue>,
    /// Time Granted or Time Advancing (`HLAtimeManagerState`).
    pub state: AdvanceState,
    /// The pending request in the Time Advancing state.
    pub request: Option<TimeRequest>,
    /// The federates that keep this one from the advance it has asked for: the time-regulating federates
    /// its GALT comes from, while this GALT holds the grant back (8.1.6). In ascending handle order; empty
    /// when the federate waits for nothing, or for something else, such as a federation save.
    pub held_by: Vec<FederateHandle>,
    /// Asynchronous delivery enabled (8.14).
    pub asynchronous_delivery: bool,
    /// Lengths of the message queues (`HLAROlength`, `HLATSOlength`).
    pub queues: QueueLengths,
}

/// The Time Granted and Time Advancing states (8.1.2, Figure 17).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvanceState {
    /// Time Granted.
    Granted,
    /// Time Advancing.
    Advancing,
}

/// The request a federate in the Time Advancing state made.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TimeRequest {
    /// Which request.
    pub kind: TimeRequestKind,
    /// The time it names.
    pub time: TimeValue,
}

/// The requests that put a federate in the Time Advancing state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeRequestKind {
    /// Time Advance Request (8.8).
    Tar,
    /// Time Advance Request Available (8.9).
    Tara,
    /// Next Message Request (8.10).
    Nmr,
    /// Next Message Request Available (8.11).
    Nmra,
    /// Flush Queue Request (8.12).
    Fqr,
}

/// Lengths of the two message queues of a federate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct QueueLengths {
    /// Receive-order queue.
    pub receive_order: usize,
    /// Timestamp-order queue.
    pub timestamp_order: usize,
}

// ---------------------------------------------------------------------------------------------------
// synchronization points

/// One registered synchronization point (4.14 to 4.18).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SyncPointView {
    /// Label.
    pub label: String,
    /// User-supplied tag of the registration, in hexadecimal.
    #[serde(serialize_with = "hex")]
    pub tag: Bytes,
    /// The federate that registered it (it may have resigned since).
    pub registered_by: FederateHandle,
    /// Registered without a set (the whole federation execution) or with a set of federates.
    pub scope: SyncScope,
    /// The synchronization set, ascending.
    pub members: Vec<FederateHandle>,
    /// The members that achieved the point.
    pub achieved: Vec<FederateHandle>,
    /// The members that achieved it with an unsuccessful indicator (4.17).
    pub unsuccessful: Vec<FederateHandle>,
    /// The members still moving to the point.
    pub pending: Vec<FederateHandle>,
    /// Announced while members are moving to it. The engine frees a label at Federation Synchronized
    /// (4.18), so [`SyncState::Synchronized`] shows only for a set every member has left.
    pub state: SyncState,
}

/// Who a synchronization point was registered for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncScope {
    /// No set (or an empty one): every joined federate, also those that join later (4.16).
    Federation,
    /// A set of federates.
    Federates,
}

/// Where a synchronization point stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// Announced, members still moving to it.
    Announced,
    /// No member is moving to it any more.
    Synchronized,
}

/// The state of one federate for one synchronization point label (Figure 9, MOM `HLAsyncPointStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPointStatus {
    /// Not in the synchronization set.
    NoActivity,
    /// Registering (never observable: the confirmation comes within the service).
    AttemptingToRegisterSyncPoint,
    /// Announced, not achieved yet.
    MovingToSyncPoint,
    /// Achieved, waiting for Federation Synchronized.
    WaitingForRestOfFederation,
}

/// One synchronization point as one federate sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederateSyncPoint {
    /// Label.
    pub label: String,
    /// The state of the federate.
    pub status: SyncPointStatus,
}

// ---------------------------------------------------------------------------------------------------
// objects

/// One object instance in the list of [`Rti::inspect_objects`](crate::Rti::inspect_objects).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectSummary {
    /// Object instance handle. MOM instances have handles from 2^63 on.
    #[serde(serialize_with = "wide::serialize")]
    pub handle: ObjectInstanceHandle,
    /// Object instance name.
    pub name: String,
    /// The registered class, with its fully qualified name.
    pub class: Named<ObjectClassHandle>,
    /// The federate that registered it, or the RTI for the MOM instances.
    pub registered_by: Registrant,
}

/// Who registered an object instance. Serializes as `"rti"` or as `{"handle": h, "name": n}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registrant {
    /// The RTI: the MOM instances (11.2).
    Rti,
    /// A federate; `name` is `None` when it has resigned since.
    Federate {
        /// Its handle.
        handle: FederateHandle,
        /// Its name, while it is joined.
        name: Option<String>,
    },
}

impl Serialize for Registrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Federate<'a> {
            handle: FederateHandle,
            name: &'a Option<String>,
        }
        match self {
            Self::Rti => serializer.serialize_str("rti"),
            Self::Federate { handle, name } => Federate { handle: *handle, name }.serialize(serializer),
        }
    }
}

/// One object instance with its attributes, [`Rti::inspect_object`](crate::Rti::inspect_object).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectView {
    /// What the list shows.
    #[serde(flatten)]
    pub summary: ObjectSummary,
    /// Every available attribute of the registered class, ascending.
    pub attributes: Vec<InstanceAttributeView>,
    /// The joined federates that know the instance, with their known class (5.1.2 o).
    pub known_by: Vec<KnownBy>,
}

/// One instance attribute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InstanceAttributeView {
    /// Attribute handle.
    pub handle: AttributeHandle,
    /// Attribute name.
    pub name: String,
    /// The owning federate; `None` when unowned or owned by the RTI.
    pub owner: Option<FederateHandle>,
    /// The ownership state (clause 7).
    pub ownership: OwnershipView,
    /// The federates trying to acquire the attribute, first come first (7.8, 7.9).
    pub acquirers: Vec<FederateHandle>,
    /// Name of the transportation type in use (6.29).
    pub transportation: String,
    /// Preferred order type of its updates, `Receive` or `TimeStamp` (8.1.4).
    pub order: String,
}

/// The ownership state of an instance attribute as the RTI sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipView {
    /// Owned by a federate, nothing pending.
    Owned,
    /// Owned by the RTI: a predefined attribute of a MOM instance (11.2).
    OwnedByRti,
    /// Nobody owns it and nobody is acquiring it.
    Unowned,
    /// The owner is divesting it by negotiation (7.3).
    Divesting,
    /// Federates are trying to acquire it.
    Acquiring,
}

/// A joined federate that knows an object instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnownBy {
    /// Federate handle.
    pub federate: FederateHandle,
    /// Its known class of the instance.
    pub known_class: Named<ObjectClassHandle>,
}

// ---------------------------------------------------------------------------------------------------
// federates

/// One federate in the list of [`Rti::inspect_federates`](crate::Rti::inspect_federates).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederateSummary {
    /// Who the federate is and where it comes from.
    #[serde(flatten)]
    pub identity: FederateIdentity,
    /// Time-regulating.
    pub regulating: bool,
    /// Time-constrained.
    pub constrained: bool,
}

/// One joined federate, [`Rti::inspect_federate`](crate::Rti::inspect_federate).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FederateView {
    /// Who the federate is and where it comes from.
    #[serde(flatten)]
    pub identity: FederateIdentity,
    /// Designators of the FOM modules it supplied to Create and Join Federation Execution, each once
    /// (MOM `HLAFOMmoduleDesignatorList` of the federate).
    pub modules: Vec<String>,
    /// The counters of its MOM object.
    pub counters: FederateCounters,
    /// Its temporal state.
    pub time: TimeRow,
    /// Its switches.
    pub switches: FederateSwitchesView,
    /// Active, saving or restoring (MOM `HLAfederateState`).
    pub federate_state: FederateStateView,
    /// Its save status (4.26) in snake case, for example `federate_saving`.
    pub save_state: String,
    /// Its restore status (4.35) in snake case, for example `federate_restoring`.
    pub restore_state: String,
    /// Every registered synchronization point label with its state for this federate.
    pub sync_points: Vec<FederateSyncPoint>,
}

/// The counters MOM keeps for a federate (Table 8), as plain numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FederateCounters {
    /// `HLAupdatesSent`.
    pub updates_sent: u64,
    /// `HLAreflectionsReceived`.
    pub reflections_received: u64,
    /// `HLAinteractionsSent`.
    pub interactions_sent: u64,
    /// `HLAinteractionsReceived`.
    pub interactions_received: u64,
    /// `HLAdirectedInteractionsSent`.
    pub directed_interactions_sent: u64,
    /// `HLAdirectedInteractionsReceived`.
    pub directed_interactions_received: u64,
    /// `HLAobjectInstancesRegistered`.
    pub objects_registered: u64,
    /// `HLAobjectInstancesDiscovered`.
    pub objects_discovered: u64,
    /// `HLAobjectInstancesUpdated`.
    pub objects_updated: u64,
    /// `HLAobjectInstancesReflected`.
    pub objects_reflected: u64,
    /// `HLAobjectInstancesDeleted`.
    pub objects_deleted: u64,
    /// `HLAobjectInstancesRemoved`.
    pub objects_removed: u64,
    /// `HLAobjectInstancesThatCanBeDeleted`.
    pub objects_deletable: u64,
}

/// The switches of one federate (10.34 to 10.51) and its asynchronous delivery (8.14).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederateSwitchesView {
    /// Object Class Relevance Advisory Switch.
    pub object_class_relevance_advisory: bool,
    /// Attribute Relevance Advisory Switch.
    pub attribute_relevance_advisory: bool,
    /// Attribute Scope Advisory Switch.
    pub attribute_scope_advisory: bool,
    /// Interaction Relevance Advisory Switch.
    pub interaction_relevance_advisory: bool,
    /// Convey Region Designator Sets Switch.
    pub convey_region_designator_sets: bool,
    /// Service Reporting Switch.
    pub service_reporting: bool,
    /// Exception Reporting Switch.
    pub exception_reporting: bool,
    /// Send Service Reports To File Switch.
    pub send_service_reports_to_file: bool,
    /// Automatic Resign Directive, in snake case.
    pub automatic_resign_action: String,
    /// Asynchronous delivery enabled (8.14); not a switch, shown with them.
    pub asynchronous_delivery: bool,
}

/// The three top-level save and restore states of a federate (Figure 4, MOM `HLAfederateState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FederateStateView {
    /// Neither saving nor restoring.
    Active,
    /// Between Initiate Federate Save and Federation Saved.
    SaveInProgress,
    /// Between the confirmed restore request and Federation Restored.
    RestoreInProgress,
}

// ---------------------------------------------------------------------------------------------------
// declarations

/// Which classes [`Rti::inspect_declarations`](crate::Rti::inspect_declarations) shows: the scope is
/// decided on the object class (the interaction class) of each row, the MOM classes being
/// `HLAmanager` and its subclasses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclarationScope {
    /// Every class but the MOM classes.
    User,
    /// The MOM classes only.
    Mom,
    /// Every class.
    #[default]
    All,
}

impl DeclarationScope {
    /// Parses `user`, `mom` or `all`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "user" => Some(Self::User),
            "mom" => Some(Self::Mom),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// Publications and subscriptions of a federate (clause 5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DeclarationsView {
    /// One row per object class and class attribute the federate publishes or subscribes, ascending.
    pub object_classes: Vec<AttributeDeclaration>,
    /// One row per interaction class the federate publishes or subscribes, ascending.
    pub interaction_classes: Vec<InteractionDeclaration>,
    /// One row per object class and directed interaction class it publishes or subscribes (5.1.4).
    pub directed_interactions: Vec<DirectedDeclaration>,
}

/// The declarations of one class attribute at one object class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AttributeDeclaration {
    /// The object class.
    pub class: Named<ObjectClassHandle>,
    /// The class attribute.
    pub attribute: Named<AttributeHandle>,
    /// Published (5.2).
    pub published: bool,
    /// Subscribed without regions (5.8): active or passive.
    pub subscribed: Option<SubscriptionMode>,
    /// Subscribed with at least one region (9.8); see [`Rti::inspect_ddm`](crate::Rti::inspect_ddm).
    pub subscribed_with_regions: bool,
    /// The order type the instance attributes get when the federate comes to own them (8.25).
    pub order: String,
    /// The transportation type they get when the federate comes to own them (6.27).
    pub transportation: String,
    /// Update rate designator of the subscription without regions; `None` is the default rate.
    pub update_rate: Option<String>,
}

/// The declarations of one interaction class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InteractionDeclaration {
    /// The interaction class.
    pub class: Named<InteractionClassHandle>,
    /// Published (5.4).
    pub published: bool,
    /// Subscribed without regions (5.10): active or passive.
    pub subscribed: Option<SubscriptionMode>,
    /// Subscribed with at least one region (9.10).
    pub subscribed_with_regions: bool,
    /// The order type of the interactions it sends (8.26).
    pub order: String,
    /// The transportation type of the interactions it sends (6.33).
    pub transportation: String,
}

/// The declarations of one directed interaction class at one object class (5.5, 5.12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DirectedDeclaration {
    /// The object class.
    pub object_class: Named<ObjectClassHandle>,
    /// The interaction class.
    pub interaction_class: Named<InteractionClassHandle>,
    /// Published (5.5).
    pub published: bool,
    /// Subscribed (5.12): by ownership or universally.
    pub subscribed: Option<DirectedSubscriptionMode>,
}

/// Active or passive subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionMode {
    /// Active.
    Active,
    /// Passive.
    Passive,
}

/// How a directed interaction class is subscribed (5.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectedSubscriptionMode {
    /// For the instances of which the federate owns an attribute.
    ByOwnership,
    /// For every instance the federate knows.
    Universal,
}

// ---------------------------------------------------------------------------------------------------
// data distribution management

/// The regions of a federate and what it uses them for (clause 9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DdmView {
    /// The regions the federate created, ascending.
    pub regions: Vec<RegionView>,
    /// Its object class attribute subscriptions, without (`region: None`) and with regions.
    pub object_subscriptions: Vec<ObjectSubscriptionView>,
    /// Its interaction class subscriptions, without and with regions.
    pub interaction_subscriptions: Vec<InteractionSubscriptionView>,
    /// Its update region associations (9.5, 9.6), one row per region.
    pub update_associations: Vec<UpdateAssociationView>,
}

/// One region.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegionView {
    /// Region handle.
    #[serde(serialize_with = "wide::serialize")]
    pub handle: RegionHandle,
    /// False while the region is a template, before its first commit (9.1.3.1).
    pub specification: bool,
    /// One extent per specified dimension, ascending.
    pub extents: Vec<ExtentView>,
}

/// The range of a region on one dimension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExtentView {
    /// The dimension.
    pub dimension: Named<DimensionHandle>,
    /// Committed lower bound (included); `None` for a template.
    pub lower: Option<u32>,
    /// Committed upper bound (excluded); `None` for a template.
    pub upper: Option<u32>,
    /// Bounds set with Set Range Bounds (10.28) and not committed yet.
    pub pending: Option<RangeView>,
}

/// A range `[lower, upper)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RangeView {
    /// Lower bound (included).
    pub lower: u32,
    /// Upper bound (excluded).
    pub upper: u32,
}

/// One object class attribute subscription.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectSubscriptionView {
    /// The object class.
    pub class: Named<ObjectClassHandle>,
    /// The class attribute.
    pub attribute: Named<AttributeHandle>,
    /// The region; `None` for the subscription without regions (5.8).
    #[serde(serialize_with = "wide::option")]
    pub region: Option<RegionHandle>,
    /// Update rate designator; `None` is the default rate.
    pub update_rate: Option<String>,
    /// Active or passive.
    pub mode: SubscriptionMode,
}

/// One interaction class subscription.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InteractionSubscriptionView {
    /// The interaction class.
    pub class: Named<InteractionClassHandle>,
    /// The region; `None` for the subscription without regions (5.10).
    #[serde(serialize_with = "wide::option")]
    pub region: Option<RegionHandle>,
    /// Active or passive.
    pub mode: SubscriptionMode,
}

/// One region associated with an instance attribute for updates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateAssociationView {
    /// The object instance.
    #[serde(serialize_with = "wide::serialize")]
    pub object: ObjectInstanceHandle,
    /// The attribute.
    pub attribute: Named<AttributeHandle>,
    /// The region.
    #[serde(serialize_with = "wide::serialize")]
    pub region: RegionHandle,
    /// In effect while the federate owns the instance attribute; waiting otherwise (9.1.3.2 a).
    pub in_effect: bool,
}

/// One object instance a federate knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnownObjectView {
    /// Object instance handle.
    #[serde(serialize_with = "wide::serialize")]
    pub handle: ObjectInstanceHandle,
    /// Object instance name.
    pub name: String,
    /// The registered class.
    pub registered_class: Named<ObjectClassHandle>,
    /// The known class at this federate (5.1.2 o).
    pub known_class: Named<ObjectClassHandle>,
    /// The attributes of the instance this federate owns, ascending.
    pub owned_attributes: Vec<Named<AttributeHandle>>,
}

// ---------------------------------------------------------------------------------------------------
// the whole engine, authorization, look-ups

/// Everything the inspection shows, [`Rti::inspect_all`](crate::Rti::inspect_all).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EngineDump {
    /// Authorization settings, without secrets.
    pub authorization: AuthorizationView,
    /// Every federation execution, in the order of the names.
    pub federations: Vec<FederationDump>,
}

/// One federation execution with all it holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FederationDump {
    /// The federation execution.
    pub federation: FederationView,
    /// One time row per joined federate.
    pub time: Vec<TimeRow>,
    /// The synchronization points.
    pub sync_points: Vec<SyncPointView>,
    /// Every object instance with its attributes.
    pub objects: Vec<ObjectView>,
    /// Every joined federate with its declarations, regions and known objects.
    pub federates: Vec<FederateDump>,
}

/// One joined federate with all the engine holds about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FederateDump {
    /// The federate.
    pub federate: FederateView,
    /// Its declarations, every scope.
    pub declarations: DeclarationsView,
    /// Its regions and region subscriptions.
    pub ddm: DdmView,
    /// The object instances it knows.
    pub known_objects: Vec<KnownObjectView>,
}

/// The authorization settings of the engine, without any password
/// ([`Rti::inspect_authorization`](crate::Rti::inspect_authorization)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AuthorizationView {
    /// Whether the RTI performs authorization (4.1.7).
    pub enabled: bool,
    /// Name of the authorization service.
    pub authorizer: String,
    /// The federation executions that have a password of their own, in the order of their names.
    pub federations_with_own_password: Vec<String>,
}

/// A joined federate, found by its connection ([`Rti::federate_of`](crate::Rti::federate_of)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FederateRef {
    /// Name of the federation execution.
    pub federation: String,
    /// Federate handle.
    pub handle: FederateHandle,
    /// Federate name.
    pub name: String,
}
