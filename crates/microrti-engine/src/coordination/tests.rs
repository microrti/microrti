//! Tests of [`Coordination`] through its crate-internal API, against a scripted federation.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult, TimeKind};
use microrti_proto::{
    RestoreFailureReason, RestoreStatus, SaveFailureReason, SaveStatus, SynchronizationPointFailureReason,
};

use super::CoordinationCallback as Cb;
use super::*;

// ---------------------------------------------------------------------------------------------------
// the scripted environment

/// A federation whose time management facts and state are set by the test.
struct TestFederation {
    name: String,
    fdd: Vec<u8>,
    time_kind: TimeKind,
    facts: BTreeMap<FederateHandle, TimeFacts>,
    latest_constrained_time: Option<LogicalTime>,
    /// The time position of a federate, for the ones a test gives one.
    past: BTreeMap<FederateHandle, LogicalTime>,
    /// Smallest timestamp a regulating federate may put on a timestamp-order message.
    tso_floor: BTreeMap<FederateHandle, LogicalTime>,
    /// Time up to which a federate has received all its timestamp-order messages.
    received_through: BTreeMap<FederateHandle, LogicalTime>,
    /// Stands for the state of the federation execution.
    state: Vec<u8>,
    fail_capture: bool,
    fail_replace: bool,
    captures: usize,
    replacements: Vec<Vec<RestoreAssignment>>,
}

impl Default for TestFederation {
    fn default() -> Self {
        Self {
            name: "Fed".into(),
            fdd: vec![0xFD],
            time_kind: TimeKind::Float64,
            facts: BTreeMap::new(),
            latest_constrained_time: None,
            past: BTreeMap::new(),
            tso_floor: BTreeMap::new(),
            received_through: BTreeMap::new(),
            state: b"initial".to_vec(),
            fail_capture: false,
            fail_replace: false,
            captures: 0,
            replacements: Vec::new(),
        }
    }
}

impl TimeView for TestFederation {
    fn time_kind(&self) -> TimeKind {
        self.time_kind
    }

    fn time_facts(&self, federate: FederateHandle) -> TimeFacts {
        self.facts.get(&federate).copied().unwrap_or_default()
    }

    fn latest_constrained_time(&self) -> Option<LogicalTime> {
        self.latest_constrained_time
    }

    fn is_past(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.past.get(&federate).is_some_and(|position| *position > time)
    }

    fn is_valid_tso_timestamp(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.tso_floor.get(&federate).is_some_and(|floor| time >= *floor)
    }

    fn has_received_tso_through(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.received_through.get(&federate).is_some_and(|through| *through >= time)
    }
}

impl FederationPort for TestFederation {
    fn federation_name(&self) -> String {
        self.name.clone()
    }

    fn fdd_fingerprint(&self) -> Vec<u8> {
        self.fdd.clone()
    }

    fn capture_state(&mut self) -> Result<Vec<u8>, String> {
        if self.fail_capture {
            return Err("cannot serialize".into());
        }
        self.captures += 1;
        Ok(self.state.clone())
    }

    fn replace_state(&mut self, state: &[u8], assignments: &[RestoreAssignment]) -> Result<(), String> {
        if self.fail_replace {
            return Err("cannot deserialize".into());
        }
        self.state = state.to_vec();
        self.replacements.push(assignments.to_vec());
        Ok(())
    }
}

/// A store that can be told to fail.
#[derive(Default)]
struct TestStore {
    inner: MemorySnapshotStore,
    fail_store: bool,
    fail_load: bool,
}

impl SnapshotStore for TestStore {
    fn store(&mut self, federation: &str, label: &str, bytes: &[u8]) -> Result<(), SnapshotError> {
        if self.fail_store {
            return Err(SnapshotError::Storage("disk full".into()));
        }
        self.inner.store(federation, label, bytes)
    }

    fn load(&self, federation: &str, label: &str) -> Result<Option<Vec<u8>>, SnapshotError> {
        if self.fail_load {
            return Err(SnapshotError::Storage("unreadable".into()));
        }
        self.inner.load(federation, label)
    }

    fn exists(&self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        self.inner.exists(federation, label)
    }

    fn delete(&mut self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        self.inner.delete(federation, label)
    }
}

type Ev = (u32, Cb);

const TAG: &[u8] = b"tag";

fn h(value: u32) -> FederateHandle {
    FederateHandle(value)
}

fn t(value: f64) -> LogicalTime {
    LogicalTime::Float64(value)
}

fn kind(result: RtiResult<()>) -> ExceptionKind {
    result.expect_err("the service must raise an exception").kind
}

fn to_all(federates: &[u32], callback: Cb) -> Vec<Ev> {
    federates.iter().map(|federate| (*federate, callback.clone())).collect()
}

fn succeeded(label: &str) -> Cb {
    Cb::SynchronizationPointRegistrationSucceeded { label: label.into() }
}

fn failed(label: &str, reason: SynchronizationPointFailureReason) -> Cb {
    Cb::SynchronizationPointRegistrationFailed { label: label.into(), reason }
}

fn announce(label: &str) -> Cb {
    Cb::AnnounceSynchronizationPoint { label: label.into(), tag: Bytes::from_static(TAG) }
}

fn synchronized(label: &str, failed: &[u32]) -> Cb {
    Cb::FederationSynchronized { label: label.into(), failed: failed.iter().map(|f| h(*f)).collect() }
}

fn initiate(label: &str) -> Cb {
    Cb::InitiateFederateSave { label: label.into(), time: None }
}

fn initiate_at(label: &str, time: f64) -> Cb {
    Cb::InitiateFederateSave { label: label.into(), time: Some(t(time)) }
}

fn not_saved(reason: SaveFailureReason) -> Cb {
    Cb::FederationNotSaved { reason }
}

fn save_status(statuses: &[(u32, SaveStatus)]) -> Cb {
    Cb::FederationSaveStatusResponse { statuses: statuses.iter().map(|(f, s)| (h(*f), *s)).collect() }
}

fn restore_succeeded(label: &str) -> Cb {
    Cb::RequestFederationRestoreSucceeded { label: label.into() }
}

fn restore_failed(label: &str) -> Cb {
    Cb::RequestFederationRestoreFailed { label: label.into() }
}

fn initiate_restore(label: &str, name: &str, post: u32) -> Cb {
    Cb::InitiateFederateRestore {
        label: label.into(),
        federate_name: name.into(),
        post_restore_handle: h(post),
    }
}

fn not_restored(reason: RestoreFailureReason) -> Cb {
    Cb::FederationNotRestored { reason }
}

fn restore_status(statuses: &[(u32, Option<u32>, RestoreStatus)]) -> Cb {
    let statuses = statuses
        .iter()
        .map(|(pre, post, status)| FederateRestoreStatus {
            pre_restore: h(*pre),
            post_restore: post.map(h),
            status: *status,
        })
        .collect();
    Cb::FederationRestoreStatusResponse { statuses }
}

const INSTRUCTED: SaveStatus = SaveStatus::FederateInstructedToSave;
const SAVING: SaveStatus = SaveStatus::FederateSaving;
const WAITING_TO_SAVE: SaveStatus = SaveStatus::FederateWaitingForFederationToSave;
const NOT_SAVING: SaveStatus = SaveStatus::NoSaveInProgress;
const RESTORING: RestoreStatus = RestoreStatus::FederateRestoring;
const WAITING_TO_RESTORE: RestoreStatus = RestoreStatus::FederateWaitingForFederationToRestore;
const NOT_RESTORING: RestoreStatus = RestoreStatus::NoRestoreInProgress;

/// A coordination state with its environment.
#[derive(Default)]
struct Fixture {
    coord: Coordination,
    fed: TestFederation,
    store: TestStore,
}

impl Fixture {
    /// Federates 1 to `count` are joined with the names `f1`... and the type `T`. None of them uses
    /// time management.
    fn with(count: u32) -> Self {
        let mut fixture = Self::default();
        for handle in 1..=count {
            fixture.join(handle, &format!("f{handle}"), "T");
        }
        fixture.no_events();
        fixture
    }

    fn join(&mut self, handle: u32, name: &str, federate_type: &str) {
        self.coord.federate_joined(h(handle), name, federate_type, &self.fed);
    }

    fn leave(&mut self, handle: u32, departure: Departure) {
        self.coord.federate_left(h(handle), departure, &self.fed);
        self.settle();
    }

    /// What the federation does when a service is complete.
    fn settle(&mut self) {
        let mut host = Host { federation: &mut self.fed, snapshots: &mut self.store };
        self.coord.settle(&mut host);
        assert!(!self.coord.needs_settling(), "settling leaves nothing to settle");
    }

    fn events(&mut self) -> Vec<Ev> {
        self.coord.take_events().into_iter().map(|event| (event.federate.0, event.callback)).collect()
    }

    #[track_caller]
    fn no_events(&mut self) {
        assert_eq!(self.events(), Vec::<Ev>::new());
        assert!(!self.coord.has_events());
    }

    fn register(&mut self, federate: u32, label: &str, set: Option<&[u32]>) -> RtiResult<()> {
        let set: Option<BTreeSet<FederateHandle>> = set.map(|set| set.iter().map(|f| h(*f)).collect());
        self.coord.register_synchronization_point(h(federate), label, Bytes::from_static(TAG), set.as_ref())
    }

    fn achieved(&mut self, federate: u32, label: &str, successfully: bool) -> RtiResult<()> {
        self.coord.synchronization_point_achieved(h(federate), label, successfully)
    }

    fn request_save(&mut self, federate: u32, label: &str) -> RtiResult<()> {
        self.coord.request_federation_save(h(federate), label, None, &self.fed)
    }

    fn request_save_at(&mut self, federate: u32, label: &str, time: LogicalTime) -> RtiResult<()> {
        self.coord.request_federation_save(h(federate), label, Some(Ok(time)), &self.fed)
    }

    fn time_changed(&mut self) {
        self.coord.time_state_changed(&self.fed);
    }

    fn begun(&mut self, federate: u32) -> RtiResult<()> {
        self.coord.federate_save_begun(h(federate))
    }

    fn complete(&mut self, federate: u32, success: bool) -> RtiResult<()> {
        self.coord.federate_save_complete(h(federate), success)?;
        self.settle();
        Ok(())
    }

    fn abort_save(&mut self, federate: u32) -> RtiResult<()> {
        self.coord.abort_federation_save(h(federate))
    }

    fn query_save(&mut self, federate: u32) -> RtiResult<()> {
        self.coord.query_federation_save_status(h(federate))
    }

    fn request_restore(&mut self, federate: u32, label: &str) -> RtiResult<()> {
        let mut host = Host { federation: &mut self.fed, snapshots: &mut self.store };
        self.coord.request_federation_restore(h(federate), label, &mut host)
    }

    fn restore_complete(&mut self, federate: u32, success: bool) -> RtiResult<()> {
        self.coord.federate_restore_complete(h(federate), success)
    }

    fn abort_restore(&mut self, federate: u32) -> RtiResult<()> {
        self.coord.abort_federation_restore(h(federate))
    }

    fn query_restore(&mut self, federate: u32) -> RtiResult<()> {
        self.coord.query_federation_restore_status(h(federate))
    }

    /// Every joined federate saves successfully under `label`; none may be time-constrained.
    #[track_caller]
    fn save_all(&mut self, label: &str) {
        let federates: Vec<u32> = self.coord.roster().handles().map(|handle| handle.0).collect();
        self.request_save(federates[0], label).unwrap();
        for federate in &federates {
            self.begun(*federate).unwrap();
            self.complete(*federate, true).unwrap();
        }
        let events = self.events();
        assert_eq!(events[federates.len()..], to_all(&federates, Cb::FederationSaved));
    }

    /// A restore of `label` requested by `federate` has begun and its first callbacks are drained.
    #[track_caller]
    fn begin_restore(&mut self, federate: u32, label: &str) {
        self.request_restore(federate, label).unwrap();
        let events = self.events();
        assert!(events.contains(&(federate, restore_succeeded(label))), "{events:?}");
    }

    #[track_caller]
    fn snapshot(&self, label: &str) -> Snapshot {
        let bytes = self.store.inner.load("Fed", label).unwrap().expect("a stored snapshot");
        Snapshot::decode(&bytes).unwrap()
    }

    fn facts(&mut self, federate: u32) -> &mut TimeFacts {
        self.fed.facts.entry(h(federate)).or_default()
    }

    fn constrained(&mut self, federate: u32) {
        self.facts(federate).constrained = true;
    }

    /// The federate is time-regulating and may send timestamps from `floor` on.
    fn regulating(&mut self, federate: u32, floor: f64) {
        self.facts(federate).regulating = true;
        self.fed.tso_floor.insert(h(federate), t(floor));
    }

    /// The federate is in the Time Advancing state and its next grant is at `grant_time`.
    fn advancing(&mut self, federate: u32, strict: bool, grant_time: f64) {
        self.facts(federate).advance = Some(PendingAdvance { strict, grant_time: t(grant_time) });
    }

    /// The federate has received its timestamp-order messages up to `time`.
    fn received(&mut self, federate: u32, time: f64) {
        self.fed.received_through.insert(h(federate), t(time));
    }

    fn sync_status(&self, label: &str) -> Option<Vec<(u32, SyncPointStatus)>> {
        let status = self.coord.sync_points().status(label)?;
        Some(status.into_iter().map(|(federate, status)| (federate.0, status)).collect())
    }
}

const MOVING: SyncPointStatus = SyncPointStatus::MovingToSyncPoint;
const ACHIEVED: SyncPointStatus = SyncPointStatus::WaitingForRestOfFederation;

// ---------------------------------------------------------------------------------------------------
// synchronization points (4.14 to 4.18)

#[test]
fn register_without_set_announces_to_every_joined_federate() {
    let mut fx = Fixture::with(3);
    fx.register(2, "L", None).unwrap();
    assert_eq!(
        fx.events(),
        [(2, succeeded("L")), (1, announce("L")), (2, announce("L")), (3, announce("L"))]
    );
    assert_eq!(fx.sync_status("L"), Some(vec![(1, MOVING), (2, MOVING), (3, MOVING)]));
    assert_eq!(fx.coord.sync_points().labels().collect::<Vec<_>>(), ["L"]);
    assert_eq!(fx.coord.sync_points().registrant("L"), Some(h(2)));
}

#[test]
fn register_with_set_announces_to_the_set_only() {
    let mut fx = Fixture::with(3);
    fx.register(1, "L", Some(&[3, 2])).unwrap();
    assert_eq!(fx.events(), [(1, succeeded("L")), (2, announce("L")), (3, announce("L"))]);
    assert_eq!(fx.sync_status("L"), Some(vec![(2, MOVING), (3, MOVING)]));
    assert_eq!(fx.coord.sync_points().federate_status(h(1), "L"), SyncPointStatus::NoActivity);
    assert_eq!(
        kind(fx.achieved(1, "L", true)),
        ExceptionKind::SynchronizationPointLabelNotAnnounced,
        "the registering federate is outside its own set"
    );
}

#[test]
fn an_empty_set_is_the_whole_federation() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", Some(&[])).unwrap();
    assert_eq!(fx.events(), [(1, succeeded("L")), (1, announce("L")), (2, announce("L"))]);
    assert_eq!(fx.coord.sync_points().is_federation_wide("L"), Some(true));
    fx.join(3, "late", "T");
    assert_eq!(fx.events(), [(3, announce("L"))]);
}

#[test]
fn a_label_in_use_fails_the_registration_and_nothing_else() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.events();

    fx.register(2, "L", Some(&[2])).unwrap();
    let not_unique = SynchronizationPointFailureReason::SynchronizationPointLabelNotUnique;
    assert_eq!(fx.events(), [(2, failed("L", not_unique))]);
    assert_eq!(fx.coord.sync_points().registrant("L"), Some(h(1)));
    assert_eq!(fx.coord.sync_points().is_federation_wide("L"), Some(true));
    assert_eq!(fx.sync_status("L"), Some(vec![(1, MOVING), (2, MOVING)]));
}

#[test]
fn a_resigned_set_member_fails_the_registration() {
    let mut fx = Fixture::with(3);
    fx.leave(3, Departure::Resigned);
    fx.no_events();

    fx.register(1, "L", Some(&[2, 3])).unwrap();
    let not_joined = SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined;
    assert_eq!(fx.events(), [(1, failed("L", not_joined))]);
    assert!(!fx.coord.sync_points().is_registered("L"));

    fx.register(1, "L", Some(&[2])).unwrap();
    assert_eq!(fx.events(), [(1, succeeded("L")), (2, announce("L"))], "the label stayed free");

    fx.register(2, "L", Some(&[3])).unwrap();
    let not_unique = SynchronizationPointFailureReason::SynchronizationPointLabelNotUnique;
    assert_eq!(fx.events(), [(2, failed("L", not_unique))], "the label is examined first");
}

#[test]
fn a_designator_that_never_was_a_federate_is_an_exception() {
    let mut fx = Fixture::with(2);
    assert_eq!(kind(fx.register(1, "L", Some(&[2, 9]))), ExceptionKind::InvalidFederateHandle);
    fx.no_events();
    assert!(fx.coord.sync_points().is_empty());
}

#[test]
fn synchronization_services_need_a_joined_federate() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.events();
    assert_eq!(kind(fx.register(9, "M", None)), ExceptionKind::FederateNotExecutionMember);
    assert_eq!(kind(fx.achieved(9, "L", true)), ExceptionKind::FederateNotExecutionMember);
    fx.leave(2, Departure::Resigned);
    assert_eq!(kind(fx.achieved(2, "L", true)), ExceptionKind::FederateNotExecutionMember);
    fx.no_events();
}

#[test]
fn synchronization_services_are_refused_during_a_save() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.request_save(1, "S").unwrap();
    fx.events();

    assert_eq!(kind(fx.register(1, "M", None)), ExceptionKind::SaveInProgress);
    assert_eq!(
        kind(fx.register(1, "M", Some(&[9]))),
        ExceptionKind::SaveInProgress,
        "precedence over the set"
    );
    assert_eq!(kind(fx.achieved(2, "L", true)), ExceptionKind::SaveInProgress);
    assert_eq!(
        kind(fx.achieved(2, "unknown", true)),
        ExceptionKind::SaveInProgress,
        "precedence over the label"
    );
    fx.no_events();
    assert_eq!(fx.sync_status("L"), Some(vec![(1, MOVING), (2, MOVING)]));
}

#[test]
fn synchronization_services_are_refused_during_a_restore() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.events();
    fx.save_all("S");
    fx.begin_restore(1, "S");

    assert_eq!(kind(fx.register(2, "M", None)), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.achieved(1, "L", true)), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.achieved(1, "unknown", true)), ExceptionKind::RestoreInProgress);
    fx.no_events();
}

#[test]
fn federation_synchronized_names_the_federates_that_failed() {
    let mut fx = Fixture::with(3);
    fx.register(1, "L", None).unwrap();
    fx.events();

    fx.achieved(1, "L", true).unwrap();
    fx.achieved(2, "L", false).unwrap();
    fx.no_events();
    assert_eq!(fx.sync_status("L"), Some(vec![(1, ACHIEVED), (2, ACHIEVED), (3, MOVING)]));

    fx.achieved(3, "L", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], synchronized("L", &[2])));
    assert!(!fx.coord.sync_points().is_registered("L"));

    fx.register(3, "L", Some(&[3])).unwrap();
    assert_eq!(fx.events(), [(3, succeeded("L")), (3, announce("L"))], "the label can be used again");
}

#[test]
fn achieved_needs_a_label_announced_to_the_federate_and_not_yet_achieved() {
    let mut fx = Fixture::with(3);
    fx.register(1, "L", Some(&[1, 2])).unwrap();
    fx.events();
    let not_announced = ExceptionKind::SynchronizationPointLabelNotAnnounced;

    assert_eq!(kind(fx.achieved(1, "other", true)), not_announced);
    assert_eq!(kind(fx.achieved(3, "L", true)), not_announced);
    fx.achieved(1, "L", true).unwrap();
    assert_eq!(kind(fx.achieved(1, "L", true)), not_announced);
    assert_eq!(kind(fx.achieved(1, "L", false)), not_announced);
    fx.no_events();
    assert_eq!(fx.sync_status("L"), Some(vec![(1, ACHIEVED), (2, MOVING)]));

    fx.achieved(2, "L", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], synchronized("L", &[])));
    assert_eq!(kind(fx.achieved(2, "L", true)), not_announced, "the point no longer exists");
}

#[test]
fn a_late_joiner_enters_a_pending_federation_wide_point() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.achieved(1, "L", true).unwrap();
    fx.events();

    fx.join(3, "late", "T");
    assert_eq!(fx.events(), [(3, announce("L"))]);
    fx.achieved(2, "L", true).unwrap();
    fx.no_events();
    assert_eq!(fx.sync_status("L"), Some(vec![(1, ACHIEVED), (2, ACHIEVED), (3, MOVING)]));

    fx.achieved(3, "L", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], synchronized("L", &[])));

    fx.join(4, "later", "T");
    fx.no_events();
}

#[test]
fn a_late_joiner_stays_out_of_a_point_registered_with_a_set() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", Some(&[1, 2])).unwrap();
    fx.events();

    fx.join(3, "late", "T");
    fx.no_events();
    assert_eq!(kind(fx.achieved(3, "L", true)), ExceptionKind::SynchronizationPointLabelNotAnnounced);
    fx.achieved(1, "L", true).unwrap();
    fx.achieved(2, "L", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], synchronized("L", &[])));
}

#[test]
fn a_resigning_federate_leaves_the_synchronization_set() {
    let mut fx = Fixture::with(3);
    fx.register(1, "L", None).unwrap();
    fx.achieved(1, "L", true).unwrap();
    fx.achieved(2, "L", false).unwrap();
    fx.events();

    fx.leave(3, Departure::Resigned);
    assert_eq!(fx.events(), to_all(&[1, 2], synchronized("L", &[2])), "the last moving member is gone");
    assert!(fx.coord.sync_points().is_empty());
}

#[test]
fn a_resigned_federate_is_not_reported_as_failed() {
    let mut fx = Fixture::with(3);
    fx.register(1, "L", None).unwrap();
    fx.achieved(2, "L", false).unwrap();
    fx.events();

    fx.leave(2, Departure::Resigned);
    fx.no_events();
    assert_eq!(fx.sync_status("L"), Some(vec![(1, MOVING), (3, MOVING)]));
    fx.achieved(1, "L", true).unwrap();
    fx.achieved(3, "L", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], synchronized("L", &[])));
}

#[test]
fn a_lost_federate_leaves_the_synchronization_set_like_a_resigned_one() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.achieved(1, "L", true).unwrap();
    fx.events();
    fx.leave(2, Departure::Lost);
    assert_eq!(fx.events(), [(1, synchronized("L", &[]))]);
}

#[test]
fn a_point_without_members_dissolves() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", Some(&[2])).unwrap();
    fx.register(1, "M", None).unwrap();
    fx.events();

    fx.leave(2, Departure::Resigned);
    fx.no_events();
    assert_eq!(fx.coord.sync_points().labels().collect::<Vec<_>>(), ["M"]);
    fx.leave(1, Departure::Resigned);
    fx.no_events();
    assert!(fx.coord.sync_points().is_empty());

    fx.join(5, "new", "T");
    fx.no_events();
}

#[test]
fn several_points_with_overlapping_sets_are_tracked_separately() {
    let mut fx = Fixture::with(4);
    fx.register(1, "A", Some(&[1, 2, 3])).unwrap();
    fx.register(2, "B", Some(&[2, 3, 4])).unwrap();
    fx.register(3, "C", None).unwrap();
    let events = fx.events();
    assert_eq!(events.len(), 3 + 3 + 3 + 4);
    assert_eq!(fx.coord.sync_points().labels().collect::<Vec<_>>(), ["A", "B", "C"]);
    assert_eq!(fx.coord.sync_points().len(), 3);

    fx.achieved(2, "B", true).unwrap();
    fx.achieved(3, "A", true).unwrap();
    fx.achieved(1, "A", true).unwrap();
    fx.no_events();
    fx.achieved(2, "A", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], synchronized("A", &[])));
    assert_eq!(fx.sync_status("B"), Some(vec![(2, ACHIEVED), (3, MOVING), (4, MOVING)]));
    assert_eq!(fx.sync_status("C"), Some(vec![(1, MOVING), (2, MOVING), (3, MOVING), (4, MOVING)]));

    fx.leave(4, Departure::Resigned);
    fx.no_events();
    fx.achieved(3, "B", false).unwrap();
    assert_eq!(fx.events(), to_all(&[2, 3], synchronized("B", &[3])));

    fx.achieved(3, "C", true).unwrap();
    fx.achieved(1, "C", false).unwrap();
    fx.achieved(2, "C", false).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], synchronized("C", &[1, 2])));
    assert!(fx.coord.sync_points().is_empty());
}

// ---------------------------------------------------------------------------------------------------
// federation save (4.19 to 4.26)

#[test]
fn two_federates_save_the_federation() {
    let mut fx = Fixture::with(2);
    fx.fed.state = b"federation state".to_vec();
    assert_eq!(fx.coord.federate_state(h(1)), FederateState::ActiveFederate);
    assert!(!fx.coord.save_initiation_pending());
    fx.query_save(1).unwrap();
    assert_eq!(fx.events(), [(1, save_status(&[(1, NOT_SAVING), (2, NOT_SAVING)]))]);

    fx.request_save(1, "S").unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], initiate("S")));
    assert!(fx.coord.save_in_progress(h(1)) && fx.coord.save_in_progress(h(2)));
    assert!(fx.coord.save_in_progress_anywhere() && fx.coord.callbacks_held(h(2)));
    assert!(!fx.coord.save_initiation_pending(), "everybody was instructed");
    assert_eq!(fx.coord.federate_state(h(2)), FederateState::FederateSaveInProgress);
    assert_eq!(fx.coord.next_save(), Some(SaveRecord { label: "S".into(), time: None }));
    assert_eq!(fx.coord.last_save(), None);
    fx.query_save(2).unwrap();
    assert_eq!(fx.events(), [(2, save_status(&[(1, INSTRUCTED), (2, INSTRUCTED)]))]);

    fx.begun(1).unwrap();
    assert_eq!(fx.coord.save_status(), [(h(1), SAVING), (h(2), INSTRUCTED)]);
    fx.complete(1, true).unwrap();
    fx.no_events();
    fx.query_save(1).unwrap();
    assert_eq!(fx.events(), [(1, save_status(&[(1, WAITING_TO_SAVE), (2, INSTRUCTED)]))]);
    assert!(fx.coord.save_in_progress(h(1)), "a federate that has reported is still saving");
    assert_eq!(fx.fed.captures, 0);

    fx.begun(2).unwrap();
    fx.complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationSaved));
    assert!(!fx.coord.save_in_progress(h(1)) && !fx.coord.save_in_progress(h(2)));
    assert!(!fx.coord.save_in_progress_anywhere() && !fx.coord.callbacks_held(h(1)));
    assert_eq!(fx.coord.federate_state(h(1)), FederateState::ActiveFederate);
    assert_eq!(fx.coord.next_save(), None);
    assert_eq!(fx.coord.last_save(), Some(&SaveRecord { label: "S".into(), time: None }));
    assert_eq!(fx.coord.save_error(), None);
    assert_eq!(fx.coord.save_status(), [(h(1), NOT_SAVING), (h(2), NOT_SAVING)]);

    assert_eq!(fx.fed.captures, 1, "the federation state is captured once");
    let snapshot = fx.snapshot("S");
    assert_eq!(snapshot.federation_name, "Fed");
    assert_eq!(snapshot.label, "S");
    assert_eq!(snapshot.time, None);
    assert_eq!(snapshot.fdd_fingerprint, [0xFD]);
    assert_eq!(snapshot.federation_state, b"federation state");
    let census: Vec<_> =
        snapshot.census.iter().map(|f| (f.handle.0, f.name.as_str(), f.federate_type.as_str())).collect();
    assert_eq!(census, [(1, "f1", "T"), (2, "f2", "T")]);
    assert_eq!(fx.store.inner.exists("Fed", "S"), Ok(true));
}

#[test]
fn three_federates_save_and_one_reports_a_failure() {
    let mut fx = Fixture::with(3);
    fx.request_save(3, "S").unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], initiate("S")));
    for federate in 1..=3 {
        fx.begun(federate).unwrap();
    }
    fx.complete(1, true).unwrap();
    fx.complete(2, false).unwrap();
    fx.no_events();
    assert_eq!(fx.coord.save_status(), [(h(1), WAITING_TO_SAVE), (h(2), WAITING_TO_SAVE), (h(3), SAVING)]);

    fx.complete(3, true).unwrap();
    let reason = SaveFailureReason::FederateReportedFailureDuringSave;
    assert_eq!(fx.events(), to_all(&[1, 2, 3], not_saved(reason)));
    assert!(!fx.coord.save_in_progress_anywhere());
    assert_eq!(fx.coord.last_save(), None);
    assert_eq!(fx.fed.captures, 0);
    assert!(fx.store.inner.is_empty());

    fx.save_all("S");
    assert_eq!(fx.coord.last_save().map(|save| save.label.as_str()), Some("S"), "a later save can succeed");
}

#[test]
fn three_federates_save_successfully() {
    let mut fx = Fixture::with(3);
    fx.request_save(2, "S").unwrap();
    fx.events();
    for federate in [3, 1, 2] {
        fx.no_events();
        fx.begun(federate).unwrap();
        fx.complete(federate, true).unwrap();
    }
    assert_eq!(fx.events(), to_all(&[1, 2, 3], Cb::FederationSaved));
    assert_eq!(fx.snapshot("S").census.len(), 3);
}

#[test]
fn save_services_follow_the_order_of_the_state_chart() {
    let mut fx = Fixture::with(2);
    assert_eq!(kind(fx.begun(1)), ExceptionKind::SaveNotInitiated);
    assert_eq!(kind(fx.complete(1, true)), ExceptionKind::FederateHasNotBegunSave);
    assert_eq!(kind(fx.abort_save(1)), ExceptionKind::SaveNotInProgress);

    fx.request_save(1, "S").unwrap();
    fx.events();
    assert_eq!(kind(fx.complete(1, true)), ExceptionKind::FederateHasNotBegunSave, "instructed, not begun");
    assert_eq!(kind(fx.complete(1, false)), ExceptionKind::FederateHasNotBegunSave);
    fx.begun(1).unwrap();
    assert_eq!(kind(fx.begun(1)), ExceptionKind::SaveNotInitiated, "begun twice");
    fx.complete(1, true).unwrap();
    assert_eq!(kind(fx.complete(1, true)), ExceptionKind::FederateHasNotBegunSave, "complete twice");
    assert_eq!(kind(fx.begun(1)), ExceptionKind::SaveNotInitiated);
    assert_eq!(kind(fx.request_save(1, "X")), ExceptionKind::SaveInProgress);
    assert_eq!(kind(fx.request_save(2, "X")), ExceptionKind::SaveInProgress);
    assert_eq!(
        kind(fx.request_save_at(2, "X", t(1.0))),
        ExceptionKind::SaveInProgress,
        "before the timestamp"
    );
    fx.no_events();
    assert_eq!(fx.coord.save_status(), [(h(1), WAITING_TO_SAVE), (h(2), INSTRUCTED)]);
    assert_eq!(fx.coord.next_save().map(|save| save.label), Some("S".into()));
}

#[test]
fn save_services_need_a_joined_federate() {
    let mut fx = Fixture::with(1);
    let stranger = ExceptionKind::FederateNotExecutionMember;
    assert_eq!(kind(fx.request_save(9, "S")), stranger);
    assert_eq!(kind(fx.request_save_at(9, "S", t(1.0))), stranger);
    assert_eq!(kind(fx.begun(9)), stranger);
    assert_eq!(kind(fx.complete(9, true)), stranger);
    assert_eq!(kind(fx.abort_save(9)), stranger);
    assert_eq!(kind(fx.query_save(9)), stranger);
    fx.no_events();
    assert_eq!(fx.coord.next_save(), None);
}

#[test]
fn save_services_are_refused_during_a_restore() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.begin_restore(1, "S");

    assert_eq!(kind(fx.request_save(1, "X")), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.request_save_at(2, "X", t(1.0))), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.begun(1)), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.complete(1, true)), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.query_save(2)), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.abort_save(1)), ExceptionKind::SaveNotInProgress, "abort does not list the restore");
    fx.no_events();
}

#[test]
fn abort_ends_the_save_whatever_the_federates_are_doing() {
    let mut fx = Fixture::with(3);
    fx.request_save(1, "S").unwrap();
    fx.begun(2).unwrap();
    fx.begun(3).unwrap();
    fx.complete(3, true).unwrap();
    fx.events();
    assert_eq!(fx.coord.save_status(), [(h(1), INSTRUCTED), (h(2), SAVING), (h(3), WAITING_TO_SAVE)]);

    fx.abort_save(2).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], not_saved(SaveFailureReason::SaveAborted)));
    assert!(!fx.coord.save_in_progress_anywhere());
    assert_eq!(fx.coord.next_save(), None);
    assert!(fx.store.inner.is_empty());
    assert_eq!(kind(fx.abort_save(2)), ExceptionKind::SaveNotInProgress);
    assert_eq!(kind(fx.complete(2, true)), ExceptionKind::FederateHasNotBegunSave);

    fx.save_all("S2");
    assert_eq!(fx.store.inner.labels("Fed"), ["S2"]);
}

#[test]
fn abort_is_accepted_from_every_save_state() {
    for stage in 0..3 {
        let mut fx = Fixture::with(2);
        fx.request_save(2, "S").unwrap();
        if stage >= 1 {
            fx.begun(1).unwrap();
        }
        if stage >= 2 {
            fx.complete(1, false).unwrap();
        }
        fx.events();
        fx.abort_save(1).unwrap();
        let aborted = not_saved(SaveFailureReason::SaveAborted);
        assert_eq!(fx.events(), to_all(&[1, 2], aborted), "stage {stage}: abort decides the reason");
        assert!(!fx.coord.save_in_progress(h(1)) && !fx.coord.save_in_progress(h(2)));
    }
}

#[test]
fn abort_reaches_the_instructed_federates_and_the_requester() {
    let mut fx = Fixture::with(3);
    fx.constrained(2);
    fx.request_save(2, "S").unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], initiate("S")), "the constrained requester is not advancing");
    assert!(!fx.coord.save_in_progress(h(2)));
    assert!(fx.coord.save_initiation_pending());
    assert_eq!(kind(fx.abort_save(2)), ExceptionKind::SaveNotInProgress, "not instructed, cannot abort");

    fx.abort_save(3).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], not_saved(SaveFailureReason::SaveAborted)));
    fx.advancing(2, true, 5.0);
    fx.time_changed();
    fx.no_events();
    assert!(!fx.coord.save_initiation_pending());
}

#[test]
fn a_resigning_participant_fails_the_save_when_the_others_have_reported() {
    let mut fx = Fixture::with(3);
    fx.request_save(1, "S").unwrap();
    for federate in 1..=3 {
        fx.begun(federate).unwrap();
    }
    fx.events();

    fx.leave(2, Departure::Resigned);
    fx.no_events();
    assert!(fx.coord.save_in_progress(h(1)) && !fx.coord.save_in_progress(h(2)));
    fx.complete(1, true).unwrap();
    fx.no_events();
    fx.complete(3, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], not_saved(SaveFailureReason::FederateResignedDuringSave)));
    assert!(fx.store.inner.is_empty());
    assert_eq!(fx.fed.captures, 0);
}

#[test]
fn a_participant_can_resign_in_every_save_state() {
    let resigned = SaveFailureReason::FederateResignedDuringSave;

    // Instructed to Save.
    let mut fx = Fixture::with(2);
    fx.request_save(1, "S").unwrap();
    fx.events();
    fx.leave(2, Departure::Resigned);
    fx.no_events();
    fx.begun(1).unwrap();
    fx.complete(1, true).unwrap();
    assert_eq!(fx.events(), [(1, not_saved(resigned))]);

    // Saving, while the others already wait: the save ends at once.
    let mut fx = Fixture::with(3);
    fx.request_save(1, "S").unwrap();
    for federate in 1..=3 {
        fx.begun(federate).unwrap();
    }
    fx.complete(1, true).unwrap();
    fx.complete(2, true).unwrap();
    fx.events();
    fx.leave(3, Departure::Resigned);
    assert_eq!(fx.events(), to_all(&[1, 2], not_saved(resigned)));
    assert!(!fx.coord.save_in_progress_anywhere());

    // Waiting for Federation to Save.
    let mut fx = Fixture::with(2);
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.begun(2).unwrap();
    fx.complete(1, true).unwrap();
    fx.events();
    fx.leave(1, Departure::Resigned);
    fx.no_events();
    fx.complete(2, true).unwrap();
    assert_eq!(fx.events(), [(2, not_saved(resigned))]);
    assert!(fx.store.inner.is_empty());
}

#[test]
fn a_lost_participant_is_a_failure_detected_by_the_rti() {
    let mut fx = Fixture::with(2);
    fx.request_save(1, "S").unwrap();
    fx.events();
    fx.leave(2, Departure::Lost);
    fx.begun(1).unwrap();
    fx.complete(1, true).unwrap();
    assert_eq!(fx.events(), [(1, not_saved(SaveFailureReason::RtiDetectedFailureDuringSave))]);
}

#[test]
fn the_first_failure_gives_the_reason() {
    let mut fx = Fixture::with(3);
    fx.request_save(1, "S").unwrap();
    for federate in 1..=3 {
        fx.begun(federate).unwrap();
    }
    fx.complete(1, false).unwrap();
    fx.leave(2, Departure::Lost);
    fx.events();
    fx.complete(3, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], not_saved(SaveFailureReason::FederateReportedFailureDuringSave)));
}

#[test]
fn a_save_ends_silently_when_every_federate_has_left() {
    let mut fx = Fixture::with(2);
    fx.request_save(1, "S").unwrap();
    fx.events();
    fx.leave(1, Departure::Resigned);
    fx.leave(2, Departure::Lost);
    fx.no_events();
    assert!(!fx.coord.save_in_progress_anywhere());
    assert_eq!(fx.coord.next_save(), None);

    fx.join(3, "new", "T");
    fx.no_events();
    assert_eq!(fx.coord.federate_state(h(3)), FederateState::ActiveFederate);
}

#[test]
fn a_requested_save_does_not_outlive_the_last_federate() {
    let mut fx = Fixture::with(1);
    fx.constrained(1);
    fx.request_save(1, "S").unwrap();
    fx.no_events();
    assert!(fx.coord.next_save().is_some());
    fx.leave(1, Departure::Resigned);
    assert_eq!(fx.coord.next_save(), None);
    fx.join(2, "new", "T");
    fx.no_events();
}

#[test]
fn a_requester_that_was_not_instructed_learns_about_the_failure() {
    let mut fx = Fixture::with(2);
    fx.constrained(2);
    fx.request_save(2, "S").unwrap();
    assert_eq!(fx.events(), [(1, initiate("S"))]);
    fx.leave(1, Departure::Resigned);
    assert_eq!(fx.events(), [(2, not_saved(SaveFailureReason::FederateResignedDuringSave))]);
    assert_eq!(fx.coord.next_save(), None);
    assert!(!fx.coord.save_initiation_pending());
}

#[test]
fn nobody_is_instructed_after_a_failure() {
    let mut fx = Fixture::with(3);
    fx.constrained(3);
    fx.request_save(1, "S").unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], initiate("S")));
    fx.begun(1).unwrap();
    fx.complete(1, false).unwrap();
    fx.advancing(3, true, 1.0);
    fx.time_changed();
    fx.no_events();
    assert!(!fx.coord.save_in_progress(h(3)));

    fx.begun(2).unwrap();
    fx.complete(2, true).unwrap();
    let reason = SaveFailureReason::FederateReportedFailureDuringSave;
    assert_eq!(fx.events(), to_all(&[1, 2], not_saved(reason)), "federate 3 never heard of the save");
}

#[test]
fn the_rti_reports_that_it_cannot_capture_the_federation_state() {
    let mut fx = Fixture::with(2);
    fx.fed.fail_capture = true;
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.begun(2).unwrap();
    fx.complete(1, true).unwrap();
    fx.events();
    fx.complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], not_saved(SaveFailureReason::RtiUnableToSave)));
    assert_eq!(fx.coord.save_error(), Some("cannot serialize"));
    assert_eq!(fx.coord.last_save(), None);
    assert!(fx.store.inner.is_empty());
    assert!(!fx.coord.save_in_progress_anywhere());
}

#[test]
fn the_rti_reports_that_it_cannot_store_the_snapshot() {
    let mut fx = Fixture::with(1);
    fx.store.fail_store = true;
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.events();
    fx.complete(1, true).unwrap();
    assert_eq!(fx.events(), [(1, not_saved(SaveFailureReason::RtiUnableToSave))]);
    assert_eq!(fx.coord.save_error(), Some("snapshot storage failed: disk full"));
    assert_eq!(fx.coord.last_save(), None);

    fx.store.fail_store = false;
    fx.save_all("S");
    assert_eq!(fx.store.inner.labels("Fed"), ["S"]);
    assert_eq!(fx.coord.save_error(), None, "the error belongs to the save that failed");
}

#[test]
fn a_second_save_with_the_same_label_replaces_the_snapshot() {
    let mut fx = Fixture::with(1);
    fx.fed.state = b"first".to_vec();
    fx.save_all("S");
    fx.fed.state = b"second".to_vec();
    fx.save_all("S");
    assert_eq!(fx.snapshot("S").federation_state, b"second");
    assert_eq!(fx.store.inner.len(), 1);
}

#[test]
fn a_timestamp_needs_a_federate_that_may_use_time() {
    let mut fx = Fixture::with(2);
    assert_eq!(kind(fx.request_save_at(1, "S", t(10.0))), ExceptionKind::FederateUnableToUseTime);
    let integer = LogicalTime::Integer64(10);
    assert_eq!(
        kind(fx.request_save_at(1, "S", integer)),
        ExceptionKind::FederateUnableToUseTime,
        "precedence over the invalid timestamp"
    );
    fx.no_events();
    assert_eq!(fx.coord.next_save(), None);
}

#[test]
fn a_timestamp_must_be_of_the_time_representation_of_the_federation() {
    let mut fx = Fixture::with(2);
    fx.regulating(1, 5.0);
    assert_eq!(
        kind(fx.request_save_at(1, "S", LogicalTime::Integer64(10))),
        ExceptionKind::InvalidLogicalTime
    );
    fx.facts(2).galt = Some(t(3.0));
    assert_eq!(
        kind(fx.request_save_at(2, "S", LogicalTime::Integer64(10))),
        ExceptionKind::InvalidLogicalTime
    );
    fx.no_events();
    assert_eq!(fx.coord.next_save(), None);
}

#[test]
fn a_regulating_federate_needs_a_timestamp_it_could_send() {
    let mut fx = Fixture::with(2);
    fx.regulating(1, 5.0);
    assert_eq!(kind(fx.request_save_at(1, "S", t(4.5))), ExceptionKind::LogicalTimeAlreadyPassed);
    fx.no_events();
    fx.request_save_at(1, "S", t(5.0)).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], initiate_at("S", 5.0)), "no federate is time-constrained");
    assert_eq!(fx.coord.next_save(), Some(SaveRecord { label: "S".into(), time: Some(t(5.0)) }));
}

#[test]
fn a_federate_with_a_galt_needs_a_timestamp_beyond_it() {
    let mut fx = Fixture::with(2);
    fx.facts(2).galt = Some(t(8.0));
    assert_eq!(kind(fx.request_save_at(2, "S", t(7.0))), ExceptionKind::LogicalTimeAlreadyPassed);
    assert_eq!(kind(fx.request_save_at(2, "S", t(8.0))), ExceptionKind::LogicalTimeAlreadyPassed);
    fx.no_events();
    fx.request_save_at(2, "S", t(8.5)).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], initiate_at("S", 8.5)));
}

#[test]
fn either_timestamp_rule_is_enough() {
    let mut fx = Fixture::with(1);
    fx.regulating(1, 20.0);
    fx.facts(1).galt = Some(t(8.0));
    fx.request_save_at(1, "S", t(9.0)).unwrap();
    assert_eq!(fx.events(), [(1, initiate_at("S", 9.0))], "not sendable, but beyond the GALT");
}

#[test]
fn a_refused_request_keeps_the_outstanding_one() {
    let mut fx = Fixture::with(2);
    fx.constrained(1);
    fx.constrained(2);
    fx.request_save(1, "S").unwrap();
    assert_eq!(kind(fx.request_save_at(2, "X", t(1.0))), ExceptionKind::FederateUnableToUseTime);
    fx.no_events();
    assert_eq!(fx.coord.next_save(), Some(SaveRecord { label: "S".into(), time: None }));
}

#[test]
fn a_save_with_timestamp_instructs_each_constrained_federate_when_it_reaches_the_time() {
    let mut fx = Fixture::with(4);
    fx.constrained(1);
    fx.regulating(1, 5.0);
    fx.constrained(2);

    fx.request_save_at(1, "S", t(10.0)).unwrap();
    fx.no_events();
    assert!(!fx.coord.save_in_progress_anywhere());
    assert!(fx.coord.save_initiation_pending());
    assert_eq!(fx.coord.next_save(), Some(SaveRecord { label: "S".into(), time: Some(t(10.0)) }));

    // Federate 1 asks to advance to the save time but has not received everything up to it.
    fx.advancing(1, true, 10.0);
    fx.time_changed();
    fx.no_events();
    fx.received(1, 9.0);
    fx.time_changed();
    fx.no_events();
    fx.received(1, 10.0);
    fx.time_changed();
    assert_eq!(fx.events(), [(1, initiate_at("S", 10.0))]);
    assert!(fx.coord.save_in_progress(h(1)) && fx.coord.save_in_progress_anywhere());
    assert!(!fx.coord.save_in_progress(h(2)) && !fx.coord.save_in_progress(h(3)));
    assert_eq!(fx.coord.federate_state(h(3)), FederateState::ActiveFederate);
    fx.time_changed();
    fx.no_events();

    // The save is in progress for the federation although federate 3 is still active.
    assert_eq!(kind(fx.request_save(3, "X")), ExceptionKind::SaveInProgress);
    fx.query_save(3).unwrap();
    let statuses = [(1, INSTRUCTED), (2, NOT_SAVING), (3, NOT_SAVING), (4, NOT_SAVING)];
    assert_eq!(fx.events(), [(3, save_status(&statuses))]);
    fx.begun(1).unwrap();
    fx.complete(1, true).unwrap();
    fx.no_events();

    // Federate 2 uses an Available request: a grant at the save time is not enough.
    fx.received(2, 10.0);
    fx.advancing(2, false, 10.0);
    fx.time_changed();
    fx.no_events();
    fx.advancing(2, false, 10.5);
    fx.time_changed();
    assert_eq!(
        fx.events(),
        to_all(&[2, 3, 4], initiate_at("S", 10.0)),
        "the last constrained federate releases the others"
    );
    assert!(!fx.coord.save_initiation_pending());

    for federate in 2..=4 {
        fx.begun(federate).unwrap();
        fx.complete(federate, true).unwrap();
    }
    assert_eq!(fx.events(), to_all(&[1, 2, 3, 4], Cb::FederationSaved));
    assert_eq!(fx.snapshot("S").time, Some(t(10.0)));
    assert_eq!(fx.coord.last_save(), Some(&SaveRecord { label: "S".into(), time: Some(t(10.0)) }));
}

#[test]
fn a_grant_before_the_save_time_does_not_trigger_the_save() {
    let mut fx = Fixture::with(1);
    fx.constrained(1);
    fx.regulating(1, 0.0);
    fx.request_save_at(1, "S", t(10.0)).unwrap();
    fx.received(1, 20.0);
    fx.advancing(1, true, 9.5);
    fx.time_changed();
    fx.no_events();
    fx.facts(1).advance = None;
    fx.time_changed();
    fx.no_events();
    fx.advancing(1, true, 12.0);
    fx.time_changed();
    assert_eq!(fx.events(), [(1, initiate_at("S", 10.0))], "a grant beyond the save time");
}

#[test]
fn a_new_request_replaces_the_outstanding_one() {
    let mut fx = Fixture::with(2);
    fx.constrained(1);
    fx.regulating(1, 0.0);
    fx.constrained(2);
    fx.request_save_at(1, "S1", t(10.0)).unwrap();
    fx.request_save(2, "S2").unwrap();
    fx.no_events();
    assert_eq!(fx.coord.next_save(), Some(SaveRecord { label: "S2".into(), time: None }));

    fx.advancing(1, true, 3.0);
    fx.time_changed();
    assert_eq!(fx.events(), [(1, initiate("S2"))], "without timestamp the Time Advancing state is enough");
    fx.advancing(2, false, 3.0);
    fx.time_changed();
    assert_eq!(fx.events(), [(2, initiate("S2"))]);
    for federate in 1..=2 {
        fx.begun(federate).unwrap();
        fx.complete(federate, true).unwrap();
    }
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationSaved));
    assert_eq!(fx.store.inner.labels("Fed"), ["S2"]);
}

#[test]
fn a_constrained_federate_is_instructed_when_it_enters_the_time_advancing_state() {
    let mut fx = Fixture::with(3);
    fx.constrained(2);
    fx.request_save(1, "S").unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], initiate("S")));
    assert!(fx.coord.save_initiation_pending());

    // Federate 2 is still active: it may register a synchronization point. The announcements for the
    // saving federates are callbacks that have to wait.
    fx.register(2, "L", None).unwrap();
    let events = fx.coord.take_events();
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|event| event.callback.held_during_save_and_restore()));
    assert!(fx.coord.callbacks_held(h(1)) && !fx.coord.callbacks_held(h(2)) && fx.coord.callbacks_held(h(3)));

    for federate in [1, 3] {
        fx.begun(federate).unwrap();
        fx.complete(federate, true).unwrap();
    }
    fx.no_events();
    assert_eq!(fx.fed.captures, 0, "nothing is captured before every federate has saved");

    fx.advancing(2, true, 5.0);
    fx.time_changed();
    assert_eq!(fx.events(), [(2, initiate("S"))]);
    fx.begun(2).unwrap();
    fx.complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], Cb::FederationSaved));
    assert_eq!(
        fx.snapshot("S").sync_points.status("L").map(|members| members.len()),
        Some(3),
        "the pending synchronization point is part of the snapshot"
    );
}

#[test]
fn a_federate_that_joins_while_a_save_waits_is_instructed_like_the_others() {
    // Without timestamp: a federate that is not time-constrained is instructed at once.
    let mut fx = Fixture::with(1);
    fx.constrained(1);
    fx.request_save(1, "S").unwrap();
    fx.no_events();
    fx.join(2, "late", "T");
    assert_eq!(fx.events(), [(2, initiate("S"))]);
    assert!(fx.coord.save_in_progress_anywhere(), "from now on Join Federation Execution is refused");

    // With timestamp: it waits for the constrained federates like every unconstrained federate.
    let mut fx = Fixture::with(1);
    fx.constrained(1);
    fx.regulating(1, 0.0);
    fx.request_save_at(1, "S", t(10.0)).unwrap();
    fx.join(2, "late", "T");
    fx.no_events();
    assert!(!fx.coord.save_in_progress_anywhere());
    fx.advancing(1, true, 10.0);
    fx.received(1, 10.0);
    fx.time_changed();
    assert_eq!(fx.events(), to_all(&[1, 2], initiate_at("S", 10.0)));
}

#[test]
fn a_join_during_a_save_makes_the_joiner_a_participant() {
    let mut fx = Fixture::with(2);
    fx.request_save(1, "S").unwrap();
    fx.events();
    assert!(fx.coord.save_in_progress_anywhere());

    // The service refuses the join; the hook copes with one nevertheless.
    fx.join(3, "late", "T");
    assert_eq!(fx.events(), [(3, initiate("S"))]);
    for federate in 1..=2 {
        fx.begun(federate).unwrap();
        fx.complete(federate, true).unwrap();
    }
    fx.no_events();
    fx.begun(3).unwrap();
    fx.complete(3, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], Cb::FederationSaved));
}

#[test]
fn a_federate_that_leaves_before_it_was_instructed_does_not_fail_the_save() {
    let mut fx = Fixture::with(2);
    fx.constrained(2);
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.complete(1, true).unwrap();
    assert_eq!(fx.events(), [(1, initiate("S"))]);

    fx.leave(2, Departure::Resigned);
    assert_eq!(fx.events(), [(1, Cb::FederationSaved)], "every remaining federate has saved");
    let snapshot = fx.snapshot("S");
    assert_eq!(snapshot.census.iter().map(|f| f.handle).collect::<Vec<_>>(), [h(1)]);
    assert_eq!(snapshot.former_federates, BTreeSet::from([h(2)]));
}

#[test]
fn a_constrained_federate_that_leaves_releases_the_unconstrained_ones() {
    let mut fx = Fixture::with(3);
    fx.constrained(1);
    fx.regulating(2, 0.0);
    fx.request_save_at(2, "S", t(10.0)).unwrap();
    fx.no_events();
    fx.leave(1, Departure::Lost);
    assert_eq!(fx.events(), to_all(&[2, 3], initiate_at("S", 10.0)));
}

#[test]
fn time_changes_without_a_requested_save_do_nothing() {
    let mut fx = Fixture::with(2);
    fx.constrained(1);
    fx.advancing(1, true, 3.0);
    fx.time_changed();
    fx.no_events();
    assert!(!fx.coord.save_initiation_pending());
    assert_eq!(fx.coord.save_status(), [(h(1), NOT_SAVING), (h(2), NOT_SAVING)]);
}

#[test]
fn a_timestamp_that_cannot_be_decoded_is_invalid_unless_another_exception_comes_first() {
    let undecodable = || Some(Err(RtiError::new(ExceptionKind::InvalidLogicalTime, "7 bytes instead of 8")));
    let mut fx = Fixture::with(2);
    let result = fx.coord.request_federation_save(h(1), "S", undecodable(), &fx.fed);
    assert_eq!(kind(result), ExceptionKind::FederateUnableToUseTime, "the federate does not use time");

    fx.regulating(1, 0.0);
    let error = fx.coord.request_federation_save(h(1), "S", undecodable(), &fx.fed).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InvalidLogicalTime);
    assert_eq!(error.message, "7 bytes instead of 8");
    fx.no_events();
    assert_eq!(fx.coord.next_save(), None);

    fx.request_save(2, "S").unwrap();
    fx.events();
    let result = fx.coord.request_federation_save(h(1), "X", undecodable(), &fx.fed);
    assert_eq!(kind(result), ExceptionKind::SaveInProgress);
    assert_eq!(fx.coord.next_save().map(|save| save.label), Some("S".into()));
}

#[test]
fn a_save_that_can_end_waits_for_the_settlement() {
    let mut fx = Fixture::with(2);
    assert!(!fx.coord.needs_settling());
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.begun(2).unwrap();
    fx.coord.federate_save_complete(h(1), true).unwrap();
    assert!(!fx.coord.needs_settling());
    fx.coord.federate_save_complete(h(2), true).unwrap();
    assert!(fx.coord.needs_settling());
    assert_eq!(fx.events(), to_all(&[1, 2], initiate("S")));
    assert!(fx.coord.save_in_progress(h(1)), "the federates are saving until the RTI has saved");
    assert_eq!(fx.coord.save_status(), [(h(1), WAITING_TO_SAVE), (h(2), WAITING_TO_SAVE)]);
    assert_eq!(fx.fed.captures, 0);
    fx.settle();
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationSaved));
    assert_eq!(fx.fed.captures, 1);
    fx.settle();
    fx.no_events();

    // A failure is settled in the same place, without the store.
    fx.request_save(1, "S2").unwrap();
    fx.coord.federate_left(h(2), Departure::Resigned, &fx.fed);
    assert!(!fx.coord.needs_settling(), "federate 1 has not reported");
    fx.begun(1).unwrap();
    fx.coord.federate_save_complete(h(1), false).unwrap();
    assert!(fx.coord.needs_settling());
    fx.events();
    fx.settle();
    assert_eq!(fx.events(), [(1, not_saved(SaveFailureReason::FederateResignedDuringSave))]);
    assert_eq!(fx.fed.captures, 1);
    assert_eq!(fx.store.inner.labels("Fed"), ["S"]);
}

// ---------------------------------------------------------------------------------------------------
// federation restore (4.27 to 4.35)

#[test]
fn two_federates_restore_the_federation() {
    let mut fx = Fixture::with(2);
    fx.fed.state = b"state at save".to_vec();
    fx.save_all("S");
    fx.fed.state = b"state later".to_vec();
    fx.register(1, "after the save", None).unwrap();
    fx.events();
    fx.query_restore(1).unwrap();
    assert_eq!(fx.events(), [(1, restore_status(&[(1, None, NOT_RESTORING), (2, None, NOT_RESTORING)]))]);

    fx.request_restore(2, "S").unwrap();
    assert_eq!(
        fx.events(),
        [
            (2, restore_succeeded("S")),
            (1, Cb::FederationRestoreBegun),
            (2, Cb::FederationRestoreBegun),
            (1, initiate_restore("S", "f1", 1)),
            (2, initiate_restore("S", "f2", 2)),
        ]
    );
    assert_eq!(fx.fed.state, b"state at save", "the federation state was replaced");
    assert_eq!(fx.fed.replacements.len(), 1);
    let plan: Vec<_> =
        fx.fed.replacements[0].iter().map(|a| (a.pre_restore.0, a.post_restore.0, a.name.as_str())).collect();
    assert_eq!(plan, [(1, 1, "f1"), (2, 2, "f2")]);
    assert!(fx.coord.restore_in_progress(h(1)) && fx.coord.restore_in_progress(h(2)));
    assert!(fx.coord.restore_in_progress_anywhere() && fx.coord.callbacks_held(h(1)));
    assert_eq!(fx.coord.federate_state(h(1)), FederateState::FederateRestoreInProgress);
    assert_eq!(fx.coord.restore_label(), Some("S"));
    assert_eq!(fx.coord.restore_error(), None);
    assert!(fx.coord.sync_points().is_empty(), "the point registered after the save is gone");

    fx.query_restore(1).unwrap();
    assert_eq!(fx.events(), [(1, restore_status(&[(1, Some(1), RESTORING), (2, Some(2), RESTORING)]))]);
    fx.restore_complete(1, true).unwrap();
    fx.no_events();
    fx.query_restore(2).unwrap();
    assert_eq!(
        fx.events(),
        [(2, restore_status(&[(1, Some(1), WAITING_TO_RESTORE), (2, Some(2), RESTORING)]))]
    );
    assert!(fx.coord.restore_in_progress(h(1)), "a federate that has reported is still restoring");

    fx.restore_complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationRestored));
    assert!(!fx.coord.restore_in_progress(h(1)) && !fx.coord.restore_in_progress_anywhere());
    assert!(!fx.coord.callbacks_held(h(1)));
    assert_eq!(fx.coord.federate_state(h(2)), FederateState::ActiveFederate);
    assert_eq!(fx.coord.restore_label(), None);
    assert_eq!(
        fx.coord.restore_status().iter().map(|s| (s.post_restore, s.status)).collect::<Vec<_>>(),
        [(None, NOT_RESTORING), (None, NOT_RESTORING)]
    );
    assert_eq!(fx.fed.state, b"state at save");
}

#[test]
fn three_other_federates_restore_the_federation_and_take_over_names_and_handles() {
    let mut fx = Fixture::default();
    fx.join(1, "alpha", "Tank");
    fx.join(2, "bravo", "Plane");
    fx.join(3, "charlie", "Tank");
    fx.register(2, "P", Some(&[1, 3])).unwrap();
    fx.achieved(1, "P", true).unwrap();
    fx.events();
    fx.fed.state = b"saved".to_vec();
    fx.save_all("S");

    for federate in 1..=3 {
        fx.leave(federate, Departure::Resigned);
    }
    fx.no_events();
    assert!(fx.coord.sync_points().is_empty());
    fx.fed.state = b"fresh".to_vec();
    fx.join(11, "charlie", "Tank");
    fx.join(12, "x", "Tank");
    fx.join(13, "y", "Plane");

    fx.request_restore(13, "S").unwrap();
    assert_eq!(
        fx.events(),
        [
            (2, restore_succeeded("S")),
            (1, Cb::FederationRestoreBegun),
            (2, Cb::FederationRestoreBegun),
            (3, Cb::FederationRestoreBegun),
            (1, initiate_restore("S", "alpha", 1)),
            (2, initiate_restore("S", "bravo", 2)),
            (3, initiate_restore("S", "charlie", 3)),
        ],
        "everything is addressed with post-restore handles"
    );
    assert_eq!(fx.fed.state, b"saved");
    let plan: Vec<_> =
        fx.fed.replacements[0].iter().map(|a| (a.pre_restore.0, a.post_restore.0, a.name.as_str())).collect();
    assert_eq!(
        plan,
        [(12, 1, "alpha"), (13, 2, "bravo"), (11, 3, "charlie")],
        "charlie kept its saved state"
    );
    assert_eq!(fx.fed.replacements[0][1].federate_type, "Plane");

    let roster = fx.coord.roster();
    assert_eq!(roster.handles().collect::<Vec<_>>(), [h(1), h(2), h(3)]);
    assert_eq!(
        roster.get(h(1)).map(|m| (m.name.as_str(), m.federate_type.as_str())),
        Some(("alpha", "Tank"))
    );
    assert_eq!(
        roster.get(h(2)).map(|m| (m.name.as_str(), m.federate_type.as_str())),
        Some(("bravo", "Plane"))
    );
    assert!(!roster.is_joined(h(11)) && roster.is_known(h(11)));
    assert!(fx.coord.restore_in_progress(h(1)) && !fx.coord.restore_in_progress(h(11)));

    fx.query_restore(2).unwrap();
    let statuses = [(12, Some(1), RESTORING), (13, Some(2), RESTORING), (11, Some(3), RESTORING)];
    assert_eq!(fx.events(), [(2, restore_status(&statuses))]);
    assert_eq!(fx.sync_status("P"), Some(vec![(1, ACHIEVED), (3, MOVING)]), "the saved point is back");

    assert_eq!(kind(fx.restore_complete(11, true)), ExceptionKind::FederateNotExecutionMember);
    fx.restore_complete(3, true).unwrap();
    fx.restore_complete(1, true).unwrap();
    fx.no_events();
    fx.restore_complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2, 3], Cb::FederationRestored));

    fx.achieved(3, "P", true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], synchronized("P", &[])), "the restored point can be achieved");
}

#[test]
fn a_restore_request_without_a_matching_save_fails_and_changes_nothing() {
    // No save with the label.
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.request_restore(1, "other").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("other"))]);
    assert_eq!(fx.coord.restore_error(), Some("federation execution 'Fed' has no save labelled 'other'"));

    // One federate more than at the save.
    fx.join(3, "f3", "T");
    fx.request_restore(3, "S").unwrap();
    assert_eq!(fx.events(), [(3, restore_failed("S"))]);

    // The same number of federates, but of other types.
    fx.leave(2, Departure::Resigned);
    fx.leave(3, Departure::Resigned);
    fx.join(4, "f2", "U");
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))]);

    // One federate less.
    fx.leave(4, Departure::Resigned);
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))]);

    assert!(fx.fed.replacements.is_empty());
    assert!(!fx.coord.restore_in_progress_anywhere());
    assert_eq!(fx.coord.federate_state(h(1)), FederateState::ActiveFederate);
    assert!(fx.coord.restore_error().is_some());

    // With a federate of the saved type the same request succeeds.
    fx.join(5, "f2", "T");
    fx.begin_restore(1, "S");
    assert_eq!(fx.coord.restore_error(), None);
}

#[test]
fn a_restore_request_checks_the_federation_name_the_fdd_and_the_snapshot() {
    let mut fx = Fixture::with(1);
    fx.save_all("S");
    let bytes = fx.store.inner.load("Fed", "S").unwrap().unwrap();

    // The save of a federation execution with another name.
    fx.fed.name = "Other".into();
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))]);
    fx.store.inner.store("Other", "S", &bytes).unwrap();
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))], "a snapshot filed under the wrong name");
    fx.fed.name = "Fed".into();

    // Another FDD.
    fx.fed.fdd = vec![0x01];
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))]);
    fx.fed.fdd = vec![0xFD];

    // Bytes that are not a snapshot.
    fx.store.inner.store("Fed", "broken", b"garbage").unwrap();
    fx.request_restore(1, "broken").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("broken"))]);

    // A store that cannot read.
    fx.store.fail_load = true;
    fx.request_restore(1, "S").unwrap();
    assert_eq!(fx.events(), [(1, restore_failed("S"))]);
    assert_eq!(fx.coord.restore_error(), Some("snapshot storage failed: unreadable"));
    fx.store.fail_load = false;

    assert!(fx.fed.replacements.is_empty());
    assert!(!fx.coord.restore_in_progress_anywhere());
    fx.begin_restore(1, "S");
}

#[test]
fn a_restore_cannot_begin_while_federates_are_saving() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.constrained(2);
    fx.request_save(2, "S2").unwrap();
    assert_eq!(fx.events(), [(1, initiate("S2"))]);

    assert_eq!(kind(fx.request_restore(1, "S")), ExceptionKind::SaveInProgress);
    fx.no_events();
    fx.request_restore(2, "S").unwrap();
    assert_eq!(fx.events(), [(2, restore_failed("S"))], "federate 2 is active, the federation is saving");
    assert!(fx.coord.save_in_progress(h(1)) && !fx.coord.restore_in_progress_anywhere());
    assert!(fx.fed.replacements.is_empty());
}

#[test]
fn restore_services_follow_the_order_of_the_state_chart() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    assert_eq!(kind(fx.restore_complete(1, true)), ExceptionKind::RestoreNotRequested);
    assert_eq!(kind(fx.abort_restore(1)), ExceptionKind::RestoreNotInProgress);

    fx.begin_restore(1, "S");
    assert_eq!(kind(fx.request_restore(1, "S")), ExceptionKind::RestoreInProgress);
    assert_eq!(kind(fx.request_restore(2, "other")), ExceptionKind::RestoreInProgress);
    fx.restore_complete(1, true).unwrap();
    assert_eq!(kind(fx.restore_complete(1, true)), ExceptionKind::RestoreNotRequested, "complete twice");
    assert_eq!(kind(fx.restore_complete(1, false)), ExceptionKind::RestoreNotRequested);
    fx.no_events();
    assert_eq!(
        fx.coord.restore_status().iter().map(|s| s.status).collect::<Vec<_>>(),
        [WAITING_TO_RESTORE, RESTORING]
    );
}

#[test]
fn restore_services_need_a_joined_federate() {
    let mut fx = Fixture::with(1);
    let stranger = ExceptionKind::FederateNotExecutionMember;
    assert_eq!(kind(fx.request_restore(9, "S")), stranger);
    assert_eq!(kind(fx.restore_complete(9, true)), stranger);
    assert_eq!(kind(fx.abort_restore(9)), stranger);
    assert_eq!(kind(fx.query_restore(9)), stranger);
    fx.no_events();
}

#[test]
fn restore_services_are_refused_during_a_save() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.request_save(1, "S2").unwrap();
    fx.events();

    assert_eq!(kind(fx.request_restore(1, "S")), ExceptionKind::SaveInProgress);
    assert_eq!(kind(fx.restore_complete(1, true)), ExceptionKind::SaveInProgress);
    assert_eq!(kind(fx.query_restore(2)), ExceptionKind::SaveInProgress);
    assert_eq!(
        kind(fx.abort_restore(1)),
        ExceptionKind::RestoreNotInProgress,
        "abort does not list the save"
    );
    fx.no_events();
}

#[test]
fn a_federate_reporting_failure_fails_the_restore_when_all_have_reported() {
    let mut fx = Fixture::with(3);
    fx.fed.state = b"saved".to_vec();
    fx.save_all("S");
    fx.fed.state = b"later".to_vec();
    fx.begin_restore(1, "S");

    fx.restore_complete(1, true).unwrap();
    fx.restore_complete(2, false).unwrap();
    fx.no_events();
    fx.restore_complete(3, true).unwrap();
    let reason = RestoreFailureReason::FederateReportedFailureDuringRestore;
    assert_eq!(fx.events(), to_all(&[1, 2, 3], not_restored(reason)));
    assert!(!fx.coord.restore_in_progress_anywhere());
    assert_eq!(fx.fed.state, b"saved", "a failed restore does not bring the previous state back");
}

#[test]
fn abort_ends_the_restore_whatever_the_federates_are_doing() {
    for aborting in [1, 3] {
        let mut fx = Fixture::with(3);
        fx.save_all("S");
        fx.begin_restore(2, "S");
        fx.restore_complete(3, true).unwrap();
        fx.no_events();

        // Federate 1 is restoring, federate 3 waits for the federation to restore.
        fx.abort_restore(aborting).unwrap();
        assert_eq!(fx.events(), to_all(&[1, 2, 3], not_restored(RestoreFailureReason::RestoreAborted)));
        assert!(!fx.coord.restore_in_progress_anywhere() && !fx.coord.restore_in_progress(h(1)));
        assert_eq!(kind(fx.abort_restore(aborting)), ExceptionKind::RestoreNotInProgress);
        assert_eq!(kind(fx.restore_complete(1, true)), ExceptionKind::RestoreNotRequested);

        fx.begin_restore(1, "S");
        for federate in 1..=3 {
            fx.restore_complete(federate, true).unwrap();
        }
        assert_eq!(fx.events(), to_all(&[1, 2, 3], Cb::FederationRestored), "a new restore can succeed");
    }
}

#[test]
fn abort_after_a_reported_failure_gives_the_abort_as_reason() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, false).unwrap();
    fx.abort_restore(2).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], not_restored(RestoreFailureReason::RestoreAborted)));
}

#[test]
fn a_resigning_federate_fails_the_restore_when_the_others_have_reported() {
    let resigned = RestoreFailureReason::FederateResignedDuringRestore;

    // Restoring, the others still restore.
    let mut fx = Fixture::with(3);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.leave(2, Departure::Resigned);
    fx.no_events();
    assert!(fx.coord.restore_in_progress(h(1)) && !fx.coord.restore_in_progress(h(2)));
    fx.restore_complete(1, true).unwrap();
    fx.no_events();
    fx.restore_complete(3, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 3], not_restored(resigned)));

    // Restoring, the others already wait: the restore ends at once.
    let mut fx = Fixture::with(3);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, true).unwrap();
    fx.restore_complete(2, true).unwrap();
    fx.leave(3, Departure::Resigned);
    assert_eq!(fx.events(), to_all(&[1, 2], not_restored(resigned)));
    assert!(!fx.coord.restore_in_progress_anywhere());

    // Waiting for Federation to Restore.
    let mut fx = Fixture::with(3);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, true).unwrap();
    fx.leave(1, Departure::Resigned);
    fx.restore_complete(2, true).unwrap();
    fx.no_events();
    fx.restore_complete(3, true).unwrap();
    assert_eq!(fx.events(), to_all(&[2, 3], not_restored(resigned)));
}

#[test]
fn a_lost_federate_is_a_restore_failure_detected_by_the_rti() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.leave(2, Departure::Lost);
    fx.restore_complete(1, true).unwrap();
    assert_eq!(fx.events(), [(1, not_restored(RestoreFailureReason::RtiDetectedFailureDuringRestore))]);
}

#[test]
fn the_first_restore_failure_gives_the_reason() {
    let mut fx = Fixture::with(3);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, false).unwrap();
    fx.leave(2, Departure::Lost);
    fx.restore_complete(3, true).unwrap();
    let reason = RestoreFailureReason::FederateReportedFailureDuringRestore;
    assert_eq!(fx.events(), to_all(&[1, 3], not_restored(reason)));
}

#[test]
fn a_restore_ends_silently_when_every_federate_has_left() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    fx.leave(1, Departure::Resigned);
    fx.leave(2, Departure::Resigned);
    fx.no_events();
    assert!(!fx.coord.restore_in_progress_anywhere());
}

#[test]
fn the_rti_reports_that_it_cannot_replace_the_federation_state() {
    let mut fx = Fixture::with(2);
    fx.fed.state = b"saved".to_vec();
    fx.save_all("S");
    fx.fed.state = b"later".to_vec();
    fx.fed.fail_replace = true;
    fx.register(1, "L", None).unwrap();
    fx.events();

    fx.request_restore(1, "S").unwrap();
    let unable = not_restored(RestoreFailureReason::RtiUnableToRestore);
    assert_eq!(
        fx.events(),
        [
            (1, restore_succeeded("S")),
            (1, Cb::FederationRestoreBegun),
            (2, Cb::FederationRestoreBegun),
            (1, unable.clone()),
            (2, unable),
        ]
    );
    assert_eq!(fx.coord.restore_error(), Some("cannot deserialize"));
    assert_eq!(fx.fed.state, b"later");
    assert!(!fx.coord.restore_in_progress_anywhere());
    assert!(fx.coord.sync_points().is_registered("L"), "nothing was replaced");
    assert_eq!(kind(fx.restore_complete(1, true)), ExceptionKind::RestoreNotRequested);
}

#[test]
fn a_restore_forgets_a_save_that_was_requested_and_not_initiated() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.constrained(1);
    fx.constrained(2);
    fx.request_save(1, "S2").unwrap();
    fx.no_events();
    assert!(fx.coord.next_save().is_some());

    fx.begin_restore(2, "S");
    assert_eq!(fx.coord.next_save(), None);
    fx.advancing(1, true, 1.0);
    fx.time_changed();
    fx.no_events();
    fx.restore_complete(1, true).unwrap();
    fx.restore_complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationRestored));
    assert_eq!(fx.coord.last_save().map(|save| save.label.as_str()), Some("S"), "the save history is kept");
}

#[test]
fn a_join_during_a_restore_stays_outside_of_it() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.begin_restore(1, "S");
    assert!(fx.coord.restore_in_progress_anywhere(), "Join Federation Execution is refused");

    // The service refuses the join; the hook copes with one nevertheless.
    fx.join(5, "late", "T");
    fx.no_events();
    assert!(!fx.coord.restore_in_progress(h(5)));
    fx.request_restore(5, "S").unwrap();
    assert_eq!(fx.events(), [(5, restore_failed("S"))], "only one restore at a time");
    assert_eq!(kind(fx.abort_restore(5)), ExceptionKind::RestoreNotInProgress);
    assert_eq!(kind(fx.restore_complete(5, true)), ExceptionKind::RestoreNotRequested);
    fx.query_restore(5).unwrap();
    let statuses = [(1, Some(1), RESTORING), (2, Some(2), RESTORING), (5, None, NOT_RESTORING)];
    assert_eq!(fx.events(), [(5, restore_status(&statuses))]);

    fx.restore_complete(1, true).unwrap();
    fx.restore_complete(2, true).unwrap();
    assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationRestored));
}

#[test]
fn handles_used_before_a_restore_stay_valid_designators() {
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    fx.leave(2, Departure::Resigned);
    fx.join(7, "f2", "T");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, true).unwrap();
    fx.restore_complete(2, true).unwrap();
    fx.events();

    fx.register(1, "L", Some(&[7])).unwrap();
    let not_joined = SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined;
    assert_eq!(fx.events(), [(1, failed("L", not_joined))]);
    assert_eq!(kind(fx.register(1, "L", Some(&[99]))), ExceptionKind::InvalidFederateHandle);
}

#[test]
fn a_save_can_be_restored_several_times() {
    let mut fx = Fixture::with(2);
    fx.fed.state = b"saved".to_vec();
    fx.save_all("S");
    for round in 0..2 {
        fx.fed.state = format!("round {round}").into_bytes();
        fx.begin_restore(2, "S");
        fx.restore_complete(1, true).unwrap();
        fx.restore_complete(2, true).unwrap();
        assert_eq!(fx.events(), to_all(&[1, 2], Cb::FederationRestored));
        assert_eq!(fx.fed.state, b"saved");
    }
    assert_eq!(fx.fed.replacements.len(), 2);
}

// ---------------------------------------------------------------------------------------------------
// state as a whole

#[test]
fn federate_state_values_are_the_mom_enumerators() {
    assert_eq!(FederateState::ActiveFederate.mom_value(), 1);
    assert_eq!(FederateState::FederateSaveInProgress.mom_value(), 3);
    assert_eq!(FederateState::FederateRestoreInProgress.mom_value(), 5);
}

#[test]
fn a_new_coordination_state_is_idle() {
    let mut coord = Coordination::new();
    assert_eq!(coord, Coordination::default());
    assert!(coord.roster().is_empty() && coord.sync_points().is_empty());
    assert!(!coord.save_in_progress_anywhere() && !coord.restore_in_progress_anywhere());
    assert!(!coord.has_events() && coord.take_events().is_empty());
    assert_eq!(coord.federate_state(h(1)), FederateState::ActiveFederate);
    assert!(coord.save_status().is_empty() && coord.restore_status().is_empty());
}

#[test]
fn leaving_twice_and_joining_twice_have_no_second_effect() {
    let mut fx = Fixture::with(2);
    fx.register(1, "L", None).unwrap();
    fx.events();
    fx.join(2, "again", "T");
    fx.no_events();
    fx.achieved(1, "L", true).unwrap();
    fx.leave(2, Departure::Resigned);
    assert_eq!(fx.events(), [(1, synchronized("L", &[]))]);
    fx.leave(2, Departure::Lost);
    fx.leave(9, Departure::Lost);
    fx.no_events();
}

#[track_caller]
fn assert_round_trip(coord: &Coordination) {
    let bytes = postcard::to_stdvec(coord).unwrap();
    let back: Coordination = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(&back, coord);
}

#[test]
fn the_state_survives_a_serde_round_trip_at_every_stage() {
    // Synchronization points, a save in progress for some federates, undrained events.
    let mut fx = Fixture::with(3);
    fx.constrained(2);
    fx.register(1, "L", None).unwrap();
    fx.register(3, "M", Some(&[1, 3])).unwrap();
    fx.achieved(1, "L", false).unwrap();
    fx.leave(3, Departure::Resigned);
    fx.join(4, "f4", "U");
    fx.request_save(4, "S").unwrap();
    fx.begun(1).unwrap();
    assert!(fx.coord.has_events());
    assert_round_trip(&fx.coord);

    // A save with timestamp that waits for its federates.
    let mut fx = Fixture::with(2);
    fx.constrained(1);
    fx.regulating(1, 0.0);
    fx.request_save_at(1, "S", t(10.0)).unwrap();
    assert_round_trip(&fx.coord);

    // After a save, and in the middle of a restore.
    let mut fx = Fixture::with(2);
    fx.save_all("S");
    assert_round_trip(&fx.coord);
    fx.leave(2, Departure::Resigned);
    fx.join(8, "other", "T");
    fx.begin_restore(1, "S");
    fx.restore_complete(1, false).unwrap();
    assert_round_trip(&fx.coord);

    // A refused restore request leaves its reason behind.
    fx.abort_restore(1).unwrap();
    fx.request_restore(1, "none").unwrap();
    assert_round_trip(&fx.coord);
}

#[test]
fn a_deserialized_state_continues_exactly_like_the_original() {
    let mut fx = Fixture::with(3);
    fx.register(2, "L", None).unwrap();
    fx.request_save(1, "S").unwrap();
    fx.begun(1).unwrap();
    fx.events();
    let bytes = postcard::to_stdvec(&fx.coord).unwrap();
    let mut copy = Fixture { coord: postcard::from_bytes(&bytes).unwrap(), ..Fixture::default() };

    let mut traces = Vec::new();
    for fixture in [&mut fx, &mut copy] {
        fixture.complete(1, true).unwrap();
        fixture.begun(2).unwrap();
        fixture.complete(2, true).unwrap();
        fixture.query_save(3).unwrap();
        fixture.begun(3).unwrap();
        fixture.complete(3, true).unwrap();
        fixture.achieved(3, "L", true).unwrap();
        fixture.achieved(1, "L", false).unwrap();
        fixture.achieved(2, "L", true).unwrap();
        traces.push(fixture.events());
    }
    assert_eq!(traces[0].len(), 1 + 3 + 3);
    assert_eq!(traces[0], traces[1]);
    assert_eq!(fx.coord, copy.coord);
    assert_eq!(fx.snapshot("S"), copy.snapshot("S"));
}

#[test]
fn events_convert_to_callbacks_in_delivery_order() {
    use microrti_proto::callback_request::CallbackRequest as Callback;

    let mut fx = Fixture::with(2);
    fx.register(1, "L", Some(&[2])).unwrap();
    fx.request_save(2, "S").unwrap();
    let callbacks: Vec<(u32, Callback)> =
        fx.coord.take_events().iter().map(|event| (event.federate.0, event.callback.to_proto())).collect();
    assert_eq!(callbacks.len(), 4);
    let (recipients, callbacks): (Vec<u32>, Vec<Callback>) = callbacks.into_iter().unzip();
    assert_eq!(recipients, [1, 2, 1, 2]);
    match &callbacks[0] {
        Callback::SynchronizationPointRegistrationSucceeded(m) => {
            assert_eq!(m.synchronization_point_label, "L")
        }
        other => panic!("unexpected callback {other:?}"),
    }
    match &callbacks[1] {
        Callback::AnnounceSynchronizationPoint(m) => assert_eq!(m.user_supplied_tag.as_ref(), TAG),
        other => panic!("unexpected callback {other:?}"),
    }
    for callback in &callbacks[2..] {
        match callback {
            Callback::InitiateFederateSave(m) => assert_eq!(m.label, "S"),
            other => panic!("unexpected callback {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// random walks

/// A small deterministic generator (xorshift), so that the walks need no dependency and no clock.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick(&mut self, items: &[u32]) -> Option<u32> {
        if items.is_empty() { None } else { Some(items[self.below(items.len() as u64) as usize]) }
    }

    fn time(&mut self, bound: u64) -> LogicalTime {
        t(self.below(bound) as f64)
    }
}

fn callback_name(callback: &Cb) -> &'static str {
    match callback {
        Cb::SynchronizationPointRegistrationSucceeded { .. } => "registration succeeded",
        Cb::SynchronizationPointRegistrationFailed { .. } => "registration failed",
        Cb::AnnounceSynchronizationPoint { .. } => "announce",
        Cb::FederationSynchronized { .. } => "synchronized",
        Cb::InitiateFederateSave { time: None, .. } => "initiate save",
        Cb::InitiateFederateSave { time: Some(_), .. } => "initiate save with time",
        Cb::FederationSaved => "saved",
        Cb::FederationNotSaved { .. } => "not saved",
        Cb::FederationSaveStatusResponse { .. } => "save status",
        Cb::RequestFederationRestoreSucceeded { .. } => "restore request succeeded",
        Cb::RequestFederationRestoreFailed { .. } => "restore request failed",
        Cb::FederationRestoreBegun => "restore begun",
        Cb::InitiateFederateRestore { .. } => "initiate restore",
        Cb::FederationRestored => "restored",
        Cb::FederationNotRestored { .. } => "not restored",
        Cb::FederationRestoreStatusResponse { .. } => "restore status",
    }
}

/// What must hold between any two operations.
#[track_caller]
fn assert_invariants(coord: &Coordination, events: &[CoordinationEvent]) {
    let roster = coord.roster();
    for event in events {
        assert!(roster.is_joined(event.federate), "callback for a federate that is not joined: {event:?}");
        let _ = event.callback.to_proto();
    }
    assert!(!(coord.save_in_progress_anywhere() && coord.restore_in_progress_anywhere()));

    let saving = coord.save_status();
    assert_eq!(
        saving.iter().map(|(federate, _)| *federate).collect::<Vec<_>>(),
        roster.handles().collect::<Vec<_>>()
    );
    for (federate, status) in &saving {
        assert_eq!(*status != NOT_SAVING, coord.save_in_progress(*federate));
        let expected = if *status == NOT_SAVING {
            FederateState::ActiveFederate
        } else {
            FederateState::FederateSaveInProgress
        };
        assert!(coord.restore_in_progress(*federate) || coord.federate_state(*federate) == expected);
    }
    let instructed: Vec<_> = saving.iter().filter(|(_, status)| *status != NOT_SAVING).collect();
    assert_eq!(coord.save_in_progress_anywhere(), !instructed.is_empty());
    let all_reported = instructed.iter().all(|(_, status)| *status == WAITING_TO_SAVE);
    assert!(
        instructed.is_empty() || !all_reported || coord.save_initiation_pending(),
        "a save with nothing left to wait for must have ended"
    );
    if coord.save_in_progress_anywhere() || coord.save_initiation_pending() {
        assert!(coord.next_save().is_some());
    }

    let restoring = coord.restore_status();
    assert_eq!(restoring.len(), roster.len());
    for (status, current) in restoring.iter().zip(roster.handles()) {
        assert_eq!(status.post_restore.is_some(), coord.restore_in_progress(current));
        assert_eq!(status.post_restore.is_none(), status.status == NOT_RESTORING);
        assert!(status.post_restore.is_none_or(|post| post == current));
        assert!(status.post_restore.is_some() || status.pre_restore == current);
    }
    let taking_part: Vec<_> = restoring.iter().filter(|status| status.post_restore.is_some()).collect();
    assert_eq!(coord.restore_in_progress_anywhere(), !taking_part.is_empty());
    assert!(
        taking_part.is_empty() || taking_part.iter().any(|status| status.status == RESTORING),
        "a restore with nothing left to wait for must have ended"
    );
    assert_eq!(coord.restore_label().is_some(), coord.restore_in_progress_anywhere());

    for label in coord.sync_points().labels() {
        let members = coord.sync_points().status(label).expect("a listed label is registered");
        assert!(members.iter().any(|(_, status)| *status == MOVING), "'{label}' should have synchronized");
        assert!(members.iter().all(|(federate, _)| roster.is_joined(*federate)));
    }
    if roster.is_empty() {
        assert!(coord.sync_points().is_empty() && coord.next_save().is_none());
    }
    assert_round_trip(coord);
}

/// Random operations by random federates, biased towards the ones that make saves and restores advance.
fn random_walk(seed: u64, steps: usize, seen: &mut BTreeMap<&'static str, usize>) {
    const LABELS: [&str; 3] = ["a", "b", "c"];
    let mut rng = Rng(seed);
    let mut fx = Fixture::default();
    let mut next_handle = 1;

    for step in 0..steps {
        let joined: Vec<u32> = fx.coord.roster().handles().map(|handle| handle.0).collect();
        let anyone = if rng.chance(95) { rng.pick(&joined).unwrap_or(999) } else { 999 };
        let with_save_status = |fx: &Fixture, wanted: SaveStatus| {
            let found = fx.coord.save_status().into_iter().find(|(_, status)| *status == wanted);
            found.map(|(federate, _)| federate.0)
        };
        let restoring = fx.coord.restore_status().into_iter().find(|status| status.status == RESTORING);
        let restoring = restoring.and_then(|status| status.post_restore).map(|federate| federate.0);
        let label = LABELS[rng.below(3) as usize];
        let before = fx.coord.clone();

        let result: RtiResult<()> = match rng.below(20) {
            0 | 1 => {
                if joined.len() < 4 {
                    let federate_type = if rng.chance(90) { "T" } else { "U" };
                    fx.join(next_handle, &format!("n{next_handle}"), federate_type);
                    next_handle += 1;
                }
                Ok(())
            }
            2 => {
                if let Some(federate) = rng.pick(&joined).filter(|_| rng.chance(8)) {
                    fx.leave(federate, if rng.chance(50) { Departure::Resigned } else { Departure::Lost });
                }
                Ok(())
            }
            3 | 4 => {
                let set: Option<Vec<u32>> = match rng.below(4) {
                    0 | 1 => None,
                    2 => Some(joined.iter().copied().filter(|_| rng.chance(60)).collect()),
                    _ => Some(vec![rng.below(u64::from(next_handle) + 2) as u32]),
                };
                fx.register(anyone, label, set.as_deref())
            }
            5..=7 => fx.achieved(anyone, label, rng.chance(80)),
            8 => {
                if rng.chance(30) {
                    let time = if rng.chance(95) { rng.time(20) } else { LogicalTime::Integer64(3) };
                    fx.request_save_at(anyone, label, time)
                } else {
                    fx.request_save(anyone, label)
                }
            }
            9 => {
                if let Some(federate) = rng.pick(&joined) {
                    let constrained = rng.chance(30);
                    let regulating = rng.chance(50);
                    let galt = rng.chance(50).then(|| rng.time(10));
                    let advance = rng
                        .chance(70)
                        .then(|| PendingAdvance { strict: rng.chance(50), grant_time: rng.time(20) });
                    *fx.facts(federate) = TimeFacts { constrained, regulating, galt, advance };
                    fx.fed.tso_floor.insert(h(federate), rng.time(10));
                    fx.fed.received_through.insert(h(federate), rng.time(25));
                }
                fx.time_changed();
                Ok(())
            }
            10 | 11 => {
                let federate = with_save_status(&fx, INSTRUCTED).filter(|_| rng.chance(75)).unwrap_or(anyone);
                fx.begun(federate)
            }
            12 | 13 => {
                let federate = with_save_status(&fx, SAVING).filter(|_| rng.chance(75)).unwrap_or(anyone);
                fx.complete(federate, rng.chance(90))
            }
            14 => {
                if rng.chance(10) {
                    fx.abort_save(anyone)
                } else {
                    fx.query_save(anyone)
                }
            }
            15 => fx.request_restore(anyone, label),
            16 | 17 => {
                let federate = restoring.filter(|_| rng.chance(75)).unwrap_or(anyone);
                fx.restore_complete(federate, rng.chance(90))
            }
            18 => {
                if rng.chance(10) {
                    fx.abort_restore(anyone)
                } else {
                    fx.query_restore(anyone)
                }
            }
            _ => {
                fx.fed.fail_capture = rng.chance(5);
                fx.fed.fail_replace = rng.chance(5);
                fx.store.fail_store = rng.chance(5);
                fx.store.fail_load = rng.chance(5);
                fx.fed.state = vec![rng.below(256) as u8; 3];
                Ok(())
            }
        };

        if let Err(error) = &result {
            assert_eq!(fx.coord, before, "step {step}: {error} must leave the state untouched");
            *seen.entry(error.kind.name()).or_default() += 1;
        }
        let events = fx.coord.take_events();
        for event in &events {
            *seen.entry(callback_name(&event.callback)).or_default() += 1;
        }
        assert_invariants(&fx.coord, &events);
    }
}

#[test]
fn random_walks_keep_the_invariants_and_reach_every_callback_and_exception() {
    let mut seen = BTreeMap::new();
    for seed in 1..=6u64 {
        random_walk(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), 3000, &mut seen);
    }
    let expected = [
        "registration succeeded",
        "registration failed",
        "announce",
        "synchronized",
        "initiate save",
        "initiate save with time",
        "saved",
        "not saved",
        "save status",
        "restore request succeeded",
        "restore request failed",
        "restore begun",
        "initiate restore",
        "restored",
        "not restored",
        "restore status",
        "FederateNotExecutionMember",
        "InvalidFederateHandle",
        "SynchronizationPointLabelNotAnnounced",
        "SaveInProgress",
        "RestoreInProgress",
        "LogicalTimeAlreadyPassed",
        "InvalidLogicalTime",
        "FederateUnableToUseTime",
        "SaveNotInitiated",
        "FederateHasNotBegunSave",
        "SaveNotInProgress",
        "RestoreNotRequested",
        "RestoreNotInProgress",
    ];
    let missing: Vec<&str> = expected.iter().copied().filter(|name| !seen.contains_key(name)).collect();
    assert!(missing.is_empty(), "never reached: {missing:?}; reached: {seen:?}");
}
