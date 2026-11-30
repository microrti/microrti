//! The ownership state of one instance attribute (7.1, Figure 16), as the RTI sees it.
//!
//! Figure 16 describes the attribute from the viewpoint of one joined federate. The RTI keeps one
//! record for all federates, [`AttributeOwnership`], from which the state of every federate follows
//! ([`AttributeOwnership::state_of`]):
//!
//! * the owner ([`Owner`]),
//! * the negotiated divestiture of the owner, if one is pending ([`Divestiture`]),
//! * the federates that asked for the attribute, in the order of their requests ([`Acquirer`]),
//! * the search for an owner of an attribute that was left unowned ([`Search`]).
//!
//! Only the owner is stored inline; the rest lives behind one optional box that exists only while
//! something is pending, so an idle attribute costs two machine words.

use std::collections::BTreeSet;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::handles::FederateHandle;

/// Who owns an instance attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Owner {
    /// A joined federate: the only one that may update the attribute (7.1).
    Federate(FederateHandle),
    /// The RTI itself: the predefined attributes of the MOM object instances (11.2). Never transferred.
    Rti,
    /// Nobody: the attribute is not updated and can be acquired.
    Unowned,
}

impl Owner {
    /// The owning federate, if a federate owns the attribute.
    pub(crate) fn federate(self) -> Option<FederateHandle> {
        match self {
            Owner::Federate(federate) => Some(federate),
            Owner::Rti | Owner::Unowned => None,
        }
    }
}

/// With which service a federate asked for an instance attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum AcquisitionKind {
    /// Attribute Ownership Acquisition (7.8): the federate is in Acquisition Pending.
    Acquisition,
    /// Attribute Ownership Acquisition If Available (7.9): the federate is in Willing to Acquire.
    IfAvailable,
}

/// A federate that is trying to acquire the instance attribute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Acquirer {
    /// Identifies the invocation that queued this acquisition, across attributes of the instance.
    pub(crate) request: u64,
    /// The federate that asked.
    pub(crate) federate: FederateHandle,
    /// The service it asked with.
    pub(crate) kind: AcquisitionKind,
    /// The user-supplied tag of its request, passed on to the owner (7.1.4).
    pub(crate) tag: Bytes,
    /// Whether Request Attribute Ownership Release † (7.11) was issued to the current owner for this
    /// request. Always false for [`AcquisitionKind::IfAvailable`].
    pub(crate) release_requested: bool,
}

/// A negotiated divestiture of the owner that is pending (7.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Divestiture {
    /// Identifies the original service invocation across instance attributes (7.1.5).
    pub(crate) request: u64,
    /// The user-supplied tag of Negotiated Attribute Ownership Divestiture, passed on with Request
    /// Attribute Ownership Assumption † (7.1.4).
    pub(crate) tag: Bytes,
    /// False: Waiting for a New Owner to be Found. True: Request Divestiture Confirmation † (7.5) was
    /// issued, the owner is in Completing Divestiture.
    pub(crate) confirmation_requested: bool,
    /// The federates that got Request Attribute Ownership Assumption † (7.4) for this divestiture.
    pub(crate) asked: BTreeSet<FederateHandle>,
}

/// The search for an owner of an attribute that an unconditional divestiture or a resignation left
/// unowned (7.1, 7.2, 4.12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Search {
    /// The user-supplied tag of the unconditional divestiture; empty after a resignation.
    pub(crate) tag: Bytes,
    /// The federate that divested: it is never asked to assume ownership (7.4).
    pub(crate) divested_by: Option<FederateHandle>,
    /// The federates that got Request Attribute Ownership Assumption † (7.4) since the attribute
    /// became unowned.
    pub(crate) asked: BTreeSet<FederateHandle>,
}

/// Everything that is pending around one instance attribute.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Negotiation {
    /// Present while the owner is in Waiting for a New Owner to be Found or Completing Divestiture.
    pub(super) divestiture: Option<Divestiture>,
    /// The acquiring federates, first come first.
    pub(super) acquirers: Vec<Acquirer>,
    /// Present while the RTI looks for an owner of the unowned attribute.
    pub(super) search: Option<Search>,
}

impl Negotiation {
    fn is_idle(&self) -> bool {
        self.divestiture.is_none() && self.acquirers.is_empty() && self.search.is_none()
    }
}

/// The state of an instance attribute at one joined federate that knows the object instance: the
/// leaf states of Figure 16.
///
/// Trying to Cancel Acquisition is missing because it is never observable: Cancel Attribute Ownership
/// Acquisition (7.15) is answered within the invocation. Acquisition Pending therefore always means
/// Acquiring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum OwnershipState {
    /// Owned, Not Divesting.
    NotDivesting,
    /// Owned, Waiting for a New Owner to be Found: a negotiated divestiture is pending.
    WaitingForNewOwner,
    /// Owned, Completing Divestiture: the federate was asked to confirm the divestiture.
    CompletingDivestiture,
    /// Unowned, Not Able to Acquire: the federate does not publish the class attribute.
    NotAbleToAcquire,
    /// Unowned, Able to Acquire, with Not Acquiring and Not Trying to Acquire.
    NotAcquiring,
    /// Unowned, Able to Acquire, Acquisition Pending (Acquiring) after 7.8.
    AcquisitionPending,
    /// Unowned, Able to Acquire, Willing to Acquire after 7.9.
    WillingToAcquire,
}

impl OwnershipState {
    /// Whether the federate owns the attribute in this state.
    pub(crate) fn is_owned(self) -> bool {
        matches!(self, Self::NotDivesting | Self::WaitingForNewOwner | Self::CompletingDivestiture)
    }
}

/// Ownership state of one instance attribute. Embedded per attribute of every object instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AttributeOwnership {
    owner: Owner,
    /// `None` while nothing is pending. Never `Some` of an idle record, so that equal states compare
    /// equal.
    negotiation: Option<Box<Negotiation>>,
}

impl AttributeOwnership {
    /// An instance attribute with this owner and nothing pending.
    pub(crate) const fn new(owner: Owner) -> Self {
        Self { owner, negotiation: None }
    }

    /// An instance attribute nobody owns: not published by the registering federate (7.1), added to an
    /// existing object instance by a FOM module (7.1), or a federate extension of a MOM class (11.2).
    pub(crate) const fn unowned() -> Self {
        Self::new(Owner::Unowned)
    }

    /// A predefined attribute of a MOM object instance (11.2).
    pub(crate) const fn owned_by_rti() -> Self {
        Self::new(Owner::Rti)
    }

    /// The initial state at Register Object Instance (6.8, 7.1): owned by the registering federate
    /// when it publishes the class attribute at the registered class, unowned otherwise.
    pub(crate) const fn at_registration(registering: FederateHandle, published: bool) -> Self {
        Self::new(if published { Owner::Federate(registering) } else { Owner::Unowned })
    }

    /// The current owner.
    #[inline]
    pub(crate) fn owner(&self) -> Owner {
        self.owner
    }

    /// Whether this federate owns the attribute: it may update it (6.10) and, for
    /// `HLAprivilegeToDeleteObject`, delete the object instance (6.16).
    #[inline]
    pub(crate) fn is_owned_by(&self, federate: FederateHandle) -> bool {
        self.owner == Owner::Federate(federate)
    }

    /// Whether another federate or the RTI owns the attribute: the ownership condition of discovery
    /// (6.1.1) and of scope (6.1.2) for `federate`.
    #[inline]
    pub(crate) fn is_owned_by_other_than(&self, federate: FederateHandle) -> bool {
        match self.owner {
            Owner::Federate(owner) => owner != federate,
            Owner::Rti => true,
            Owner::Unowned => false,
        }
    }

    /// Whether nobody owns the attribute.
    #[inline]
    pub(crate) fn is_unowned(&self) -> bool {
        self.owner == Owner::Unowned
    }

    /// Whether nothing is pending: no divestiture, no acquisition, no search for an owner.
    pub(crate) fn is_idle(&self) -> bool {
        self.negotiation.is_none()
    }

    /// The pending negotiated divestiture of the owner.
    pub(crate) fn divestiture(&self) -> Option<&Divestiture> {
        self.negotiation.as_ref()?.divestiture.as_ref()
    }

    /// The federates that are trying to acquire the attribute, first come first.
    pub(crate) fn acquirers(&self) -> &[Acquirer] {
        match &self.negotiation {
            Some(negotiation) => &negotiation.acquirers,
            None => &[],
        }
    }

    /// The pending request of a federate.
    pub(crate) fn acquisition_of(&self, federate: FederateHandle) -> Option<&Acquirer> {
        self.acquirers().iter().find(|acquirer| acquirer.federate == federate)
    }

    /// Whether the federate is in Acquisition Pending or Willing to Acquire: it cannot stop
    /// publishing the class attribute (5.3), resign without cancelling (4.12) or forget the object
    /// instance (6.18).
    pub(crate) fn is_acquiring(&self, federate: FederateHandle) -> bool {
        self.acquisition_of(federate).is_some()
    }

    /// Whether the federate is in Acquisition Pending (7.8), the request 7.15 can cancel.
    pub(crate) fn has_acquisition_pending(&self, federate: FederateHandle) -> bool {
        self.acquisition_of(federate).is_some_and(|acquirer| acquirer.kind == AcquisitionKind::Acquisition)
    }

    /// The search for an owner of the unowned attribute.
    pub(crate) fn search(&self) -> Option<&Search> {
        self.negotiation.as_ref()?.search.as_ref()
    }

    /// Whether the RTI is looking for a federate that is willing to own the attribute: it is unowned
    /// after an unconditional divestiture or a resignation, or its owner is in Waiting for a New Owner
    /// to be Found.
    pub(crate) fn is_seeking_owner(&self) -> bool {
        match self.owner {
            Owner::Unowned => self.search().is_some(),
            Owner::Federate(_) => {
                self.divestiture().is_some_and(|divestiture| !divestiture.confirmation_requested)
            }
            Owner::Rti => false,
        }
    }

    /// The state of the attribute at a federate that knows the object instance (Figure 16).
    /// `publishes`: whether the federate publishes the class attribute at its known class.
    pub(crate) fn state_of(&self, federate: FederateHandle, publishes: bool) -> OwnershipState {
        if self.is_owned_by(federate) {
            return match self.divestiture() {
                None => OwnershipState::NotDivesting,
                Some(divestiture) if divestiture.confirmation_requested => {
                    OwnershipState::CompletingDivestiture
                }
                Some(_) => OwnershipState::WaitingForNewOwner,
            };
        }
        match self.acquisition_of(federate).map(|acquirer| acquirer.kind) {
            Some(AcquisitionKind::Acquisition) => OwnershipState::AcquisitionPending,
            Some(AcquisitionKind::IfAvailable) => OwnershipState::WillingToAcquire,
            None if publishes => OwnershipState::NotAcquiring,
            None => OwnershipState::NotAbleToAcquire,
        }
    }

    /// Checks the invariants listed in the module documentation; the message names the broken one.
    pub(crate) fn check_invariants(&self) -> Result<(), String> {
        let Some(negotiation) = self.negotiation.as_deref() else { return Ok(()) };
        let fail = |what: &str| Err(format!("{what}: {self:?}"));
        if negotiation.is_idle() {
            return fail("an idle negotiation record is kept");
        }
        let owner = self.owner.federate();
        if owner.is_none() && (negotiation.divestiture.is_some() || !negotiation.acquirers.is_empty()) {
            return fail("a divestiture or an acquisition is pending without an owning federate");
        }
        if self.owner != Owner::Unowned && negotiation.search.is_some() {
            return fail("an owner is searched for an attribute that has one");
        }
        let divesting = negotiation.divestiture.is_some();
        for (index, acquirer) in negotiation.acquirers.iter().enumerate() {
            if Some(acquirer.federate) == owner {
                return fail("the owner is acquiring its own attribute");
            }
            if negotiation.acquirers[..index].iter().any(|other| other.federate == acquirer.federate) {
                return fail("a federate is acquiring twice");
            }
            match acquirer.kind {
                AcquisitionKind::IfAvailable if !divesting => {
                    return fail("a federate is willing to acquire from an owner that is not divesting");
                }
                AcquisitionKind::IfAvailable if acquirer.release_requested => {
                    return fail("a release was requested for an acquisition if available");
                }
                AcquisitionKind::Acquisition if !divesting && !acquirer.release_requested => {
                    return fail("the owner was not asked to release for a pending acquisition");
                }
                _ => {}
            }
        }
        if negotiation.divestiture.as_ref().is_some_and(|divestiture| !divestiture.confirmation_requested)
            && !negotiation.acquirers.is_empty()
        {
            return fail("the owner waits for a new owner although federates are acquiring");
        }
        Ok(())
    }

    /// Replaces the owner. The caller keeps the negotiation consistent, except for the search for an
    /// owner, which ends here when the attribute gets one.
    pub(crate) fn set_owner(&mut self, owner: Owner) {
        self.owner = owner;
        if owner != Owner::Unowned && self.search().is_some() {
            self.edit(|negotiation| negotiation.search = None);
        }
    }

    /// Changes what is pending; drops the record when nothing is left.
    pub(super) fn edit<R>(&mut self, change: impl FnOnce(&mut Negotiation) -> R) -> R {
        let negotiation = self.negotiation.get_or_insert_with(Box::default);
        let result = change(negotiation);
        if negotiation.is_idle() {
            self.negotiation = None;
        }
        result
    }

    /// Silently abandons a pending acquisition when the federate loses its membership.
    pub(crate) fn abandon_acquisition(&mut self, federate: FederateHandle) {
        self.remove_acquirer(federate);
    }

    pub(super) fn remove_acquirer(&mut self, federate: FederateHandle) -> Option<Acquirer> {
        if !self.is_acquiring(federate) {
            return None;
        }
        self.edit(|negotiation| {
            let index = negotiation.acquirers.iter().position(|acquirer| acquirer.federate == federate)?;
            Some(negotiation.acquirers.remove(index))
        })
    }

    /// Forgets that the federate was asked to assume ownership: it left, or it no longer knows the
    /// object instance and may be asked again when it discovers it anew.
    pub(super) fn forget_asked(&mut self, federate: FederateHandle) {
        let asked = self.divestiture().is_some_and(|divestiture| divestiture.asked.contains(&federate))
            || self.search().is_some_and(|search| search.asked.contains(&federate));
        if asked {
            self.edit(|negotiation| {
                if let Some(divestiture) = &mut negotiation.divestiture {
                    divestiture.asked.remove(&federate);
                }
                if let Some(search) = &mut negotiation.search {
                    search.asked.remove(&federate);
                }
            });
        }
    }
}

/// Where the federation keeps the [`AttributeOwnership`] of an instance attribute: the record itself or
/// a larger per-attribute struct that embeds it.
pub(crate) trait OwnershipSlot {
    /// The ownership state of the instance attribute.
    fn ownership(&self) -> &AttributeOwnership;

    /// The ownership state of the instance attribute, mutable.
    fn ownership_mut(&mut self) -> &mut AttributeOwnership;
}

impl OwnershipSlot for AttributeOwnership {
    fn ownership(&self) -> &AttributeOwnership {
        self
    }

    fn ownership_mut(&mut self) -> &mut AttributeOwnership {
        self
    }
}
