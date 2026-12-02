//! What the coordination state machines need from the rest of the federation execution: time management
//! facts for the initiation of a federation save, and the capture / replacement of the federation state.
//!
//! The traits are implemented by the federation in the integration phase and by a scripted double in the
//! unit tests of this directory.

use microrti_core::{LogicalTime, TimeKind};
use serde::{Deserialize, Serialize};

use super::snapshot::SnapshotStore;
use crate::handles::FederateHandle;

/// Why a federate is no longer joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Departure {
    /// Resign Federation Execution (4.12), by the federate itself or on its behalf through MOM.
    Resigned,
    /// The RTI detected a fault and resigned the federate (4.1.6).
    Lost,
}

/// The time advance a federate is waiting for (it is in the Time Advancing state of 8.1.7). A
/// time-constrained federate whose request to enable time regulation is pending waits for the implicit
/// Time Advance Request Available of 8.2: not strict, granted by Time Regulation Enabled †.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingAdvance {
    /// True for Time Advance Request and Next Message Request, false for the two Available variants and
    /// for Flush Queue Request. The two families compare differently with the time of a scheduled save
    /// (4.19).
    pub(crate) strict: bool,
    /// Logical time of the grant that will end the advance, as far as it is known now: the requested
    /// time for Time Advance Request (Available); for the Next Message and Flush Queue requests the
    /// smaller of the requested time and the smallest timestamp among the timestamp-order messages
    /// delivered during this advance or still queued for the federate.
    pub(crate) grant_time: LogicalTime,
}

/// Time management facts about one joined federate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TimeFacts {
    /// The federate is time-constrained.
    pub(crate) constrained: bool,
    /// The federate is time-regulating.
    pub(crate) regulating: bool,
    /// Its GALT; `None` when undefined.
    pub(crate) galt: Option<LogicalTime>,
    /// Its pending time advance; `None` when it is not in the Time Advancing state.
    pub(crate) advance: Option<PendingAdvance>,
}

/// Read access to the time management state, for Request Federation Save (4.19) and for the moment at
/// which Initiate Federate Save (4.20) may be issued to each federate.
///
/// The facts describe the state before any Time Advance Grant that is about to be issued: a federate
/// whose grant is ready but not yet handed over is still in the Time Advancing state.
pub(crate) trait TimeView {
    /// Logical time representation of the federation execution.
    fn time_kind(&self) -> TimeKind;

    /// Facts about one joined federate. A federate unknown to time management is neither regulating nor
    /// constrained.
    fn time_facts(&self, federate: FederateHandle) -> TimeFacts;

    /// Greatest current time position of any time-constrained member, if there is one (4.19).
    fn latest_constrained_time(&self) -> Option<LogicalTime>;

    /// Is the time position of the federate greater than `time`? A time-constrained federate that was
    /// not instructed to save and is past the timestamp of the save cannot save at that time (4.23).
    fn is_past(&self, federate: FederateHandle, time: LogicalTime) -> bool;

    /// May the time-regulating federate put `time` on a timestamp-order message now (8.1)?
    fn is_valid_tso_timestamp(&self, federate: FederateHandle, time: LogicalTime) -> bool;

    /// Has the time-constrained federate received every timestamp-order message with a timestamp less
    /// than or equal to `time` that it will ever receive? True when its GALT is greater than `time` (or
    /// undefined) and no such message is still queued for it.
    fn has_received_tso_through(&self, federate: FederateHandle, time: LogicalTime) -> bool;
}

/// One line of a restore plan: which joined federate takes over which saved federate (4.30).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RestoreAssignment {
    /// Handle of the joined federate before the restore.
    pub(crate) pre_restore: FederateHandle,
    /// Handle of the saved federate; the joined federate is known by it from the restore on.
    pub(crate) post_restore: FederateHandle,
    /// Name of the saved federate, which becomes the name of the joined federate.
    pub(crate) name: String,
    /// Federate type, the same before and after the restore (4.1.2).
    pub(crate) federate_type: String,
}

/// The federation execution as seen by the coordination state machines.
pub(crate) trait FederationPort: TimeView {
    /// Name of the federation execution: with the save label it is the key of a snapshot.
    fn federation_name(&self) -> String;

    /// Opaque identification of the current FDD. A snapshot is only restored into a federation execution
    /// whose fingerprint equals the one recorded at save time (4.28).
    fn fdd_fingerprint(&self) -> Vec<u8>;

    /// Serializes the federation state now (4.1.2). Called once per federation save, when every joined
    /// federate has reported a successful save and before Federation Saved is issued. The bytes come
    /// back unchanged in [`FederationPort::replace_state`]. An error makes the save fail with
    /// `RTI_UNABLE_TO_SAVE`.
    fn capture_state(&mut self) -> Result<Vec<u8>, String>;

    /// Replaces the federation state by a captured one and binds each joined federate (its connection)
    /// to the saved federate of its assignment. Must be atomic: after an error the federation state and
    /// the handles are what they were. An error makes the restore fail with `RTI_UNABLE_TO_RESTORE`.
    fn replace_state(&mut self, state: &[u8], assignments: &[RestoreAssignment]) -> Result<(), String>;
}

/// Everything outside the coordination state that an operation may touch.
pub(crate) struct Host<'a> {
    /// The federation execution the coordination state belongs to.
    pub(crate) federation: &'a mut dyn FederationPort,
    /// Where snapshots are kept; owned by the host of the engine and shared by all federation executions.
    pub(crate) snapshots: &'a mut dyn SnapshotStore,
}
