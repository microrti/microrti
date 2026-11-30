//! The federate-initiated ownership services (7.2 to 7.19) on the instance attributes of one object
//! instance, and the transitions they share.
//!
//! Every service checks its preconditions for the whole attribute set before it changes anything, in
//! the precedence of its exception list (the exception listed last in the clause is checked first,
//! 1.6). The checks made here start at `ObjectInstanceNotKnown`; what ranks above it (`NotConnected`,
//! `FederateNotExecutionMember`, `RestoreInProgress`, `SaveInProgress`) and the existence of the
//! object instance are the caller's business.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};

use super::events::{Batch, Kind, Outcome, OwnershipChange};
use super::state::{
    Acquirer, AcquisitionKind, AttributeOwnership, Divestiture, Owner, OwnershipSlot, OwnershipState, Search,
};
use super::view::InstanceView;
use crate::handles::{AttributeHandle, FederateHandle};

/// The ownership operations on one object instance: its per-attribute states plus the facts about it.
///
/// `S` is the per-attribute record of the federation that embeds an [`AttributeOwnership`]; the map
/// has one entry for every available attribute of the registered class.
pub(crate) struct InstanceOwnership<'a, S, V> {
    pub(super) attributes: &'a mut BTreeMap<AttributeHandle, S>,
    pub(super) view: &'a V,
}

/// Whether the federate must not get Request Attribute Ownership Assumption † for the attribute any
/// more: it got one already, or its own unconditional divestiture made the attribute available (7.4).
fn was_asked(state: &AttributeOwnership, federate: FederateHandle) -> bool {
    match (state.search(), state.divestiture()) {
        (Some(search), _) => search.divested_by == Some(federate) || search.asked.contains(&federate),
        (None, Some(divestiture)) => divestiture.asked.contains(&federate),
        (None, None) => false,
    }
}

/// Looks for federates that are willing to own the attribute: Request Attribute Ownership Assumption †
/// (7.4) once for every federate that knows the object instance, publishes the class attribute at its
/// known class, neither owns nor is acquiring the attribute and was not asked before. Does nothing
/// unless the RTI is seeking an owner ([`AttributeOwnership::is_seeking_owner`]). With `only`, a
/// single federate is considered (it just became eligible).
pub(super) fn offer<V: InstanceView>(
    state: &mut AttributeOwnership,
    view: &V,
    attribute: AttributeHandle,
    only: Option<FederateHandle>,
    batch: &mut Batch,
) {
    let (tag, origin) = match state.owner() {
        Owner::Unowned => match state.search() {
            Some(search) => (search.tag.clone(), None),
            None => return,
        },
        Owner::Federate(_) => match state.divestiture() {
            Some(divestiture) if !divestiture.confirmation_requested => {
                (divestiture.tag.clone(), Some(divestiture.request))
            }
            _ => return,
        },
        Owner::Rti => return,
    };
    let candidates = match only {
        Some(federate) => vec![federate],
        None => view.knowing_federates(),
    };
    let qualifies = |federate: &FederateHandle| {
        view.knows(*federate)
            && view.is_available(*federate, attribute)
            && view.publishes(*federate, attribute)
            && !state.is_owned_by(*federate)
            && !state.is_acquiring(*federate)
            && !was_asked(state, *federate)
    };
    let asked: Vec<FederateHandle> = candidates.into_iter().filter(qualifies).collect();
    if asked.is_empty() {
        return;
    }
    state.edit(|negotiation| {
        if let Some(divestiture) = &mut negotiation.divestiture {
            divestiture.asked.extend(asked.iter().copied());
        }
        if let Some(search) = &mut negotiation.search {
            search.asked.extend(asked.iter().copied());
        }
    });
    for federate in asked {
        if let Some(request) = origin {
            batch.push_divestiture_offer(federate, request, &tag, attribute);
        } else {
            batch.push(federate, Kind::Assumption, None, &tag, attribute);
        }
    }
}

/// Applies the rules of an owner in Not Divesting to the federates that are acquiring: the ones in
/// Willing to Acquire get Attribute Ownership Unavailable † (7.1.2.2), and for every pending
/// Attribute Ownership Acquisition the owner gets Request Attribute Ownership Release † (7.8) unless
/// it already got it for that request. Does nothing while the owner is divesting.
pub(super) fn settle(state: &mut AttributeOwnership, attribute: AttributeHandle, batch: &mut Batch) {
    let Owner::Federate(owner) = state.owner() else { return };
    if state.divestiture().is_some() || state.acquirers().is_empty() {
        return;
    }
    let (refused, requests) = state.edit(|negotiation| {
        let mut refused = Vec::new();
        let mut requests = Vec::new();
        negotiation.acquirers.retain_mut(|acquirer| match acquirer.kind {
            AcquisitionKind::IfAvailable => {
                refused.push((acquirer.federate, acquirer.request));
                false
            }
            AcquisitionKind::Acquisition => {
                if !acquirer.release_requested {
                    acquirer.release_requested = true;
                    requests.push((acquirer.request, acquirer.tag.clone()));
                }
                true
            }
        });
        (refused, requests)
    });
    let no_tag = Bytes::new();
    for (federate, request) in refused {
        batch.push_for_acquisition(federate, Kind::Unavailable, request, &no_tag, attribute);
    }
    for (request, tag) in requests {
        batch.push_for_acquisition(owner, Kind::Release, request, &tag, attribute);
    }
}

/// Gives the attribute to the federate that asked first: Attribute Ownership Acquisition
/// Notification † (7.7) with `tag`, then [`settle`] for the federates that are still acquiring, now
/// from the new owner. Returns `None`, without effect, when nobody is acquiring. `continuous`: the
/// owner hands the attribute over (7.6, 7.13) instead of dropping it (see [`OwnershipChange`]).
pub(super) fn grant_to_first(
    state: &mut AttributeOwnership,
    attribute: AttributeHandle,
    tag: &Bytes,
    continuous: bool,
    batch: &mut Batch,
) -> Option<OwnershipChange> {
    if state.acquirers().is_empty() {
        return None;
    }
    let previous = state.owner();
    let winner = state.edit(|negotiation| {
        if negotiation.acquirers.is_empty() {
            return None;
        }
        negotiation.divestiture = None;
        negotiation.search = None;
        let winner = negotiation.acquirers.remove(0);
        for acquirer in &mut negotiation.acquirers {
            acquirer.release_requested = false;
        }
        Some(winner)
    })?;
    let current = Owner::Federate(winner.federate);
    state.set_owner(current);
    // One notification for each new owner in this divestiture (7.7); subsequent calls to
    // settle can then append release requests that depend on the whole notification.
    batch.push(winner.federate, Kind::AcquisitionNotification, previous.federate(), tag, attribute);
    settle(state, attribute, batch);
    Some(OwnershipChange { attribute, previous, current, continuous })
}

/// The owning federate loses the attribute without choosing a successor (7.2, 5.3, 4.12): the
/// federate that asked first gets it at once; without one the attribute is unowned and, with
/// `seek_owner`, the RTI starts looking for an owner. Any negotiated divestiture ends (7.3). Returns
/// `None`, without effect, when no federate owns the attribute.
pub(super) fn release<V: InstanceView>(
    state: &mut AttributeOwnership,
    view: &V,
    attribute: AttributeHandle,
    tag: &Bytes,
    seek_owner: bool,
    batch: &mut Batch,
) -> Option<OwnershipChange> {
    let previous = state.owner();
    let Owner::Federate(divesting) = previous else { return None };
    if !state.acquirers().is_empty() {
        return grant_to_first(state, attribute, tag, false, batch);
    }
    state.set_owner(Owner::Unowned);
    if seek_owner || !state.is_idle() {
        state.edit(|negotiation| {
            negotiation.divestiture = None;
            negotiation.search = seek_owner.then(|| Search {
                tag: tag.clone(),
                divested_by: Some(divesting),
                asked: BTreeSet::new(),
            });
        });
    }
    offer(state, view, attribute, None, batch);
    Some(OwnershipChange { attribute, previous, current: Owner::Unowned, continuous: false })
}

/// A federate asks for an attribute nobody owns: it gets it at once (7.7.3 f), with the tag of the
/// divestiture that left the attribute unowned. Returns `None`, without effect, when it is owned.
fn take_unowned(
    state: &mut AttributeOwnership,
    federate: FederateHandle,
    attribute: AttributeHandle,
    batch: &mut Batch,
) -> Option<OwnershipChange> {
    if !state.is_unowned() {
        return None;
    }
    let tag = state.search().map(|search| search.tag.clone()).unwrap_or_default();
    if !state.is_idle() {
        state.edit(|negotiation| negotiation.search = None);
    }
    let current = Owner::Federate(federate);
    state.set_owner(current);
    batch.push(federate, Kind::AcquisitionNotification, None, &tag, attribute);
    Some(OwnershipChange { attribute, previous: Owner::Unowned, current, continuous: false })
}

/// What the owner is told about a request to acquire.
enum Tell {
    Release(u64, Bytes),
    Confirmation(u64, Bytes),
    Nothing,
}

/// Tells the owner about the new or upgraded request of `acquirer` (7.8, 7.9): Request Attribute
/// Ownership Release † in Not Divesting (for 7.8 only), Request Divestiture Confirmation † in Waiting
/// for a New Owner to be Found, nothing in Completing Divestiture.
fn announce(
    state: &mut AttributeOwnership,
    acquirer: FederateHandle,
    attribute: AttributeHandle,
    batch: &mut Batch,
) {
    let Owner::Federate(owner) = state.owner() else { return };
    let tell = state.edit(|negotiation| {
        let request = negotiation.acquirers.iter_mut().find(|request| request.federate == acquirer);
        let Some(request) = request else { return Tell::Nothing };
        match &mut negotiation.divestiture {
            None if request.kind == AcquisitionKind::Acquisition && !request.release_requested => {
                request.release_requested = true;
                Tell::Release(request.request, request.tag.clone())
            }
            Some(divestiture) if !divestiture.confirmation_requested => {
                divestiture.confirmation_requested = true;
                Tell::Confirmation(request.request, request.tag.clone())
            }
            _ => Tell::Nothing,
        }
    });
    match tell {
        Tell::Release(request, tag) => {
            batch.push_for_acquisition(owner, Kind::Release, request, &tag, attribute)
        }
        Tell::Confirmation(request, tag) => {
            batch.push_for_acquisition(owner, Kind::DivestitureConfirmation, request, &tag, attribute);
        }
        Tell::Nothing => {}
    }
}

fn error(kind: ExceptionKind, message: String) -> RtiError {
    RtiError::new(kind, message)
}

impl<'a, S: OwnershipSlot, V: InstanceView> InstanceOwnership<'a, S, V> {
    /// The operations on one object instance. `attributes` holds the state of every instance attribute
    /// (one entry per available attribute of the registered class), `view` answers what the component
    /// cannot know.
    pub(crate) fn new(attributes: &'a mut BTreeMap<AttributeHandle, S>, view: &'a V) -> Self {
        Self { attributes, view }
    }

    /// The ownership state of an instance attribute.
    pub(crate) fn get(&self, attribute: AttributeHandle) -> Option<&AttributeOwnership> {
        self.attributes.get(&attribute).map(S::ownership)
    }

    /// The state of an instance attribute at a federate (Figure 16); `None` when the federate does
    /// not know the object instance or its known class does not have the attribute.
    pub(crate) fn state_of(
        &self,
        federate: FederateHandle,
        attribute: AttributeHandle,
    ) -> Option<OwnershipState> {
        if !self.view.is_available(federate, attribute) {
            return None;
        }
        let state = self.get(attribute)?;
        Some(state.state_of(federate, self.view.publishes(federate, attribute)))
    }

    /// The first attribute of the set whose state fulfils the condition.
    fn first(
        &self,
        attributes: &BTreeSet<AttributeHandle>,
        condition: impl Fn(&AttributeOwnership) -> bool,
    ) -> Option<AttributeHandle> {
        attributes.iter().copied().find(|attribute| self.get(*attribute).is_some_and(&condition))
    }

    /// Only live acquisitions can generate a callback in a later batch, so IDs can be reused
    /// once they are no longer present on any attribute of the instance.
    fn next_acquisition_request(&self) -> RtiResult<u64> {
        self.attributes
            .values()
            .flat_map(|slot| slot.ownership().acquirers())
            .map(|acquirer| acquirer.request)
            .max()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or_else(|| error(ExceptionKind::RTIinternalError, "acquisition request IDs exhausted".into()))
    }

    fn next_divestiture_request(&self) -> RtiResult<u64> {
        self.attributes
            .values()
            .filter_map(|slot| slot.ownership().divestiture().map(|divestiture| divestiture.request))
            .max()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or_else(|| error(ExceptionKind::RTIinternalError, "divestiture request IDs exhausted".into()))
    }

    /// `ObjectInstanceNotKnown` when the federate does not know the object instance, then
    /// `AttributeNotDefined` when an attribute is not available at its known class.
    pub(super) fn check_known(
        &self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> RtiResult<()> {
        if !self.view.knows(federate) {
            return Err(error(
                ExceptionKind::ObjectInstanceNotKnown,
                format!("federate {federate} does not know the object instance"),
            ));
        }
        let undefined = attributes.iter().find(|attribute| {
            self.get(**attribute).is_none() || !self.view.is_available(federate, **attribute)
        });
        match undefined {
            Some(attribute) => Err(error(
                ExceptionKind::AttributeNotDefined,
                format!(
                    "attribute {attribute} is not an available attribute of the known class of the object instance at federate {federate}"
                ),
            )),
            None => Ok(()),
        }
    }

    /// `AttributeNotOwned` unless the federate owns every attribute of the set.
    fn check_owned(&self, federate: FederateHandle, attributes: &BTreeSet<AttributeHandle>) -> RtiResult<()> {
        match self.first(attributes, |state| !state.is_owned_by(federate)) {
            Some(attribute) => Err(error(
                ExceptionKind::AttributeNotOwned,
                format!("federate {federate} does not own instance attribute {attribute}"),
            )),
            None => Ok(()),
        }
    }

    /// The preconditions 7.8 and 7.9 share, highest precedence first: `FederateOwnsAttributes`,
    /// `ObjectClassNotPublished`, `AttributeNotPublished`.
    fn check_acquirable(
        &self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> RtiResult<()> {
        if let Some(attribute) = self.first(attributes, |state| state.is_owned_by(federate)) {
            return Err(error(
                ExceptionKind::FederateOwnsAttributes,
                format!("federate {federate} already owns instance attribute {attribute}"),
            ));
        }
        if !self.view.publishes_known_class(federate) {
            return Err(error(
                ExceptionKind::ObjectClassNotPublished,
                format!("federate {federate} does not publish its known class of the object instance"),
            ));
        }
        match attributes.iter().find(|attribute| !self.view.publishes(federate, **attribute)) {
            Some(attribute) => Err(error(
                ExceptionKind::AttributeNotPublished,
                format!(
                    "federate {federate} does not publish attribute {attribute} at its known class of the object instance"
                ),
            )),
            None => Ok(()),
        }
    }

    /// Unconditional Attribute Ownership Divestiture (7.2).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`.
    ///
    /// Every attribute leaves the federate at once. One that another federate is acquiring goes to the
    /// federate that asked first (notification with `tag`); the others become unowned and are offered
    /// with Request Attribute Ownership Assumption † (`tag`) to every eligible federate except the
    /// divesting one, now and whenever a federate becomes eligible, until they are owned.
    pub(crate) fn unconditional_attribute_ownership_divestiture(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        let view = self.view;
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let change = release(slot.ownership_mut(), view, *attribute, tag, true, &mut batch);
            batch.changed(change);
        }
        batch.finish(out);
        Ok(())
    }

    /// Negotiated Attribute Ownership Divestiture (7.3).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`,
    /// `AttributeAlreadyBeingDivested`.
    ///
    /// Ownership does not change. For an attribute another federate is already acquiring, the caller
    /// gets Request Divestiture Confirmation † at once, with the tag of the request that came first
    /// (Completing Divestiture). The others enter Waiting for a New Owner to be Found and are offered
    /// with Request Attribute Ownership Assumption † (`tag`) to every eligible federate.
    pub(crate) fn negotiated_attribute_ownership_divestiture(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        if let Some(attribute) = self.first(attributes, |state| state.divestiture().is_some()) {
            return Err(error(
                ExceptionKind::AttributeAlreadyBeingDivested,
                format!("a negotiated divestiture of instance attribute {attribute} is already pending"),
            ));
        }
        let request_id = self.next_divestiture_request()?;
        let view = self.view;
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            let first = state.acquirers().first().map(|acquirer| (acquirer.request, acquirer.tag.clone()));
            state.edit(|negotiation| {
                negotiation.divestiture = Some(Divestiture {
                    request: request_id,
                    tag: tag.clone(),
                    confirmation_requested: first.is_some(),
                    asked: BTreeSet::new(),
                });
            });
            match first {
                Some((request, request_tag)) => {
                    batch.push_for_acquisition(
                        federate,
                        Kind::DivestitureConfirmation,
                        request,
                        &request_tag,
                        *attribute,
                    );
                }
                None => offer(state, view, *attribute, None, &mut batch),
            }
        }
        batch.finish(out);
        Ok(())
    }

    /// Confirm Divestiture (7.6).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`,
    /// `AttributeDivestitureWasNotRequested` (an attribute is not in Completing Divestiture),
    /// `NoAcquisitionPending`.
    ///
    /// On success every attribute goes to the federate that asked first (notification with `tag`).
    ///
    /// `NoAcquisitionPending` is the one error of this component with an effect, as 7.6 requires: the
    /// attributes of the set that nobody is acquiring any more go back to Waiting for a New Owner to
    /// be Found, and the search for an owner resumes (Request Attribute Ownership Assumption † for
    /// eligible federates that were not asked yet, appended to `out`). No attribute is divested.
    pub(crate) fn confirm_divestiture(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        let not_asked = |state: &AttributeOwnership| {
            state.divestiture().is_none_or(|divestiture| !divestiture.confirmation_requested)
        };
        if let Some(attribute) = self.first(attributes, not_asked) {
            return Err(error(
                ExceptionKind::AttributeDivestitureWasNotRequested,
                format!(
                    "federate {federate} was not asked to confirm a negotiated divestiture of instance attribute {attribute}"
                ),
            ));
        }
        let view = self.view;
        let mut batch = Batch::default();
        let mut abandoned = None;
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            if !state.acquirers().is_empty() {
                continue;
            }
            abandoned.get_or_insert(*attribute);
            state.edit(|negotiation| {
                if let Some(divestiture) = &mut negotiation.divestiture {
                    divestiture.confirmation_requested = false;
                }
            });
            offer(state, view, *attribute, None, &mut batch);
        }
        if let Some(attribute) = abandoned {
            batch.finish(out);
            return Err(error(
                ExceptionKind::NoAcquisitionPending,
                format!("no federate is acquiring or willing to acquire instance attribute {attribute}"),
            ));
        }
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let change = grant_to_first(slot.ownership_mut(), *attribute, tag, true, &mut batch);
            batch.changed(change);
        }
        batch.finish(out);
        Ok(())
    }

    /// Attribute Ownership Acquisition (7.8).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `FederateOwnsAttributes`,
    /// `ObjectClassNotPublished`, `AttributeNotPublished`.
    ///
    /// Per attribute: an unowned one is granted at once (notification); one owned by the RTI is
    /// refused at once (unavailable); for one owned by a federate the request is queued behind the
    /// earlier ones with `tag`, and the owner gets Request Attribute Ownership Release † in Not
    /// Divesting, Request Divestiture Confirmation † in Waiting for a New Owner to be Found, nothing in
    /// Completing Divestiture. A request that is already pending is left alone; a request made with
    /// 7.9 becomes one of 7.8 with the new tag and keeps its place.
    pub(crate) fn attribute_ownership_acquisition(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_acquirable(federate, attributes)?;
        let request_id = self.next_acquisition_request()?;
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            match state.acquisition_of(federate).map(|request| request.kind) {
                Some(AcquisitionKind::Acquisition) => {}
                Some(AcquisitionKind::IfAvailable) => {
                    state.edit(|negotiation| {
                        for request in &mut negotiation.acquirers {
                            if request.federate == federate {
                                request.request = request_id;
                                request.kind = AcquisitionKind::Acquisition;
                                request.tag = tag.clone();
                            }
                        }
                    });
                    announce(state, federate, *attribute, &mut batch);
                }
                None => match state.owner() {
                    Owner::Unowned => {
                        let change = take_unowned(state, federate, *attribute, &mut batch);
                        batch.changed(change);
                    }
                    Owner::Rti => batch.push(federate, Kind::Unavailable, None, &Bytes::new(), *attribute),
                    Owner::Federate(_) => {
                        state.edit(|negotiation| {
                            negotiation.acquirers.push(Acquirer {
                                request: request_id,
                                federate,
                                kind: AcquisitionKind::Acquisition,
                                tag: tag.clone(),
                                release_requested: false,
                            });
                        });
                        announce(state, federate, *attribute, &mut batch);
                    }
                },
            }
        }
        batch.finish(out);
        Ok(())
    }

    /// Attribute Ownership Acquisition If Available (7.9).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `FederateOwnsAttributes`,
    /// `ObjectClassNotPublished`, `AttributeNotPublished`, `AttributeAlreadyBeingAcquired` (a request
    /// made with 7.8 is pending).
    ///
    /// Per attribute: an unowned one is granted at once (notification); one whose owner is the RTI or
    /// a federate in Not Divesting is refused at once (unavailable, empty tag); for one whose owner is
    /// divesting the request is queued with `tag` (Willing to Acquire), and the owner gets Request
    /// Divestiture Confirmation † if it was still waiting for a new owner. A request that is already
    /// queued is left alone.
    pub(crate) fn attribute_ownership_acquisition_if_available(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_acquirable(federate, attributes)?;
        if let Some(attribute) = self.first(attributes, |state| state.has_acquisition_pending(federate)) {
            return Err(error(
                ExceptionKind::AttributeAlreadyBeingAcquired,
                format!("federate {federate} is already acquiring instance attribute {attribute}"),
            ));
        }
        let request_id = self.next_acquisition_request()?;
        let no_tag = Bytes::new();
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            if state.is_acquiring(federate) {
                continue;
            }
            match state.owner() {
                Owner::Unowned => {
                    let change = take_unowned(state, federate, *attribute, &mut batch);
                    batch.changed(change);
                }
                Owner::Federate(_) if state.divestiture().is_some() => {
                    state.edit(|negotiation| {
                        negotiation.acquirers.push(Acquirer {
                            request: request_id,
                            federate,
                            kind: AcquisitionKind::IfAvailable,
                            tag: tag.clone(),
                            release_requested: false,
                        });
                    });
                    announce(state, federate, *attribute, &mut batch);
                }
                Owner::Federate(_) | Owner::Rti => {
                    batch.push(federate, Kind::Unavailable, None, &no_tag, *attribute);
                }
            }
        }
        batch.finish(out);
        Ok(())
    }

    /// Attribute Ownership Release Denied (7.12).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`.
    ///
    /// Every pending request for the attributes ends, whichever service made it; the federates get
    /// Attribute Ownership Unavailable † with `tag`. Ownership and a pending negotiated divestiture of
    /// the caller are not touched. No effect on attributes nobody is acquiring.
    pub(crate) fn attribute_ownership_release_denied(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            if state.acquirers().is_empty() {
                continue;
            }
            let refused = state.edit(|negotiation| std::mem::take(&mut negotiation.acquirers));
            for request in refused {
                batch.push_for_acquisition(
                    request.federate,
                    Kind::Unavailable,
                    request.request,
                    tag,
                    *attribute,
                );
            }
        }
        batch.finish(out);
        Ok(())
    }

    /// Attribute Ownership Divestiture If Wanted (7.13). Returns the attributes that were divested.
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`.
    ///
    /// An attribute another federate is acquiring goes to the federate that asked first (notification
    /// with `tag`) and is in the returned set. The others are kept with their state unchanged,
    /// including a pending negotiated divestiture.
    pub(crate) fn attribute_ownership_divestiture_if_wanted(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
        out: &mut Outcome,
    ) -> RtiResult<BTreeSet<AttributeHandle>> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        let mut divested = BTreeSet::new();
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            if let Some(change) = grant_to_first(slot.ownership_mut(), *attribute, tag, true, &mut batch) {
                batch.changed(Some(change));
                divested.insert(*attribute);
            }
        }
        batch.finish(out);
        Ok(divested)
    }

    /// Cancel Negotiated Attribute Ownership Divestiture (7.14).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeNotOwned`,
    /// `AttributeDivestitureWasNotRequested`.
    ///
    /// The caller is in Not Divesting again. Federates in Willing to Acquire get Attribute Ownership
    /// Unavailable † (empty tag); for every pending Attribute Ownership Acquisition that the caller
    /// was not yet asked to release for, it now gets Request Attribute Ownership Release †.
    pub(crate) fn cancel_negotiated_attribute_ownership_divestiture(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        self.check_owned(federate, attributes)?;
        if let Some(attribute) = self.first(attributes, |state| state.divestiture().is_none()) {
            return Err(error(
                ExceptionKind::AttributeDivestitureWasNotRequested,
                format!("no negotiated divestiture of instance attribute {attribute} is pending"),
            ));
        }
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            let state = slot.ownership_mut();
            state.edit(|negotiation| negotiation.divestiture = None);
            settle(state, *attribute, &mut batch);
        }
        batch.finish(out);
        Ok(())
    }

    /// Cancel Attribute Ownership Acquisition (7.15).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`, `AttributeAlreadyOwned`,
    /// `AttributeAcquisitionWasNotRequested` (no request made with 7.8 is pending; one made with 7.9
    /// cannot be cancelled).
    ///
    /// The cancellation always succeeds: the requests end and the caller gets one Confirm Attribute
    /// Ownership Acquisition Cancellation † (7.16) for the whole set.
    pub(crate) fn cancel_attribute_ownership_acquisition(
        &mut self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        if let Some(attribute) = self.first(attributes, |state| state.is_owned_by(federate)) {
            return Err(error(
                ExceptionKind::AttributeAlreadyOwned,
                format!("federate {federate} already owns instance attribute {attribute}"),
            ));
        }
        if let Some(attribute) = self.first(attributes, |state| !state.has_acquisition_pending(federate)) {
            return Err(error(
                ExceptionKind::AttributeAcquisitionWasNotRequested,
                format!(
                    "federate {federate} has no pending Attribute Ownership Acquisition for instance attribute {attribute}"
                ),
            ));
        }
        let no_tag = Bytes::new();
        let mut batch = Batch::default();
        for attribute in attributes {
            let Some(slot) = self.attributes.get_mut(attribute) else { continue };
            slot.ownership_mut().remove_acquirer(federate);
            batch.push(federate, Kind::CancellationConfirmed, None, &no_tag, *attribute);
        }
        batch.finish(out);
        Ok(())
    }

    /// Query Attribute Ownership (7.17).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`.
    ///
    /// The caller gets one Inform Attribute Ownership † (7.18) per owner of queried attributes: first
    /// the owning federates in ascending handle order, then the RTI, then "unowned".
    pub(crate) fn query_attribute_ownership(
        &self,
        federate: FederateHandle,
        attributes: &BTreeSet<AttributeHandle>,
        out: &mut Outcome,
    ) -> RtiResult<()> {
        self.check_known(federate, attributes)?;
        let mut owners: BTreeMap<Owner, Vec<AttributeHandle>> = BTreeMap::new();
        for attribute in attributes {
            if let Some(state) = self.get(*attribute) {
                owners.entry(state.owner()).or_default().push(*attribute);
            }
        }
        let no_tag = Bytes::new();
        let mut batch = Batch::default();
        for (owner, owned) in owners {
            for attribute in owned {
                batch.push(federate, Kind::Inform(owner), None, &no_tag, attribute);
            }
        }
        batch.finish(out);
        Ok(())
    }

    /// Is Attribute Owned By Federate (7.19).
    ///
    /// Exceptions: `ObjectInstanceNotKnown`, `AttributeNotDefined`.
    pub(crate) fn is_attribute_owned_by_federate(
        &self,
        federate: FederateHandle,
        attribute: AttributeHandle,
    ) -> RtiResult<bool> {
        self.check_known(federate, &BTreeSet::from([attribute]))?;
        Ok(self.get(attribute).is_some_and(|state| state.is_owned_by(federate)))
    }
}
