//! The transitions triggered from outside ownership management: registration, publication, discovery,
//! resignation and loss of a federate, deletion, and the MOM interaction that modifies ownership.

use ExceptionKind as E;
use OwnershipState as S;
use ResignAction as R;

use super::*;

const DIRECTIVES: [ResignAction; 6] = [
    R::UnconditionallyDivestAttributes,
    R::DeleteObjects,
    R::CancelPendingOwnershipAcquisitions,
    R::DeleteObjectsThenDivest,
    R::CancelThenDeleteThenDivest,
    R::NoAction,
];

/// 6.8, 7.1: the registering federate owns what it publishes at the registered class; the rest is
/// unowned, is not offered to anybody, and can be acquired.
#[test]
fn registration() {
    let table = at_registration(ALL, A, &set(&[P, X]));
    assert_eq!(table.len(), 4);
    assert_eq!(owned_attributes(&table, A), set(&[P, X]));
    assert!(table[&Y].is_unowned() && table[&Z].is_unowned());
    assert!(table.values().all(AttributeOwnership::is_idle));
    assert_eq!(AttributeOwnership::at_registration(A, true), AttributeOwnership::new(owned(A)));
    assert_eq!(AttributeOwnership::at_registration(A, false), AttributeOwnership::unowned());

    let mut w = World::new();
    w.table = table;
    w.facts.know(A, ALL, [P, X]);
    w.facts.forget(B);
    w.facts.forget(C);
    // B discovers the instance and publishes Y; later it publishes Z too: never an offer, the
    // attributes were not left unowned by a divestiture or a resignation.
    assert!(w.discover(B, &[Y]).is_empty());
    assert!(w.publish(B, &[Z]).is_empty());
    assert!(!w.table[&Y].is_seeking_owner());
    let out = w.aoaia(B, &[Y], "b").unwrap();
    assert_eq!(out.events, vec![notification(B, &[Y], "")]);
    let out = w.aoa(B, &[Z], "b").unwrap();
    assert_eq!(out.events, vec![notification(B, &[Z], "")]);
}

/// 7.1, 7.2: an attribute left unowned by an unconditional divestiture is offered once to every
/// federate that becomes eligible, until it is owned; never to the divesting federate.
#[test]
fn orphans_are_offered_to_federates_that_become_eligible() {
    let mut w = World::new();
    w.facts.unpublish(C, [X]);
    let out = w.uaod(A, &[X], "left").unwrap();
    assert_eq!(out.events, vec![assumption(B, &[X], "left")]);
    // C starts publishing X.
    assert_eq!(w.publish(C, &[X]).events, vec![assumption(C, &[X], "left")]);
    assert!(w.publish(C, &[X]).is_empty(), "once per federate");
    assert!(w.publish(B, &[X]).is_empty());
    // D discovers the instance while publishing X.
    assert_eq!(w.discover(D, &[X, Y]).events, vec![assumption(D, &[X], "left")]);
    // A unpublishes and publishes again: still the divesting federate (7.4).
    w.unpublish(A, Some(&[X])).unwrap();
    assert!(w.publish(A, &[X]).is_empty());
    assert_eq!(w.table[&X].search().unwrap().asked, BTreeSet::from([B, C, D]));
    // A federate that publishes but does not know the instance is not eligible.
    w.facts.forget(D);
    w.trigger(|i, _| i.instance_forgotten(D));
    assert!(w.publish(D, &[X]).is_empty());
    assert_eq!(w.table[&X].search().unwrap().asked, BTreeSet::from([B, C]));
    // ... and after discovering the instance again it is asked like a new federate (6.18).
    assert_eq!(w.discover(D, &[X]).events, vec![assumption(D, &[X], "left")]);
    // Owned: the search is over.
    w.aoa(C, &[X], "c").unwrap();
    let late = FederateHandle(8);
    assert!(w.discover(late, &ALL).is_empty());
}

/// 7.3: federates that become eligible while the owner waits for a new owner are offered the
/// attribute; one callback per tag.
#[test]
fn discovery_during_searches_with_different_tags() {
    let mut w = World::new();
    w.uaod(A, &[X], "left").unwrap();
    w.naod(A, &[Y, Z], "take").unwrap();
    let out = w.discover(D, &ALL);
    assert_eq!(out.events, vec![assumption(D, &[X], "left"), assumption(D, &[Y, Z], "take")]);
    assert!(out.changes.is_empty());
    assert!(w.table[&Y].divestiture().unwrap().asked.contains(&D));
    // Completing Divestiture: a new owner is in sight, nobody else is asked.
    w.aoaia(B, &[Y], "b").unwrap();
    let late = FederateHandle(8);
    assert_eq!(
        w.discover(late, &ALL).events,
        vec![assumption(late, &[X], "left"), assumption(late, &[Z], "take")]
    );
}

/// 5.3, 7.1.1 b: the owner stops publishing. The attributes are unowned at once and not offered; a
/// federate that was acquiring gets its attribute.
#[test]
fn unpublish_while_owning() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    w.naod(A, &[Y], "take").unwrap();
    let out = w.unpublish(A, Some(&[X, Y, Z])).unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "")]);
    assert_eq!(
        out.changes,
        vec![
            change(X, owned(A), owned(B)),
            change(Y, owned(A), Owner::Unowned),
            change(Z, owned(A), Owner::Unowned),
        ]
    );
    assert_eq!(w.owner(P), owned(A), "not unpublished");
    assert!(w.table[&Y].is_idle(), "the negotiated divestiture ended, nobody is sought");
    assert!(w.table[&Z].is_idle());
    assert_eq!(w.state(A, Y), S::NotAbleToAcquire);
    assert!(w.discover(D, &ALL).is_empty(), "not offered");
    // The whole class.
    let out = w.unpublish(A, None).unwrap();
    assert_eq!(out.changes, vec![change(P, owned(A), Owner::Unowned)]);
    assert!(!owns_any(&w.table, A));
    // Unpublishing what is not owned changes nothing.
    assert!(w.unpublish(C, Some(&[X, Y])).unwrap().is_empty());
}

/// 5.3.3 f: publication cannot stop while the federate is trying to acquire a corresponding instance
/// attribute, with either service.
#[test]
fn unpublish_while_acquiring() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    w.naod(A, &[Y], "take").unwrap();
    w.aoaia(C, &[Y], "c").unwrap();
    assert_eq!(w.unpublish(B, Some(&[X])), Err(E::OwnershipAcquisitionPending));
    assert_eq!(w.unpublish(B, Some(&[Y, X])), Err(E::OwnershipAcquisitionPending));
    assert_eq!(w.unpublish(B, None), Err(E::OwnershipAcquisitionPending));
    assert_eq!(w.unpublish(C, Some(&[Y])), Err(E::OwnershipAcquisitionPending), "willing to acquire");
    assert!(w.facts.of(B).unwrap().published.contains(&X), "refused: still published");
    assert!(w.unpublish(B, Some(&[Y, Z])).unwrap().is_empty(), "other attributes are free");
    assert!(has_pending_acquisition(&w.table, B) && !has_pending_acquisition(&w.table, A));
    assert_eq!(pending_acquisitions(&w.table, C), set(&[Y]));
    // Several object instances: the one with the acquisition decides.
    let other = at_registration(ALL, A, &set(&ALL));
    let objects = [(ObjectInstanceHandle(1), &other), (INSTANCE, &w.table)];
    let error = check_unpublish(objects, B, None).unwrap_err();
    assert_eq!(error.kind, E::OwnershipAcquisitionPending);
    assert!(error.message.contains("object instance 7"), "{}", error.message);
    assert!(check_unpublish([(ObjectInstanceHandle(1), &other)], B, None).is_ok());
    // After the answer the federate may unpublish (7.10.4 b).
    w.denied(A, &[X], "no").unwrap();
    assert!(w.unpublish(B, Some(&[X])).unwrap().is_empty());
}

/// 4.12.3 d to f: which directive is refused for a federate that owns, acquires, or both.
#[test]
fn resign_preconditions() {
    let check = |w: &World, federate, directive| {
        check_resign([(INSTANCE, &w.table)], federate, ResignActions::of(directive), Some(P))
            .err()
            .map(|e| e.kind)
    };
    // A owns everything, the privilege to delete included.
    let mut w = World::new();
    for directive in DIRECTIVES {
        let expected = match directive {
            R::CancelPendingOwnershipAcquisitions | R::NoAction => Some(E::FederateOwnsAttributes),
            _ => None,
        };
        assert_eq!(check(&w, A, directive), expected, "{directive:?}: owner with the privilege");
        assert_eq!(check(&w, B, directive), None, "{directive:?}: owns nothing, acquires nothing");
    }
    // B takes the privilege: A still owns attributes of an instance it cannot delete.
    w.table.insert(P, AttributeOwnership::new(owned(B)));
    assert_eq!(check(&w, A, R::DeleteObjects), Some(E::FederateOwnsAttributes));
    assert_eq!(check(&w, A, R::DeleteObjectsThenDivest), None);
    assert_eq!(check(&w, B, R::DeleteObjects), None);
    assert_eq!(check(&w, B, R::NoAction), Some(E::FederateOwnsAttributes));
    // C is acquiring (one attribute with each service).
    w.aoa(C, &[X], "c").unwrap();
    w.naod(A, &[Y], "take").unwrap();
    w.aoaia(C, &[Y], "c").unwrap();
    for directive in DIRECTIVES {
        let expected = match directive {
            R::CancelPendingOwnershipAcquisitions | R::CancelThenDeleteThenDivest => None,
            _ => Some(E::OwnershipAcquisitionPending),
        };
        assert_eq!(check(&w, C, directive), expected, "{directive:?}: acquiring");
    }
    // B owns the privilege and is acquiring X: owning ranks above acquiring.
    w.aoa(B, &[X], "b").unwrap();
    assert_eq!(check(&w, B, R::NoAction), Some(E::FederateOwnsAttributes));
    assert_eq!(check(&w, B, R::CancelPendingOwnershipAcquisitions), Some(E::FederateOwnsAttributes));
    assert_eq!(check(&w, B, R::UnconditionallyDivestAttributes), Some(E::OwnershipAcquisitionPending));
    assert_eq!(check(&w, B, R::DeleteObjects), Some(E::OwnershipAcquisitionPending));
    assert_eq!(check(&w, B, R::CancelThenDeleteThenDivest), None);
    // Several object instances: the precedence holds across them.
    let other = at_registration(ALL, C, &set(&[X]));
    let objects = [(INSTANCE, &w.table), (ObjectInstanceHandle(9), &other)];
    let error = check_resign(objects, C, ResignActions::of(R::NoAction), Some(P)).unwrap_err();
    assert_eq!(error.kind, E::FederateOwnsAttributes, "owned on the second, acquiring on the first");
    assert!(error.message.contains("object instance 9"), "{}", error.message);
    // Without the privilege attribute in the FDD nothing can be deleted.
    assert_eq!(
        check_resign([(INSTANCE, &World::new().table)], A, ResignActions::of(R::DeleteObjects), None)
            .unwrap_err()
            .kind,
        E::FederateOwnsAttributes
    );
}

#[test]
fn resign_actions_of_the_directives() {
    let actions = |directive| {
        let ResignActions { cancel, delete, divest } = ResignActions::of(directive);
        (cancel, delete, divest)
    };
    assert_eq!(actions(R::UnconditionallyDivestAttributes), (false, false, true));
    assert_eq!(actions(R::DeleteObjects), (false, true, false));
    assert_eq!(actions(R::CancelPendingOwnershipAcquisitions), (true, false, false));
    assert_eq!(actions(R::DeleteObjectsThenDivest), (false, true, true));
    assert_eq!(actions(R::CancelThenDeleteThenDivest), (true, true, true));
    assert_eq!(actions(R::NoAction), (false, false, false));
}

/// Directive 1: everything the federate owns is divested as by 7.2, with an empty tag.
#[test]
fn resign_divesting() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    let (effect, out) = w.resign(A, R::UnconditionallyDivestAttributes).unwrap();
    assert_eq!(effect, ResignEffect::ObjectKept);
    // X goes to B, which was acquiring it; the rest is offered to B and C.
    assert_eq!(
        out.events,
        vec![assumption(B, &[P, Y, Z], ""), assumption(C, &[P, Y, Z], ""), notification(B, &[X], "")]
    );
    assert_eq!(out.lost_by(A), set(&ALL));
    assert_eq!(out.acquired_by(B), set(&[X]));
    assert!(!owns_any(&w.table, A));
    assert!(w.table[&Y].is_seeking_owner());
    // The search goes on for federates that become eligible (4.12).
    assert_eq!(w.discover(D, &ALL).events, vec![assumption(D, &[P, Y, Z], "")]);
    let out = w.aoaia(C, &[P, Y, Z], "c").unwrap();
    assert_eq!(out.events, vec![notification(C, &[P, Y, Z], "")]);
}

/// Directive 2 and 4: the instances for which the federate holds the privilege are deleted by the
/// caller; attributes of other instances are divested.
#[test]
fn resign_deleting() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    let before = w.table.clone();
    let (effect, out) = w.resign(A, R::DeleteObjects).unwrap();
    assert_eq!(effect, ResignEffect::DeleteObject);
    assert!(out.is_empty(), "the deletion is the caller's");
    assert_eq!(w.table, before);
    // The caller deletes the instance.
    let ((), out) = w.trigger(|i, out| i.object_deleted(out));
    assert!(out.events.is_empty(), "the federates learn it from Remove Object Instance");
    assert_eq!(out.changes.len(), 4);
    assert!(out.changes.iter().all(|c| c.previous == owned(A) && c.current == Owner::Unowned));
    assert!(w.table.values().all(|state| state.is_unowned() && state.is_idle()));
    assert!(!has_pending_acquisition(&w.table, B));

    // Without the privilege the instance stays and directive 4 divests.
    let mut w = World::new();
    w.table.insert(P, AttributeOwnership::new(owned(B)));
    assert_eq!(w.resign(A, R::DeleteObjects), Err(E::FederateOwnsAttributes));
    let (effect, out) = w.resign(A, R::DeleteObjectsThenDivest).unwrap();
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert_eq!(out.events, vec![assumption(B, &[X, Y, Z], ""), assumption(C, &[X, Y, Z], "")]);
    assert_eq!(w.owner(P), owned(B));
}

/// Directive 3 and 5: the requests of the resigning federate end silently.
#[test]
fn resign_cancelling() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    w.aoa(B, &[Y], "b").unwrap();
    assert_eq!(w.resign(B, R::NoAction), Err(E::OwnershipAcquisitionPending));
    assert_eq!(w.resign(B, R::UnconditionallyDivestAttributes), Err(E::OwnershipAcquisitionPending));
    let (effect, out) = w.resign(B, R::CancelPendingOwnershipAcquisitions).unwrap();
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert!(out.is_empty());
    assert!(!has_pending_acquisition(&w.table, B));
    assert!(w.table[&Y].is_idle());
    // A was asked to confirm for B: it finds out when it confirms (4.12: the negotiated divestiture
    // may be left without a taker).
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    assert_eq!(w.confirm(A, &[X], ""), Err(E::NoAcquisitionPending));
    assert_eq!(w.state(A, X), S::WaitingForNewOwner);
    assert!(!w.table[&X].divestiture().unwrap().asked.contains(&B), "resigned federates are forgotten");

    // Directive 5 with attributes and requests at once.
    let mut w = World::new();
    w.table.insert(P, AttributeOwnership::new(owned(B)));
    w.aoa(B, &[X], "b").unwrap();
    w.aoa(C, &[P], "c").unwrap();
    let (effect, out) = w.resign(B, R::CancelThenDeleteThenDivest).unwrap();
    assert_eq!(effect, ResignEffect::DeleteObject, "B holds the privilege");
    assert!(out.is_empty());
    assert!(!has_pending_acquisition(&w.table, B), "cancelled before the deletion");
}

/// The owner resigns in each stage of a negotiated divestiture.
#[test]
fn owner_resigns_while_divesting() {
    // Waiting for a New Owner to be Found: a new search with an empty tag begins.
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    let (_, out) = w.resign(A, R::UnconditionallyDivestAttributes).unwrap();
    assert_eq!(out.events, vec![assumption(B, &ALL, ""), assumption(C, &ALL, "")]);
    assert!(w.table.values().all(|state| state.is_unowned() && state.divestiture().is_none()));
    // Completing Divestiture: the willing federate gets the attribute.
    let mut w = World::new();
    w.table.insert(P, AttributeOwnership::new(owned(C)));
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    w.aoa(C, &[X], "c").unwrap();
    let (_, out) = w.resign(A, R::DeleteObjectsThenDivest).unwrap();
    assert_eq!(
        out.events,
        vec![
            notification(B, &[X], ""),
            release_request(B, &[X], "c"),
            assumption(B, &[Y, Z], ""),
            assumption(C, &[Y, Z], ""),
        ]
    );
    assert_eq!(w.owner(X), owned(B));
}

/// 4.1.6: a lost federate resigns with its automatic directive and without preconditions; whatever
/// the directive leaves behind is settled.
#[test]
fn lost_federate() {
    // The lost owner had the directive "no action": its attributes are divested and offered.
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    assert_eq!(w.resign(A, R::NoAction), Err(E::FederateOwnsAttributes), "refused when it asks itself");
    let (effect, out) = w.leave(A, false);
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert_eq!(
        out.events,
        vec![assumption(B, &[P, Y, Z], ""), assumption(C, &[P, Y, Z], ""), notification(B, &[X], "")]
    );
    assert!(!owns_any(&w.table, A));
    // The default directive deletes.
    let mut w = World::new();
    assert_eq!(w.leave(A, true).0, ResignEffect::DeleteObject);

    // A lost acquirer: its requests end, also with a directive that does not cancel.
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    w.aoa(C, &[X], "c").unwrap();
    let (effect, out) = w.leave(B, false);
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert!(out.is_empty());
    let (divested, out) = w.aodiw(A, &[X], "go").unwrap();
    assert_eq!(divested, set(&[X]));
    assert_eq!(out.events, vec![notification(C, &[X], "go")], "the next in line");

    // Lost while owning one attribute and acquiring another.
    let mut w = World::new();
    w.table.insert(Z, AttributeOwnership::new(owned(B)));
    w.aoa(B, &[X], "b").unwrap();
    w.aoa(A, &[Z], "a").unwrap();
    let (_, out) = w.leave(B, false);
    assert_eq!(out.events, vec![notification(A, &[Z], "")]);
    assert_eq!(out.changes, vec![change(Z, owned(B), owned(A))]);
    assert!(w.table.values().all(AttributeOwnership::is_idle));
}

/// 4.12: the last joined federate deletes whatever it may, with any directive.
#[test]
fn last_federate() {
    let mut w = World::new();
    w.facts.forget(B);
    w.facts.forget(C);
    assert_eq!(w.leave(A, true).0, ResignEffect::DeleteObject);
    // An instance it cannot delete is left unowned; nobody is there to be asked.
    let mut w = World::new();
    w.facts.forget(B);
    w.facts.forget(C);
    w.table.insert(P, AttributeOwnership::unowned());
    let (effect, out) = w.leave(A, true);
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert!(out.events.is_empty());
    assert_eq!(out.changes.len(), 3);
    assert!(w.table.values().all(AttributeOwnership::is_unowned));
}

/// 6.16: everything pending ends with the object instance.
#[test]
fn object_deleted() {
    let mut w = World::new();
    w.table.insert(Z, AttributeOwnership::owned_by_rti());
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    w.aoa(C, &[Y], "c").unwrap();
    w.uaod(A, &[P], "left").unwrap();
    let ((), out) = w.trigger(|i, out| i.object_deleted(out));
    assert!(out.events.is_empty());
    assert_eq!(
        out.changes,
        vec![
            change(X, owned(A), Owner::Unowned),
            change(Y, owned(A), Owner::Unowned),
            change(Z, Owner::Rti, Owner::Unowned),
        ]
    );
    assert!(w.table.values().all(|state| state.is_unowned() && state.is_idle()));
    for federate in [A, B, C] {
        assert!(check_local_delete(&w.table, federate).is_ok());
        assert!(check_unpublish([(INSTANCE, &w.table)], federate, None).is_ok());
    }
}

/// 6.18: a federate cannot forget an instance of which it owns or acquires attributes.
#[test]
fn local_delete() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    let kind = |w: &World, federate| check_local_delete(&w.table, federate).err().map(|e| e.kind);
    assert_eq!(kind(&w, A), Some(E::FederateOwnsAttributes));
    assert_eq!(kind(&w, B), Some(E::OwnershipAcquisitionPending));
    assert_eq!(kind(&w, C), None);
    // Owning ranks above acquiring.
    w.table.insert(Z, AttributeOwnership::new(owned(B)));
    assert_eq!(kind(&w, B), Some(E::FederateOwnsAttributes));
    w.table.insert(Z, AttributeOwnership::new(owned(A)));
    w.naod(A, &[Y], "take").unwrap();
    w.aoaia(C, &[Y], "c").unwrap();
    assert_eq!(kind(&w, C), Some(E::OwnershipAcquisitionPending), "willing to acquire");
}

/// 11.4 `HLAmodifyAttributeState`: ownership moves without the consent of anybody and without a
/// notification to the two federates (7.1).
#[test]
fn mom_modify_attribute_state() {
    let modify = |w: &mut World, federate, attribute, owned| {
        let before = w.table.clone();
        let (result, out) = w.trigger(|i, out| i.modify_attribute_state(federate, attribute, owned, out));
        if result.is_err() {
            assert_eq!(w.table, before);
            assert!(out.is_empty());
        }
        result.map(|()| out)
    };
    let mut w = World::new();
    w.facts.know(D, [X, Y], [Y]);
    w.table.insert(Z, AttributeOwnership::owned_by_rti());
    // Refusals.
    assert_eq!(modify(&mut w, FederateHandle(9), X, true), Err(ModifyStateError::ObjectInstanceNotKnown));
    assert_eq!(modify(&mut w, B, UNDEFINED, true), Err(ModifyStateError::AttributeNotDefined));
    assert_eq!(
        modify(&mut w, D, P, true),
        Err(ModifyStateError::AttributeNotDefined),
        "not at its known class"
    );
    assert_eq!(modify(&mut w, B, Z, true), Err(ModifyStateError::OwnedByRti));
    assert_eq!(modify(&mut w, D, X, true), Err(ModifyStateError::AttributeNotPublished));
    assert!(!ModifyStateError::OwnedByRti.to_string().is_empty());

    // From one federate to another: no callback at all, the negotiated divestiture is over.
    w.naod(A, &[X], "take").unwrap();
    let out = modify(&mut w, B, X, true).unwrap();
    assert!(out.events.is_empty());
    assert_eq!(out.changes, vec![change(X, owned(A), owned(B))]);
    assert!(w.table[&X].is_idle());
    assert!(modify(&mut w, B, X, true).unwrap().is_empty(), "already the owner");

    // With requests pending: the own request of the new owner ends silently, a willing federate is
    // refused, a pending acquisition is announced to the new owner.
    w.naod(A, &[Y], "take").unwrap();
    w.aoaia(B, &[Y], "b").unwrap();
    w.aoaia(C, &[Y], "c willing").unwrap();
    w.aoa(D, &[Y], "d pending").unwrap();
    let out = modify(&mut w, B, Y, true).unwrap();
    assert_eq!(out.events, vec![unavailable(C, &[Y], ""), release_request(B, &[Y], "d pending")]);
    assert_eq!(out.changes, vec![change(Y, owned(A), owned(B))]);
    assert_eq!(w.state(D, Y), S::AcquisitionPending);

    // Taking ownership away: the federate that asked first gets it, with a notification of its own.
    let out = modify(&mut w, B, Y, false).unwrap();
    assert_eq!(out.events, vec![notification(D, &[Y], "")]);
    assert_eq!(out.changes, vec![change(Y, owned(B), owned(D))]);
    // Without a request the attribute is unowned and not offered.
    let out = modify(&mut w, B, X, false).unwrap();
    assert!(out.events.is_empty());
    assert_eq!(out.changes, vec![change(X, owned(B), Owner::Unowned)]);
    assert!(w.table[&X].is_idle());
    assert!(modify(&mut w, B, X, false).unwrap().is_empty(), "not the owner: no effect");
    assert!(modify(&mut w, B, Z, false).unwrap().is_empty(), "owned by the RTI: no effect");
    // An unowned attribute with a search going on can be assigned too.
    w.uaod(A, &[P], "left").unwrap();
    let out = modify(&mut w, C, P, true).unwrap();
    assert_eq!(out.changes, vec![change(P, Owner::Unowned, owned(C))]);
    assert!(w.table[&P].is_idle());
}

/// The ready-made view: what a federate publishes is always within its known class, and a federate
/// that does not know the instance publishes nothing as far as this instance is concerned.
#[test]
fn instance_facts() {
    let mut facts = InstanceFacts::default();
    assert!(facts.knowing_federates().is_empty() && !facts.knows(A));
    facts.know(B, [X, Y], [Y, Z]);
    facts.know(A, ALL, NONE);
    assert_eq!(facts.knowing_federates(), vec![A, B], "ascending");
    assert!(facts.is_available(B, X) && !facts.is_available(B, Z) && !facts.is_available(C, X));
    assert!(facts.publishes(B, Y) && !facts.publishes(B, X));
    assert!(!facts.publishes(B, Z), "Z is not an attribute of the known class of B");
    assert!(
        facts.publishes_known_class(B) && !facts.publishes_known_class(A) && !facts.publishes_known_class(C)
    );
    facts.publish(B, [X, Z]);
    facts.publish(C, [X]);
    assert_eq!(facts.of(B).unwrap().published, set(&[X, Y]));
    assert!(facts.of(C).is_none() && !facts.publishes(C, X));
    facts.unpublish(B, [X, Y]);
    facts.unpublish(C, [X]);
    assert!(!facts.publishes_known_class(B));
    assert_eq!(facts.of(B).unwrap().available, set(&[X, Y]));
    // Knowing the instance anew (Local Delete, then a discovery at another class) replaces the facts.
    facts.know(B, ALL, [Z]);
    assert!(facts.publishes(B, Z) && facts.is_available(B, P));
    assert!(facts.forget(B) && !facts.forget(B) && !facts.knows(B));
}
