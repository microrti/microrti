//! Synchronization points, federation save and federation restore (4.14 to 4.35) in a federation
//! execution: the glue between the state machines of [`crate::coordination`] and the kernel.
//!
//! * [`Federation`] embeds one [`Coordination`] (field `coordination`). The lifecycle hooks keep it in
//!   step with the federate table: [`Federation::coordination_federate_joined`] (called by
//!   `add_federate`) and [`Federation::coordination_federate_left`] (called at the `RESIGN HOOKS` of
//!   `resign.rs`, and by `federate_lost` before it resigns the federate, so that the departure is known
//!   as a loss).
//! * One method of [`Federation`] per federate-initiated service, named after the service; Request
//!   Federation Restore is the free function [`request_federation_restore`] because it needs the
//!   snapshot store and the connection table of the [`Rti`]. Each turns the events of the state machines
//!   into callbacks through `Federation::deliver`; nothing is delivered when the service raises an
//!   exception.
//! * [`settle`] ends a federation save. `Rti::commit_deliveries` calls it before the staged callbacks
//!   leave, because this is the one step of a save that needs the snapshot store.
//! * [`FederationTime`] is the [`TimeView`] and [`FederationHost`] the [`FederationPort`] of a
//!   federation execution.
//!
//! # What a snapshot holds
//!
//! The federation save serializes the whole [`Federation`] with postcard while its `coordination` field
//! is taken out. Inside a snapshot: the FDD, the federate table (handles, names, types, declarations,
//! known instances, switches), the object instances with their ownership, the name reservations, the
//! handle counters, the callbacks waiting in the hold queues (`hold.rs`), and whatever the other
//! components keep in [`Federation`]. The envelope of the state machines adds the federates as they were
//! (handle, name, type), the handles of the federates that had resigned and the pending synchronization
//! points.
//!
//! Outside a snapshot: the save and restore state machines themselves, the record of the last successful
//! save, the callbacks staged by the running service, and everything about connections. A restore binds
//! each saved federate to the connection of the joined federate that takes it over, keeps the larger of
//! the two federate handle counters (no handle is ever given out twice, 4.11) and keeps the creator of
//! the running federation execution.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{LogicalTime, RtiError, RtiResult, TimeKind};

use super::Federation;
use super::delivery::DeliveryClass;
use crate::conn::{ConnId, Connection, Membership};
use crate::coordination::{
    Coordination, CoordinationCallback, Departure, FederationPort, Host, RestoreAssignment, TimeFacts,
    TimeView,
};
use crate::handles::FederateHandle;
use crate::rti::Rti;

// TIME SEAM: the only place where coordination reads the time management state, which `time.rs` keeps:
// who is time-regulating or time-constrained, the GALT, and the pending advance of a federate in the
// Time Advancing state. While a save has federates left to instruct, time management holds the grants
// that would pass it (`align_time_with_save_state` in `time.rs`), so a federate whose grant is due is
// still in the Time Advancing state here.
fn time_seam(federation: &Federation, federate: FederateHandle) -> TimeFacts {
    federation.time_facts(federate)
}

/// The time management facts of a federation execution, as the save state machine reads them.
pub(crate) struct FederationTime<'a>(&'a Federation);

impl TimeView for FederationTime<'_> {
    fn time_kind(&self) -> TimeKind {
        self.0.time_kind()
    }

    fn time_facts(&self, federate: FederateHandle) -> TimeFacts {
        time_seam(self.0, federate)
    }

    fn latest_constrained_time(&self) -> Option<LogicalTime> {
        self.0.time.manager.latest_constrained_time()
    }

    fn is_past(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.0.time.manager.query_logical_time(federate).is_ok_and(|now| now > time)
    }

    fn is_valid_tso_timestamp(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.0.is_valid_tso_timestamp(federate, time)
    }

    fn has_received_tso_through(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        self.0.has_received_tso_through(federate, time)
    }
}

/// A federation execution with the connection table of its RTI: what a save captures and a restore
/// replaces.
pub(crate) struct FederationHost<'a> {
    federation: &'a mut Federation,
    connections: &'a mut BTreeMap<ConnId, Connection>,
}

impl TimeView for FederationHost<'_> {
    fn time_kind(&self) -> TimeKind {
        FederationTime(self.federation).time_kind()
    }

    fn time_facts(&self, federate: FederateHandle) -> TimeFacts {
        FederationTime(self.federation).time_facts(federate)
    }

    fn latest_constrained_time(&self) -> Option<LogicalTime> {
        FederationTime(self.federation).latest_constrained_time()
    }

    fn is_past(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        FederationTime(self.federation).is_past(federate, time)
    }

    fn is_valid_tso_timestamp(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        FederationTime(self.federation).is_valid_tso_timestamp(federate, time)
    }

    fn has_received_tso_through(&self, federate: FederateHandle, time: LogicalTime) -> bool {
        FederationTime(self.federation).has_received_tso_through(federate, time)
    }
}

impl FederationPort for FederationHost<'_> {
    fn federation_name(&self) -> String {
        self.federation.name().to_owned()
    }

    fn fdd_fingerprint(&self) -> Vec<u8> {
        fingerprint(self.federation)
    }

    /// The whole federation execution as postcard bytes. The coordination state is not in it: it was
    /// taken out before the state machines were given this port (see [`with_host`]).
    fn capture_state(&mut self) -> Result<Vec<u8>, String> {
        postcard::to_stdvec(&*self.federation)
            .map_err(|error| format!("the federation state cannot be serialized: {error}"))
    }

    /// Replaces the federation execution by a captured one. Everything is checked before the first
    /// change, so an error leaves the federation execution and the connections as they were.
    fn replace_state(&mut self, state: &[u8], assignments: &[RestoreAssignment]) -> Result<(), String> {
        let mut restored: Federation = postcard::from_bytes(state)
            .map_err(|error| format!("the saved federation state cannot be read: {error}"))?;
        let current = &*self.federation;
        if restored.name != current.name {
            return Err(format!("the saved state is the one of federation execution '{}'", restored.name));
        }
        if restored.time_kind != current.time_kind {
            return Err(format!("the saved state uses the logical time {}", restored.time_kind));
        }
        // The snapshot names the FDD it was taken with (checked before the restore was confirmed), but
        // a damaged file may still decode into a state with another one (*inferred*: 4.28 restores into
        // the FDD of the save; nothing would make sense of handles of another FDD).
        if fingerprint(&restored) != fingerprint(current) {
            return Err("the saved state holds another FDD than the federation execution".to_owned());
        }
        let saved: BTreeSet<FederateHandle> = restored.federates.keys().copied().collect();
        let planned: BTreeSet<FederateHandle> = assignments.iter().map(|a| a.post_restore).collect();
        if saved != planned || planned.len() != assignments.len() {
            return Err("the saved federate table does not have the federates of the save".to_owned());
        }
        let joined: BTreeSet<FederateHandle> = current.federates.keys().copied().collect();
        let takers: BTreeSet<FederateHandle> = assignments.iter().map(|a| a.pre_restore).collect();
        if joined != takers || takers.len() != assignments.len() {
            return Err("the joined federates are not the ones the restore was planned for".to_owned());
        }
        // The connection of each joined federate becomes the connection of the saved federate it takes
        // over.
        let mut bindings = Vec::with_capacity(assignments.len());
        for assignment in assignments {
            let Some(federate) = current.federates.get(&assignment.pre_restore) else {
                return Err(format!("federate {} is not joined", assignment.pre_restore));
            };
            let conn = federate.conn();
            let joined_as = self.connections.get(&conn).and_then(Connection::membership);
            if !joined_as
                .is_some_and(|m| m.federation == current.name && m.federate == assignment.pre_restore)
            {
                return Err(format!(
                    "connection {conn} is not joined as federate {}",
                    assignment.pre_restore
                ));
            }
            bindings.push((conn, assignment.post_restore));
        }

        // Nothing fails from here on.
        for (conn, federate) in bindings {
            if let Some(saved) = restored.federates.get_mut(&federate) {
                saved.rebind(conn);
            }
            if let Some(connection) = self.connections.get_mut(&conn) {
                connection.join(Membership { federation: restored.name.clone(), federate });
            }
        }
        restored.last_federate = restored.last_federate.max(current.last_federate);
        restored.creator = current.creator;
        restored.creation_modules = current.creation_modules.clone();
        // Wall-clock time is not rolled back: the clock of update rate reduction and what each joined
        // federate really got go on under the restored handles (6.1.13, `update_rate.rs`).
        let takeovers: Vec<_> = assignments.iter().map(|a| (a.pre_restore, a.post_restore)).collect();
        restored.keep_mom_of(current, &takeovers); // MOM (clause 11): report periods, origins, logs
        restored.keep_wall_clock_of(current, takeovers);
        *self.federation = restored;
        Ok(())
    }
}

/// Identifies the FDD and the logical time representation of a federation execution: a snapshot is only
/// restored where both are what they were at the save. 128-bit FNV-1a over the postcard encoding of the
/// FDD and the name of the time representation; an FDD that cannot be encoded has the empty fingerprint,
/// which no snapshot has.
fn fingerprint(federation: &Federation) -> Vec<u8> {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let Ok(fdd) = postcard::to_stdvec(federation.fdd()) else { return Vec::new() };
    let time = federation.time_kind().name().as_bytes();
    let hash =
        fdd.iter().chain(time).fold(OFFSET, |hash, byte| (hash ^ u128::from(*byte)).wrapping_mul(PRIME));
    hash.to_be_bytes().to_vec()
}

impl Federation {
    /// Runs an operation of the state machines that reads time management facts, then delivers what it
    /// produced.
    fn coordinate<R>(&mut self, operation: impl FnOnce(&mut Coordination, &FederationTime<'_>) -> R) -> R {
        let mut coordination = std::mem::take(&mut self.coordination);
        let result = operation(&mut coordination, &FederationTime(self));
        self.coordination = coordination;
        self.deliver_coordination_events();
        result
    }

    /// Turns the events of the state machines into callbacks, in their order. Time management learns
    /// which federates are instructed to save at a time (`Federation::time_save_initiated`).
    fn deliver_coordination_events(&mut self) {
        for event in self.coordination.take_events() {
            if let CoordinationCallback::InitiateFederateSave { time: Some(time), .. } = &event.callback {
                self.time_save_initiated(event.federate, *time); // TIME SEAM: 4.19
            }
            self.deliver(event.federate, event.callback.to_proto(), DeliveryClass::Callback);
        }
    }

    /// Delivers what an operation of the state machines produced when it succeeded.
    fn coordinated(&mut self, result: RtiResult<()>) -> RtiResult<()> {
        self.deliver_coordination_events();
        result
    }

    // -----------------------------------------------------------------------------------------------
    // lifecycle

    /// A federate is in the federate table (4.11): it is announced the pending synchronization points
    /// that were registered without a set of federates (4.16) and takes part in a federation save that
    /// is still waiting for federates to instruct.
    pub(crate) fn coordination_federate_joined(&mut self, federate: FederateHandle) {
        let Some(joined) = self.federates.get(&federate) else { return };
        let (name, federate_type) = (joined.name().to_owned(), joined.federate_type().to_owned());
        self.coordinate(|coordination, time| {
            coordination.federate_joined(federate, &name, &federate_type, time);
        });
    }

    /// A federate resigns or is lost (4.12, 4.1.6): it leaves the synchronization sets, and a save or a
    /// restore it takes part in fails. What waits for it in the hold queue is dropped. Only the first
    /// call for a federate has an effect, so the departure of a lost federate is the one given before
    /// its resignation.
    pub(crate) fn coordination_federate_left(&mut self, federate: FederateHandle, departure: Departure) {
        self.coordinate(|coordination, time| coordination.federate_left(federate, departure, time));
        self.hold.forget(federate);
    }

    /// For time management: its state has changed (a time advance was requested or is about to be
    /// granted, a timestamp-order message was delivered, the GALT moved, time-constrained was switched).
    /// Federates that became eligible are instructed to save (4.20). To be called before a Time Advance
    /// Grant is delivered, so that the grant waits behind the save.
    pub(crate) fn coordination_time_state_changed(&mut self) {
        if self.coordination.save_initiation_pending() {
            self.coordinate(|coordination, time| coordination.time_state_changed(time));
        }
    }

    // -----------------------------------------------------------------------------------------------
    // services (the common pre-checks of `dispatch` have passed)

    /// Register Federation Synchronization Point (4.14); `set` is `None` without a set of federates.
    /// Delivers the confirmation (4.15) and the announcements (4.16).
    pub(crate) fn register_synchronization_point(
        &mut self,
        federate: FederateHandle,
        label: &str,
        tag: Bytes,
        set: Option<&BTreeSet<FederateHandle>>,
    ) -> RtiResult<()> {
        let result = self.coordination.register_synchronization_point(federate, label, tag, set);
        self.coordinated(result)
    }

    /// Synchronization Point Achieved (4.17). Delivers Federation Synchronized (4.18) when the federate
    /// was the last one of the synchronization set.
    pub(crate) fn synchronization_point_achieved(
        &mut self,
        federate: FederateHandle,
        label: &str,
        successfully: bool,
    ) -> RtiResult<()> {
        let result = self.coordination.synchronization_point_achieved(federate, label, successfully);
        self.coordinated(result)
    }

    /// Request Federation Save (4.19). `time` is `None` without timestamp, and the decoding error for a
    /// timestamp that is not a value of the time representation. Delivers Initiate Federate Save (4.20).
    pub(crate) fn request_federation_save(
        &mut self,
        federate: FederateHandle,
        label: &str,
        time: Option<RtiResult<LogicalTime>>,
    ) -> RtiResult<()> {
        self.coordinate(|coordination, view| {
            coordination.request_federation_save(federate, label, time, view)
        })
    }

    /// Federate Save Begun (4.21).
    pub(crate) fn federate_save_begun(&mut self, federate: FederateHandle) -> RtiResult<()> {
        self.coordination.federate_save_begun(federate)
    }

    /// Federate Save Complete (4.22). Federation Saved (4.23) follows from [`settle`] when this was the
    /// last report.
    pub(crate) fn federate_save_complete(
        &mut self,
        federate: FederateHandle,
        success: bool,
    ) -> RtiResult<()> {
        self.coordination.federate_save_complete(federate, success)
    }

    /// Abort Federation Save (4.24). Delivers Federation Not Saved (4.23).
    pub(crate) fn abort_federation_save(&mut self, federate: FederateHandle) -> RtiResult<()> {
        let result = self.coordination.abort_federation_save(federate);
        self.coordinated(result)
    }

    /// Query Federation Save Status (4.25). Delivers Federation Save Status Response (4.26).
    pub(crate) fn query_federation_save_status(&mut self, federate: FederateHandle) -> RtiResult<()> {
        let result = self.coordination.query_federation_save_status(federate);
        self.coordinated(result)
    }

    /// Federate Restore Complete (4.31). Delivers Federation Restored (4.32) when this was the last
    /// report.
    pub(crate) fn federate_restore_complete(
        &mut self,
        federate: FederateHandle,
        success: bool,
    ) -> RtiResult<()> {
        let result = self.coordination.federate_restore_complete(federate, success);
        self.coordinated(result)
    }

    /// Abort Federation Restore (4.33). Delivers Federation Not Restored (4.32).
    pub(crate) fn abort_federation_restore(&mut self, federate: FederateHandle) -> RtiResult<()> {
        let result = self.coordination.abort_federation_restore(federate);
        self.coordinated(result)
    }

    /// Query Federation Restore Status (4.34). Delivers Federation Restore Status Response (4.35).
    pub(crate) fn query_federation_restore_status(&mut self, federate: FederateHandle) -> RtiResult<()> {
        let result = self.coordination.query_federation_restore_status(federate);
        self.coordinated(result)
    }
}

/// Runs an operation of the state machines of a federation execution that needs the snapshot store,
/// then delivers what it produced. `None` when the federation execution does not exist.
///
/// The coordination state is taken out of the federation execution for the duration of the operation:
/// what [`FederationPort::capture_state`] serializes and [`FederationPort::replace_state`] replaces is
/// the federation execution without it, and the running state machines survive the replacement.
fn with_host<R>(
    rti: &mut Rti,
    federation: &str,
    operation: impl FnOnce(&mut Coordination, &mut Host<'_>) -> R,
) -> Option<R> {
    let (state, connections, snapshots) = rti.coordination_parts(federation)?;
    let mut coordination = std::mem::take(&mut state.coordination);
    let result = {
        let mut port = FederationHost { federation: &mut *state, connections };
        let mut host = Host { federation: &mut port, snapshots };
        operation(&mut coordination, &mut host)
    };
    state.coordination = coordination;
    state.deliver_coordination_events();
    Some(result)
}

/// Request Federation Restore (4.27) by a joined federate. Delivers Confirm Federation Restoration
/// Request (4.28) and, when the request is accepted, Federation Restore Begun (4.29) and Initiate
/// Federate Restore (4.30) after the federation execution was replaced by the saved one: from then on
/// every connection is joined as the saved federate it takes over.
pub(crate) fn request_federation_restore(
    rti: &mut Rti,
    federation: &str,
    federate: FederateHandle,
    label: &str,
) -> RtiResult<()> {
    with_host(rti, federation, |coordination, host| {
        coordination.request_federation_restore(federate, label, host)
    })
    .unwrap_or_else(|| Err(RtiError::internal(format!("federation execution '{federation}' does not exist"))))
}

/// Ends the federation save of a federation execution when every federate has reported (4.23): writes
/// the snapshot and delivers Federation Saved, or delivers Federation Not Saved. Does nothing otherwise.
///
/// `Rti::commit_deliveries` calls this first. What the service has staged up to here is committed
/// before the snapshot is taken: a callback for a saving federate then waits in its hold queue, which is
/// part of the snapshot, and nothing a federate was told is missing from the saved state.
pub(crate) fn settle(rti: &mut Rti, federation: &str) {
    let Some(state) = rti.federation_mut(federation) else { return };
    if !state.coordination.needs_settling() {
        return;
    }
    for (conn, callback) in state.take_staged_deliveries() {
        rti.push_callback(conn, callback);
    }
    with_host(rti, federation, |coordination, host| coordination.settle(host));
}

#[cfg(test)]
mod tests {
    use microrti_core::ExceptionKind;
    use microrti_fom::{Fdd, ResignAction};
    use microrti_proto::callback_request::CallbackRequest as Callback;

    use super::*;
    use crate::coordination::{MemorySnapshotStore, SnapshotStore};
    use crate::federation::resign;
    use crate::federation::tests::{registered, restaurant};

    /// An RTI with the federation execution "F" of `restaurant()` and its three federates joined on the
    /// connections 1, 2 and 3.
    fn rti() -> (Rti, [FederateHandle; 3]) {
        let (federation, handles) = restaurant();
        let mut rti = Rti::new(crate::RtiConfig::default());
        rti.insert_federation(federation).expect("new name");
        for federate in handles {
            let conn = rti.open_connection();
            rti.connect(conn, crate::auth::no_credentials());
            let connection = rti.connection_mut(conn).expect("connection");
            connection.join(Membership { federation: "F".into(), federate });
        }
        (rti, handles)
    }

    fn kinds(rti: &mut Rti, conn: ConnId) -> Vec<&'static str> {
        rti.take_callbacks(conn)
            .into_iter()
            .map(|callback| match callback.callback_request {
                Some(Callback::InitiateFederateSave(_)) => "initiate save",
                Some(Callback::FederationSaved(_)) => "saved",
                Some(Callback::FederationNotSaved(_)) => "not saved",
                Some(Callback::RequestFederationRestoreSucceeded(_)) => "restore accepted",
                Some(Callback::RequestFederationRestoreFailed(_)) => "restore refused",
                Some(Callback::FederationRestoreBegun(_)) => "restore begun",
                Some(Callback::FederationRestored(_)) => "restored",
                Some(Callback::InitiateFederateRestore(_)) => "initiate restore",
                Some(Callback::FederationNotRestored(_)) => "not restored",
                Some(Callback::RemoveObjectInstance(_)) => "remove",
                _ => "other",
            })
            .collect()
    }

    /// Every federate saves under `label`.
    fn save(rti: &mut Rti, federates: &[FederateHandle], label: &str) {
        let state = rti.federation_mut("F").unwrap();
        state.request_federation_save(federates[0], label, None).unwrap();
        for federate in federates {
            state.federate_save_begun(*federate).unwrap();
            state.federate_save_complete(*federate, true).unwrap();
        }
        rti.commit_deliveries("F");
    }

    #[test]
    fn the_time_seam_reports_a_federation_without_time_management() {
        let (federation, [a, _, _]) = restaurant();
        let time = FederationTime(&federation);
        assert_eq!(time.time_kind(), TimeKind::Float64);
        assert_eq!(time.time_facts(a), TimeFacts::default());
        assert!(!time.is_valid_tso_timestamp(a, LogicalTime::Float64(1.0)));
        // Nothing can arrive in timestamp order where nobody is time-regulating.
        assert!(time.has_received_tso_through(a, LogicalTime::Float64(1.0)));
    }

    #[test]
    fn the_federate_table_and_the_state_machines_stay_in_step() {
        let (mut federation, [a, b, c]) = restaurant();
        let joined = |f: &Federation| f.coordination.roster().handles().collect::<Vec<_>>();
        assert_eq!(joined(&federation), [a, b, c]);
        let member = federation.coordination.roster().get(b).expect("b is joined");
        assert_eq!((member.name.as_str(), member.federate_type.as_str()), ("b", "test"));

        resign::resign(&mut federation, b, ResignAction::NoAction);
        assert_eq!(joined(&federation), [a, c]);
        // A second notice, as the lost-federate path gives it, changes nothing.
        federation.coordination_federate_left(b, Departure::Lost);
        assert_eq!(joined(&federation), [a, c]);
        let d = federation.add_federate(None, "other".into(), 9, Vec::new()).unwrap();
        assert_eq!(joined(&federation), [a, c, d]);
        assert!(federation.add_federate(Some("a".into()), "t".into(), 9, Vec::new()).is_err());
        assert_eq!(joined(&federation), [a, c, d], "a refused join leaves no trace");
    }

    #[test]
    fn the_hooks_of_the_pre_checks_answer_from_the_state_machines() {
        let (mut federation, [a, b, _]) = restaurant();
        assert!(!federation.save_in_progress(a) && !federation.save_in_progress_for_join());
        federation.request_federation_save(a, "S", None).unwrap();
        assert!(federation.save_in_progress(a) && federation.save_in_progress(b));
        assert!(federation.save_in_progress_for_join());
        assert!(!federation.restore_in_progress(a) && !federation.restore_in_progress_for_join());
        federation.abort_federation_save(b).unwrap();
        assert!(!federation.save_in_progress(a) && !federation.save_in_progress_for_join());
    }

    #[test]
    fn a_save_with_timestamp_needs_time_management() {
        let (mut federation, [a, _, _]) = restaurant();
        let time = Some(Ok(LogicalTime::Float64(5.0)));
        let error = federation.request_federation_save(a, "S", time).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::FederateUnableToUseTime);
        // The exception has precedence over a timestamp that could not be decoded (4.19).
        let invalid = Some(Err(RtiError::new(ExceptionKind::InvalidLogicalTime, "7 bytes")));
        let error = federation.request_federation_save(a, "S", invalid).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::FederateUnableToUseTime);
        assert_eq!(federation.delivery.staged_len(), 0);
        assert_eq!(federation.coordination.next_save(), None);
        federation.coordination_time_state_changed();
        assert_eq!(federation.delivery.staged_len(), 0);
    }

    #[test]
    fn the_fingerprint_follows_the_fdd_and_the_time_representation() {
        let (federation, _) = restaurant();
        let (same, _) = restaurant();
        assert_eq!(fingerprint(&federation).len(), 16);
        assert_eq!(fingerprint(&federation), fingerprint(&same));
        let mim_only = Federation::new("F", TimeKind::Float64, Fdd::with_standard_mim());
        assert_ne!(fingerprint(&federation), fingerprint(&mim_only));
        let other_time = Federation::new("F", TimeKind::Integer64, Fdd::with_standard_mim());
        assert_ne!(fingerprint(&mim_only), fingerprint(&other_time));
    }

    #[test]
    fn settle_writes_the_snapshot_without_the_state_machines() {
        let (mut rti, [a, b, c]) = rti();
        let state = rti.federation_mut("F").unwrap();
        let instance = registered(state, a, "Food.Drink.Water", &["NumberCups"]);
        rti.commit_deliveries("F");
        save(&mut rti, &[a, b, c], "S");
        assert_eq!(kinds(&mut rti, 1), ["initiate save", "saved"]);
        assert_eq!(kinds(&mut rti, 3), ["initiate save", "saved"]);

        let bytes = rti.snapshot_store().load("F", "S").unwrap().expect("a snapshot");
        let snapshot = crate::coordination::Snapshot::decode(&bytes).unwrap();
        assert_eq!(snapshot.census.len(), 3);
        let saved: Federation = postcard::from_bytes(&snapshot.federation_state).unwrap();
        assert_eq!(saved.coordination, Coordination::default());
        assert!(saved.objects.get(instance).is_some());
        assert_eq!(saved.federate_count(), 3);
        let live = rti.federation("F").unwrap();
        assert_eq!(live.coordination.roster().len(), 3, "the running state machines are back in place");
        assert_eq!(live.coordination.last_save().map(|save| save.label.as_str()), Some("S"));
    }

    #[test]
    fn a_resignation_that_completes_a_save_is_in_the_snapshot() {
        let (mut rti, [a, b, c]) = rti();
        let state = rti.federation_mut("F").unwrap();
        let instance = registered(state, c, "Food.Drink.Water", &["NumberCups"]);
        let drink = crate::federation::tests::class(state, "Food.Drink");
        let cups = crate::federation::tests::attributes(state, drink, &["NumberCups"]);
        state.subscribe_object_class_attributes(a, drink, &cups, true, None).unwrap();
        rti.commit_deliveries("F");
        rti.take_callbacks(1);

        // The state machines only know a and b: c stands for a federate that has not been instructed
        // to save when it resigns.
        let (scratch, _) = restaurant();
        let mut coordination = Coordination::new();
        for (federate, name) in [(a, "a"), (b, "b")] {
            coordination.federate_joined(federate, name, "test", &FederationTime(&scratch));
        }
        let state = rti.federation_mut("F").unwrap();
        state.coordination = coordination;
        state.request_federation_save(a, "S", None).unwrap();
        for federate in [a, b] {
            state.federate_save_begun(federate).unwrap();
            state.federate_save_complete(federate, true).unwrap();
        }
        // The removal of the object instance of c is staged for a, which is saving, when the save ends.
        resign::resign(state, c, ResignAction::DeleteObjects);
        rti.commit_deliveries("F");
        assert_eq!(kinds(&mut rti, 1), ["initiate save", "saved", "remove"]);
        assert_eq!(kinds(&mut rti, 2), ["initiate save", "saved"]);

        let bytes = rti.snapshot_store().load("F", "S").unwrap().expect("a snapshot");
        let snapshot = crate::coordination::Snapshot::decode(&bytes).unwrap();
        let saved: Federation = postcard::from_bytes(&snapshot.federation_state).unwrap();
        assert!(saved.objects.get(instance).is_none(), "the instance was deleted before the save ended");
        assert_eq!(saved.hold.waiting(a), 1, "and a will learn it after a restore");

        // After a restore the saved callback is delivered again, behind the end of the restore.
        request_federation_restore(&mut rti, "F", b, "S").unwrap();
        let state = rti.federation_mut("F").unwrap();
        assert_eq!(state.hold.waiting(a), 1);
        for federate in [a, b] {
            state.federate_restore_complete(federate, true).unwrap();
        }
        rti.commit_deliveries("F");
        assert_eq!(kinds(&mut rti, 1), ["restore begun", "initiate restore", "restored", "remove"]);
        assert_eq!(kinds(&mut rti, 2), ["restore accepted", "restore begun", "initiate restore", "restored"]);
        assert!(rti.federation("F").unwrap().hold.is_empty());
    }

    #[test]
    fn a_refused_replacement_changes_nothing() {
        let (mut rti, [a, b, c]) = rti();
        save(&mut rti, &[a, b, c], "S");
        for conn in 1..=3 {
            rti.take_callbacks(conn);
        }
        let bytes = rti.snapshot_store().load("F", "S").unwrap().expect("a snapshot");
        let snapshot = crate::coordination::Snapshot::decode(&bytes).unwrap();
        let before = rti.federation("F").unwrap().clone();
        let plan = |pairs: &[(FederateHandle, FederateHandle)]| -> Vec<RestoreAssignment> {
            pairs
                .iter()
                .map(|(pre, post)| RestoreAssignment {
                    pre_restore: *pre,
                    post_restore: *post,
                    name: "x".into(),
                    federate_type: "test".into(),
                })
                .collect()
        };
        let replace = |rti: &mut Rti, state: &[u8], plan: &[RestoreAssignment]| {
            let (federation, connections, _) = rti.coordination_parts("F").unwrap();
            FederationHost { federation, connections }.replace_state(state, plan)
        };

        assert!(replace(&mut rti, b"garbage", &plan(&[(a, a), (b, b), (c, c)])).is_err());
        let state = &snapshot.federation_state;
        assert!(replace(&mut rti, state, &plan(&[(a, a), (b, b)])).is_err(), "a saved federate is left");
        assert!(replace(&mut rti, state, &plan(&[(a, a), (b, b), (c, c), (FederateHandle(9), c)])).is_err());
        assert!(replace(&mut rti, state, &plan(&[(a, a), (b, b), (FederateHandle(9), c)])).is_err());
        // The connection of c is not joined as c any more.
        rti.connection_mut(3).unwrap().leave();
        assert!(replace(&mut rti, state, &plan(&[(a, b), (b, a), (c, c)])).is_err());
        assert_eq!(rti.federation("F").unwrap(), &before);
        assert_eq!(rti.connection(1).unwrap().membership().map(|m| m.federate), Some(a));

        // With the membership back, the same plan is carried out: a and b swap their saved federates.
        rti.connection_mut(3).unwrap().join(Membership { federation: "F".into(), federate: c });
        replace(&mut rti, state, &plan(&[(a, b), (b, a), (c, c)])).unwrap();
        assert_eq!(rti.connection(1).unwrap().membership().map(|m| m.federate), Some(b));
        assert_eq!(rti.connection(2).unwrap().membership().map(|m| m.federate), Some(a));
        let after = rti.federation("F").unwrap();
        assert_eq!(after.federate(a).map(|f| f.conn()), Some(2));
        assert_eq!(after.federate(b).map(|f| f.conn()), Some(1));
        assert_eq!(after.federate(b).map(|f| f.name()), Some("b"), "the saved name stays with the handle");
    }

    #[test]
    fn a_restore_keeps_the_larger_handle_counter() {
        let (mut rti, [a, b, c]) = rti();
        save(&mut rti, &[a, b, c], "S");
        // c resigns and another federate joins on its connection with handle 4.
        let state = rti.federation_mut("F").unwrap();
        resign::resign(state, c, ResignAction::NoAction);
        let d = state.add_federate(Some("d".into()), "test".into(), 3, Vec::new()).unwrap();
        assert_eq!(d, FederateHandle(4));
        rti.connection_mut(3).unwrap().join(Membership { federation: "F".into(), federate: d });
        rti.commit_deliveries("F");
        for conn in 1..=3 {
            rti.take_callbacks(conn);
        }

        request_federation_restore(&mut rti, "F", d, "S").unwrap();
        rti.commit_deliveries("F");
        assert_eq!(kinds(&mut rti, 3), ["restore accepted", "restore begun", "initiate restore"]);
        assert_eq!(kinds(&mut rti, 1), ["restore begun", "initiate restore"]);
        assert_eq!(rti.connection(3).unwrap().membership().map(|m| m.federate), Some(c));
        let state = rti.federation_mut("F").unwrap();
        assert!(state.restore_in_progress(c) && state.restore_in_progress_for_join());
        for federate in [a, b, c] {
            state.federate_restore_complete(federate, true).unwrap();
        }
        assert!(!state.restore_in_progress(c));
        assert!(state.federate_handle_was_assigned(d), "the handle used before the restore stays assigned");
        let next = state.add_federate(None, "test".into(), 9, Vec::new()).unwrap();
        assert_eq!(next, FederateHandle(5), "no handle is given out twice");

        let error = request_federation_restore(&mut rti, "nowhere", a, "S").unwrap_err();
        assert_eq!(error.kind, ExceptionKind::RTIinternalError);
        settle(&mut rti, "nowhere");
    }

    #[test]
    fn a_store_given_by_the_host_is_used() {
        let (mut rti, [a, b, c]) = rti();
        let mut store = MemorySnapshotStore::new();
        store.store("F", "elsewhere", b"not a snapshot").unwrap();
        rti.set_snapshot_store(Box::new(store));
        save(&mut rti, &[a, b, c], "S");
        assert_eq!(rti.snapshot_store().exists("F", "S"), Ok(true));
        assert_eq!(rti.snapshot_store().exists("F", "elsewhere"), Ok(true));
        assert_eq!(rti.snapshot_store_mut().delete("F", "S"), Ok(true));
        request_federation_restore(&mut rti, "F", a, "S").unwrap();
        rti.commit_deliveries("F");
        assert_eq!(kinds(&mut rti, 1), ["initiate save", "saved", "restore refused"]);
    }
}
