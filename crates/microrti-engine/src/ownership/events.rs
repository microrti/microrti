//! What the ownership operations produce: the RTI-initiated services of 7.4 to 7.18 with their
//! recipients, and the list of instance attributes whose owner changed.
//!
//! Within one operation, callbacks are grouped by recipient, kind, tag and origin. Offers,
//! confirmation requests and release requests that carry a pending negotiation are grouped by
//! the original invocation, not by the federate or tag alone (7.1.5). A notification of a completed
//! transfer is grouped by the current divestiture service, not by earlier acquisition requests (7.7).
//! Callbacks keep the order in which their first attribute was produced; attributes are visited in
//! ascending handle order.

use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::state::Owner;
use crate::convert;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle};

/// An RTI-initiated ownership service with its arguments, for one object instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum OwnershipCallback {
    /// Request Attribute Ownership Assumption † (7.4).
    RequestAttributeOwnershipAssumption {
        /// The offered instance attributes.
        attributes: BTreeSet<AttributeHandle>,
        /// The tag of the divestiture that made them available.
        tag: Bytes,
    },
    /// Request Divestiture Confirmation † (7.5).
    RequestDivestitureConfirmation {
        /// The instance attributes for which a new owner was found.
        attributes: BTreeSet<AttributeHandle>,
        /// The tag of the acquisition request that found it.
        tag: Bytes,
    },
    /// Attribute Ownership Acquisition Notification † (7.7).
    AttributeOwnershipAcquisitionNotification {
        /// The instance attributes the recipient owns from now on.
        attributes: BTreeSet<AttributeHandle>,
        /// The tag of the divestiture that released them.
        tag: Bytes,
    },
    /// Attribute Ownership Unavailable † (7.10).
    AttributeOwnershipUnavailable {
        /// The instance attributes the recipient does not get.
        attributes: BTreeSet<AttributeHandle>,
        /// The tag of Attribute Ownership Release Denied; empty when the RTI decided.
        tag: Bytes,
    },
    /// Request Attribute Ownership Release † (7.11).
    RequestAttributeOwnershipRelease {
        /// The instance attributes another federate asks for.
        attributes: BTreeSet<AttributeHandle>,
        /// The tag of its Attribute Ownership Acquisition.
        tag: Bytes,
    },
    /// Confirm Attribute Ownership Acquisition Cancellation † (7.16).
    ConfirmAttributeOwnershipAcquisitionCancellation {
        /// The instance attributes the recipient no longer tries to acquire.
        attributes: BTreeSet<AttributeHandle>,
    },
    /// Inform Attribute Ownership † (7.18). The Federate Protocol has one message per kind of owner:
    /// `InformAttributeOwnership`, `AttributeIsOwnedByRTI` and `AttributeIsNotOwned`.
    InformAttributeOwnership {
        /// The queried instance attributes that have this owner.
        attributes: BTreeSet<AttributeHandle>,
        /// Their owner.
        owner: Owner,
    },
}

impl OwnershipCallback {
    /// The instance attributes the callback is about.
    pub(crate) fn attributes(&self) -> &BTreeSet<AttributeHandle> {
        match self {
            Self::RequestAttributeOwnershipAssumption { attributes, .. }
            | Self::RequestDivestitureConfirmation { attributes, .. }
            | Self::AttributeOwnershipAcquisitionNotification { attributes, .. }
            | Self::AttributeOwnershipUnavailable { attributes, .. }
            | Self::RequestAttributeOwnershipRelease { attributes, .. }
            | Self::ConfirmAttributeOwnershipAcquisitionCancellation { attributes }
            | Self::InformAttributeOwnership { attributes, .. } => attributes,
        }
    }

    /// The user-supplied tag, for the callbacks that have one.
    pub(crate) fn tag(&self) -> Option<&Bytes> {
        match self {
            Self::RequestAttributeOwnershipAssumption { tag, .. }
            | Self::RequestDivestitureConfirmation { tag, .. }
            | Self::AttributeOwnershipAcquisitionNotification { tag, .. }
            | Self::AttributeOwnershipUnavailable { tag, .. }
            | Self::RequestAttributeOwnershipRelease { tag, .. } => Some(tag),
            Self::ConfirmAttributeOwnershipAcquisitionCancellation { .. }
            | Self::InformAttributeOwnership { .. } => None,
        }
    }

    /// The `CallbackRequest` alternative that carries the callback for this object instance.
    pub(crate) fn to_proto(&self, instance: ObjectInstanceHandle) -> Callback {
        let object_instance = Some(instance.to_proto());
        let set = |attributes: &BTreeSet<AttributeHandle>| -> Option<proto::AttributeHandleSet> {
            Some(convert::encode_handle_set(attributes.iter().copied()))
        };
        match self {
            Self::RequestAttributeOwnershipAssumption { attributes, tag } => {
                Callback::RequestAttributeOwnershipAssumption(proto::RequestAttributeOwnershipAssumption {
                    object_instance,
                    offered_attributes: set(attributes),
                    user_supplied_tag: tag.clone(),
                })
            }
            Self::RequestDivestitureConfirmation { attributes, tag } => {
                Callback::RequestDivestitureConfirmation(proto::RequestDivestitureConfirmation {
                    object_instance,
                    released_attributes: set(attributes),
                    user_supplied_tag: tag.clone(),
                })
            }
            Self::AttributeOwnershipAcquisitionNotification { attributes, tag } => {
                Callback::AttributeOwnershipAcquisitionNotification(
                    proto::AttributeOwnershipAcquisitionNotification {
                        object_instance,
                        secured_attributes: set(attributes),
                        user_supplied_tag: tag.clone(),
                    },
                )
            }
            Self::AttributeOwnershipUnavailable { attributes, tag } => {
                Callback::AttributeOwnershipUnavailable(proto::AttributeOwnershipUnavailable {
                    object_instance,
                    attributes: set(attributes),
                    user_supplied_tag: tag.clone(),
                })
            }
            Self::RequestAttributeOwnershipRelease { attributes, tag } => {
                Callback::RequestAttributeOwnershipRelease(proto::RequestAttributeOwnershipRelease {
                    object_instance,
                    candidate_attributes: set(attributes),
                    user_supplied_tag: tag.clone(),
                })
            }
            Self::ConfirmAttributeOwnershipAcquisitionCancellation { attributes } => {
                Callback::ConfirmAttributeOwnershipAcquisitionCancellation(
                    proto::ConfirmAttributeOwnershipAcquisitionCancellation {
                        object_instance,
                        attributes: set(attributes),
                    },
                )
            }
            Self::InformAttributeOwnership { attributes, owner } => match owner {
                Owner::Federate(federate) => {
                    Callback::InformAttributeOwnership(proto::InformAttributeOwnership {
                        object_instance,
                        attributes: set(attributes),
                        federate: Some(federate.to_proto()),
                    })
                }
                Owner::Rti => Callback::AttributeIsOwnedByRti(proto::AttributeIsOwnedByRti {
                    object_instance,
                    attributes: set(attributes),
                }),
                Owner::Unowned => Callback::AttributeIsNotOwned(proto::AttributeIsNotOwned {
                    object_instance,
                    attributes: set(attributes),
                }),
            },
        }
    }
}

/// One callback for one joined federate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnershipEvent {
    /// The federate at which the RTI invokes the service.
    pub(crate) recipient: FederateHandle,
    /// The service and its arguments.
    pub(crate) callback: OwnershipCallback,
}

/// An instance attribute whose owner is different after an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnershipChange {
    /// The instance attribute.
    pub(crate) attribute: AttributeHandle,
    /// The owner before the operation.
    pub(crate) previous: Owner,
    /// The owner after the operation.
    pub(crate) current: Owner,
    /// True when one federate handed the attribute to the next with Confirm Divestiture (7.6) or
    /// Attribute Ownership Divestiture If Wanted (7.13): for scope the attribute counts as
    /// continuously owned (7.1.2.1). False for every change to or from unowned or the RTI, and for a
    /// change of owner that went through the unowned state (7.2, 5.3, resignation, MOM).
    pub(crate) continuous: bool,
}

/// The result of ownership operations on one object instance: callbacks in delivery order and owner
/// changes in ascending attribute order per operation. Several operations may append to one value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// The callbacks to deliver, in this order.
    pub(crate) events: Vec<OwnershipEvent>,
    /// The instance attributes that changed owner; each is listed once per operation, with the owner
    /// before and after it (an attribute handed from one federate to the next is one change).
    pub(crate) changes: Vec<OwnershipChange>,
}

impl Outcome {
    /// Whether the operations had no visible effect: no callback, no change of owner.
    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty() && self.changes.is_empty()
    }

    /// The callbacks for one federate, in delivery order.
    pub(crate) fn callbacks_for(&self, federate: FederateHandle) -> impl Iterator<Item = &OwnershipCallback> {
        self.events.iter().filter(move |event| event.recipient == federate).map(|event| &event.callback)
    }

    /// The instance attributes this federate owns now and did not own before.
    pub(crate) fn acquired_by(&self, federate: FederateHandle) -> BTreeSet<AttributeHandle> {
        let gained = |change: &&OwnershipChange| change.current == Owner::Federate(federate);
        self.changes.iter().filter(gained).map(|change| change.attribute).collect()
    }

    /// The instance attributes this federate owned before and does not own any more.
    pub(crate) fn lost_by(&self, federate: FederateHandle) -> BTreeSet<AttributeHandle> {
        let lost = |change: &&OwnershipChange| change.previous == Owner::Federate(federate);
        self.changes.iter().filter(lost).map(|change| change.attribute).collect()
    }
}

/// The kind of a callback while it is collected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// 7.4
    Assumption,
    /// 7.5
    DivestitureConfirmation,
    /// 7.7
    AcquisitionNotification,
    /// 7.10
    Unavailable,
    /// 7.11
    Release,
    /// 7.16
    CancellationConfirmed,
    /// 7.18
    Inform(Owner),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Federate(Option<FederateHandle>),
    Acquisition(u64),
    Divestiture(u64),
}

struct Group {
    recipient: FederateHandle,
    kind: Kind,
    origin: Origin,
    tag: Bytes,
    attributes: BTreeSet<AttributeHandle>,
}

/// Collects the effects of one operation and groups the callbacks (see the module documentation).
/// Nothing reaches the [`Outcome`] before [`Batch::finish`], so an operation that fails half way
/// through its checks leaves no trace.
#[derive(Default)]
pub(super) struct Batch {
    groups: Vec<Group>,
    changes: Vec<OwnershipChange>,
}

impl Batch {
    /// One callback of `kind` for `recipient` about one attribute. `origin` is the other federate the
    /// callback speaks for, when there is one.
    pub(super) fn push(
        &mut self,
        recipient: FederateHandle,
        kind: Kind,
        origin: Option<FederateHandle>,
        tag: &Bytes,
        attribute: AttributeHandle,
    ) {
        self.push_with_origin(recipient, kind, Origin::Federate(origin), tag, attribute);
    }

    pub(super) fn push_for_acquisition(
        &mut self,
        recipient: FederateHandle,
        kind: Kind,
        request: u64,
        tag: &Bytes,
        attribute: AttributeHandle,
    ) {
        self.push_with_origin(recipient, kind, Origin::Acquisition(request), tag, attribute);
    }

    pub(super) fn push_divestiture_offer(
        &mut self,
        recipient: FederateHandle,
        request: u64,
        tag: &Bytes,
        attribute: AttributeHandle,
    ) {
        self.push_with_origin(recipient, Kind::Assumption, Origin::Divestiture(request), tag, attribute);
    }

    fn push_with_origin(
        &mut self,
        recipient: FederateHandle,
        kind: Kind,
        origin: Origin,
        tag: &Bytes,
        attribute: AttributeHandle,
    ) {
        let same = |group: &&mut Group| {
            group.recipient == recipient && group.kind == kind && group.origin == origin && group.tag == *tag
        };
        match self.groups.iter_mut().find(same) {
            Some(group) => {
                group.attributes.insert(attribute);
            }
            None => self.groups.push(Group {
                recipient,
                kind,
                origin,
                tag: tag.clone(),
                attributes: BTreeSet::from([attribute]),
            }),
        }
    }

    /// Records that the owner of an attribute changed, if it did.
    pub(super) fn changed(&mut self, change: Option<OwnershipChange>) {
        self.changes.extend(change);
    }

    /// Appends the grouped callbacks and the changes to the outcome.
    pub(super) fn finish(self, out: &mut Outcome) {
        for Group { recipient, kind, tag, attributes, .. } in self.groups {
            let callback = match kind {
                Kind::Assumption => {
                    OwnershipCallback::RequestAttributeOwnershipAssumption { attributes, tag }
                }
                Kind::DivestitureConfirmation => {
                    OwnershipCallback::RequestDivestitureConfirmation { attributes, tag }
                }
                Kind::AcquisitionNotification => {
                    OwnershipCallback::AttributeOwnershipAcquisitionNotification { attributes, tag }
                }
                Kind::Unavailable => OwnershipCallback::AttributeOwnershipUnavailable { attributes, tag },
                Kind::Release => OwnershipCallback::RequestAttributeOwnershipRelease { attributes, tag },
                Kind::CancellationConfirmed => {
                    OwnershipCallback::ConfirmAttributeOwnershipAcquisitionCancellation { attributes }
                }
                Kind::Inform(owner) => OwnershipCallback::InformAttributeOwnership { attributes, owner },
            };
            out.events.push(OwnershipEvent { recipient, callback });
        }
        out.changes.extend(self.changes);
    }
}
