//! Ownership management (clause 7) as a self-contained component: the ownership state of one instance
//! attribute (owner, divestiture in progress, acquisition candidates), the transitions of the
//! ownership services 7.2 to 7.19 and the ownership effects of registration, publication, discovery,
//! resignation, loss of a federate and deletion.
//!
//! The component knows nothing about connections or the object instance table. It works on the
//! instance attributes of one object instance at a time; the federation supplies the facts it cannot
//! know through an [`InstanceView`] and turns the [`Outcome`] into callbacks and follow-up work.
//!
//! # Crate-internal API
//!
//! State: one [`AttributeOwnership`] per instance attribute ([`Owner`], [`Divestiture`], [`Acquirer`],
//! [`Search`]). Hot-path predicates: [`AttributeOwnership::owner`], [`AttributeOwnership::is_owned_by`],
//! [`AttributeOwnership::is_owned_by_other_than`], [`owns_privilege_to_delete`].
//!
//! Operations: [`InstanceOwnership::new`]`(&mut object.attributes, &view)` borrows the attribute table of
//! one object instance (a `BTreeMap<AttributeHandle, S>` with `S:` [`OwnershipSlot`]) and offers:
//!
//! | Service or trigger | Call |
//! | --- | --- |
//! | Unconditional Attribute Ownership Divestiture (7.2) | [`InstanceOwnership::unconditional_attribute_ownership_divestiture`] |
//! | Negotiated Attribute Ownership Divestiture (7.3) | [`InstanceOwnership::negotiated_attribute_ownership_divestiture`] |
//! | Confirm Divestiture (7.6) | [`InstanceOwnership::confirm_divestiture`] |
//! | Attribute Ownership Acquisition (7.8) | [`InstanceOwnership::attribute_ownership_acquisition`] |
//! | Attribute Ownership Acquisition If Available (7.9) | [`InstanceOwnership::attribute_ownership_acquisition_if_available`] |
//! | Attribute Ownership Release Denied (7.12) | [`InstanceOwnership::attribute_ownership_release_denied`] |
//! | Attribute Ownership Divestiture If Wanted (7.13) | [`InstanceOwnership::attribute_ownership_divestiture_if_wanted`] -> divested set |
//! | Cancel Negotiated Attribute Ownership Divestiture (7.14) | [`InstanceOwnership::cancel_negotiated_attribute_ownership_divestiture`] |
//! | Cancel Attribute Ownership Acquisition (7.15) | [`InstanceOwnership::cancel_attribute_ownership_acquisition`] |
//! | Query Attribute Ownership (7.17) | [`InstanceOwnership::query_attribute_ownership`] |
//! | Is Attribute Owned By Federate (7.19) | [`InstanceOwnership::is_attribute_owned_by_federate`] -> bool |
//! | Register Object Instance (6.8) | [`AttributeOwnership::at_registration`], [`at_registration`] |
//! | MOM object instance (11.2), attribute added by a FOM module | [`AttributeOwnership::owned_by_rti`], [`AttributeOwnership::unowned`] |
//! | Publish Object Class Attributes (5.2), Discover Object Instance † (6.9) | [`InstanceOwnership::federate_became_eligible`] |
//! | Unpublish Object Class Attributes (5.3) | [`check_unpublish`], [`InstanceOwnership::publication_stopped`] |
//! | Resign Federation Execution (4.12), lost federate (4.1.6) | [`ResignActions::of`], [`check_resign`], [`InstanceOwnership::federate_resigned`] -> [`ResignEffect`] |
//! | Delete Object Instance (6.16) | [`owns_privilege_to_delete`], [`InstanceOwnership::object_deleted`] |
//! | Local Delete Object Instance (6.18) | [`check_local_delete`], [`InstanceOwnership::instance_forgotten`] |
//! | Removal by a deletion sent in timestamp order (6.16.4 c, 6.17.4) | [`InstanceOwnership::knowledge_lost`] |
//! | MOM `HLAmodifyAttributeState` (11.4) | [`InstanceOwnership::modify_attribute_state`] |
//! | Figure 16 state of a federate, for MOM and tests | [`InstanceOwnership::state_of`], [`AttributeOwnership::state_of`] -> [`OwnershipState`] |
//! | other predicates | [`owned_attributes`], [`owns_any`], [`pending_acquisitions`], [`has_pending_acquisition`] |
//!
//! Every service method takes the calling federate, the attribute set, the user-supplied tag where the
//! service has one, and `out: &mut Outcome`; it returns `RtiResult`. Checks made here, highest
//! precedence first: `ObjectInstanceNotKnown` (the federate does not know the instance),
//! `AttributeNotDefined` (an attribute is not available at its known class), then the exceptions of
//! the clause as listed on the method. Expected from the caller before the call: `NotConnected`,
//! `FederateNotExecutionMember`, `RestoreInProgress`, `SaveInProgress` (`dispatch`), malformed handles,
//! and `ObjectInstanceNotKnown` for an object instance that does not exist. An error leaves the state
//! untouched and appends nothing to `out`, with the one exception 7.6 prescribes: see
//! [`InstanceOwnership::confirm_divestiture`]. A set is all or nothing (7.1.5).
//!
//! Output: [`Outcome::events`], the callbacks in delivery order ([`OwnershipEvent`] = recipient plus
//! [`OwnershipCallback`], [`OwnershipCallback::to_proto`] gives the `CallbackRequest` alternative), and
//! [`Outcome::changes`], the attributes whose owner changed ([`OwnershipChange`]).
//!
//! # State machine as implemented (7.1, Figure 16)
//!
//! Figure 16 is drawn from the viewpoint of one federate; the RTI record is its product over all
//! federates. [`AttributeOwnership::state_of`] projects it back:
//!
//! | Figure 16 | Record |
//! | --- | --- |
//! | Owned, Not Divesting | owner is the federate, no [`Divestiture`] |
//! | Owned, Waiting for a New Owner to be Found | [`Divestiture`] without `confirmation_requested` |
//! | Owned, Completing Divestiture | [`Divestiture`] with `confirmation_requested` |
//! | Unowned, Not Able to Acquire | not owner, no request, does not publish the class attribute |
//! | Unowned, Able to Acquire (Not Acquiring, Not Trying to Acquire) | not owner, no request, publishes |
//! | Acquisition Pending, Acquiring | an [`Acquirer`] of kind `Acquisition` |
//! | Acquisition Pending, Trying to Cancel Acquisition | never at rest: 7.15 is answered in the call |
//! | Willing to Acquire | an [`Acquirer`] of kind `IfAvailable` |
//!
//! A transition marked † in the figure happens when the engine queues the callback.
//!
//! Transitions of the owner:
//!
//! * start: Register and published -> Not Divesting; otherwise unowned (6.8, 7.1).
//! * 7.3 -> Waiting for a New Owner to be Found, or straight to Completing Divestiture (7.5 issued in
//!   the call) when a federate is already acquiring.
//! * a request by 7.8 or 7.9 arrives: Not Divesting stays (7.11 issued for 7.8, 7.10 answers 7.9);
//!   Waiting -> Completing Divestiture (7.5 issued, with the tag of the request); Completing stays.
//! * 7.14: Waiting or Completing -> Not Divesting; Willing to Acquire federates get 7.10, and 7.11 is
//!   issued for pending acquisitions the owner was not yet asked to release for.
//! * 7.6 success: Completing -> unowned (Able to Acquire) and the first requester owns. 7.6 with
//!   `NoAcquisitionPending`: Completing -> Waiting, the search for an owner resumes.
//! * 7.13: divested when a federate is acquiring (the first requester owns), else kept unchanged.
//! * 7.2, resignation: -> unowned at once; the first requester owns, else the RTI seeks an owner.
//! * 5.3 [in "Unpublished"]: -> Not Able to Acquire at once; the first requester owns, else unowned.
//! * 7.12: state unchanged in every owned state; all requests end with 7.10.
//!
//! Transitions of a federate that does not own:
//!
//! * 5.2 / 5.3 switch between Not Able to Acquire and Able to Acquire; 5.3 is refused while a request
//!   is pending ([`check_unpublish`]).
//! * 7.8: Not Acquiring or Willing to Acquire -> Acquisition Pending; granted at once (7.7) when the
//!   attribute is unowned, refused at once (7.10) when the RTI owns it. Repeated: no effect.
//! * 7.9 [not in Acquisition Pending]: -> Willing to Acquire when the owner is divesting; granted at
//!   once when unowned; refused at once (7.10) when the owner is in Not Divesting or the RTI.
//! * 7.15: Acquisition Pending -> Not Acquiring with 7.16.
//! * 7.7 † -> Owned, Not Divesting. 7.10 † -> Not Acquiring. 7.4 † -> state unchanged.
//!
//! When the owner changes, the federates still in Willing to Acquire get 7.10 and the new owner gets
//! 7.11 for every pending acquisition, because it is in Not Divesting.
//!
//! Request Attribute Ownership Assumption † (7.4) goes to federates that know the instance, publish the
//! class attribute at their known class, do not own and are not acquiring the attribute, once per
//! federate, attribute and search. The RTI seeks an owner ([`AttributeOwnership::is_seeking_owner`])
//! while an attribute is unowned after 7.2 or a resignation (not for the divesting federate, 7.4) and
//! while its owner is in Waiting for a New Owner to be Found.
//!
//! # User-supplied tags (7.1.4)
//!
//! | Callback | Tag |
//! | --- | --- |
//! | 7.4 | of 7.2 or 7.3; empty after a resignation |
//! | 7.5 | of the 7.8 or 7.9 request that found the new owner (the first in line when 7.3 comes later) |
//! | 7.7 | of 7.6, 7.13 or 7.2; for an attribute acquired while unowned the tag of the 7.2 that left it, else empty |
//! | 7.10 | of 7.12; empty when the RTI decides |
//! | 7.11 | of the 7.8 request |
//!
//! # Callback grouping
//!
//! One operation issues one callback per recipient, service, tag and federate on whose behalf it is
//! issued (the acquiring federate for 7.5 and 7.11, the divesting or denying one for 7.4, 7.7, 7.10),
//! holding all attributes that qualify; 7.18 is one callback per owner. See `events.rs`.
//!
//! # Decisions where the standard leaves room
//!
//! * **Who gets an attribute several federates are acquiring**: the federate whose request is the
//!   oldest, whichever service it used; an upgrade from 7.9 to 7.8 keeps its place.
//! * **7.15 always succeeds within the call**; the two other replies of 7.15 cannot occur because a
//!   federate that already owns or was already refused gets `AttributeAlreadyOwned` or
//!   `AttributeAcquisitionWasNotRequested`.
//! * **"May" of 7.2, 7.3 and 4.12**: 7.4 is not issued while a federate is acquiring the attribute.
//! * **When 7.4 is issued**: only for the searches the standard demands (7.2, resignation, 7.3 in
//!   Waiting). Attributes unowned since registration, after 5.3, after `HLAmodifyAttributeState` or
//!   added by a FOM module are not offered; they can be acquired with 7.8 or 7.9. A federate that
//!   becomes eligible later (5.2, 6.9) is asked then.
//! * **"At most a single" 7.4 per divestiture call** holds per operation; a federate that becomes
//!   eligible for two attributes of one call at different times is asked twice.
//! * **7.12 while divesting** (not in Figure 16, no exception defined): accepted in every owned state;
//!   it ends the requests of both kinds and leaves the negotiated divestiture pending.
//! * **7.8 or 7.9 for an attribute the RTI owns**: refused at once with 7.10 (11.2: never divested).
//! * **Requests that outlive a cancelled negotiated divestiture or a change of owner** are announced
//!   to the owner in Not Divesting with 7.11 (once per request and owner).
//! * **7.7 after 5.3 or a resignation** carries an empty tag.
//! * **Deletion in timestamp order while something is pending** (not addressed by the standard): a
//!   federate that stops knowing the instance before it leaves the federation execution stops
//!   acquiring, without a callback: the removal is the answer. What it owned leaves it as by
//!   Unpublish: its negotiated divestiture ends, a federate that is acquiring the attribute and still
//!   knows the instance gets it (7.7, empty tag), otherwise it is unowned and not offered. A
//!   retraction (8.22) gives it back what it owned and still publishes, unless somebody acquired it
//!   meanwhile; its requests are not revived, but it is asked again (7.4) for what is still looking
//!   for an owner.
//! * **Lost federate, last federate**: [`InstanceOwnership::federate_resigned`] has no preconditions;
//!   what the directive leaves owned is divested and offered like after directive 1.
//!
//! # Invariants ([`AttributeOwnership::check_invariants`])
//!
//! * A divestiture or a request exists only while a federate owns the attribute; a search only while
//!   nobody does. An unowned attribute therefore has no pending request: it is granted at once.
//! * The owner is not among the requesters; a federate has at most one request per attribute.
//! * Willing to Acquire exists only while the owner is divesting; Waiting for a New Owner to be Found
//!   only while nobody is acquiring.
//! * While the owner is in Not Divesting, it was asked to release for every pending acquisition.
//! * Nothing pending is stored as "nothing": equal situations compare equal and serialize equally.
//! * State is `Clone + Debug + PartialEq + Serialize + Deserialize` and deterministic: `BTreeSet`s
//!   and one `Vec`, the requests in the order of their arrival.
//!
//! # Integration notes
//!
//! ## State the federation holds
//!
//! * Per instance attribute one [`AttributeOwnership`], here or inside a larger per-attribute record
//!   that implements [`OwnershipSlot`]; part of the save / restore snapshot. Nothing else is stored.
//! * The handle of `HLAprivilegeToDeleteObject`, an attribute like the others (7.1.3).
//!
//! ## The view
//!
//! [`InstanceView`] for one object instance: federates that know it, available attributes of the known
//! class at a federate, whether a federate publishes that class and a class attribute at that class.
//! The known class is the registered class for the registering federate and the discovered class for
//! the others. [`InstanceFacts`] is a ready-made view of plain sets.
//!
//! ## Handlers of `services/ownership.rs`
//!
//! Decode, answer `ObjectInstanceNotKnown` when the instance does not exist, build the view, call the
//! method named after the service, then for every event `deliver(recipient, callback.to_proto(instance))`
//! (receive order, no timestamp) and apply the follow-ups below to [`Outcome::changes`]. 7.13 returns
//! the divested set, 7.19 the indicator. On `NoAcquisitionPending` from 7.6 deliver the events too.
//! Inform Attribute Ownership † (7.18) is issued while the federate knows the instance and callbacks
//! keep their order, so none is invoked after Remove Object Instance † for that instance.
//!
//! ## Triggers from the other service groups
//!
//! * **6.8 Register**: [`AttributeOwnership::at_registration`] per available attribute of the
//!   registered class. MOM instances: [`AttributeOwnership::owned_by_rti`] for predefined attributes,
//!   [`AttributeOwnership::unowned`] for federate extensions; attributes a later FOM module adds to
//!   existing instances are unowned.
//! * **6.10 Update, 6.16 Delete**: `is_owned_by`, [`owns_privilege_to_delete`].
//! * **5.2 Publish**: after recording the publication, [`InstanceOwnership::federate_became_eligible`]
//!   for every instance whose known class at the federate is the published class.
//! * **6.9 Discover**: after the federate knows the instance, the same call for that instance.
//!   Subscribing has no ownership effect of its own.
//! * **5.3 Unpublish**: [`check_unpublish`] over the instances whose known class at the federate is
//!   the class, with the attributes that stop being published (the implicitly unpublished privilege
//!   included); then [`InstanceOwnership::publication_stopped`] on each of them.
//! * **4.12 Resign**: [`check_resign`] over all instances with [`ResignActions::of`] the directive
//!   (skipped for a lost federate, which resigns with its automatic directive, and for the last
//!   federate); then [`InstanceOwnership::federate_resigned`] per instance with `delete_objects` =
//!   the directive deletes or the federate is the last one. On [`ResignEffect::DeleteObject`] delete
//!   the instance as by 6.16.
//! * **6.16 / 6.17 deletion**: [`InstanceOwnership::object_deleted`] or simply drop the table.
//! * **6.18 Local Delete**: [`check_local_delete`], then [`InstanceOwnership::instance_forgotten`].
//! * **MOM**: `HLAunconditionalAttributeOwnershipDivestiture`, `HLAunpublishObjectClassAttributes` and
//!   `HLAresignFederationExecution` use the calls above for the designated federate;
//!   `HLAmodifyAttributeState` is [`InstanceOwnership::modify_attribute_state`].
//!
//! The kernel reserved hooks for this component in `federation/ownership.rs`; they map as follows:
//! its `Owner` and `AttributeOwnership` are replaced by the types of this module (`owner` becomes
//! [`AttributeOwnership::owner`]); `has_pending_acquisitions` is [`has_pending_acquisition`] over all
//! instances (or [`check_resign`] as a whole); `unpublish_blocked_by_acquisition` is
//! [`check_unpublish`]; `release_ownership` after 5.3 is [`InstanceOwnership::publication_stopped`];
//! `cancel_pending_acquisitions`, `release_all_ownership` and `offer_unowned_attributes` together are
//! [`InstanceOwnership::federate_resigned`].
//!
//! ## Follow-ups of a change of owner
//!
//! For every [`OwnershipChange`] (`previous` -> `current`):
//!
//! * Scope and discovery (6.1.1, 6.1.2): re-evaluate the attribute for every federate that knows or
//!   could discover the instance. Unowned: out of scope for all. Owned again: in scope for
//!   subscribers, and the instance may become discoverable. With `continuous` set in the
//!   [`OwnershipChange`] (7.6, 7.13) the attribute counts as continuously owned (7.1.2.1): only the
//!   two federates change sides. A change from federate to federate without it went through the
//!   unowned state (7.2, 5.3, resignation, MOM); whether subscribers are told Attributes Out Of
//!   Scope † and In Scope † for that instant is the federation's decision. The new owner goes out of
//!   scope implicitly, without a callback (7.7.4 c).
//! * Regions (9.1.3.2): the update region associations of the previous owner for the attribute end;
//!   the ones the new owner made earlier take effect, so region overlap is evaluated with them.
//! * Advisories (6.1.5, Figure 15): the previous owner gets no further Turn Updates On / Off; evaluate
//!   attribute relevance for the new owner and send Turn Updates On For Object Instance † if it
//!   applies. Only the owner gets Provide Attribute Value Update †.
//! * Orphans (6.1.6): an instance left with no owned attribute and known by nobody is purged.
//! * Time management: none. Transportation and order type stay with the instance attribute.
//! * MOM: the per-federate counters and `HLAobjectInstanceInformation` views follow `changes`.
#![allow(dead_code)]

mod events;
mod services;
mod state;
#[cfg(test)]
mod tests;
mod triggers;
mod view;

// The federation is plugged in after this component: until then nothing outside uses the exports.
#[allow(unused_imports)]
pub(crate) use events::{Outcome, OwnershipCallback, OwnershipChange, OwnershipEvent};
#[allow(unused_imports)]
pub(crate) use services::InstanceOwnership;
#[allow(unused_imports)]
pub(crate) use state::{
    Acquirer, AcquisitionKind, AttributeOwnership, Divestiture, Owner, OwnershipSlot, OwnershipState, Search,
};
#[allow(unused_imports)]
pub(crate) use triggers::{
    ModifyStateError, ResignActions, ResignEffect, at_registration, check_local_delete, check_resign,
    check_unpublish, has_pending_acquisition, owned_attributes, owns_any, owns_privilege_to_delete,
    pending_acquisitions,
};
#[allow(unused_imports)]
pub(crate) use view::{InstanceFacts, InstanceView, KnownFacts};
