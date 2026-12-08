//! Federation-wide coordination (clause 4.14 to 4.35) as self-contained state machines: synchronization
//! points, federation save and federation restore.
//!
//! The component knows nothing about objects or connections: it consumes service invocations and emits
//! events that the federation turns into callbacks.
//!
//! # Crate-internal API
//!
//! [`Coordination`] is the single entry point; one value belongs to one federation execution.
//!
//! * Lifecycle hooks: [`Coordination::federate_joined`], [`Coordination::federate_left`] (resigned or
//!   lost, see [`Departure`]).
//! * One method per federate-initiated service, named after the service:
//!   `register_synchronization_point` (4.14), `synchronization_point_achieved` (4.17),
//!   `request_federation_save` (4.19), `federate_save_begun` (4.21), `federate_save_complete` (4.22),
//!   `abort_federation_save` (4.24), `query_federation_save_status` (4.25),
//!   `request_federation_restore` (4.27), `federate_restore_complete` (4.31),
//!   `abort_federation_restore` (4.33), `query_federation_restore_status` (4.34). Each returns
//!   `RtiResult<()>` and raises the exceptions of its clause in precedence order, including
//!   `FederateNotExecutionMember`, `RestoreInProgress` and `SaveInProgress`; `NotConnected` is the
//!   business of `dispatch`. An error leaves the state untouched and queues nothing.
//! * [`Coordination::time_state_changed`]: re-evaluates which federates can be instructed to save.
//! * [`Coordination::settle`]: ends a federation save when nothing is left to wait for. It is the one
//!   step of a save that needs the snapshot store, so the operations that make it due (Federate Save
//!   Complete, a federate that leaves) only record it ([`Coordination::needs_settling`]).
//! * Events: every RTI-initiated service of 4.15 to 4.35 is a [`CoordinationEvent`] (recipient plus
//!   [`CoordinationCallback`]) appended to an internal queue; [`Coordination::take_events`] drains it in
//!   delivery order. [`CoordinationCallback::to_proto`] gives the `CallbackRequest` alternative.
//! * Predicates for the pre-checks of all other services: [`Coordination::save_in_progress`],
//!   [`Coordination::restore_in_progress`], and for Join Federation Execution
//!   [`Coordination::save_in_progress_anywhere`], [`Coordination::restore_in_progress_anywhere`].
//! * Views for MOM: [`Coordination::federate_state`], [`Coordination::next_save`],
//!   [`Coordination::last_save`], [`Coordination::save_status`], [`Coordination::restore_status`],
//!   [`Coordination::sync_points`] ([`SyncPoints::labels`], [`SyncPoints::status`]).
//! * Environment: [`TimeView`] (time management facts), [`FederationPort`] (capture and replacement of
//!   the federation state), [`SnapshotStore`] (persistence, with [`MemorySnapshotStore`]); [`Host`]
//!   bundles the last two for the two operations that need them: `settle` and
//!   `request_federation_restore`.
//!
//! Everything is deterministic: federates are always visited in ascending handle order and labels in
//! ascending order.
//!
//! # State machines as implemented
//!
//! ## Synchronization points (4.1.3, Figures 6 to 9; `sync.rs`)
//!
//! Per label: *not registered* -> Register (4.14) -> validation -> *synchronizing* or back to *not
//! registered*. Validation and Confirm Synchronization Point Registration (4.15) happen inside the
//! register call, so Validating Synch Point (Figure 7) and Attempting to Register Synch Point (Figure 9)
//! are never observable. A registration fails through the confirmation when the label is in use or a set
//! member has resigned; a designator that never belonged to a federate is the exception
//! `InvalidFederateHandle`.
//!
//! Per member of the synchronization set (Figure 8): *moving to the point* (Announce Synchronization
//! Point, 4.16) -> Synchronization Point Achieved (4.17) -> *waiting for the rest of the federation*.
//! A second Achieved for the same label is `SynchronizationPointLabelNotAnnounced`, like an unknown label
//! or a federate outside the set. A federate that resigns or is lost leaves the set. When no member is
//! moving any more, every member gets Federation Synchronized (4.18) with the members that reported an
//! unsuccessful synchronization, and the label is free again; a set emptied by resignations dissolves
//! silently. A federate that joins while a point registered without a set (or with an empty set) is
//! pending is announced the point and enters its set; points registered with a set ignore joiners.
//!
//! ## Federation save (4.1.2, Figure 4; `save.rs`)
//!
//! Federation level: *idle* -> Request Federation Save (4.19) -> *requested* (nobody instructed; a new
//! request replaces it) -> first Initiate Federate Save (4.20) -> *in progress* -> Federation Saved
//! (4.23) -> *idle*. Federate level, from Initiate Federate Save on: *instructed to save* -> Federate Save
//! Begun (4.21) -> *saving* -> Federate Save Complete (4.22) -> *waiting for federation to save* ->
//! Federation Saved -> *active*. A federate is in the Federate Save in Progress state exactly while it
//! has one of the three statuses; federates not yet instructed stay active.
//!
//! Initiation (4.1.2, 4.19, 4.20, guard of Figure 4): a federate that is not time-constrained is
//! instructed at once for a save without timestamp; for a save with timestamp all such federates are
//! instructed together once every time-constrained federate is eligible (at once when there is none).
//! A time-constrained federate is instructed only in the Time Advancing state; with a timestamp it must
//! also have received all timestamp-order messages up to the save time and its next grant must be at or
//! after the save time (strictly after for the Available requests and Flush Queue Request).
//!
//! End (in `settle`): when every joined federate was instructed and has reported, the snapshot is
//! written and Federation Saved goes to all; a capture or storage error gives `RTI_UNABLE_TO_SAVE`. Until
//! then the federates stay in the Waiting for Federation to Save state. The first failure
//! decides the reason: a federate reported failure, an instructed federate resigned
//! (`FEDERATE_RESIGNED_DURING_SAVE`) or was lost (`RTI_DETECTED_FAILURE_DURING_SAVE`). After a failure
//! nobody else is instructed and Federation Not Saved is issued as soon as the remaining instructed
//! federates have all reported. Abort Federation Save (4.24) ends the save immediately with
//! `SAVE_ABORTED`. A failure is also reported to the requesting federate when it was never instructed.
//!
//! ## Federation restore (Figure 4; `restore.rs`)
//!
//! Request Federation Restore (4.27) is validated inside the call: a snapshot with the label exists for
//! this federation execution name, it has the current format and its checksum matches (`snapshot.rs`),
//! its FDD fingerprint is the current one, the joined federates match the saved ones in number and
//! type, and neither a restore nor a save is in progress anywhere.
//! Otherwise Confirm Federation Restoration Request (4.28) reports failure and nothing else happens.
//! On success, in one step: confirmation, Federation Restore Begun (4.29) to every joined federate, the
//! federation state is replaced (undelivered messages are lost, 4.1.2), a requested save that was not
//! yet initiated is forgotten, the saved synchronization points replace the current ones, and Initiate
//! Federate Restore (4.30) tells each federate the name and handle of the saved federate it takes over.
//! Restore Request Pending, Waiting for Restore to Begin and Prepared to Restore are therefore passed
//! through inside the call; observable are *restoring* -> Federate Restore Complete (4.31) -> *waiting
//! for federation to restore* -> Federation Restored (4.32) -> *active*.
//!
//! From the successful request on, the RTI knows every federate by its post-restore handle; the
//! pre-restore handle is only kept for Federation Restore Status Response (4.35). The first failure
//! decides the reason (reported failure, resignation, lost federate); Federation Not Restored is issued
//! when the remaining federates have all reported. Abort Federation Restore (4.33) ends the restore
//! immediately with `RESTORE_ABORTED`. When the federation state cannot be replaced, the federates get
//! Federation Restore Begun followed by Federation Not Restored (`RTI_UNABLE_TO_RESTORE`) and nothing
//! has changed. A failed or aborted restore does not bring the pre-restore federation state back.
//!
//! # What is part of a snapshot
//!
//! Written by the save (see `snapshot.rs`): federation execution name, label, timestamp, FDD fingerprint,
//! census (handle, name and type of every joined federate), former federate handles, the pending
//! synchronization points, and the opaque federation state. Not part of it: the save and restore state
//! machines themselves, the last successful save, queued events. After a restore the save machine is
//! idle and the restore machine is the running restore.
//!
//! # Integration
//!
//! The component is plugged into the engine by `src/federation/coordination.rs` (which see for what a
//! snapshot holds) and `src/federation/hold.rs`:
//!
//! 1. `Federation` embeds one [`Coordination`]; `Rti` owns the [`SnapshotStore`] (in memory unless the
//!    host calls `Rti::set_snapshot_store`). `Federation::add_federate` calls `federate_joined`; the
//!    `RESIGN HOOKS` of `resign.rs` call `federate_left` with [`Departure::Resigned`], and
//!    `federation::federate_lost` calls it first with [`Departure::Lost`] (only the first call for a
//!    federate has an effect).
//! 2. Pre-checks: `Federation::save_in_progress(f)` / `restore_in_progress(f)` answer from the predicates
//!    of the same name, and the `ServiceMeta` flags (from the exception lists of the API) decide which
//!    services are refused:
//!    * Federate Save in Progress (instructed, saving, waiting for federation to save): everything is
//!      refused with `SaveInProgress` except Resign Federation Execution, Federate Save Begun, Federate
//!      Save Complete, Abort Federation Save, Query Federation Save Status, Abort Federation Restore
//!      (which answers `RestoreNotInProgress`), the look-ups and normalizations 10.2 to 10.25 and
//!      10.29 to 10.33, and the fourteen reads of the switches (below).
//!    * Federate Restore in Progress (from the confirmed request to Federation Restored): everything is
//!      refused with `RestoreInProgress` except Resign Federation Execution, Federate Restore Complete,
//!      Abort Federation Restore, Query Federation Restore Status, Abort Federation Save (which answers
//!      `SaveNotInProgress`) and the same support services.
//!    * The clause text and the API disagree for the fourteen Get ... Switch services (10.34, 10.36,
//!      ... 10.50, 10.52 to 10.56): the text lists only the restore exception, the API declares both.
//!      The engine follows the text (their rows have `fails_during_save: false`, from the table
//!      `ANSWERS_DURING_SAVE` of the generator): they answer during a save and are refused during a
//!      restore.
//!    * Join Federation Execution (4.11) is refused with `RestoreInProgress` while a restore is under
//!      way, else with `SaveInProgress` while any federate is instructed to save.
//!    * A federate that is still active while others are saving is only refused Request Federation Save
//!      (`SaveInProgress`, raised here) and gets a negative confirmation for Request Federation Restore.
//! 3. Services: the handlers of `services/federation.rs` call the methods of `Federation` named after
//!    the services, which drain [`Coordination::take_events`] into `Federation::deliver`. A successful
//!    Request Federation Restore addresses its events with post-restore handles; they are resolved to
//!    connections after the federation state was replaced.
//! 4. `Rti::commit_deliveries` calls `settle` before the staged callbacks leave; what the service has
//!    staged until then is committed first, so that it is in the hold queues the snapshot contains.
//! 5. Hold: every callback that is not one of the save or restore waits in `hold.rs` while
//!    [`Coordination::callbacks_held`] is true for its federate, the synchronization point callbacks
//!    included ([`CoordinationCallback::held_during_save_and_restore`]).
//!
//! Done by the other components, and left to them:
//!
//! * Time management answers the `TIME SEAM` of `src/federation/coordination.rs` from its state and, at
//!   every commit (`Federation::take_staged_deliveries`), calls
//!   `Federation::coordination_time_state_changed` once its own state has settled. While a save has
//!   federates left to instruct it holds the grants that would pass the save
//!   (`Federation::align_time_with_save_state`), so a federate whose grant is due is still reported in
//!   the Time Advancing state; the grant follows the save of the federate through the hold layer.
//! * MOM: `HLAfederateState` from `federate_state`, `HLAnextSaveName` / `HLAnextSaveTime` from
//!   `next_save`, `HLAlastSaveName` / `HLAlastSaveTime` from `last_save`, the synchronization point
//!   reports from `sync_points()`. The interactions `HLAsynchronizationPointAchieved`,
//!   `HLAfederateSaveBegun`, `HLAfederateSaveComplete` and `HLAfederateRestoreComplete` call the methods
//!   of `Federation` for the designated federate; Send Interaction has to let them through in the save
//!   and restore states (11.4.2).

// The views for MOM (clause 11) and some accessors are not read by the engine yet.
#![allow(dead_code, unused_imports)]

mod events;
mod host;
mod restore;
mod roster;
mod save;
mod snapshot;
mod sync;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult};
use microrti_proto::{RestoreFailureReason, SaveStatus};
use serde::{Deserialize, Serialize};

pub(crate) use self::events::{CoordinationCallback, CoordinationEvent, FederateRestoreStatus};
use self::events::{emit, emit_all};
pub(crate) use self::host::{
    Departure, FederationPort, Host, PendingAdvance, RestoreAssignment, TimeFacts, TimeView,
};
use self::restore::{FederationRestore, plan_assignments};
pub(crate) use self::roster::{Member, Roster};
use self::save::FederationSave;
pub(crate) use self::save::{SaveProgress, SaveRecord};
pub use self::snapshot::{MemorySnapshotStore, SnapshotError, SnapshotStore};
pub(crate) use self::snapshot::{SavedFederate, Snapshot};
pub(crate) use self::sync::{SyncPointStatus, SyncPoints};
use crate::handles::FederateHandle;

/// Save and restore state of a joined federate: the three top-level states of the left half of Figure 4,
/// with the names and values of the MOM data type `HLAfederateState` (clause 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum FederateState {
    /// Neither saving nor restoring.
    ActiveFederate,
    /// Between Initiate Federate Save and Federation Saved.
    FederateSaveInProgress,
    /// Between the confirmation of a restore request and Federation Restored.
    FederateRestoreInProgress,
}

impl FederateState {
    /// Value of the MOM enumerator.
    pub(crate) const fn mom_value(self) -> i32 {
        match self {
            Self::ActiveFederate => 1,
            Self::FederateSaveInProgress => 3,
            Self::FederateRestoreInProgress => 5,
        }
    }
}

/// Synchronization points, federation save and federation restore of one federation execution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Coordination {
    roster: Roster,
    sync: SyncPoints,
    save: FederationSave,
    restore: FederationRestore,
    /// Why the last restore request was refused or could not be carried out by the RTI.
    restore_error: Option<String>,
    /// Callbacks produced and not yet drained.
    events: Vec<CoordinationEvent>,
}

impl Coordination {
    /// The coordination state of a federation execution without federates.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    // -----------------------------------------------------------------------------------------------
    // lifecycle hooks

    /// A federate joined (4.11). It is announced the pending federation-wide synchronization points
    /// (4.16) and, when a requested save is waiting for federates to instruct, it is considered for
    /// Initiate Federate Save like every other federate.
    pub(crate) fn federate_joined<V: TimeView + ?Sized>(
        &mut self,
        federate: FederateHandle,
        name: &str,
        federate_type: &str,
        view: &V,
    ) {
        if !self.roster.join(federate, name, federate_type) {
            return;
        }
        self.sync.federate_joined(federate, &mut self.events);
        self.save.evaluate(&self.roster, view, &mut self.events);
    }

    /// A federate resigned or was lost (4.12, 4.1.6). It leaves every synchronization set; a save for
    /// which it was instructed and a restore in which it took part fail (4.23, 4.32).
    ///
    /// A save that can end now is ended by the next [`Coordination::settle`].
    pub(crate) fn federate_left<V: TimeView + ?Sized>(
        &mut self,
        federate: FederateHandle,
        departure: Departure,
        view: &V,
    ) {
        if self.roster.leave(federate).is_none() {
            return;
        }
        self.sync.federate_left(federate, &mut self.events);
        self.restore.federate_left(federate, departure);
        self.restore.try_finish(&mut self.events);
        self.save.federate_left(federate, departure);
        if self.roster.is_empty() {
            // Back to a federation execution without joined federates: nobody is left to save.
            self.save.cancel();
            return;
        }
        self.save.evaluate(&self.roster, view, &mut self.events);
    }

    // -----------------------------------------------------------------------------------------------
    // synchronization points

    /// Register Federation Synchronization Point (4.14); `set` is `None` for the alternative without a
    /// set of federates. Queues the confirmation (4.15) and the announcements (4.16).
    ///
    /// Exceptions: `InvalidFederateHandle`, `SaveInProgress`, `RestoreInProgress`,
    /// `FederateNotExecutionMember`.
    pub(crate) fn register_synchronization_point(
        &mut self,
        federate: FederateHandle,
        label: &str,
        tag: Bytes,
        set: Option<&BTreeSet<FederateHandle>>,
    ) -> RtiResult<()> {
        self.check_caller(federate, true, true)?;
        self.sync.register(&self.roster, federate, label, tag, set, &mut self.events)
    }

    /// Synchronization Point Achieved (4.17). Queues Federation Synchronized (4.18) when the federate
    /// was the last one of the synchronization set.
    ///
    /// Exceptions: `SynchronizationPointLabelNotAnnounced`, `SaveInProgress`, `RestoreInProgress`,
    /// `FederateNotExecutionMember`.
    pub(crate) fn synchronization_point_achieved(
        &mut self,
        federate: FederateHandle,
        label: &str,
        successfully: bool,
    ) -> RtiResult<()> {
        self.check_caller(federate, true, true)?;
        self.sync.achieved(federate, label, successfully, &mut self.events)
    }

    // -----------------------------------------------------------------------------------------------
    // federation save

    /// Request Federation Save (4.19), with a timestamp or without. Queues Initiate Federate Save (4.20)
    /// for every federate that can be instructed at once.
    ///
    /// Exceptions: `LogicalTimeAlreadyPassed`, `InvalidLogicalTime`, `FederateUnableToUseTime` (all three
    /// only with a timestamp), `SaveInProgress` (the caller or any other federate has been instructed),
    /// `RestoreInProgress`, `FederateNotExecutionMember`.
    ///
    /// `time` is `None` for the alternative without timestamp; a timestamp that could not be decoded is
    /// passed as its error and raises `InvalidLogicalTime` unless an exception of higher precedence
    /// applies.
    pub(crate) fn request_federation_save<V: TimeView + ?Sized>(
        &mut self,
        federate: FederateHandle,
        label: &str,
        time: Option<RtiResult<LogicalTime>>,
        view: &V,
    ) -> RtiResult<()> {
        self.check_caller(federate, true, true)?;
        self.save.request(&self.roster, federate, label, time, view, &mut self.events)
    }

    /// The time management state changed: queues Initiate Federate Save (4.20) for the federates that
    /// became eligible for the requested save. Cheap when no save is waiting for federates.
    pub(crate) fn time_state_changed<V: TimeView + ?Sized>(&mut self, view: &V) {
        self.save.evaluate(&self.roster, view, &mut self.events);
    }

    /// Federate Save Begun (4.21).
    ///
    /// Exceptions: `SaveNotInitiated`, `RestoreInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn federate_save_begun(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.check_caller(federate, false, true)?;
        self.save.begun(federate)
    }

    /// Federate Save Complete (4.22) with its save-success indicator. When it was the last report, the
    /// next [`Coordination::settle`] writes the snapshot and queues Federation Saved (4.23).
    ///
    /// Exceptions: `FederateHasNotBegunSave`, `RestoreInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn federate_save_complete(
        &mut self,
        federate: FederateHandle,
        success: bool,
    ) -> RtiResult<()> {
        self.check_caller(federate, false, true)?;
        self.save.complete(federate, success)
    }

    /// Abort Federation Save (4.24). Queues Federation Not Saved (`SAVE_ABORTED`).
    ///
    /// Exceptions: `SaveNotInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn abort_federation_save(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.check_caller(federate, false, false)?;
        self.save.abort(&self.roster, federate, &mut self.events)
    }

    /// Query Federation Save Status (4.25). Queues Federation Save Status Response (4.26) for the caller.
    ///
    /// Exceptions: `RestoreInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn query_federation_save_status(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.check_caller(federate, false, true)?;
        let statuses = self.save.status(&self.roster);
        emit(&mut self.events, federate, CoordinationCallback::FederationSaveStatusResponse { statuses });
        Ok(())
    }

    /// Is a federation save waiting for [`Coordination::settle`] to end it?
    pub(crate) fn needs_settling(&self) -> bool {
        self.save.finish_pending(&self.roster)
    }

    /// Ends the federation save when nothing is left to wait for (4.23): writes the snapshot when every
    /// joined federate has reported a successful save and queues Federation Saved, or queues Federation
    /// Not Saved with the reason of the failure. Does nothing otherwise.
    ///
    /// This is the one step of a save that needs the snapshot store, so it is separate from the
    /// operations that can make it due (Federate Save Complete, a federate that resigns or is lost):
    /// the caller runs it once the service is otherwise complete and everything the service has produced
    /// for a saving federate is in the state [`FederationPort::capture_state`] serializes.
    pub(crate) fn settle(&mut self, host: &mut Host<'_>) {
        let Self { roster, sync, save, events, .. } = self;
        let mut capture = |record: &SaveRecord| -> Result<(), String> {
            let federation_name = host.federation.federation_name();
            let snapshot = Snapshot {
                federation_name: federation_name.clone(),
                label: record.label.clone(),
                time: record.time,
                fdd_fingerprint: host.federation.fdd_fingerprint(),
                census: roster.census(),
                former_federates: roster.former().clone(),
                sync_points: sync.clone(),
                federation_state: host.federation.capture_state()?,
            };
            let bytes = snapshot.encode().map_err(|error| error.to_string())?;
            host.snapshots.store(&federation_name, &record.label, &bytes).map_err(|error| error.to_string())
        };
        save.try_finish(roster, &mut capture, events);
    }

    // -----------------------------------------------------------------------------------------------
    // federation restore

    /// Request Federation Restore (4.27). Queues Confirm Federation Restoration Request (4.28) and, when
    /// the request is valid, Federation Restore Begun (4.29) and Initiate Federate Restore (4.30) for
    /// every joined federate, after the federation state was replaced by the saved one.
    ///
    /// Exceptions: `SaveInProgress`, `RestoreInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn request_federation_restore(
        &mut self,
        federate: FederateHandle,
        label: &str,
        host: &mut Host<'_>,
    ) -> RtiResult<()> {
        self.check_caller(federate, true, true)?;
        let (snapshot, plan) = match self.locate_restorable(label, host) {
            Ok(found) => found,
            Err(reason) => {
                self.restore_error = Some(reason);
                let failed = CoordinationCallback::RequestFederationRestoreFailed { label: label.to_owned() };
                emit(&mut self.events, federate, failed);
                return Ok(());
            }
        };
        let succeeded = CoordinationCallback::RequestFederationRestoreSucceeded { label: label.to_owned() };
        let begun = CoordinationCallback::FederationRestoreBegun;

        if let Err(error) = host.federation.replace_state(&snapshot.federation_state, &plan) {
            // The federation state and the handles are unchanged: the restore ends where it began.
            self.restore_error = Some(error);
            let not_restored = CoordinationCallback::FederationNotRestored {
                reason: RestoreFailureReason::RtiUnableToRestore,
            };
            emit(&mut self.events, federate, succeeded);
            emit_all(&mut self.events, self.roster.handles(), &begun);
            emit_all(&mut self.events, self.roster.handles(), &not_restored);
            return Ok(());
        }

        let requester = plan
            .iter()
            .find(|assignment| assignment.pre_restore == federate)
            .map_or(federate, |assignment| assignment.post_restore);
        self.restore_error = None;
        self.roster.replace(&snapshot.census, &snapshot.former_federates);
        self.sync = snapshot.sync_points;
        self.save.cancel();
        emit(&mut self.events, requester, succeeded);
        emit_all(&mut self.events, plan.iter().map(|assignment| assignment.post_restore), &begun);
        self.restore.begin(label, &plan);
        self.restore.initiate(&mut self.events);
        Ok(())
    }

    /// The validation behind Confirm Federation Restoration Request (4.28): the snapshot to restore and
    /// who takes over which saved federate, or why the request is refused.
    fn locate_restorable(
        &self,
        label: &str,
        host: &mut Host<'_>,
    ) -> Result<(Snapshot, Vec<RestoreAssignment>), String> {
        if self.restore.any_in_progress() {
            return Err("a federation restore is already in progress".to_owned());
        }
        if self.save.any_in_progress() {
            return Err("a federation save is in progress".to_owned());
        }
        let name = host.federation.federation_name();
        let bytes = host
            .snapshots
            .load(&name, label)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("federation execution '{name}' has no save labelled '{label}'"))?;
        let snapshot = Snapshot::decode(&bytes).map_err(|error| error.to_string())?;
        if snapshot.federation_name != name || snapshot.label != label {
            return Err(format!(
                "the stored snapshot belongs to save '{}' of federation execution '{}'",
                snapshot.label, snapshot.federation_name
            ));
        }
        if snapshot.fdd_fingerprint != host.federation.fdd_fingerprint() {
            return Err("the FDD of the federation execution is not the one that was saved".to_owned());
        }
        let Some(plan) = plan_assignments(&self.roster, &snapshot.census) else {
            return Err("the joined federates do not match the saved federates in number and type".to_owned());
        };
        Ok((snapshot, plan))
    }

    /// Federate Restore Complete (4.31) with its restore-success indicator. Queues Federation Restored
    /// (4.32) when it was the last report.
    ///
    /// Exceptions: `RestoreNotRequested`, `SaveInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn federate_restore_complete(
        &mut self,
        federate: FederateHandle,
        success: bool,
    ) -> RtiResult<()> {
        self.check_caller(federate, true, false)?;
        self.restore.complete(federate, success)?;
        self.restore.try_finish(&mut self.events);
        Ok(())
    }

    /// Abort Federation Restore (4.33). Queues Federation Not Restored (`RESTORE_ABORTED`).
    ///
    /// Exceptions: `RestoreNotInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn abort_federation_restore(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.check_caller(federate, false, false)?;
        self.restore.abort(federate, &mut self.events)
    }

    /// Query Federation Restore Status (4.34). Queues Federation Restore Status Response (4.35) for the
    /// caller.
    ///
    /// Exceptions: `SaveInProgress`, `FederateNotExecutionMember`.
    pub(crate) fn query_federation_restore_status(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.check_caller(federate, true, false)?;
        let statuses = self.restore.status(&self.roster);
        emit(&mut self.events, federate, CoordinationCallback::FederationRestoreStatusResponse { statuses });
        Ok(())
    }

    // -----------------------------------------------------------------------------------------------
    // events

    /// The callbacks produced since the last call, in delivery order.
    pub(crate) fn take_events(&mut self) -> Vec<CoordinationEvent> {
        std::mem::take(&mut self.events)
    }

    /// Are callbacks waiting to be drained?
    pub(crate) fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    // -----------------------------------------------------------------------------------------------
    // predicates and views

    /// Is the federate in the Federate Save in Progress state, so that the services that list the
    /// exception answer `SaveInProgress`? True from Initiate Federate Save to Federation Saved.
    pub(crate) fn save_in_progress(&self, federate: FederateHandle) -> bool {
        self.save.in_progress(federate)
    }

    /// Is the federate in the Federate Restore in Progress state, so that the services that list the
    /// exception answer `RestoreInProgress`? True from the successful restore request to Federation
    /// Restored, for every federate joined at the request.
    pub(crate) fn restore_in_progress(&self, federate: FederateHandle) -> bool {
        self.restore.in_progress(federate)
    }

    /// Has any federate been instructed to save? Join Federation Execution is then refused (4.11).
    pub(crate) fn save_in_progress_anywhere(&self) -> bool {
        self.save.any_in_progress()
    }

    /// Is a federation restore under way? Join Federation Execution is then refused (4.11).
    pub(crate) fn restore_in_progress_anywhere(&self) -> bool {
        self.restore.any_in_progress()
    }

    /// Must callbacks that are not part of the save or restore wait for this federate (4.1.1)?
    pub(crate) fn callbacks_held(&self, federate: FederateHandle) -> bool {
        self.save_in_progress(federate) || self.restore_in_progress(federate)
    }

    /// Is there any federate for which callbacks have to wait?
    pub(crate) fn callbacks_held_anywhere(&self) -> bool {
        self.save.any_in_progress() || self.restore.any_in_progress()
    }

    /// Is a save requested for which some joined federate still has to be instructed? Then
    /// [`Coordination::time_state_changed`] has work to do.
    pub(crate) fn save_initiation_pending(&self) -> bool {
        self.save.initiation_pending(&self.roster)
    }

    /// State of the federate for the MOM attribute `HLAfederateState`.
    pub(crate) fn federate_state(&self, federate: FederateHandle) -> FederateState {
        if self.restore_in_progress(federate) {
            FederateState::FederateRestoreInProgress
        } else if self.save_in_progress(federate) {
            FederateState::FederateSaveInProgress
        } else {
            FederateState::ActiveFederate
        }
    }

    /// Save status of every joined federate in ascending handle order (4.26).
    pub(crate) fn save_status(&self) -> Vec<(FederateHandle, SaveStatus)> {
        self.save.status(&self.roster)
    }

    /// Restore status descriptors of the joined federates in ascending order of the current handle
    /// (4.35).
    pub(crate) fn restore_status(&self) -> Vec<FederateRestoreStatus> {
        self.restore.status(&self.roster)
    }

    /// The requested federation save that has not ended (MOM `HLAnextSaveName`, `HLAnextSaveTime`).
    pub(crate) fn next_save(&self) -> Option<SaveRecord> {
        self.save.requested()
    }

    /// The last federation save that succeeded (MOM `HLAlastSaveName`, `HLAlastSaveTime`).
    pub(crate) fn last_save(&self) -> Option<&SaveRecord> {
        self.save.last()
    }

    /// Label of the federation restore under way.
    pub(crate) fn restore_label(&self) -> Option<&str> {
        self.restore.label()
    }

    /// The requested or running federation save, for the administration inspection.
    pub(crate) fn save_progress(&self) -> Option<SaveProgress<'_>> {
        self.save.progress()
    }

    /// Save status of one federate (4.26).
    pub(crate) fn federate_save_status(&self, federate: FederateHandle) -> SaveStatus {
        self.save.status_of(federate)
    }

    /// The first reason for which the federation restore under way cannot succeed any more.
    pub(crate) fn restore_failure(&self) -> Option<RestoreFailureReason> {
        self.restore.failure()
    }

    /// The registered synchronization points.
    pub(crate) fn sync_points(&self) -> &SyncPoints {
        &self.sync
    }

    /// The joined federates as this component knows them.
    pub(crate) fn roster(&self) -> &Roster {
        &self.roster
    }

    /// Why the last attempt of the RTI to write a snapshot failed (`RTI_UNABLE_TO_SAVE`); `None` when it
    /// succeeded.
    pub(crate) fn save_error(&self) -> Option<&str> {
        self.save.rti_error()
    }

    /// Why the last restore request was refused (4.28) or could not be carried out
    /// (`RTI_UNABLE_TO_RESTORE`); `None` after a request that was accepted and carried out.
    pub(crate) fn restore_error(&self) -> Option<&str> {
        self.restore_error.as_deref()
    }

    /// The checks every federate-initiated service starts with, in precedence order: membership, then
    /// restore in progress, then save in progress (for the services that list the exception).
    fn check_caller(
        &self,
        federate: FederateHandle,
        fails_during_save: bool,
        fails_during_restore: bool,
    ) -> RtiResult<()> {
        if !self.roster.is_joined(federate) {
            return Err(RtiError::new(
                ExceptionKind::FederateNotExecutionMember,
                format!("federate {federate} is not joined to the federation execution"),
            ));
        }
        if fails_during_restore && self.restore.in_progress(federate) {
            return Err(RtiError::new(
                ExceptionKind::RestoreInProgress,
                "a federation restore is in progress",
            ));
        }
        if fails_during_save && self.save.in_progress(federate) {
            return Err(RtiError::new(ExceptionKind::SaveInProgress, "a federation save is in progress"));
        }
        Ok(())
    }
}
