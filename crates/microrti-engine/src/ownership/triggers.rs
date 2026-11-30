//! The transitions that come from outside ownership management: registration (6.8), publication (5.2,
//! 5.3), discovery (6.9), resignation and loss of a federate (4.12, 4.1.6), deletion (6.16, 6.18) and
//! the MOM interaction `HLAmodifyAttributeState` (11.4), plus the predicates the other service groups
//! need.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::ResignAction;

use super::events::{Batch, Outcome, OwnershipChange};
use super::services::{InstanceOwnership, offer, release, settle};
use super::state::{AttributeOwnership, Owner, OwnershipSlot};
use super::view::InstanceView;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle};

/// The initial ownership of a new object instance (6.8, 7.1): the registering federate owns the
/// attributes it publishes at the registered class, the others are unowned. `available` are the
/// available attributes of the registered class.
pub(crate) fn at_registration(
    available: impl IntoIterator<Item = AttributeHandle>,
    registering: FederateHandle,
    published: &BTreeSet<AttributeHandle>,
) -> BTreeMap<AttributeHandle, AttributeOwnership> {
    available
        .into_iter()
        .map(|attribute| {
            let state = AttributeOwnership::at_registration(registering, published.contains(&attribute));
            (attribute, state)
        })
        .collect()
}

/// The instance attributes of one object instance that the federate owns.
pub(crate) fn owned_attributes<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
) -> BTreeSet<AttributeHandle> {
    let owned = |(_, slot): &(&AttributeHandle, &S)| slot.ownership().is_owned_by(federate);
    attributes.iter().filter(owned).map(|(attribute, _)| *attribute).collect()
}

/// Whether the federate owns at least one instance attribute of the object instance.
pub(crate) fn owns_any<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
) -> bool {
    attributes.values().any(|slot| slot.ownership().is_owned_by(federate))
}

/// Whether the federate may delete the object instance (6.16, 7.1.3): it owns the instance attribute
/// `HLAprivilegeToDeleteObject`, whose handle the caller supplies.
pub(crate) fn owns_privilege_to_delete<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
    privilege: AttributeHandle,
) -> bool {
    attributes.get(&privilege).is_some_and(|slot| slot.ownership().is_owned_by(federate))
}

/// The instance attributes of one object instance that the federate is trying to acquire, with
/// either service.
pub(crate) fn pending_acquisitions<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
) -> BTreeSet<AttributeHandle> {
    let acquiring = |(_, slot): &(&AttributeHandle, &S)| slot.ownership().is_acquiring(federate);
    attributes.iter().filter(acquiring).map(|(attribute, _)| *attribute).collect()
}

/// Whether the federate is trying to acquire an instance attribute of the object instance.
pub(crate) fn has_pending_acquisition<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
) -> bool {
    attributes.values().any(|slot| slot.ownership().is_acquiring(federate))
}

/// The precondition of Unpublish Object Class Attributes that depends on ownership (5.3.3 f):
/// `OwnershipAcquisitionPending` when the federate is trying to acquire an instance attribute whose
/// class attribute it wants to unpublish.
///
/// `objects`: the object instances whose known class at the federate is the class of the invocation.
/// `unpublished`: the class attributes that stop being published, `HLAprivilegeToDeleteObject` among
/// them when it is unpublished implicitly; `None` for all attributes of the class.
pub(crate) fn check_unpublish<'t, S: OwnershipSlot + 't>(
    objects: impl IntoIterator<Item = (ObjectInstanceHandle, &'t BTreeMap<AttributeHandle, S>)>,
    federate: FederateHandle,
    unpublished: Option<&BTreeSet<AttributeHandle>>,
) -> RtiResult<()> {
    for (instance, attributes) in objects {
        let blocking = pending_acquisitions(attributes, federate)
            .into_iter()
            .find(|attribute| unpublished.is_none_or(|set| set.contains(attribute)));
        if let Some(attribute) = blocking {
            return Err(RtiError::new(
                ExceptionKind::OwnershipAcquisitionPending,
                format!(
                    "federate {federate} is acquiring attribute {attribute} of object instance {instance}"
                ),
            ));
        }
    }
    Ok(())
}

/// The preconditions of Local Delete Object Instance that depend on ownership (6.18.3 f, g):
/// `FederateOwnsAttributes`, then `OwnershipAcquisitionPending`.
pub(crate) fn check_local_delete<S: OwnershipSlot>(
    attributes: &BTreeMap<AttributeHandle, S>,
    federate: FederateHandle,
) -> RtiResult<()> {
    if let Some(attribute) = owned_attributes(attributes, federate).first() {
        return Err(RtiError::new(
            ExceptionKind::FederateOwnsAttributes,
            format!("federate {federate} owns attribute {attribute} of the object instance"),
        ));
    }
    if let Some(attribute) = pending_acquisitions(attributes, federate).first() {
        return Err(RtiError::new(
            ExceptionKind::OwnershipAcquisitionPending,
            format!("federate {federate} is acquiring attribute {attribute} of the object instance"),
        ));
    }
    Ok(())
}

/// The actions of a resign directive (4.12.1), performed in the order cancel, delete, divest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResignActions {
    /// Cancel all pending ownership acquisitions of the federate (directive 3).
    pub(crate) cancel: bool,
    /// Delete the object instances for which the federate holds the privilege to delete (directive 2).
    pub(crate) delete: bool,
    /// Unconditionally divest all instance attributes the federate owns (directive 1).
    pub(crate) divest: bool,
}

impl ResignActions {
    /// The actions of a directive.
    pub(crate) fn of(directive: ResignAction) -> Self {
        let (cancel, delete, divest) = match directive {
            ResignAction::UnconditionallyDivestAttributes => (false, false, true),
            ResignAction::DeleteObjects => (false, true, false),
            ResignAction::CancelPendingOwnershipAcquisitions => (true, false, false),
            ResignAction::DeleteObjectsThenDivest => (false, true, true),
            ResignAction::CancelThenDeleteThenDivest => (true, true, true),
            ResignAction::NoAction => (false, false, false),
        };
        Self { cancel, delete, divest }
    }
}

/// The preconditions of Resign Federation Execution that depend on ownership (4.12.3 d to f), in the
/// precedence of the exception list:
///
/// * `FederateOwnsAttributes`: the directive does not divest, and the federate owns an instance
///   attribute of an object instance that the directive does not delete (directive 2: an instance for
///   which it does not hold the privilege to delete; directives 3 and 6: any instance).
/// * `OwnershipAcquisitionPending`: the directive does not cancel, and the federate is trying to
///   acquire an instance attribute.
///
/// `objects`: all object instances of the federation execution. `privilege`: the handle of
/// `HLAprivilegeToDeleteObject`. Not called for a lost federate or one resigned through MOM without
/// checks: [`InstanceOwnership::federate_resigned`] settles whatever is left.
pub(crate) fn check_resign<'t, S: OwnershipSlot + 't>(
    objects: impl IntoIterator<Item = (ObjectInstanceHandle, &'t BTreeMap<AttributeHandle, S>)>,
    federate: FederateHandle,
    actions: ResignActions,
    privilege: Option<AttributeHandle>,
) -> RtiResult<()> {
    let mut acquiring = None;
    for (instance, attributes) in objects {
        let deleted = actions.delete
            && privilege.is_some_and(|privilege| owns_privilege_to_delete(attributes, federate, privilege));
        if !actions.divest
            && !deleted
            && let Some(attribute) = owned_attributes(attributes, federate).first()
        {
            return Err(RtiError::new(
                ExceptionKind::FederateOwnsAttributes,
                format!(
                    "federate {federate} owns attribute {attribute} of object instance {instance}, which the resign action does not settle"
                ),
            ));
        }
        if acquiring.is_none()
            && let Some(attribute) = pending_acquisitions(attributes, federate).first()
        {
            acquiring = Some((instance, *attribute));
        }
    }
    match acquiring {
        Some((instance, attribute)) if !actions.cancel => Err(RtiError::new(
            ExceptionKind::OwnershipAcquisitionPending,
            format!(
                "federate {federate} is acquiring attribute {attribute} of object instance {instance}, which the resign action does not cancel"
            ),
        )),
        _ => Ok(()),
    }
}

/// What the resignation of a federate means for one object instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResignEffect {
    /// The object instance stays; the federate owns and acquires nothing of it any more.
    ObjectKept,
    /// The federate holds the privilege to delete and the directive deletes: the caller deletes the
    /// object instance (implied Delete Object Instance, 4.12). Its ownership state was not divested.
    DeleteObject,
}

/// Why the MOM interaction `HLAmodifyAttributeState` has no effect (11.4): reported by the caller with
/// `HLAreportMOMexception`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ModifyStateError {
    /// The designated federate does not know the object instance.
    #[error("the federate does not know the object instance")]
    ObjectInstanceNotKnown,
    /// The attribute is not available at the known class of the object instance at the federate.
    #[error("the attribute is not available at the known class of the object instance")]
    AttributeNotDefined,
    /// The instance attribute is a predefined MOM attribute, which the RTI never gives away.
    #[error("the instance attribute is owned by the RTI")]
    OwnedByRti,
    /// The designated federate does not publish the class attribute at its known class.
    #[error("the federate does not publish the class attribute at its known class of the object instance")]
    AttributeNotPublished,
}

impl<S: OwnershipSlot, V: InstanceView> InstanceOwnership<'_, S, V> {
    /// A federate became eligible to own attributes of this object instance: it started publishing
    /// class attributes at its known class (5.2), or it discovered the instance (6.9). Call it after
    /// the publication or the discovery is visible through the view.
    ///
    /// The federate gets Request Attribute Ownership Assumption † (7.4) for the attributes the RTI is
    /// seeking an owner for (unowned after an unconditional divestiture or a resignation, or in
    /// Waiting for a New Owner to be Found), once per attribute and search, grouped by tag. Attributes
    /// that are unowned for another reason are not offered.
    pub(crate) fn federate_became_eligible(&mut self, federate: FederateHandle, out: &mut Outcome) {
        let view = self.view;
        let mut batch = Batch::default();
        for (attribute, slot) in self.attributes.iter_mut() {
            offer(slot.ownership_mut(), view, *attribute, Some(federate), &mut batch);
        }
        batch.finish(out);
    }

    /// The federate stopped publishing class attributes at its known class of this object instance
    /// (5.3, 7.1.1 b, transition [in "Unpublished"] of Figure 16). `unpublished` as in
    /// [`check_unpublish`], which the caller has passed before.
    ///
    /// The instance attributes among them that the federate owns become unowned at once; a pending
    /// negotiated divestiture ends. One that another federate is acquiring goes to the federate that
    /// asked first (notification with an empty tag). The RTI does not look for an owner of the others.
    pub(crate) fn publication_stopped(
        &mut self,
        federate: FederateHandle,
        unpublished: Option<&BTreeSet<AttributeHandle>>,
        out: &mut Outcome,
    ) {
        let view = self.view;
        let no_tag = Bytes::new();
        let mut batch = Batch::default();
        for (attribute, slot) in self.attributes.iter_mut() {
            let state = slot.ownership_mut();
            if state.is_owned_by(federate) && unpublished.is_none_or(|set| set.contains(attribute)) {
                let change = release(state, view, *attribute, &no_tag, false, &mut batch);
                batch.changed(change);
            }
        }
        batch.finish(out);
    }

    /// The federate leaves the federation execution: Resign Federation Execution (4.12) after
    /// [`check_resign`], a lost federate with its automatic resign directive (4.1.6), or a resignation
    /// through MOM. Call it for every object instance, in ascending handle order.
    ///
    /// `delete_objects`: the directive deletes (2, 4, 5), or the federate is the last one joined (4.12).
    /// `privilege`: the handle of `HLAprivilegeToDeleteObject`.
    ///
    /// In the order of 4.12.1: the pending acquisitions of the federate end silently; when it holds
    /// the privilege to delete and `delete_objects` is set, the answer is [`ResignEffect::DeleteObject`]
    /// and nothing else happens here; otherwise every attribute it owns is divested as by 7.2 with an
    /// empty tag (the federate that asked first gets it, or the RTI looks for an owner). This also
    /// covers what a directive without preconditions, or a lost federate, leaves behind (4.12.4 b).
    pub(crate) fn federate_resigned(
        &mut self,
        federate: FederateHandle,
        delete_objects: bool,
        privilege: Option<AttributeHandle>,
        out: &mut Outcome,
    ) -> ResignEffect {
        for slot in self.attributes.values_mut() {
            slot.ownership_mut().remove_acquirer(federate);
        }
        let deletes = delete_objects
            && privilege
                .is_some_and(|privilege| owns_privilege_to_delete(self.attributes, federate, privilege));
        if deletes {
            return ResignEffect::DeleteObject;
        }
        let view = self.view;
        let no_tag = Bytes::new();
        let mut batch = Batch::default();
        for (attribute, slot) in self.attributes.iter_mut() {
            let state = slot.ownership_mut();
            if state.is_owned_by(federate) {
                let change = release(state, view, *attribute, &no_tag, true, &mut batch);
                batch.changed(change);
            }
            state.forget_asked(federate);
        }
        batch.finish(out);
        ResignEffect::ObjectKept
    }

    /// The object instance is deleted (6.16, or the delete action of a resignation): every attribute
    /// becomes unowned and everything pending ends without a callback; the federates learn it from
    /// Remove Object Instance † (6.17). The changes of owner are appended to `out`.
    pub(crate) fn object_deleted(&mut self, out: &mut Outcome) {
        for (attribute, slot) in self.attributes.iter_mut() {
            let state = slot.ownership_mut();
            let previous = state.owner();
            *state = AttributeOwnership::unowned();
            if previous != Owner::Unowned {
                let current = Owner::Unowned;
                out.changes.push(OwnershipChange {
                    attribute: *attribute,
                    previous,
                    current,
                    continuous: false,
                });
            }
        }
    }

    /// The federate does not know the object instance any more after Local Delete Object Instance
    /// (6.18), which [`check_local_delete`] has allowed. Should it discover the instance again, it
    /// counts as a federate that was never asked to assume ownership.
    pub(crate) fn instance_forgotten(&mut self, federate: FederateHandle) {
        for slot in self.attributes.values_mut() {
            slot.ownership_mut().forget_asked(federate);
        }
    }

    /// The federate stopped knowing the object instance although the instance is still in the
    /// federation execution: it received the Remove Object Instance † of a deletion sent in timestamp
    /// order (6.17.4), or it sent that deletion and reached its timestamp (6.16.4 c). Call it when the
    /// view does not list the federate any more. No callback of clause 7 about the instance can reach
    /// it (they all require that it knows the instance), and only what is its own ends:
    ///
    /// * what it was acquiring is not requested any more, and it counts as never asked to assume
    ///   ownership;
    /// * an attribute it owned leaves it as by Unpublish (5.3): its negotiated divestiture ends, the
    ///   federate that asked first, which still knows the instance, gets the attribute (notification
    ///   with an empty tag) and the requests behind it carry on with the new owner; without a request
    ///   the attribute is unowned and not offered.
    ///
    /// Returns the attributes the federate owned.
    pub(crate) fn knowledge_lost(
        &mut self,
        federate: FederateHandle,
        out: &mut Outcome,
    ) -> BTreeSet<AttributeHandle> {
        let view = self.view;
        let no_tag = Bytes::new();
        let mut owned = BTreeSet::new();
        let mut batch = Batch::default();
        for (attribute, slot) in self.attributes.iter_mut() {
            let state = slot.ownership_mut();
            state.remove_acquirer(federate);
            state.forget_asked(federate);
            if state.is_owned_by(federate) {
                owned.insert(*attribute);
                let change = release(state, view, *attribute, &no_tag, false, &mut batch);
                batch.changed(change);
            }
        }
        batch.finish(out);
        owned
    }

    /// The MOM interaction `HLAmodifyAttributeState` (11.4, one of the exceptions to consent of 7.1).
    ///
    /// `owned = true`: the federate becomes the owner without Attribute Ownership Acquisition
    /// Notification †; a previous owner loses the attribute without being told, its negotiated
    /// divestiture and the own request of the federate end. Requests of other federates stay and are
    /// treated as for any new owner in Not Divesting (unavailable for Willing to Acquire, Request
    /// Attribute Ownership Release † at the new owner for the pending acquisitions). Nothing happens
    /// when the federate already owns the attribute.
    ///
    /// `owned = false`: when the federate owns the attribute it loses it as by Unpublish (the federate
    /// that asked first gets it with a notification, otherwise it is unowned and not offered).
    ///
    /// Refusals, checked in this order, leave no effect: [`ModifyStateError`].
    pub(crate) fn modify_attribute_state(
        &mut self,
        federate: FederateHandle,
        attribute: AttributeHandle,
        owned: bool,
        out: &mut Outcome,
    ) -> Result<(), ModifyStateError> {
        let view = self.view;
        if !view.knows(federate) {
            return Err(ModifyStateError::ObjectInstanceNotKnown);
        }
        if !view.is_available(federate, attribute) {
            return Err(ModifyStateError::AttributeNotDefined);
        }
        let Some(slot) = self.attributes.get_mut(&attribute) else {
            return Err(ModifyStateError::AttributeNotDefined);
        };
        let state = slot.ownership_mut();
        let mut batch = Batch::default();
        if owned {
            if state.owner() == Owner::Rti {
                return Err(ModifyStateError::OwnedByRti);
            }
            if !view.publishes(federate, attribute) {
                return Err(ModifyStateError::AttributeNotPublished);
            }
            if !state.is_owned_by(federate) {
                let previous = state.owner();
                let current = Owner::Federate(federate);
                state.set_owner(current);
                if !state.is_idle() {
                    state.edit(|negotiation| {
                        negotiation.divestiture = None;
                        negotiation.search = None;
                        negotiation.acquirers.retain(|request| request.federate != federate);
                        for request in &mut negotiation.acquirers {
                            request.release_requested = false;
                        }
                    });
                }
                settle(state, attribute, &mut batch);
                batch.changed(Some(OwnershipChange { attribute, previous, current, continuous: false }));
            }
        } else if state.is_owned_by(federate) {
            let change = release(state, view, attribute, &Bytes::new(), false, &mut batch);
            batch.changed(change);
        }
        batch.finish(out);
        Ok(())
    }
}
