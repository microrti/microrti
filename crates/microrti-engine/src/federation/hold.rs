//! Callbacks that wait while their federate saves or restores (4.1.1, 4.1.2).
//!
//! A joined federate in the Federate Save in Progress or Federate Restore in Progress state is only
//! invoked for the save or the restore itself. Every other callback for it waits in a queue of its own
//! and is released, in the order it was delivered, behind the callback that ends the state (Federation
//! Saved †, Federation Restored †).
//!
//! # The one call
//!
//! The layer sits in the commit path. `Federation::take_staged_deliveries` (`delivery.rs`) passes what
//! the running service has staged through it before resolving the connections:
//!
//! ```ignore
//! let staged = std::mem::take(&mut self.delivery.staged);
//! let staged = self.hold_back(staged); // HOLD: this line
//! ```
//!
//! Whatever `deliver` decides (immediate delivery or one of the queues of time management), a callback
//! reaches a federate through the staged list, so nothing else has to know about the hold. The decision
//! is taken at commit time, with the save and restore state the service leaves behind: a callback staged
//! before the federate was instructed to save in the same service waits too.
//!
//! # Snapshots
//!
//! [`Hold`] is a field of `Federation` and therefore part of a snapshot: the messages other federates
//! sent while a federate was saving are saved with the federation execution and delivered after a
//! restore, when Federation Restored † releases the queues again. The queues of the federation execution
//! that is replaced by a restore go with it (4.1.2).

use std::collections::{BTreeMap, BTreeSet};

use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use crate::handles::FederateHandle;

/// The callbacks waiting for the end of a federation save or restore, per federate.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Hold {
    /// In delivery order. A federate without waiting callbacks has no entry.
    queues: BTreeMap<FederateHandle, Vec<Callback>>,
}

impl Hold {
    /// Number of callbacks waiting for a federate.
    #[cfg_attr(not(test), allow(dead_code))] // read by MOM (clause 11) and by the tests
    pub(crate) fn waiting(&self, federate: FederateHandle) -> usize {
        self.queues.get(&federate).map_or(0, Vec::len)
    }

    /// True when no callback waits.
    pub(crate) fn is_empty(&self) -> bool {
        self.queues.is_empty()
    }

    /// Drops what waits for a federate that is no longer joined.
    pub(crate) fn forget(&mut self, federate: FederateHandle) {
        self.queues.remove(&federate);
    }
}

/// The RTI-initiated services of a save or a restore (4.20, 4.23, 4.26, 4.28 to 4.30, 4.32, 4.35): the
/// only activity with a federate in the two states, so they never wait.
fn belongs_to_save_or_restore(callback: &Callback) -> bool {
    matches!(
        callback,
        Callback::InitiateFederateSave(_)
            | Callback::InitiateFederateSaveWithTime(_)
            | Callback::FederationSaved(_)
            | Callback::FederationNotSaved(_)
            | Callback::FederationSaveStatusResponse(_)
            | Callback::RequestFederationRestoreSucceeded(_)
            | Callback::RequestFederationRestoreFailed(_)
            | Callback::FederationRestoreBegun(_)
            | Callback::InitiateFederateRestore(_)
            | Callback::FederationRestored(_)
            | Callback::FederationNotRestored(_)
            | Callback::FederationRestoreStatusResponse(_)
    )
}

/// The callbacks that take a federate out of the save or restore state (4.23, 4.32).
fn ends_save_or_restore(callback: &Callback) -> bool {
    matches!(
        callback,
        Callback::FederationSaved(_)
            | Callback::FederationNotSaved(_)
            | Callback::FederationRestored(_)
            | Callback::FederationNotRestored(_)
    )
}

impl Federation {
    /// Filters the callbacks a service has staged, in delivery order, and returns the ones that leave
    /// now:
    ///
    /// * a callback of the save or restore itself always leaves;
    /// * another callback waits when its federate is in the save or restore state, when the federate
    ///   leaves that state with a callback of this very list (it was staged while the state lasted) or
    ///   when older callbacks still wait for the federate;
    /// * the queue of every federate that is in neither state is released behind the callbacks that
    ///   leave directly.
    ///
    /// A federate that neither saves nor restores gets its callbacks unchanged and in the same order.
    pub(crate) fn hold_back(
        &mut self,
        staged: Vec<(FederateHandle, Callback)>,
    ) -> Vec<(FederateHandle, Callback)> {
        let leaving: BTreeSet<FederateHandle> = staged
            .iter()
            .filter(|(_, callback)| ends_save_or_restore(callback))
            .map(|(federate, _)| *federate)
            .collect();
        if self.hold.is_empty() && leaving.is_empty() && !self.coordination.callbacks_held_anywhere() {
            return staged;
        }
        let mut out = Vec::with_capacity(staged.len());
        for (federate, callback) in staged {
            let waits = !belongs_to_save_or_restore(&callback)
                && (self.coordination.callbacks_held(federate)
                    || leaving.contains(&federate)
                    || self.hold.queues.contains_key(&federate));
            if waits {
                self.hold.queues.entry(federate).or_default().push(callback);
            } else {
                out.push((federate, callback));
            }
        }
        let released: Vec<FederateHandle> = self
            .hold
            .queues
            .keys()
            .copied()
            .filter(|federate| !self.coordination.callbacks_held(*federate))
            .collect();
        for federate in released {
            let queue = self.hold.queues.remove(&federate).unwrap_or_default();
            out.extend(queue.into_iter().map(|callback| (federate, callback)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use microrti_fom::ResignAction;
    use microrti_proto as proto;

    use super::*;
    use crate::federation::delivery::DeliveryClass;
    use crate::federation::resign;
    use crate::federation::tests::restaurant;

    fn discovery(name: &str) -> Callback {
        Callback::DiscoverObjectInstance(proto::DiscoverObjectInstance {
            object_instance_name: name.to_owned(),
            ..Default::default()
        })
    }

    fn names(callbacks: &[(u64, Callback)], conn: u64) -> Vec<String> {
        callbacks
            .iter()
            .filter(|(to, _)| *to == conn)
            .map(|(_, callback)| match callback {
                Callback::DiscoverObjectInstance(message) => message.object_instance_name.clone(),
                Callback::InitiateFederateSave(_) => "initiate".to_owned(),
                Callback::FederationNotSaved(_) => "not saved".to_owned(),
                Callback::FederationSaveStatusResponse(_) => "status".to_owned(),
                Callback::FederationSynchronized(_) => "synchronized".to_owned(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn nothing_waits_without_a_save_or_a_restore() {
        let (mut federation, [a, b, _]) = restaurant();
        federation.deliver(b, discovery("1"), DeliveryClass::Callback);
        federation.deliver(a, discovery("2"), DeliveryClass::Callback);
        federation.deliver(b, discovery("3"), DeliveryClass::Callback);
        let committed = federation.take_staged_deliveries();
        assert_eq!(committed, [(2, discovery("1")), (1, discovery("2")), (2, discovery("3"))]);
        assert!(federation.hold.is_empty());
    }

    #[test]
    fn callbacks_wait_for_the_end_of_the_save_and_keep_their_order() {
        let (mut federation, [a, b, c]) = restaurant();
        federation.request_federation_save(a, "S", None).unwrap();
        let committed = federation.take_staged_deliveries();
        assert_eq!(names(&committed, 1), ["initiate"]);
        assert_eq!(names(&committed, 2), ["initiate"]);

        federation.deliver(b, discovery("1"), DeliveryClass::Callback);
        federation.deliver(c, discovery("2"), DeliveryClass::Callback);
        assert!(federation.take_staged_deliveries().is_empty());
        federation.deliver(b, discovery("3"), DeliveryClass::Callback);
        federation.query_federation_save_status(b).unwrap();
        let committed = federation.take_staged_deliveries();
        assert_eq!(committed.len(), 1, "only the callback of the save leaves");
        assert_eq!(names(&committed, 2), ["status"]);
        assert_eq!(
            (federation.hold.waiting(a), federation.hold.waiting(b), federation.hold.waiting(c)),
            (0, 2, 1)
        );

        // A callback staged by the service that ends the save comes behind the end of the save too.
        federation.deliver(b, discovery("4"), DeliveryClass::Callback);
        federation.abort_federation_save(c).unwrap();
        federation.deliver(a, discovery("5"), DeliveryClass::Callback);
        let committed = federation.take_staged_deliveries();
        assert_eq!(names(&committed, 1), ["not saved", "5"]);
        assert_eq!(names(&committed, 2), ["not saved", "1", "3", "4"]);
        assert_eq!(names(&committed, 3), ["not saved", "2"]);
        assert!(federation.hold.is_empty());

        federation.deliver(b, discovery("6"), DeliveryClass::Callback);
        assert_eq!(federation.take_staged_deliveries(), [(2, discovery("6"))]);
    }

    #[test]
    fn synchronization_callbacks_wait_like_any_other() {
        let (mut federation, [a, b, c]) = restaurant();
        federation.register_synchronization_point(a, "L", bytes::Bytes::new(), None).unwrap();
        federation.synchronization_point_achieved(a, "L", true).unwrap();
        federation.synchronization_point_achieved(b, "L", true).unwrap();
        federation.take_staged_deliveries();
        federation.request_federation_save(a, "S", None).unwrap();
        federation.take_staged_deliveries();

        // c was the last federate moving to the point: its resignation synchronizes the federation.
        resign::resign(&mut federation, c, ResignAction::NoAction);
        assert!(federation.take_staged_deliveries().is_empty());
        assert_eq!((federation.hold.waiting(a), federation.hold.waiting(b)), (1, 1));
        federation.abort_federation_save(a).unwrap();
        let committed = federation.take_staged_deliveries();
        assert_eq!(names(&committed, 1), ["not saved", "synchronized"]);
        assert_eq!(names(&committed, 2), ["not saved", "synchronized"]);
    }

    #[test]
    fn a_federate_that_leaves_takes_its_queue_with_it() {
        let (mut federation, [a, b, c]) = restaurant();
        federation.request_federation_save(a, "S", None).unwrap();
        federation.take_staged_deliveries();
        federation.deliver(b, discovery("1"), DeliveryClass::Callback);
        federation.deliver(c, discovery("2"), DeliveryClass::Callback);
        federation.take_staged_deliveries();
        assert_eq!(federation.hold.waiting(b), 1);

        resign::resign(&mut federation, b, ResignAction::NoAction);
        assert_eq!(federation.hold.waiting(b), 0);
        assert_eq!(federation.hold.waiting(c), 1);
        assert!(federation.take_staged_deliveries().is_empty(), "a and c have not reported yet");
    }

    #[test]
    fn waiting_callbacks_are_part_of_a_snapshot() {
        let (mut federation, [a, b, _]) = restaurant();
        federation.request_federation_save(a, "S", None).unwrap();
        federation.take_staged_deliveries();
        federation.deliver(b, discovery("1"), DeliveryClass::Callback);
        federation.take_staged_deliveries();

        let bytes = postcard::to_stdvec(&federation).expect("serialize");
        let restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored.hold, federation.hold);
        assert_eq!(restored.hold.waiting(b), 1);
    }

    #[test]
    fn the_exempt_callbacks_are_the_ones_of_save_and_restore() {
        let exempt = [
            Callback::InitiateFederateSave(Default::default()),
            Callback::InitiateFederateSaveWithTime(Default::default()),
            Callback::FederationSaved(Default::default()),
            Callback::FederationNotSaved(Default::default()),
            Callback::FederationSaveStatusResponse(Default::default()),
            Callback::RequestFederationRestoreSucceeded(Default::default()),
            Callback::RequestFederationRestoreFailed(Default::default()),
            Callback::FederationRestoreBegun(Default::default()),
            Callback::InitiateFederateRestore(Default::default()),
            Callback::FederationRestored(Default::default()),
            Callback::FederationNotRestored(Default::default()),
            Callback::FederationRestoreStatusResponse(Default::default()),
        ];
        assert!(exempt.iter().all(belongs_to_save_or_restore));
        assert_eq!(exempt.iter().filter(|callback| ends_save_or_restore(callback)).count(), 4);
        let held = [
            discovery("x"),
            Callback::AnnounceSynchronizationPoint(Default::default()),
            Callback::FederationSynchronized(Default::default()),
            Callback::SynchronizationPointRegistrationSucceeded(Default::default()),
            Callback::TimeAdvanceGrant(Default::default()),
            Callback::ReflectAttributeValues(Default::default()),
            Callback::RemoveObjectInstance(Default::default()),
        ];
        assert!(!held.iter().any(belongs_to_save_or_restore));
        assert!(!held.iter().any(ends_save_or_restore));
    }
}
