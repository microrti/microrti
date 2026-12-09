//! Federation restore (4.27 to 4.35): the left half of Figure 4 as far as restoring is concerned.
//!
//! The states Restore Request Pending and Waiting for Restore to Begin of the requesting federate last
//! only for the duration of Request Federation Restore: the request is validated, confirmed and followed
//! by Federation Restore Begun in the same step. From then on every joined federate takes part in the
//! restore and goes through Prepared to Restore ([`FederationRestore::begin`]), Restoring
//! ([`FederationRestore::initiate`]) and Waiting for Federation to Restore
//! ([`FederationRestore::complete`]) until Federation Restored ends the restore for all of them.

use std::collections::BTreeMap;

use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::{RestoreFailureReason, RestoreStatus};
use serde::{Deserialize, Serialize};

use super::events::{CoordinationCallback, Events, FederateRestoreStatus, emit, emit_all};
use super::host::{Departure, RestoreAssignment};
use super::roster::Roster;
use super::snapshot::SavedFederate;
use crate::handles::FederateHandle;

/// A federate taking part in the restore, keyed by its post-restore handle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreParticipant {
    /// Its handle before the restore.
    pre_restore: FederateHandle,
    /// Name of the saved federate it takes over.
    name: String,
    /// Its restore status (never `NO_RESTORE_IN_PROGRESS`).
    status: RestoreStatus,
}

/// The running federation restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreRun {
    label: String,
    participants: BTreeMap<FederateHandle, RestoreParticipant>,
    /// The first reason for which the restore cannot succeed any more.
    failure: Option<RestoreFailureReason>,
}

/// Federation restore state of one federation execution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FederationRestore {
    run: Option<RestoreRun>,
}

/// Decides which joined federate restores the state of which saved federate, or `None` when the joined
/// federates do not match the saved ones in number and type (4.1.2, 4.27.3 e).
///
/// Within a federate type, a joined federate that has the name of a saved federate takes over that
/// federate (4.11 asks federates to keep their name for a restore); the others are paired in ascending
/// handle order. The plan is sorted by post-restore handle.
pub(crate) fn plan_assignments(roster: &Roster, census: &[SavedFederate]) -> Option<Vec<RestoreAssignment>> {
    if roster.len() != census.len() {
        return None;
    }
    type Group<'a> = (Vec<(FederateHandle, &'a str)>, Vec<&'a SavedFederate>);
    let mut by_type: BTreeMap<&str, Group<'_>> = BTreeMap::new();
    for (handle, member) in roster.iter() {
        by_type.entry(member.federate_type.as_str()).or_default().0.push((handle, member.name.as_str()));
    }
    for saved in census {
        by_type.entry(saved.federate_type.as_str()).or_default().1.push(saved);
    }

    let mut plan = Vec::with_capacity(census.len());
    for (federate_type, (mut joined, mut saved)) in by_type {
        if joined.len() != saved.len() {
            return None;
        }
        saved.sort_by_key(|federate| federate.handle);
        let mut assign = |pre_restore: FederateHandle, federate: &SavedFederate| {
            plan.push(RestoreAssignment {
                pre_restore,
                post_restore: federate.handle,
                name: federate.name.clone(),
                federate_type: federate_type.to_owned(),
            });
        };
        let mut unnamed = Vec::new();
        for federate in saved {
            match joined.iter().position(|(_, name)| *name == federate.name) {
                Some(index) => assign(joined.remove(index).0, federate),
                None => unnamed.push(federate),
            }
        }
        for ((pre_restore, _), federate) in joined.into_iter().zip(unnamed) {
            assign(pre_restore, federate);
        }
    }
    plan.sort_by_key(|assignment| assignment.post_restore);
    let distinct = plan.windows(2).all(|pair| pair[0].post_restore != pair[1].post_restore);
    distinct.then_some(plan)
}

impl FederationRestore {
    /// Federation Restore Begun (4.29) was issued: every federate of the plan is Prepared to Restore.
    pub(crate) fn begin(&mut self, label: &str, plan: &[RestoreAssignment]) {
        let participants = plan
            .iter()
            .map(|assignment| {
                let participant = RestoreParticipant {
                    pre_restore: assignment.pre_restore,
                    name: assignment.name.clone(),
                    status: RestoreStatus::FederatePreparedToRestore,
                };
                (assignment.post_restore, participant)
            })
            .collect();
        self.run = Some(RestoreRun { label: label.to_owned(), participants, failure: None });
    }

    /// Initiate Federate Restore (4.30) at every federate that is Prepared to Restore, which makes it
    /// Restoring. The callback tells the federate the save label, the name of the saved federate it
    /// takes over and its post-restore handle.
    pub(crate) fn initiate(&mut self, out: &mut Events) {
        let Some(run) = &mut self.run else { return };
        for (handle, participant) in &mut run.participants {
            if participant.status == RestoreStatus::FederatePreparedToRestore {
                participant.status = RestoreStatus::FederateRestoring;
                let initiate = CoordinationCallback::InitiateFederateRestore {
                    label: run.label.clone(),
                    federate_name: participant.name.clone(),
                    post_restore_handle: *handle,
                };
                emit(out, *handle, initiate);
            }
        }
    }

    /// Federate Restore Complete (4.31): Restoring becomes Waiting for Federation to Restore.
    /// `RestoreNotRequested` in every other state. The caller follows up with
    /// [`FederationRestore::try_finish`].
    pub(crate) fn complete(&mut self, federate: FederateHandle, success: bool) -> RtiResult<()> {
        let Some(run) = &mut self.run else {
            return Err(RtiError::new(
                ExceptionKind::RestoreNotRequested,
                "no federation restore is in progress",
            ));
        };
        match run.participants.get_mut(&federate) {
            Some(participant) if participant.status == RestoreStatus::FederateRestoring => {
                participant.status = RestoreStatus::FederateWaitingForFederationToRestore;
            }
            Some(participant)
                if participant.status == RestoreStatus::FederateWaitingForFederationToRestore =>
            {
                return Err(RtiError::new(
                    ExceptionKind::RestoreNotRequested,
                    "the federate has already reported the end of its restore",
                ));
            }
            _ => {
                return Err(RtiError::new(
                    ExceptionKind::RestoreNotRequested,
                    "the federate has not been instructed to restore",
                ));
            }
        }
        if !success {
            run.failure.get_or_insert(RestoreFailureReason::FederateReportedFailureDuringRestore);
        }
        Ok(())
    }

    /// Ends the restore with Federation Restored (4.32) when every federate that takes part and is still
    /// joined waits for the federation to restore.
    pub(crate) fn try_finish(&mut self, out: &mut Events) {
        let waiting = self.run.as_ref().is_some_and(|run| {
            run.participants
                .values()
                .all(|participant| participant.status == RestoreStatus::FederateWaitingForFederationToRestore)
        });
        if waiting {
            let outcome = self.run.as_ref().and_then(|run| run.failure);
            self.close(outcome, out);
        }
    }

    /// Abort Federation Restore (4.33): every federate taking part is told that the restore was aborted.
    /// `RestoreNotInProgress` when the caller takes no part in a restore.
    pub(crate) fn abort(&mut self, federate: FederateHandle, out: &mut Events) -> RtiResult<()> {
        if !self.in_progress(federate) {
            return Err(RtiError::new(
                ExceptionKind::RestoreNotInProgress,
                "the federate is not in the Federate Restore in Progress state",
            ));
        }
        self.close(Some(RestoreFailureReason::RestoreAborted), out);
        Ok(())
    }

    /// Ends the run with Federation Restored or Federation Not Restored at every federate taking part.
    fn close(&mut self, failure: Option<RestoreFailureReason>, out: &mut Events) {
        let Some(run) = self.run.take() else { return };
        let callback = match failure {
            None => CoordinationCallback::FederationRestored,
            Some(reason) => CoordinationCallback::FederationNotRestored { reason },
        };
        emit_all(out, run.participants.keys().copied(), &callback);
    }

    /// A federate resigned or was lost: when it took part in the restore, the restore cannot succeed any
    /// more (4.32). The caller follows up with [`FederationRestore::try_finish`].
    pub(crate) fn federate_left(&mut self, federate: FederateHandle, departure: Departure) {
        let Some(run) = &mut self.run else { return };
        if run.participants.remove(&federate).is_some() {
            run.failure.get_or_insert(match departure {
                Departure::Resigned => RestoreFailureReason::FederateResignedDuringRestore,
                Departure::Lost => RestoreFailureReason::RtiDetectedFailureDuringRestore,
            });
        }
    }

    /// Does the federate take part in a restore that has not ended (Federate Restore in Progress)?
    pub(crate) fn in_progress(&self, federate: FederateHandle) -> bool {
        self.run.as_ref().is_some_and(|run| run.participants.contains_key(&federate))
    }

    /// Is a federation restore under way?
    pub(crate) fn any_in_progress(&self) -> bool {
        self.run.is_some()
    }

    /// Label of the restore under way.
    pub(crate) fn label(&self) -> Option<&str> {
        self.run.as_ref().map(|run| run.label.as_str())
    }

    /// The first reason for which the restore under way cannot succeed any more.
    pub(crate) fn failure(&self) -> Option<RestoreFailureReason> {
        self.run.as_ref().and_then(|run| run.failure)
    }

    /// One restore status descriptor per joined federate, in ascending order of the current handle
    /// (4.35). A federate that takes no part in a restore has no post-restore handle.
    pub(crate) fn status(&self, roster: &Roster) -> Vec<FederateRestoreStatus> {
        roster
            .handles()
            .map(|handle| match self.run.as_ref().and_then(|run| run.participants.get(&handle)) {
                Some(participant) => FederateRestoreStatus {
                    pre_restore: participant.pre_restore,
                    post_restore: Some(handle),
                    status: participant.status,
                },
                None => FederateRestoreStatus {
                    pre_restore: handle,
                    post_restore: None,
                    status: RestoreStatus::NoRestoreInProgress,
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(value: u32) -> FederateHandle {
        FederateHandle(value)
    }

    fn roster(members: &[(u32, &str, &str)]) -> Roster {
        let mut roster = Roster::default();
        for (handle, name, federate_type) in members {
            roster.join(h(*handle), name, federate_type);
        }
        roster
    }

    fn saved(handle: u32, name: &str, federate_type: &str) -> SavedFederate {
        SavedFederate { handle: h(handle), name: name.into(), federate_type: federate_type.into() }
    }

    fn pairs(plan: &[RestoreAssignment]) -> Vec<(u32, u32, &str)> {
        plan.iter().map(|a| (a.pre_restore.0, a.post_restore.0, a.name.as_str())).collect()
    }

    #[test]
    fn plan_pairs_federates_of_the_same_type() {
        let roster = roster(&[(10, "x", "Tank"), (11, "y", "Plane"), (12, "z", "Tank")]);
        let census = [saved(3, "p", "Plane"), saved(2, "t2", "Tank"), saved(1, "t1", "Tank")];
        let plan = plan_assignments(&roster, &census).unwrap();
        assert_eq!(pairs(&plan), [(10, 1, "t1"), (12, 2, "t2"), (11, 3, "p")]);
        assert_eq!(plan[2].federate_type, "Plane");
    }

    #[test]
    fn plan_prefers_the_federate_with_the_saved_name() {
        let roster = roster(&[(10, "t2", "Tank"), (11, "other", "Tank"), (12, "t3", "Tank")]);
        let census = [saved(1, "t1", "Tank"), saved(2, "t2", "Tank"), saved(3, "t3", "Tank")];
        let plan = plan_assignments(&roster, &census).unwrap();
        assert_eq!(pairs(&plan), [(11, 1, "t1"), (10, 2, "t2"), (12, 3, "t3")]);
    }

    #[test]
    fn plan_does_not_match_a_name_across_types() {
        let roster = roster(&[(10, "same", "Plane"), (11, "b", "Tank")]);
        let census = [saved(1, "same", "Tank"), saved(2, "q", "Plane")];
        let plan = plan_assignments(&roster, &census).unwrap();
        assert_eq!(pairs(&plan), [(11, 1, "same"), (10, 2, "q")]);
    }

    #[test]
    fn plan_needs_the_same_number_of_federates_of_each_type() {
        let two_tanks = roster(&[(10, "a", "Tank"), (11, "b", "Tank")]);
        assert_eq!(plan_assignments(&two_tanks, &[saved(1, "a", "Tank")]), None, "one federate too many");
        assert_eq!(
            plan_assignments(
                &two_tanks,
                &[saved(1, "a", "Tank"), saved(2, "b", "Tank"), saved(3, "c", "Tank")]
            ),
            None,
            "one federate missing"
        );
        assert_eq!(
            plan_assignments(&two_tanks, &[saved(1, "a", "Tank"), saved(2, "b", "Plane")]),
            None,
            "same number, other types"
        );
        assert_eq!(
            plan_assignments(&two_tanks, &[saved(1, "a", "Tank"), saved(1, "b", "Tank")]),
            None,
            "a census with a duplicated handle is not usable"
        );
        assert_eq!(plan_assignments(&Roster::default(), &[]), Some(Vec::new()));
    }

    #[test]
    fn participants_go_through_the_restore_states() {
        let before = roster(&[(10, "x", "T"), (11, "y", "T")]);
        let census = [saved(1, "a", "T"), saved(2, "b", "T")];
        let plan = plan_assignments(&before, &census).unwrap();
        let after = roster(&[(1, "a", "T"), (2, "b", "T")]);
        let mut restore = FederationRestore::default();
        let mut out = Events::new();
        let statuses = |restore: &FederationRestore| -> Vec<(u32, Option<u32>, RestoreStatus)> {
            let all = restore.status(&after);
            all.iter().map(|s| (s.pre_restore.0, s.post_restore.map(|p| p.0), s.status)).collect()
        };

        assert!(!restore.any_in_progress());
        assert_eq!(restore.label(), None);
        assert_eq!(
            statuses(&restore),
            [(1, None, RestoreStatus::NoRestoreInProgress), (2, None, RestoreStatus::NoRestoreInProgress)]
        );
        restore.initiate(&mut out);
        restore.try_finish(&mut out);
        assert!(out.is_empty(), "nothing happens without a restore");

        restore.begin("L", &plan);
        assert!(restore.any_in_progress() && restore.in_progress(h(1)) && restore.in_progress(h(2)));
        assert!(!restore.in_progress(h(10)), "the pre-restore handle no longer designates the federate");
        assert_eq!(restore.label(), Some("L"));
        assert_eq!(
            statuses(&restore),
            [
                (10, Some(1), RestoreStatus::FederatePreparedToRestore),
                (11, Some(2), RestoreStatus::FederatePreparedToRestore)
            ]
        );
        assert_eq!(
            restore.complete(h(1), true).unwrap_err().kind,
            ExceptionKind::RestoreNotRequested,
            "a federate that is only prepared was not yet instructed to restore"
        );

        restore.initiate(&mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].federate, h(1));
        assert_eq!(
            out[0].callback,
            CoordinationCallback::InitiateFederateRestore {
                label: "L".into(),
                federate_name: "a".into(),
                post_restore_handle: h(1)
            }
        );
        assert_eq!(out[1].federate, h(2));
        out.clear();
        restore.initiate(&mut out);
        assert!(out.is_empty(), "a federate is instructed once");

        restore.complete(h(2), true).unwrap();
        restore.try_finish(&mut out);
        assert!(out.is_empty());
        assert_eq!(
            statuses(&restore),
            [
                (10, Some(1), RestoreStatus::FederateRestoring),
                (11, Some(2), RestoreStatus::FederateWaitingForFederationToRestore)
            ]
        );
        restore.complete(h(1), true).unwrap();
        restore.try_finish(&mut out);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|event| event.callback == CoordinationCallback::FederationRestored));
        assert!(!restore.any_in_progress());
    }
}
