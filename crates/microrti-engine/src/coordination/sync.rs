//! Synchronization points (4.14 to 4.18, 4.1.3): any number of labels, each with its synchronization set.
//!
//! State charts: Figure 7 (the RTI's view of one label), Figure 8 (one federate of the set) and Figure 9
//! (the federate's own view). The state Validating Synch Point of Figure 7 and the state Attempting to
//! Register Synch Point of Figure 9 last only for the duration of
//! [`SyncPoints::register`]: the registration is validated and confirmed in the same step.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::SynchronizationPointFailureReason;
use serde::{Deserialize, Serialize};

use super::events::{CoordinationCallback, Events, emit};
use super::roster::Roster;
use crate::handles::FederateHandle;

/// Where a federate stands with respect to one synchronization point label: the states of Figure 9, with
/// the names and values of the MOM data type `HLAsyncPointStatus` (clause 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum SyncPointStatus {
    /// The label is not registered, or the federate is not in its synchronization set.
    NoActivity,
    /// The federate has asked to register the label and has not been answered. Never observable here:
    /// the confirmation is queued before Register Federation Synchronization Point returns.
    AttemptingToRegisterSyncPoint,
    /// The point was announced to the federate, which has not reported that it achieved it.
    MovingToSyncPoint,
    /// The federate achieved the point and waits for Federation Synchronized.
    WaitingForRestOfFederation,
}

impl SyncPointStatus {
    /// Value of the MOM enumerator.
    pub(crate) const fn mom_value(self) -> i32 {
        match self {
            Self::NoActivity => 0,
            Self::AttemptingToRegisterSyncPoint => 1,
            Self::MovingToSyncPoint => 2,
            Self::WaitingForRestOfFederation => 3,
        }
    }
}

/// A member of a synchronization set (Figure 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum SyncMember {
    /// Waiting for Federate to Synchronize: announced, not yet achieved.
    Moving,
    /// End state: Synchronization Point Achieved was invoked with this success indicator.
    Achieved {
        /// The synchronization-success indicator (4.17).
        successfully: bool,
    },
}

/// One registered synchronization point (the Synchronizing state of Figure 7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SyncPoint {
    /// User-supplied tag of the registration, announced with the label.
    tag: Bytes,
    /// The federate that registered the label.
    registrant: FederateHandle,
    /// Registered without a set of federates: federates that join while the point is pending are
    /// announced the point and enter the synchronization set (4.16).
    federation_wide: bool,
    /// The synchronization set.
    members: BTreeMap<FederateHandle, SyncMember>,
}

/// All registered synchronization points of a federation execution, by label.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SyncPoints {
    points: BTreeMap<String, SyncPoint>,
}

impl SyncPoints {
    /// Register Federation Synchronization Point (4.14) with its confirmation (4.15) and, when the
    /// registration succeeds, the announcements (4.16).
    ///
    /// `set` is the optional set of federate designators; an empty set is the same as none. The only
    /// exception is `InvalidFederateHandle`, for a designator that never belonged to a federate of this
    /// federation execution. A label already in use and a set member that is no longer joined are
    /// reported through the confirmation and leave no other trace.
    pub(crate) fn register(
        &mut self,
        roster: &Roster,
        federate: FederateHandle,
        label: &str,
        tag: Bytes,
        set: Option<&BTreeSet<FederateHandle>>,
        out: &mut Events,
    ) -> RtiResult<()> {
        let set = set.filter(|set| !set.is_empty());
        if let Some(unknown) = set.and_then(|set| set.iter().find(|handle| !roster.is_known(**handle))) {
            return Err(RtiError::new(
                ExceptionKind::InvalidFederateHandle,
                format!("federate handle {unknown} in the synchronization set never designated a federate"),
            ));
        }

        let failure = if self.points.contains_key(label) {
            Some(SynchronizationPointFailureReason::SynchronizationPointLabelNotUnique)
        } else if set.is_some_and(|set| set.iter().any(|handle| !roster.is_joined(*handle))) {
            Some(SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined)
        } else {
            None
        };
        if let Some(reason) = failure {
            let label = label.to_owned();
            emit(
                out,
                federate,
                CoordinationCallback::SynchronizationPointRegistrationFailed { label, reason },
            );
            return Ok(());
        }

        let members: BTreeMap<FederateHandle, SyncMember> = match set {
            Some(set) => set.iter().map(|handle| (*handle, SyncMember::Moving)).collect(),
            None => roster.handles().map(|handle| (handle, SyncMember::Moving)).collect(),
        };
        emit(
            out,
            federate,
            CoordinationCallback::SynchronizationPointRegistrationSucceeded { label: label.to_owned() },
        );
        for member in members.keys() {
            let announce = CoordinationCallback::AnnounceSynchronizationPoint {
                label: label.to_owned(),
                tag: tag.clone(),
            };
            emit(out, *member, announce);
        }
        let point = SyncPoint { tag, registrant: federate, federation_wide: set.is_none(), members };
        self.points.insert(label.to_owned(), point);
        Ok(())
    }

    /// Synchronization Point Achieved (4.17), followed by Federation Synchronized (4.18) when it was the
    /// last member of the synchronization set.
    ///
    /// `SynchronizationPointLabelNotAnnounced` when the label is not registered, was not announced to
    /// the federate, or was already achieved by it (Figure 9 has no second transition).
    pub(crate) fn achieved(
        &mut self,
        federate: FederateHandle,
        label: &str,
        successfully: bool,
        out: &mut Events,
    ) -> RtiResult<()> {
        let not_announced = |why: &str| {
            RtiError::new(
                ExceptionKind::SynchronizationPointLabelNotAnnounced,
                format!("synchronization point '{label}' {why}"),
            )
        };
        let Some(point) = self.points.get_mut(label) else {
            return Err(not_announced("is not registered"));
        };
        match point.members.get_mut(&federate) {
            None => return Err(not_announced("was not announced to this federate")),
            Some(SyncMember::Achieved { .. }) => {
                return Err(not_announced("was already achieved by this federate"));
            }
            Some(member) => *member = SyncMember::Achieved { successfully },
        }
        self.conclude(label, out);
        Ok(())
    }

    /// A federate joined: it is announced every pending point that was registered without a set and
    /// enters the synchronization set of each (4.16), in label order.
    pub(crate) fn federate_joined(&mut self, federate: FederateHandle, out: &mut Events) {
        for (label, point) in &mut self.points {
            if point.federation_wide && point.members.insert(federate, SyncMember::Moving).is_none() {
                let announce = CoordinationCallback::AnnounceSynchronizationPoint {
                    label: label.clone(),
                    tag: point.tag.clone(),
                };
                emit(out, federate, announce);
            }
        }
    }

    /// A federate resigned or was lost: it leaves every synchronization set (4.16, Figure 8), which may
    /// complete the synchronization of the remaining members.
    pub(crate) fn federate_left(&mut self, federate: FederateHandle, out: &mut Events) {
        let affected: Vec<String> = self
            .points
            .iter_mut()
            .filter_map(|(label, point)| point.members.remove(&federate).map(|_| label.clone()))
            .collect();
        for label in affected {
            self.conclude(&label, out);
        }
    }

    /// The transition of Figure 7 back to Synch Point Not Registered: when no member of the set is still
    /// moving to the point, every member is told and the label is free again. A set that became empty
    /// through resignations ends the same way, with nobody to tell.
    fn conclude(&mut self, label: &str, out: &mut Events) {
        let pending = self
            .points
            .get(label)
            .is_none_or(|point| point.members.values().any(|member| *member == SyncMember::Moving));
        if pending {
            return;
        }
        let Some(point) = self.points.remove(label) else { return };
        let failed: BTreeSet<FederateHandle> = point
            .members
            .iter()
            .filter(|(_, member)| **member == SyncMember::Achieved { successfully: false })
            .map(|(handle, _)| *handle)
            .collect();
        for member in point.members.keys() {
            let synchronized = CoordinationCallback::FederationSynchronized {
                label: label.to_owned(),
                failed: failed.clone(),
            };
            emit(out, *member, synchronized);
        }
    }

    /// Labels of the registered points in ascending order (MOM `HLAreportSynchronizationPoints`).
    pub(crate) fn labels(&self) -> impl Iterator<Item = &str> + '_ {
        self.points.keys().map(String::as_str)
    }

    /// Number of registered points.
    pub(crate) fn len(&self) -> usize {
        self.points.len()
    }

    /// True when no point is registered.
    pub(crate) fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Is the label registered?
    pub(crate) fn is_registered(&self, label: &str) -> bool {
        self.points.contains_key(label)
    }

    /// The synchronization set of a label with the status of each member, in ascending handle order
    /// (MOM `HLAreportSynchronizationPointStatus`); `None` when the label is not registered.
    pub(crate) fn status(&self, label: &str) -> Option<Vec<(FederateHandle, SyncPointStatus)>> {
        let point = self.points.get(label)?;
        Some(point.members.iter().map(|(handle, member)| (*handle, member_status(*member))).collect())
    }

    /// Status of one federate for one label (Figure 9).
    pub(crate) fn federate_status(&self, federate: FederateHandle, label: &str) -> SyncPointStatus {
        self.points
            .get(label)
            .and_then(|point| point.members.get(&federate))
            .map_or(SyncPointStatus::NoActivity, |member| member_status(*member))
    }

    /// The tag a label was registered with.
    pub(crate) fn tag(&self, label: &str) -> Option<&Bytes> {
        self.points.get(label).map(|point| &point.tag)
    }

    /// The federate that registered a label.
    pub(crate) fn registrant(&self, label: &str) -> Option<FederateHandle> {
        self.points.get(label).map(|point| point.registrant)
    }

    /// Was the label registered without a set of federates, so that late joiners enter its set?
    pub(crate) fn is_federation_wide(&self, label: &str) -> Option<bool> {
        self.points.get(label).map(|point| point.federation_wide)
    }

    /// The synchronization set of a label in ascending handle order, each member with `None` while it
    /// moves to the point and with its synchronization-success indicator once it achieved it (4.17);
    /// `None` when the label is not registered.
    pub(crate) fn members(&self, label: &str) -> Option<Vec<(FederateHandle, Option<bool>)>> {
        let point = self.points.get(label)?;
        let achieved = |member: &SyncMember| match member {
            SyncMember::Moving => None,
            SyncMember::Achieved { successfully } => Some(*successfully),
        };
        Some(point.members.iter().map(|(handle, member)| (*handle, achieved(member))).collect())
    }
}

fn member_status(member: SyncMember) -> SyncPointStatus {
    match member {
        SyncMember::Moving => SyncPointStatus::MovingToSyncPoint,
        SyncMember::Achieved { .. } => SyncPointStatus::WaitingForRestOfFederation,
    }
}

#[cfg(test)]
mod tests {
    use super::super::events::CoordinationEvent;
    use super::*;

    const A: FederateHandle = FederateHandle(1);
    const B: FederateHandle = FederateHandle(2);
    const C: FederateHandle = FederateHandle(3);

    fn roster(handles: &[FederateHandle]) -> Roster {
        let mut roster = Roster::default();
        for handle in handles {
            roster.join(*handle, &format!("f{handle}"), "T");
        }
        roster
    }

    fn announce(federate: FederateHandle, label: &str, tag: &'static [u8]) -> CoordinationEvent {
        let callback = CoordinationCallback::AnnounceSynchronizationPoint {
            label: label.into(),
            tag: Bytes::from_static(tag),
        };
        CoordinationEvent { federate, callback }
    }

    fn synchronized(federate: FederateHandle, label: &str, failed: &[FederateHandle]) -> CoordinationEvent {
        let callback = CoordinationCallback::FederationSynchronized {
            label: label.into(),
            failed: failed.iter().copied().collect(),
        };
        CoordinationEvent { federate, callback }
    }

    #[test]
    fn status_values_are_the_mom_enumerators() {
        assert_eq!(SyncPointStatus::NoActivity.mom_value(), 0);
        assert_eq!(SyncPointStatus::AttemptingToRegisterSyncPoint.mom_value(), 1);
        assert_eq!(SyncPointStatus::MovingToSyncPoint.mom_value(), 2);
        assert_eq!(SyncPointStatus::WaitingForRestOfFederation.mom_value(), 3);
    }

    #[test]
    fn a_point_goes_through_the_states_of_the_charts() {
        let roster = roster(&[A, B]);
        let mut points = SyncPoints::default();
        let mut out = Events::new();
        assert!(points.is_empty());
        assert_eq!(points.federate_status(A, "L"), SyncPointStatus::NoActivity);
        assert_eq!(points.status("L"), None);

        points.register(&roster, B, "L", Bytes::from_static(b"t"), None, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(
            out[0],
            CoordinationEvent {
                federate: B,
                callback: CoordinationCallback::SynchronizationPointRegistrationSucceeded {
                    label: "L".into()
                }
            }
        );
        assert_eq!(out[1..], [announce(A, "L", b"t"), announce(B, "L", b"t")]);
        assert!(points.is_registered("L"));
        assert_eq!(points.len(), 1);
        assert_eq!(points.labels().collect::<Vec<_>>(), ["L"]);
        assert_eq!(points.registrant("L"), Some(B));
        assert_eq!(points.tag("L"), Some(&Bytes::from_static(b"t")));
        assert_eq!(points.is_federation_wide("L"), Some(true));
        assert_eq!(
            points.status("L"),
            Some(vec![(A, SyncPointStatus::MovingToSyncPoint), (B, SyncPointStatus::MovingToSyncPoint)])
        );

        out.clear();
        points.achieved(A, "L", true, &mut out).unwrap();
        assert!(out.is_empty());
        assert_eq!(points.federate_status(A, "L"), SyncPointStatus::WaitingForRestOfFederation);
        assert_eq!(points.federate_status(B, "L"), SyncPointStatus::MovingToSyncPoint);
        assert_eq!(points.federate_status(C, "L"), SyncPointStatus::NoActivity);

        points.achieved(B, "L", true, &mut out).unwrap();
        assert_eq!(out, [synchronized(A, "L", &[]), synchronized(B, "L", &[])]);
        assert!(!points.is_registered("L"));
        assert_eq!(points.federate_status(A, "L"), SyncPointStatus::NoActivity);
        assert_eq!(points.tag("L"), None);
        assert_eq!(points.registrant("L"), None);
        assert_eq!(points.is_federation_wide("L"), None);
    }

    #[test]
    fn achieved_needs_an_announced_and_not_yet_achieved_label() {
        let roster = roster(&[A, B, C]);
        let mut points = SyncPoints::default();
        let mut out = Events::new();
        let set = BTreeSet::from([A, B]);
        points.register(&roster, A, "L", Bytes::new(), Some(&set), &mut out).unwrap();
        out.clear();

        let kind = |result: RtiResult<()>| result.unwrap_err().kind;
        let expected = ExceptionKind::SynchronizationPointLabelNotAnnounced;
        assert_eq!(kind(points.achieved(A, "other", true, &mut out)), expected);
        assert_eq!(kind(points.achieved(C, "L", true, &mut out)), expected);
        points.achieved(A, "L", false, &mut out).unwrap();
        assert_eq!(kind(points.achieved(A, "L", true, &mut out)), expected);
        assert!(out.is_empty(), "a refused invocation queues nothing");
        assert_eq!(points.is_federation_wide("L"), Some(false));

        points.achieved(B, "L", true, &mut out).unwrap();
        assert_eq!(out, [synchronized(A, "L", &[A]), synchronized(B, "L", &[A])]);
    }

    #[test]
    fn joiners_enter_only_the_sets_of_points_registered_without_a_set() {
        let mut roster = roster(&[A, B]);
        let mut points = SyncPoints::default();
        let mut out = Events::new();
        points.register(&roster, A, "wide-2", Bytes::from_static(b"2"), None, &mut out).unwrap();
        points.register(&roster, A, "narrow", Bytes::new(), Some(&BTreeSet::from([A])), &mut out).unwrap();
        points.register(&roster, A, "wide-1", Bytes::from_static(b"1"), None, &mut out).unwrap();
        out.clear();

        roster.join(C, "late", "T");
        points.federate_joined(C, &mut out);
        assert_eq!(out, [announce(C, "wide-1", b"1"), announce(C, "wide-2", b"2")]);
        assert_eq!(points.federate_status(C, "narrow"), SyncPointStatus::NoActivity);
        assert_eq!(points.federate_status(C, "wide-1"), SyncPointStatus::MovingToSyncPoint);

        out.clear();
        points.federate_joined(C, &mut out);
        assert!(out.is_empty(), "a member is not announced the point twice");
    }

    #[test]
    fn a_leaving_member_can_complete_or_dissolve_a_point() {
        let roster = roster(&[A, B, C]);
        let mut points = SyncPoints::default();
        let mut out = Events::new();
        points.register(&roster, A, "L", Bytes::new(), None, &mut out).unwrap();
        points.register(&roster, A, "M", Bytes::new(), Some(&BTreeSet::from([C])), &mut out).unwrap();
        points.achieved(A, "L", false, &mut out).unwrap();
        points.achieved(B, "L", true, &mut out).unwrap();
        out.clear();

        points.federate_left(C, &mut out);
        assert_eq!(out, [synchronized(A, "L", &[A]), synchronized(B, "L", &[A])]);
        assert!(points.is_empty(), "the point whose only member left is gone without a callback");
    }
}
