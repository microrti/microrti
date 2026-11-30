//! The events the coordination state machines produce: which federate gets which callback.
//!
//! An event names its recipient by the federate handle that is valid once the operation that produced
//! it has returned. This matters for a federation restore, which changes the handles (4.30): everything
//! queued by a successful Request Federation Restore is addressed with post-restore handles.

use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_core::LogicalTime;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{
    RestoreFailureReason, RestoreStatus, SaveFailureReason, SaveStatus, SynchronizationPointFailureReason,
};
use serde::{Deserialize, Serialize};

use crate::convert;
use crate::handles::FederateHandle;

/// One restore status descriptor of Federation Restore Status Response (4.35).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FederateRestoreStatus {
    /// Handle of the federate before the restore.
    pub(crate) pre_restore: FederateHandle,
    /// Handle of the federate after the restore; `None` (a null designator) when the federate takes no
    /// part in a restore.
    pub(crate) post_restore: Option<FederateHandle>,
    /// Restore status of the federate.
    pub(crate) status: RestoreStatus,
}

/// An RTI-initiated service of 4.15 to 4.35 with its arguments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CoordinationCallback {
    /// Confirm Synchronization Point Registration, success (4.15).
    SynchronizationPointRegistrationSucceeded {
        /// Synchronization point label.
        label: String,
    },
    /// Confirm Synchronization Point Registration, failure (4.15).
    SynchronizationPointRegistrationFailed {
        /// Synchronization point label.
        label: String,
        /// Why the registration failed.
        reason: SynchronizationPointFailureReason,
    },
    /// Announce Synchronization Point (4.16).
    AnnounceSynchronizationPoint {
        /// Synchronization point label.
        label: String,
        /// The tag given at registration.
        tag: Bytes,
    },
    /// Federation Synchronized (4.18).
    FederationSynchronized {
        /// Synchronization point label.
        label: String,
        /// Members of the synchronization set that reported an unsuccessful synchronization.
        failed: BTreeSet<FederateHandle>,
    },
    /// Initiate Federate Save (4.20); the alternative with a timestamp when the request had one.
    InitiateFederateSave {
        /// Federation save label.
        label: String,
        /// Timestamp of the save request.
        time: Option<LogicalTime>,
    },
    /// Federation Saved, success (4.23).
    FederationSaved,
    /// Federation Saved, failure (4.23).
    FederationNotSaved {
        /// Why the federation save failed.
        reason: SaveFailureReason,
    },
    /// Federation Save Status Response (4.26).
    FederationSaveStatusResponse {
        /// Every joined federate with its save status, in ascending handle order.
        statuses: Vec<(FederateHandle, SaveStatus)>,
    },
    /// Confirm Federation Restoration Request, success (4.28).
    RequestFederationRestoreSucceeded {
        /// Federation save label.
        label: String,
    },
    /// Confirm Federation Restoration Request, failure (4.28).
    RequestFederationRestoreFailed {
        /// Federation save label.
        label: String,
    },
    /// Federation Restore Begun (4.29).
    FederationRestoreBegun,
    /// Initiate Federate Restore (4.30).
    InitiateFederateRestore {
        /// Federation save label.
        label: String,
        /// Name of the saved federate whose state the recipient restores; its name from now on.
        federate_name: String,
        /// Handle of that saved federate; the handle of the recipient from now on.
        post_restore_handle: FederateHandle,
    },
    /// Federation Restored, success (4.32).
    FederationRestored,
    /// Federation Restored, failure (4.32).
    FederationNotRestored {
        /// Why the federation restore failed.
        reason: RestoreFailureReason,
    },
    /// Federation Restore Status Response (4.35).
    FederationRestoreStatusResponse {
        /// One descriptor per joined federate, in ascending order of the current handle.
        statuses: Vec<FederateRestoreStatus>,
    },
}

impl CoordinationCallback {
    /// Must the callback wait while its recipient is in the Federate Save in Progress or Federate Restore
    /// in Progress state? True for the synchronization point callbacks, whose preconditions (4.15, 4.16,
    /// 4.18) exclude both states; false for the save and restore callbacks, which are the only activity
    /// permitted in these states (4.1.1).
    pub(crate) fn held_during_save_and_restore(&self) -> bool {
        matches!(
            self,
            Self::SynchronizationPointRegistrationSucceeded { .. }
                | Self::SynchronizationPointRegistrationFailed { .. }
                | Self::AnnounceSynchronizationPoint { .. }
                | Self::FederationSynchronized { .. }
        )
    }

    /// The `CallbackRequest` alternative that carries the callback over the Federate Protocol.
    pub(crate) fn to_proto(&self) -> Callback {
        use microrti_proto as proto;
        match self {
            Self::SynchronizationPointRegistrationSucceeded { label } => {
                Callback::SynchronizationPointRegistrationSucceeded(
                    proto::SynchronizationPointRegistrationSucceeded {
                        synchronization_point_label: label.clone(),
                    },
                )
            }
            Self::SynchronizationPointRegistrationFailed { label, reason } => {
                Callback::SynchronizationPointRegistrationFailed(
                    proto::SynchronizationPointRegistrationFailed {
                        synchronization_point_label: label.clone(),
                        reason: *reason as i32,
                    },
                )
            }
            Self::AnnounceSynchronizationPoint { label, tag } => {
                Callback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
                    synchronization_point_label: label.clone(),
                    user_supplied_tag: tag.clone(),
                })
            }
            Self::FederationSynchronized { label, failed } => {
                Callback::FederationSynchronized(proto::FederationSynchronized {
                    synchronization_point_label: label.clone(),
                    failed_to_sync_set: Some(convert::encode_handle_set(failed.iter().copied())),
                })
            }
            Self::InitiateFederateSave { label, time: None } => {
                Callback::InitiateFederateSave(proto::InitiateFederateSave { label: label.clone() })
            }
            Self::InitiateFederateSave { label, time: Some(time) } => {
                Callback::InitiateFederateSaveWithTime(proto::InitiateFederateSaveWithTime {
                    label: label.clone(),
                    time: Some(convert::encode_time(*time)),
                })
            }
            Self::FederationSaved => Callback::FederationSaved(proto::FederationSaved {}),
            Self::FederationNotSaved { reason } => {
                Callback::FederationNotSaved(proto::FederationNotSaved { reason: *reason as i32 })
            }
            Self::FederationSaveStatusResponse { statuses } => {
                let pairs = statuses
                    .iter()
                    .map(|(federate, status)| proto::FederateHandleSaveStatusPair {
                        federate_handle: Some(federate.to_proto()),
                        save_status: *status as i32,
                    })
                    .collect();
                Callback::FederationSaveStatusResponse(proto::FederationSaveStatusResponse {
                    response: Some(proto::FederateHandleSaveStatusPairArray {
                        federate_handle_save_status_pair: pairs,
                    }),
                })
            }
            Self::RequestFederationRestoreSucceeded { label } => {
                Callback::RequestFederationRestoreSucceeded(proto::RequestFederationRestoreSucceeded {
                    label: label.clone(),
                })
            }
            Self::RequestFederationRestoreFailed { label } => {
                Callback::RequestFederationRestoreFailed(proto::RequestFederationRestoreFailed {
                    label: label.clone(),
                })
            }
            Self::FederationRestoreBegun => {
                Callback::FederationRestoreBegun(proto::FederationRestoreBegun {})
            }
            Self::InitiateFederateRestore { label, federate_name, post_restore_handle } => {
                Callback::InitiateFederateRestore(proto::InitiateFederateRestore {
                    label: label.clone(),
                    federate_name: federate_name.clone(),
                    post_restore_federate_handle: Some(post_restore_handle.to_proto()),
                })
            }
            Self::FederationRestored => Callback::FederationRestored(proto::FederationRestored {}),
            Self::FederationNotRestored { reason } => {
                Callback::FederationNotRestored(proto::FederationNotRestored { reason: *reason as i32 })
            }
            Self::FederationRestoreStatusResponse { statuses } => {
                let descriptors = statuses
                    .iter()
                    .map(|status| proto::FederateRestoreStatus {
                        pre_restore_handle: Some(status.pre_restore.to_proto()),
                        post_restore_handle: status.post_restore.map(FederateHandle::to_proto),
                        restore_status: status.status as i32,
                    })
                    .collect();
                Callback::FederationRestoreStatusResponse(proto::FederationRestoreStatusResponse {
                    response: Some(proto::FederateRestoreStatusArray {
                        federate_restore_status: descriptors,
                    }),
                })
            }
        }
    }
}

/// A callback for one federate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CoordinationEvent {
    /// The recipient, by the handle valid after the operation that produced the event.
    pub(crate) federate: FederateHandle,
    /// The callback to invoke.
    pub(crate) callback: CoordinationCallback,
}

/// Events in the order in which they have to be delivered.
pub(crate) type Events = Vec<CoordinationEvent>;

/// Queues `callback` for `federate`.
pub(crate) fn emit(out: &mut Events, federate: FederateHandle, callback: CoordinationCallback) {
    out.push(CoordinationEvent { federate, callback });
}

/// Queues the same callback for every federate of `recipients`, in the order of the iterator.
pub(crate) fn emit_all(
    out: &mut Events,
    recipients: impl IntoIterator<Item = FederateHandle>,
    callback: &CoordinationCallback,
) {
    for federate in recipients {
        emit(out, federate, callback.clone());
    }
}

#[cfg(test)]
mod tests {
    use microrti_proto as proto;

    use super::*;

    const A: FederateHandle = FederateHandle(1);
    const B: FederateHandle = FederateHandle(2);

    fn handle(h: FederateHandle) -> Option<proto::FederateHandle> {
        Some(proto::FederateHandle { data: Bytes::copy_from_slice(&h.0.to_be_bytes()) })
    }

    #[test]
    fn synchronization_callbacks_map_to_their_protobuf_alternatives() {
        let succeeded = CoordinationCallback::SynchronizationPointRegistrationSucceeded { label: "L".into() };
        assert_eq!(
            succeeded.to_proto(),
            Callback::SynchronizationPointRegistrationSucceeded(
                proto::SynchronizationPointRegistrationSucceeded { synchronization_point_label: "L".into() }
            )
        );
        let failed = CoordinationCallback::SynchronizationPointRegistrationFailed {
            label: "L".into(),
            reason: SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined,
        };
        assert_eq!(
            failed.to_proto(),
            Callback::SynchronizationPointRegistrationFailed(proto::SynchronizationPointRegistrationFailed {
                synchronization_point_label: "L".into(),
                reason: 1,
            })
        );
        let announce = CoordinationCallback::AnnounceSynchronizationPoint {
            label: "L".into(),
            tag: Bytes::from_static(b"tag"),
        };
        assert_eq!(
            announce.to_proto(),
            Callback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
                synchronization_point_label: "L".into(),
                user_supplied_tag: Bytes::from_static(b"tag"),
            })
        );
        let synchronized = CoordinationCallback::FederationSynchronized {
            label: "L".into(),
            failed: BTreeSet::from([B, A]),
        };
        assert_eq!(
            synchronized.to_proto(),
            Callback::FederationSynchronized(proto::FederationSynchronized {
                synchronization_point_label: "L".into(),
                failed_to_sync_set: Some(proto::FederateHandleSet {
                    federate_handle: vec![handle(A).unwrap(), handle(B).unwrap()]
                }),
            })
        );
        for callback in [succeeded, failed, announce, synchronized] {
            assert!(callback.held_during_save_and_restore(), "{callback:?}");
        }
    }

    #[test]
    fn save_callbacks_map_to_their_protobuf_alternatives() {
        let untimed = CoordinationCallback::InitiateFederateSave { label: "S".into(), time: None };
        assert_eq!(
            untimed.to_proto(),
            Callback::InitiateFederateSave(proto::InitiateFederateSave { label: "S".into() })
        );
        let timed = CoordinationCallback::InitiateFederateSave {
            label: "S".into(),
            time: Some(LogicalTime::Integer64(5)),
        };
        assert_eq!(
            timed.to_proto(),
            Callback::InitiateFederateSaveWithTime(proto::InitiateFederateSaveWithTime {
                label: "S".into(),
                time: Some(proto::LogicalTime { data: Bytes::copy_from_slice(&5i64.to_be_bytes()) }),
            })
        );
        let saved = CoordinationCallback::FederationSaved;
        assert_eq!(saved.to_proto(), Callback::FederationSaved(proto::FederationSaved {}));
        let not_saved = CoordinationCallback::FederationNotSaved { reason: SaveFailureReason::SaveAborted };
        assert_eq!(
            not_saved.to_proto(),
            Callback::FederationNotSaved(proto::FederationNotSaved { reason: 5 })
        );
        let status = CoordinationCallback::FederationSaveStatusResponse {
            statuses: vec![(A, SaveStatus::FederateSaving), (B, SaveStatus::NoSaveInProgress)],
        };
        assert_eq!(
            status.to_proto(),
            Callback::FederationSaveStatusResponse(proto::FederationSaveStatusResponse {
                response: Some(proto::FederateHandleSaveStatusPairArray {
                    federate_handle_save_status_pair: vec![
                        proto::FederateHandleSaveStatusPair { federate_handle: handle(A), save_status: 2 },
                        proto::FederateHandleSaveStatusPair { federate_handle: handle(B), save_status: 0 },
                    ],
                }),
            })
        );
        for callback in [untimed, timed, saved, not_saved, status] {
            assert!(!callback.held_during_save_and_restore(), "{callback:?}");
        }
    }

    #[test]
    fn restore_callbacks_map_to_their_protobuf_alternatives() {
        let succeeded = CoordinationCallback::RequestFederationRestoreSucceeded { label: "S".into() };
        assert_eq!(
            succeeded.to_proto(),
            Callback::RequestFederationRestoreSucceeded(proto::RequestFederationRestoreSucceeded {
                label: "S".into()
            })
        );
        let failed = CoordinationCallback::RequestFederationRestoreFailed { label: "S".into() };
        assert_eq!(
            failed.to_proto(),
            Callback::RequestFederationRestoreFailed(proto::RequestFederationRestoreFailed {
                label: "S".into()
            })
        );
        let begun = CoordinationCallback::FederationRestoreBegun;
        assert_eq!(begun.to_proto(), Callback::FederationRestoreBegun(proto::FederationRestoreBegun {}));
        let initiate = CoordinationCallback::InitiateFederateRestore {
            label: "S".into(),
            federate_name: "saved".into(),
            post_restore_handle: B,
        };
        assert_eq!(
            initiate.to_proto(),
            Callback::InitiateFederateRestore(proto::InitiateFederateRestore {
                label: "S".into(),
                federate_name: "saved".into(),
                post_restore_federate_handle: handle(B),
            })
        );
        let restored = CoordinationCallback::FederationRestored;
        assert_eq!(restored.to_proto(), Callback::FederationRestored(proto::FederationRestored {}));
        let not_restored = CoordinationCallback::FederationNotRestored {
            reason: RestoreFailureReason::FederateResignedDuringRestore,
        };
        assert_eq!(
            not_restored.to_proto(),
            Callback::FederationNotRestored(proto::FederationNotRestored { reason: 2 })
        );
        let status = CoordinationCallback::FederationRestoreStatusResponse {
            statuses: vec![
                FederateRestoreStatus {
                    pre_restore: A,
                    post_restore: Some(B),
                    status: RestoreStatus::FederateRestoring,
                },
                FederateRestoreStatus {
                    pre_restore: B,
                    post_restore: None,
                    status: RestoreStatus::NoRestoreInProgress,
                },
            ],
        };
        assert_eq!(
            status.to_proto(),
            Callback::FederationRestoreStatusResponse(proto::FederationRestoreStatusResponse {
                response: Some(proto::FederateRestoreStatusArray {
                    federate_restore_status: vec![
                        proto::FederateRestoreStatus {
                            pre_restore_handle: handle(A),
                            post_restore_handle: handle(B),
                            restore_status: 4,
                        },
                        proto::FederateRestoreStatus {
                            pre_restore_handle: handle(B),
                            post_restore_handle: None,
                            restore_status: 0,
                        },
                    ],
                }),
            })
        );
        for callback in [succeeded, failed, begun, initiate, restored, not_restored, status] {
            assert!(!callback.held_during_save_and_restore(), "{callback:?}");
        }
    }

    #[test]
    fn emit_all_keeps_the_order_of_the_recipients() {
        let mut out = Events::new();
        emit(&mut out, B, CoordinationCallback::FederationRestoreBegun);
        emit_all(&mut out, [A, B], &CoordinationCallback::FederationSaved);
        let recipients: Vec<_> = out.iter().map(|e| e.federate).collect();
        assert_eq!(recipients, [B, A, B]);
        assert_eq!(out[1].callback, CoordinationCallback::FederationSaved);
    }
}
