//! Tests of the ownership component.
//!
//! [`World`] is one object instance with four attributes (`P` stands for `HLAprivilegeToDeleteObject`)
//! and the facts about it. Every operation runs through [`World::run`] or [`World::trigger`], which
//! check the invariants of every attribute afterwards and that an error left no effect.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiResult};
use microrti_proto::ResignAction;

use super::*;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle};

mod figure;
mod scenarios;
mod services;
mod triggers;
mod walk;

const A: FederateHandle = FederateHandle(1);
const B: FederateHandle = FederateHandle(2);
const C: FederateHandle = FederateHandle(3);
/// A joined federate that does not know the object instance unless a test says so.
const D: FederateHandle = FederateHandle(4);

/// `HLAprivilegeToDeleteObject`.
const P: AttributeHandle = AttributeHandle(1);
const X: AttributeHandle = AttributeHandle(10);
const Y: AttributeHandle = AttributeHandle(11);
const Z: AttributeHandle = AttributeHandle(12);
/// An attribute the registered class does not have.
const UNDEFINED: AttributeHandle = AttributeHandle(99);
const ALL: [AttributeHandle; 4] = [P, X, Y, Z];
const NONE: [AttributeHandle; 0] = [];

const INSTANCE: ObjectInstanceHandle = ObjectInstanceHandle(7);

type Table = BTreeMap<AttributeHandle, AttributeOwnership>;
type Instance<'a> = InstanceOwnership<'a, AttributeOwnership, InstanceFacts>;
type Step = Result<Outcome, ExceptionKind>;

fn set(attributes: &[AttributeHandle]) -> BTreeSet<AttributeHandle> {
    attributes.iter().copied().collect()
}

fn tag(text: &str) -> Bytes {
    Bytes::copy_from_slice(text.as_bytes())
}

/// A change of owner that is not a handover: to or from unowned, or through the unowned state.
fn change(attribute: AttributeHandle, previous: Owner, current: Owner) -> OwnershipChange {
    OwnershipChange { attribute, previous, current, continuous: false }
}

/// One federate hands the attribute to the next (7.6, 7.13): continuously owned (7.1.2.1).
fn handover(attribute: AttributeHandle, from: FederateHandle, to: FederateHandle) -> OwnershipChange {
    OwnershipChange { attribute, previous: owned(from), current: owned(to), continuous: true }
}

fn owned(federate: FederateHandle) -> Owner {
    Owner::Federate(federate)
}

/// Request Attribute Ownership Assumption † (7.4).
fn assumption(recipient: FederateHandle, attributes: &[AttributeHandle], text: &str) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback = OwnershipCallback::RequestAttributeOwnershipAssumption { attributes, tag: tag(text) };
    OwnershipEvent { recipient, callback }
}

/// Request Divestiture Confirmation † (7.5).
fn confirmation(recipient: FederateHandle, attributes: &[AttributeHandle], text: &str) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback = OwnershipCallback::RequestDivestitureConfirmation { attributes, tag: tag(text) };
    OwnershipEvent { recipient, callback }
}

/// Attribute Ownership Acquisition Notification † (7.7).
fn notification(recipient: FederateHandle, attributes: &[AttributeHandle], text: &str) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback =
        OwnershipCallback::AttributeOwnershipAcquisitionNotification { attributes, tag: tag(text) };
    OwnershipEvent { recipient, callback }
}

/// Attribute Ownership Unavailable † (7.10).
fn unavailable(recipient: FederateHandle, attributes: &[AttributeHandle], text: &str) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback = OwnershipCallback::AttributeOwnershipUnavailable { attributes, tag: tag(text) };
    OwnershipEvent { recipient, callback }
}

/// Request Attribute Ownership Release † (7.11).
fn release_request(recipient: FederateHandle, attributes: &[AttributeHandle], text: &str) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback = OwnershipCallback::RequestAttributeOwnershipRelease { attributes, tag: tag(text) };
    OwnershipEvent { recipient, callback }
}

/// Confirm Attribute Ownership Acquisition Cancellation † (7.16).
fn cancellation(recipient: FederateHandle, attributes: &[AttributeHandle]) -> OwnershipEvent {
    let attributes = set(attributes);
    let callback = OwnershipCallback::ConfirmAttributeOwnershipAcquisitionCancellation { attributes };
    OwnershipEvent { recipient, callback }
}

/// Inform Attribute Ownership † (7.18).
fn inform(recipient: FederateHandle, attributes: &[AttributeHandle], owner: Owner) -> OwnershipEvent {
    let callback = OwnershipCallback::InformAttributeOwnership { attributes: set(attributes), owner };
    OwnershipEvent { recipient, callback }
}

/// Short name of a callback, for tables and counters.
fn name(callback: &OwnershipCallback) -> &'static str {
    match callback {
        OwnershipCallback::RequestAttributeOwnershipAssumption { .. } => "assumption",
        OwnershipCallback::RequestDivestitureConfirmation { .. } => "confirmation",
        OwnershipCallback::AttributeOwnershipAcquisitionNotification { .. } => "notification",
        OwnershipCallback::AttributeOwnershipUnavailable { .. } => "unavailable",
        OwnershipCallback::RequestAttributeOwnershipRelease { .. } => "release",
        OwnershipCallback::ConfirmAttributeOwnershipAcquisitionCancellation { .. } => "cancellation",
        OwnershipCallback::InformAttributeOwnership { owner: Owner::Federate(_), .. } => "inform",
        OwnershipCallback::InformAttributeOwnership { owner: Owner::Rti, .. } => "owned by RTI",
        OwnershipCallback::InformAttributeOwnership { owner: Owner::Unowned, .. } => "not owned",
    }
}

/// The names of the callbacks one federate gets, in delivery order.
fn names_for(out: &Outcome, federate: FederateHandle) -> Vec<&'static str> {
    out.callbacks_for(federate).map(name).collect()
}

struct World {
    table: Table,
    facts: InstanceFacts,
    /// What the last failed operation appended to its outcome; only 7.6 may append anything.
    leftover: Outcome,
}

impl World {
    /// A, B and C know the instance and publish every attribute at their known class; `registering`
    /// registered it and therefore owns every attribute.
    fn registered_by(registering: FederateHandle) -> Self {
        let mut facts = InstanceFacts::default();
        for federate in [A, B, C] {
            facts.know(federate, ALL, ALL);
        }
        Self { table: at_registration(ALL, registering, &set(&ALL)), facts, leftover: Outcome::default() }
    }

    /// The instance registered by A.
    fn new() -> Self {
        Self::registered_by(A)
    }

    fn assert_invariants(&self) {
        for (attribute, state) in &self.table {
            if let Err(broken) = state.check_invariants() {
                panic!("attribute {attribute}: {broken}");
            }
        }
    }

    /// Runs a service. An error must leave neither a change of state nor an outcome behind, unless
    /// it is `NoAcquisitionPending` (7.6).
    fn run<T>(
        &mut self,
        operation: impl FnOnce(&mut Instance<'_>, &mut Outcome) -> RtiResult<T>,
    ) -> Result<(T, Outcome), ExceptionKind> {
        let before = self.table.clone();
        let mut out = Outcome::default();
        let result = operation(&mut InstanceOwnership::new(&mut self.table, &self.facts), &mut out);
        self.assert_invariants();
        match result {
            Ok(value) => Ok((value, out)),
            Err(error) => {
                if error.kind != ExceptionKind::NoAcquisitionPending {
                    assert_eq!(self.table, before, "{error}: an error must not change the state");
                    assert!(out.is_empty(), "{error}: an error must not produce {out:?}");
                }
                self.leftover = out;
                Err(error.kind)
            }
        }
    }

    /// Runs a transition that cannot fail.
    fn trigger<T>(&mut self, operation: impl FnOnce(&mut Instance<'_>, &mut Outcome) -> T) -> (T, Outcome) {
        let mut out = Outcome::default();
        let value = operation(&mut InstanceOwnership::new(&mut self.table, &self.facts), &mut out);
        self.assert_invariants();
        (value, out)
    }

    /// Unconditional Attribute Ownership Divestiture (7.2).
    fn uaod(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.unconditional_attribute_ownership_divestiture(federate, &attributes, &tag, out))
            .map(|(_, out)| out)
    }

    /// Negotiated Attribute Ownership Divestiture (7.3).
    fn naod(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.negotiated_attribute_ownership_divestiture(federate, &attributes, &tag, out))
            .map(|(_, out)| out)
    }

    /// Confirm Divestiture (7.6).
    fn confirm(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.confirm_divestiture(federate, &attributes, &tag, out)).map(|(_, out)| out)
    }

    /// Attribute Ownership Acquisition (7.8).
    fn aoa(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.attribute_ownership_acquisition(federate, &attributes, &tag, out))
            .map(|(_, out)| out)
    }

    /// Attribute Ownership Acquisition If Available (7.9).
    fn aoaia(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.attribute_ownership_acquisition_if_available(federate, &attributes, &tag, out))
            .map(|(_, out)| out)
    }

    /// Attribute Ownership Release Denied (7.12).
    fn denied(&mut self, federate: FederateHandle, attributes: &[AttributeHandle], text: &str) -> Step {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.attribute_ownership_release_denied(federate, &attributes, &tag, out))
            .map(|(_, out)| out)
    }

    /// Attribute Ownership Divestiture If Wanted (7.13).
    fn aodiw(
        &mut self,
        federate: FederateHandle,
        attributes: &[AttributeHandle],
        text: &str,
    ) -> Result<(BTreeSet<AttributeHandle>, Outcome), ExceptionKind> {
        let (attributes, tag) = (set(attributes), tag(text));
        self.run(|i, out| i.attribute_ownership_divestiture_if_wanted(federate, &attributes, &tag, out))
    }

    /// Cancel Negotiated Attribute Ownership Divestiture (7.14).
    fn cancel_naod(&mut self, federate: FederateHandle, attributes: &[AttributeHandle]) -> Step {
        let attributes = set(attributes);
        self.run(|i, out| i.cancel_negotiated_attribute_ownership_divestiture(federate, &attributes, out))
            .map(|(_, out)| out)
    }

    /// Cancel Attribute Ownership Acquisition (7.15).
    fn cancel_aoa(&mut self, federate: FederateHandle, attributes: &[AttributeHandle]) -> Step {
        let attributes = set(attributes);
        self.run(|i, out| i.cancel_attribute_ownership_acquisition(federate, &attributes, out))
            .map(|(_, out)| out)
    }

    /// Query Attribute Ownership (7.17).
    fn query(&mut self, federate: FederateHandle, attributes: &[AttributeHandle]) -> Step {
        let attributes = set(attributes);
        self.run(|i, out| i.query_attribute_ownership(federate, &attributes, out)).map(|(_, out)| out)
    }

    /// Is Attribute Owned By Federate (7.19).
    fn is_owned(
        &mut self,
        federate: FederateHandle,
        attribute: AttributeHandle,
    ) -> Result<bool, ExceptionKind> {
        self.run(|i, _| i.is_attribute_owned_by_federate(federate, attribute)).map(|(owned, _)| owned)
    }

    /// Publish Object Class Attributes (5.2) at the known class of the instance.
    fn publish(&mut self, federate: FederateHandle, attributes: &[AttributeHandle]) -> Outcome {
        self.facts.publish(federate, attributes.iter().copied());
        self.trigger(|i, out| i.federate_became_eligible(federate, out)).1
    }

    /// Discover Object Instance † (6.9) at a class with all attributes, of which the federate
    /// publishes `published`.
    fn discover(&mut self, federate: FederateHandle, published: &[AttributeHandle]) -> Outcome {
        self.facts.know(federate, ALL, published.iter().copied());
        self.trigger(|i, out| i.federate_became_eligible(federate, out)).1
    }

    /// Unpublish Object Class Attributes (5.3) at the known class of the instance; `None` unpublishes
    /// the whole class.
    fn unpublish(&mut self, federate: FederateHandle, attributes: Option<&[AttributeHandle]>) -> Step {
        let unpublished = attributes.map(set);
        check_unpublish([(INSTANCE, &self.table)], federate, unpublished.as_ref()).map_err(|e| e.kind)?;
        self.facts.unpublish(federate, attributes.unwrap_or(&ALL).iter().copied());
        Ok(self.trigger(|i, out| i.publication_stopped(federate, unpublished.as_ref(), out)).1)
    }

    /// Resign Federation Execution (4.12) with its preconditions.
    fn resign(
        &mut self,
        federate: FederateHandle,
        directive: ResignAction,
    ) -> Result<(ResignEffect, Outcome), ExceptionKind> {
        let actions = ResignActions::of(directive);
        check_resign([(INSTANCE, &self.table)], federate, actions, Some(P)).map_err(|e| e.kind)?;
        Ok(self.leave(federate, actions.delete))
    }

    /// The federate leaves without preconditions (lost federate, 4.1.6).
    fn leave(&mut self, federate: FederateHandle, delete_objects: bool) -> (ResignEffect, Outcome) {
        let result = self.trigger(|i, out| i.federate_resigned(federate, delete_objects, Some(P), out));
        self.facts.forget(federate);
        result
    }

    fn owner(&self, attribute: AttributeHandle) -> Owner {
        self.table[&attribute].owner()
    }

    /// The Figure 16 state of an attribute at a federate that knows the instance.
    fn state(&mut self, federate: FederateHandle, attribute: AttributeHandle) -> OwnershipState {
        let state = InstanceOwnership::new(&mut self.table, &self.facts).state_of(federate, attribute);
        state.expect("the federate knows the instance and its known class has the attribute")
    }
}
