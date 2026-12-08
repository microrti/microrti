//! Federation save (4.19 to 4.26, 4.1.2): the left half of Figure 4 as far as saving is concerned.
//!
//! A save is requested, then initiated federate by federate, then ends for all of them at once:
//!
//! * requested: a run exists and nobody was instructed yet (the outstanding request of 4.19, which a new
//!   request replaces);
//! * in progress: at least one federate received Initiate Federate Save. An instructed federate is in
//!   the Federate Save in Progress state and goes through Instructed to Save, Saving and Waiting for
//!   Federation to Save;
//! * the run ends with Federation Saved at every instructed federate.
//!
//! Who is instructed when is decided by [`FederationSave::evaluate`] from time management facts.

use std::collections::{BTreeMap, BTreeSet};

use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult};
use microrti_proto::{SaveFailureReason, SaveStatus};
use serde::{Deserialize, Serialize};

use super::events::{CoordinationCallback, Events, emit, emit_all};
use super::host::{Departure, TimeFacts, TimeView};
use super::roster::Roster;
use crate::handles::FederateHandle;

/// Label and timestamp of a federation save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SaveRecord {
    /// Federation save label.
    pub(crate) label: String,
    /// Timestamp of the request; `None` for a save without timestamp.
    pub(crate) time: Option<LogicalTime>,
}

/// The requested or running federation save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SaveRun {
    label: String,
    time: Option<LogicalTime>,
    /// The federate that requested the save. It is told about a failure even when it was never
    /// instructed (4.23).
    requester: FederateHandle,
    /// The federates that received Initiate Federate Save, with their save status (never
    /// `NO_SAVE_IN_PROGRESS`).
    participants: BTreeMap<FederateHandle, SaveStatus>,
    /// The first reason for which the save cannot succeed any more.
    failure: Option<SaveFailureReason>,
}

/// Federation save state of one federation execution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FederationSave {
    run: Option<SaveRun>,
    /// The last save that ended with Federation Saved (success).
    last: Option<SaveRecord>,
    /// Why the last attempt of the RTI to write a snapshot failed (for the log of the host); `None` when
    /// it succeeded.
    rti_error: Option<String>,
}

impl FederationSave {
    /// Request Federation Save (4.19) and the first round of Initiate Federate Save (4.20).
    ///
    /// Exceptions in the order of the checks: `SaveInProgress` when a federate was already instructed
    /// for the current save, then for a request with timestamp `FederateUnableToUseTime`,
    /// `InvalidLogicalTime` and `LogicalTimeAlreadyPassed`. A request that passes replaces the
    /// outstanding one. `time` is `None` for a request without timestamp and an error for a timestamp
    /// that could not be decoded, which is reported as `InvalidLogicalTime` at its place in this order.
    pub(crate) fn request<V: TimeView + ?Sized>(
        &mut self,
        roster: &Roster,
        federate: FederateHandle,
        label: &str,
        time: Option<RtiResult<LogicalTime>>,
        view: &V,
        out: &mut Events,
    ) -> RtiResult<()> {
        if self.any_in_progress() {
            return Err(RtiError::new(
                ExceptionKind::SaveInProgress,
                "federates have already been instructed to save for the current federation save",
            ));
        }
        let time = match time {
            Some(time) => Some(check_save_time(federate, time, view)?),
            None => None,
        };
        self.run = Some(SaveRun {
            label: label.to_owned(),
            time,
            requester: federate,
            participants: BTreeMap::new(),
            failure: None,
        });
        self.evaluate(roster, view, out);
        Ok(())
    }

    /// Issues Initiate Federate Save (4.20) to every joined federate that has not received it and is
    /// eligible now. To be called whenever the time management state changed while a save is pending.
    ///
    /// * A federate that is not time-constrained is instructed at once for a save without timestamp,
    ///   and together with all other such federates as soon as every time-constrained federate is
    ///   eligible for a save with timestamp (4.1.2, 4.19).
    /// * A time-constrained federate is only instructed in the Time Advancing state (4.20, guard of
    ///   Figure 4). For a save with timestamp it must in addition have received every timestamp-order
    ///   message up to the save time, and the grant that will end its advance must be at the save time
    ///   or later (later only for the Available requests and Flush Queue Request).
    /// * Nobody is instructed any more once the save is known to fail.
    /// * A save with timestamp fails with `SAVE_TIME_CANNOT_BE_HONORED` (4.23) when a time-constrained
    ///   federate that was not instructed is past the save time. Request Federation Save refuses such a
    ///   timestamp, and a time-constrained federate does not pass the save time without being
    ///   instructed, so this is a federate that became time-constrained, beyond the save time, after
    ///   the request. The save ends at once when no instructed federate is left to report.
    pub(crate) fn evaluate<V: TimeView + ?Sized>(&mut self, roster: &Roster, view: &V, out: &mut Events) {
        let Some(run) = &mut self.run else { return };
        if run.failure.is_some() {
            return;
        }
        let save_time = run.time;
        let waiting: Vec<(FederateHandle, TimeFacts)> = roster
            .handles()
            .filter(|handle| !run.participants.contains_key(handle))
            .map(|handle| (handle, view.time_facts(handle)))
            .collect();
        if let Some(time) = save_time
            && waiting.iter().any(|(handle, facts)| facts.constrained && view.is_past(*handle, time))
        {
            let reason = SaveFailureReason::SaveTimeCannotBeHonored;
            run.failure = Some(reason);
            let waited_for = SaveStatus::FederateWaitingForFederationToSave;
            if run.participants.values().all(|status| *status == waited_for) {
                self.close(roster, Err(reason), out);
            }
            return;
        }
        let ready: BTreeSet<FederateHandle> = waiting
            .iter()
            .filter(|(handle, facts)| {
                facts.constrained && constrained_is_eligible(*handle, facts, save_time, view)
            })
            .map(|(handle, _)| *handle)
            .collect();
        let constrained = waiting.iter().filter(|(_, facts)| facts.constrained).count();
        let release_unconstrained = save_time.is_none() || constrained == ready.len();

        for (handle, facts) in &waiting {
            let instruct = if facts.constrained { ready.contains(handle) } else { release_unconstrained };
            if instruct {
                run.participants.insert(*handle, SaveStatus::FederateInstructedToSave);
                let initiate =
                    CoordinationCallback::InitiateFederateSave { label: run.label.clone(), time: save_time };
                emit(out, *handle, initiate);
            }
        }
    }

    /// Federate Save Begun (4.21): Instructed to Save becomes Saving. `SaveNotInitiated` in every other
    /// state.
    pub(crate) fn begun(&mut self, federate: FederateHandle) -> RtiResult<()> {
        match self.run.as_mut().and_then(|run| run.participants.get_mut(&federate)) {
            Some(status @ SaveStatus::FederateInstructedToSave) => {
                *status = SaveStatus::FederateSaving;
                Ok(())
            }
            Some(_) => Err(RtiError::new(
                ExceptionKind::SaveNotInitiated,
                "the federate has already begun the save it was instructed to make",
            )),
            None => Err(RtiError::new(
                ExceptionKind::SaveNotInitiated,
                "the federate has not been instructed to save",
            )),
        }
    }

    /// Federate Save Complete (4.22): Saving becomes Waiting for Federation to Save.
    /// `FederateHasNotBegunSave` in every other state. The caller follows up with
    /// [`FederationSave::try_finish`].
    pub(crate) fn complete(&mut self, federate: FederateHandle, success: bool) -> RtiResult<()> {
        let Some(run) = &mut self.run else {
            return Err(RtiError::new(
                ExceptionKind::FederateHasNotBegunSave,
                "no federation save is in progress",
            ));
        };
        match run.participants.get_mut(&federate) {
            Some(status @ SaveStatus::FederateSaving) => {
                *status = SaveStatus::FederateWaitingForFederationToSave;
            }
            Some(SaveStatus::FederateWaitingForFederationToSave) => {
                return Err(RtiError::new(
                    ExceptionKind::FederateHasNotBegunSave,
                    "the federate has already reported the end of its save",
                ));
            }
            _ => {
                return Err(RtiError::new(
                    ExceptionKind::FederateHasNotBegunSave,
                    "the federate has not invoked Federate Save Begun for this save",
                ));
            }
        }
        if !success {
            run.failure.get_or_insert(SaveFailureReason::FederateReportedFailureDuringSave);
        }
        Ok(())
    }

    /// Ends the save with Federation Saved (4.23) when nothing is left to wait for:
    ///
    /// * without a failure, when every joined federate was instructed and waits for the federation to
    ///   save. `capture` then writes the snapshot; its error turns the outcome into `RTI_UNABLE_TO_SAVE`;
    /// * with a failure, when every instructed federate that is still joined waits for the federation to
    ///   save (federates not yet instructed are left alone).
    pub(crate) fn try_finish(
        &mut self,
        roster: &Roster,
        capture: &mut dyn FnMut(&SaveRecord) -> Result<(), String>,
        out: &mut Events,
    ) {
        let Some(run) = &self.run else { return };
        if run.participants.values().any(|status| *status != SaveStatus::FederateWaitingForFederationToSave) {
            return;
        }
        let outcome = match run.failure {
            Some(reason) => Err(reason),
            None => {
                let initiated = !run.participants.is_empty()
                    && roster.handles().all(|handle| run.participants.contains_key(&handle));
                if !initiated {
                    return;
                }
                let record = SaveRecord { label: run.label.clone(), time: run.time };
                match capture(&record) {
                    Ok(()) => {
                        self.rti_error = None;
                        Ok(())
                    }
                    Err(error) => {
                        self.rti_error = Some(error);
                        Err(SaveFailureReason::RtiUnableToSave)
                    }
                }
            }
        };
        self.close(roster, outcome, out);
    }

    /// Would [`FederationSave::try_finish`] end the save now?
    pub(crate) fn finish_pending(&self, roster: &Roster) -> bool {
        let Some(run) = &self.run else { return false };
        let reported =
            run.participants.values().all(|status| *status == SaveStatus::FederateWaitingForFederationToSave);
        let initiated = !run.participants.is_empty()
            && roster.handles().all(|handle| run.participants.contains_key(&handle));
        reported && (run.failure.is_some() || initiated)
    }

    /// Abort Federation Save (4.24): every instructed federate is told that the save was aborted and
    /// nobody else is instructed. `SaveNotInProgress` when the caller itself was not instructed.
    pub(crate) fn abort(
        &mut self,
        roster: &Roster,
        federate: FederateHandle,
        out: &mut Events,
    ) -> RtiResult<()> {
        if !self.in_progress(federate) {
            return Err(RtiError::new(
                ExceptionKind::SaveNotInProgress,
                "the federate is not in the Federate Save in Progress state",
            ));
        }
        self.close(roster, Err(SaveFailureReason::SaveAborted), out);
        Ok(())
    }

    /// Ends the run: Federation Saved or Federation Not Saved at every instructed federate, and a failure
    /// also at the requester when it is joined and was not instructed.
    fn close(&mut self, roster: &Roster, outcome: Result<(), SaveFailureReason>, out: &mut Events) {
        let Some(run) = self.run.take() else { return };
        let mut recipients: BTreeSet<FederateHandle> = run.participants.keys().copied().collect();
        match outcome {
            Ok(()) => {
                emit_all(out, recipients, &CoordinationCallback::FederationSaved);
                self.last = Some(SaveRecord { label: run.label, time: run.time });
            }
            Err(reason) => {
                if roster.is_joined(run.requester) {
                    recipients.insert(run.requester);
                }
                emit_all(out, recipients, &CoordinationCallback::FederationNotSaved { reason });
            }
        }
    }

    /// A federate resigned or was lost. When it had been instructed, the save cannot succeed any more
    /// (4.23). The caller follows up with [`FederationSave::evaluate`] and [`FederationSave::try_finish`].
    pub(crate) fn federate_left(&mut self, federate: FederateHandle, departure: Departure) {
        let Some(run) = &mut self.run else { return };
        if run.participants.remove(&federate).is_some() {
            run.failure.get_or_insert(match departure {
                Departure::Resigned => SaveFailureReason::FederateResignedDuringSave,
                Departure::Lost => SaveFailureReason::RtiDetectedFailureDuringSave,
            });
        }
    }

    /// Forgets the requested save. Used when a federation restore begins and when the last federate
    /// resigned; never while a federate is instructed.
    pub(crate) fn cancel(&mut self) {
        self.run = None;
    }

    /// Is the federate in the Federate Save in Progress state: instructed to save and not yet told how
    /// the federation save ended?
    pub(crate) fn in_progress(&self, federate: FederateHandle) -> bool {
        self.run.as_ref().is_some_and(|run| run.participants.contains_key(&federate))
    }

    /// Is any federate in the Federate Save in Progress state?
    pub(crate) fn any_in_progress(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.participants.is_empty())
    }

    /// Is there a save with federates that still have to be instructed?
    pub(crate) fn initiation_pending(&self, roster: &Roster) -> bool {
        self.run.as_ref().is_some_and(|run| {
            run.failure.is_none() && roster.handles().any(|handle| !run.participants.contains_key(&handle))
        })
    }

    /// Save status of every joined federate in ascending handle order (4.26).
    pub(crate) fn status(&self, roster: &Roster) -> Vec<(FederateHandle, SaveStatus)> {
        roster.handles().map(|handle| (handle, self.status_of(handle))).collect()
    }

    /// Save status of one federate.
    pub(crate) fn status_of(&self, federate: FederateHandle) -> SaveStatus {
        self.run
            .as_ref()
            .and_then(|run| run.participants.get(&federate).copied())
            .unwrap_or(SaveStatus::NoSaveInProgress)
    }

    /// The requested save that has not ended (MOM `HLAnextSaveName`, `HLAnextSaveTime`).
    pub(crate) fn requested(&self) -> Option<SaveRecord> {
        self.run.as_ref().map(|run| SaveRecord { label: run.label.clone(), time: run.time })
    }

    /// The last successful save (MOM `HLAlastSaveName`, `HLAlastSaveTime`).
    pub(crate) fn last(&self) -> Option<&SaveRecord> {
        self.last.as_ref()
    }

    /// Why the last attempt of the RTI to write a snapshot failed; `None` when it succeeded.
    pub(crate) fn rti_error(&self) -> Option<&str> {
        self.rti_error.as_deref()
    }

    /// The requested or running save as the administration inspection shows it; `None` when no save
    /// is requested.
    pub(crate) fn progress(&self) -> Option<SaveProgress<'_>> {
        self.run.as_ref().map(|run| SaveProgress {
            label: &run.label,
            time: run.time,
            instructed: run.participants.len(),
            failure: run.failure,
        })
    }
}

/// The requested or running federation save, read for the administration inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SaveProgress<'a> {
    /// Federation save label.
    pub(crate) label: &'a str,
    /// Timestamp of the request; `None` for a save without timestamp.
    pub(crate) time: Option<LogicalTime>,
    /// Number of federates that received Initiate Federate Save and were not yet told how the save
    /// ended; zero while the save is only requested.
    pub(crate) instructed: usize,
    /// The first reason for which the save cannot succeed any more.
    pub(crate) failure: Option<SaveFailureReason>,
}

/// The timestamp rules of Request Federation Save (4.19.3 d), checked in order of decreasing
/// precedence of their exceptions.
fn check_save_time<V: TimeView + ?Sized>(
    federate: FederateHandle,
    time: RtiResult<LogicalTime>,
    view: &V,
) -> RtiResult<LogicalTime> {
    let facts = view.time_facts(federate);
    if !facts.regulating && facts.galt.is_none() {
        return Err(RtiError::new(
            ExceptionKind::FederateUnableToUseTime,
            "a save timestamp needs a time-regulating federate or a federate with a defined GALT",
        ));
    }
    let time = time.map_err(|error| RtiError::new(ExceptionKind::InvalidLogicalTime, error.message))?;
    if time.kind() != view.time_kind() {
        return Err(RtiError::new(
            ExceptionKind::InvalidLogicalTime,
            format!(
                "the timestamp is a {} but the federation execution uses {}",
                time.kind(),
                view.time_kind()
            ),
        ));
    }
    let sendable = facts.regulating && view.is_valid_tso_timestamp(federate, time);
    let beyond_galt = facts.galt.is_some_and(|galt| time > galt);
    if !(sendable || beyond_galt) || view.latest_constrained_time().is_some_and(|latest| time <= latest) {
        return Err(RtiError::new(
            ExceptionKind::LogicalTimeAlreadyPassed,
            format!("the federation cannot be saved at {time} any more"),
        ));
    }
    Ok(time)
}

/// May a time-constrained federate be instructed to save now (4.19, 4.20)?
fn constrained_is_eligible<V: TimeView + ?Sized>(
    federate: FederateHandle,
    facts: &TimeFacts,
    save_time: Option<LogicalTime>,
    view: &V,
) -> bool {
    let Some(advance) = facts.advance else { return false };
    let Some(save_time) = save_time else { return true };
    let reaches =
        if advance.strict { advance.grant_time >= save_time } else { advance.grant_time > save_time };
    reaches && view.has_received_tso_through(federate, save_time)
}
