//! The classic ownership exchanges, end to end, with the exact callbacks and tags.

use ExceptionKind as E;
use OwnershipState as S;

use super::*;

/// Pull: B asks, the owner releases with Attribute Ownership Divestiture If Wanted.
#[test]
fn pull_released_with_divestiture_if_wanted() {
    let mut w = World::new();
    let out = w.aoa(B, &[X], "b needs it").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[X], "b needs it")]);
    let (divested, out) = w.aodiw(A, &[X, Y], "all yours").unwrap();
    assert_eq!(divested, set(&[X]));
    assert_eq!(out.events, vec![notification(B, &[X], "all yours")]);
    assert_eq!((w.owner(X), w.owner(Y)), (owned(B), owned(A)));
    assert_eq!((w.state(A, X), w.state(B, X)), (S::NotAcquiring, S::NotDivesting));
}

/// Pull: the owner releases with Unconditional Attribute Ownership Divestiture. The attribute goes
/// straight to the federate that asked; nobody else is offered it.
#[test]
fn pull_released_with_unconditional_divestiture() {
    let mut w = World::new();
    w.aoa(B, &[X], "b needs it").unwrap();
    let out = w.uaod(A, &[X], "gone").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "gone")]);
    assert_eq!(out.changes, vec![change(X, owned(A), owned(B))], "through the unowned state (7.2)");
    assert!(w.table[&X].is_idle());
}

/// Pull: the owner answers with a negotiated divestiture and completes it.
#[test]
fn pull_released_with_negotiated_divestiture() {
    let mut w = World::new();
    w.aoa(B, &[X], "b needs it").unwrap();
    let out = w.naod(A, &[X], "who wants it").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X], "b needs it")], "nobody else is asked");
    let out = w.confirm(A, &[X], "confirmed").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "confirmed")]);
    assert_eq!(w.owner(X), owned(B));
}

/// Pull: the owner denies. The request is over; a new one asks the owner again.
#[test]
fn pull_denied() {
    let mut w = World::new();
    w.aoa(B, &[X, Y], "b needs them").unwrap();
    let out = w.denied(A, &[X], "not now").unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X], "not now")]);
    assert_eq!((w.state(B, X), w.state(B, Y)), (S::NotAcquiring, S::AcquisitionPending));
    assert_eq!(w.owner(X), owned(A));
    assert_eq!(w.cancel_aoa(B, &[X]), Err(E::AttributeAcquisitionWasNotRequested));
    let out = w.aoa(B, &[X], "please").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[X], "please")]);
}

/// Push: the owner offers, another federate acquires, the owner confirms.
#[test]
fn push_with_negotiated_divestiture() {
    let mut w = World::new();
    let out = w.naod(A, &[X], "take it").unwrap();
    assert_eq!(out.events, vec![assumption(B, &[X], "take it"), assumption(C, &[X], "take it")]);
    let out = w.aoa(C, &[X], "c takes it").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X], "c takes it")], "no release request while divesting");
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    assert_eq!(w.owner(X), owned(A), "the owner keeps updating until it confirms");
    let out = w.confirm(A, &[X], "done").unwrap();
    assert_eq!(out.events, vec![notification(C, &[X], "done")]);
    assert_eq!(out.changes, vec![handover(X, A, C)]);
    // B answers the offer too late: the new owner is not divesting.
    let out = w.aoaia(B, &[X], "b").unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X], "")]);
}

/// Orphan: unconditional divestiture, then Attribute Ownership Acquisition If Available.
#[test]
fn orphan_acquired_if_available() {
    let mut w = World::new();
    let out = w.uaod(A, &[X, Y], "left").unwrap();
    assert_eq!(out.events, vec![assumption(B, &[X, Y], "left"), assumption(C, &[X, Y], "left")]);
    let out = w.aoaia(B, &[X], "b").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "left")]);
    // Attribute Ownership Acquisition works the same on an unowned attribute.
    let out = w.aoa(C, &[Y], "c").unwrap();
    assert_eq!(out.events, vec![notification(C, &[Y], "left")]);
    assert_eq!(out.changes, vec![change(Y, Owner::Unowned, owned(C))]);
    assert_eq!((w.owner(X), w.owner(Y)), (owned(B), owned(C)));
    assert!(w.table[&X].is_idle() && w.table[&Y].is_idle());
    // Owned again: a federate that becomes eligible now is not asked (7.2).
    assert!(w.discover(D, &ALL).is_empty());
}

/// The divesting federate is not asked, but it may take the attribute back.
#[test]
fn orphan_taken_back_by_the_divesting_federate() {
    let mut w = World::new();
    w.uaod(A, &[X], "left").unwrap();
    let out = w.aoaia(A, &[X], "back").unwrap();
    assert_eq!(out.events, vec![notification(A, &[X], "left")]);
    assert_eq!(w.owner(X), owned(A));
}

/// Two federates want the same attribute: the first request wins, the second is carried over to the
/// new owner, which is asked to release in turn.
#[test]
fn competing_acquisitions() {
    let mut w = World::new();
    w.aoa(B, &[X], "b first").unwrap();
    let out = w.aoa(C, &[X], "c second").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[X], "c second")]);
    let (_, out) = w.aodiw(A, &[X], "go").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "go"), release_request(B, &[X], "c second")]);
    assert_eq!(out.changes, vec![handover(X, A, B)]);
    assert_eq!((w.state(B, X), w.state(C, X)), (S::NotDivesting, S::AcquisitionPending));
    // B passes it on.
    let (divested, out) = w.aodiw(B, &[X], "next").unwrap();
    assert_eq!(divested, set(&[X]));
    assert_eq!(out.events, vec![notification(C, &[X], "next")]);
    assert!(w.table[&X].is_idle());
}

/// Two federates are willing to acquire: the first gets the attribute, the other is told that it is
/// unavailable because the new owner is not divesting.
#[test]
fn competing_willing_federates() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    w.aoaia(C, &[X], "c").unwrap();
    let out = w.confirm(A, &[X], "done").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X], "done"), unavailable(C, &[X], "")]);
    assert!(w.table[&X].is_idle());
    assert_eq!(w.state(C, X), S::NotAcquiring);
}

/// The order of the requests decides, not the service: a willing federate that came first wins over
/// a pending acquisition, which then waits for the new owner.
#[test]
fn first_request_wins_whatever_the_service() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(C, &[X], "c willing").unwrap();
    assert!(w.aoa(B, &[X], "b pending").unwrap().is_empty(), "A was already asked to confirm");
    let out = w.confirm(A, &[X], "done").unwrap();
    assert_eq!(out.events, vec![notification(C, &[X], "done"), release_request(C, &[X], "b pending")]);
    assert_eq!((w.state(C, X), w.state(B, X)), (S::NotDivesting, S::AcquisitionPending));
}

/// Attribute Ownership Acquisition overrides Acquisition If Available: same place in the queue, new
/// tag, and the request can now be cancelled.
#[test]
fn acquisition_overrides_acquisition_if_available() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b willing").unwrap();
    w.aoaia(C, &[X], "c willing").unwrap();
    assert!(w.aoa(C, &[X], "c insists").unwrap().is_empty());
    assert_eq!(w.state(C, X), S::AcquisitionPending);
    assert_eq!(w.aoaia(C, &[X], ""), Err(E::AttributeAlreadyBeingAcquired));
    let order: Vec<FederateHandle> = w.table[&X].acquirers().iter().map(|request| request.federate).collect();
    assert_eq!(order, vec![B, C], "C keeps its place behind B");

    // The owner changes its mind: B is refused, C's request is now a release request with its tag.
    let out = w.cancel_naod(A, &[X]).unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X], ""), release_request(A, &[X], "c insists")]);
    let out = w.cancel_aoa(C, &[X]).unwrap();
    assert_eq!(out.events, vec![cancellation(C, &[X])]);
    assert!(w.table[&X].is_idle());
}

/// One invocation with a set can have several answers (7.1.5), and callbacks never mix the requests
/// of different federates.
#[test]
fn a_set_is_answered_in_disjoint_subsets() {
    let mut w = World::new();
    w.naod(A, &[X, Y, Z], "take").unwrap();
    let out = w.aoa(B, &[X, Y], "b").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X, Y], "b")]);
    let out = w.aoa(C, &[Z], "b").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[Z], "b")]);
    let out = w.confirm(A, &[X, Y, Z], "ok").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X, Y], "ok"), notification(C, &[Z], "ok")]);

    // B owns X and Y, C owns Z. A asks for all three with one invocation: one release request per
    // owner, each with all its attributes.
    let out = w.aoa(A, &[X, Y, Z], "back").unwrap();
    assert_eq!(out.events, vec![release_request(B, &[X, Y], "back"), release_request(C, &[Z], "back")]);
    // B releases one and denies the other; C releases.
    let (_, out) = w.aodiw(B, &[X], "x").unwrap();
    assert_eq!(out.events, vec![notification(A, &[X], "x")]);
    let out = w.denied(B, &[Y], "no y").unwrap();
    assert_eq!(out.events, vec![unavailable(A, &[Y], "no y")]);
    let out = w.uaod(C, &[Z], "z").unwrap();
    assert_eq!(out.events, vec![notification(A, &[Z], "z")]);
    assert_eq!((w.owner(X), w.owner(Y), w.owner(Z)), (owned(A), owned(B), owned(A)));
}

/// Matching requester, owner and tag do not merge separate invocations.
#[test]
fn deferred_releases_are_grouped_by_invocation() {
    let mut w = World::new();
    w.naod(A, &[X, Y], "take").unwrap();
    w.aoa(B, &[X], "same").unwrap();
    w.aoa(C, &[Y], "same").unwrap();
    w.aoa(C, &[X], "same").unwrap();
    w.aoa(B, &[Y], "same").unwrap();
    let out = w.cancel_naod(A, &[X, Y]).unwrap();
    assert_eq!(
        out.events,
        vec![
            release_request(A, &[X], "same"),
            release_request(A, &[X], "same"),
            release_request(A, &[Y], "same"),
            release_request(A, &[Y], "same"),
        ]
    );
}

/// A federate cancels before the owner answers; the owner's late answer keeps the attribute.
#[test]
fn cancelled_acquisition_leaves_the_owner_alone() {
    let mut w = World::new();
    w.aoa(B, &[X], "b").unwrap();
    w.cancel_aoa(B, &[X]).unwrap();
    let (divested, out) = w.aodiw(A, &[X], "here").unwrap();
    assert!(divested.is_empty() && out.is_empty());
    assert!(w.denied(A, &[X], "no").unwrap().is_empty());
    assert_eq!(w.owner(X), owned(A));
}

/// The owner cancels its negotiated divestiture before anybody answered the offer; a late answer
/// with Acquisition If Available is refused, one with Acquisition becomes a release request.
#[test]
fn cancelled_divestiture() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.cancel_naod(A, &[X]).unwrap();
    assert_eq!(w.aoaia(B, &[X], "b").unwrap().events, vec![unavailable(B, &[X], "")]);
    assert_eq!(w.aoa(C, &[X], "c").unwrap().events, vec![release_request(A, &[X], "c")]);
    // A second negotiated divestiture is a new one: with C waiting, A is asked to confirm at once.
    assert_eq!(w.naod(A, &[X], "again").unwrap().events, vec![confirmation(A, &[X], "c")]);
}

/// `HLAprivilegeToDeleteObject` is transferred like any other attribute (7.1.3).
#[test]
fn privilege_to_delete_is_transferable() {
    let mut w = World::new();
    assert!(owns_privilege_to_delete(&w.table, A, P));
    w.aoa(B, &[P], "let me delete it").unwrap();
    let (divested, out) = w.aodiw(A, &[P], "ok").unwrap();
    assert_eq!(divested, set(&[P]));
    assert_eq!(out.events, vec![notification(B, &[P], "ok")]);
    assert!(owns_privilege_to_delete(&w.table, B, P) && !owns_privilege_to_delete(&w.table, A, P));
    // The other attributes did not move.
    assert_eq!(owned_attributes(&w.table, A), set(&[X, Y, Z]));
    assert_eq!(owned_attributes(&w.table, B), set(&[P]));
}

/// Attributes of MOM object instances that the RTI owns never take part in a transfer (11.2).
#[test]
fn rti_owned_attributes_stay_with_the_rti() {
    let mut w = World::new();
    w.table = ALL.iter().map(|attribute| (*attribute, AttributeOwnership::owned_by_rti())).collect();
    assert_eq!(w.uaod(A, &[X], ""), Err(E::AttributeNotOwned));
    assert_eq!(w.aoa(B, &[X, Y], "b").unwrap().events, vec![unavailable(B, &[X, Y], "")]);
    assert_eq!(w.aoaia(B, &[X], "b").unwrap().events, vec![unavailable(B, &[X], "")]);
    assert_eq!(w.query(B, &ALL).unwrap().events, vec![inform(B, &ALL, Owner::Rti)]);
    assert!(w.unpublish(B, None).unwrap().is_empty());
    assert!(w.publish(B, &ALL).is_empty());
    let (effect, out) = w.leave(B, true);
    assert_eq!(effect, ResignEffect::ObjectKept);
    assert!(out.is_empty());
    assert!(w.table.values().all(|state| state.owner() == Owner::Rti && state.is_idle()));
    // A federate extension of the MOM class is unowned and can be acquired.
    w.table.insert(Z, AttributeOwnership::unowned());
    assert_eq!(w.aoa(C, &[Z], "c").unwrap().events, vec![notification(C, &[Z], "")]);
}

/// The whole state survives a save and restore: equal after a postcard round trip, and the restored
/// state continues exactly like the original.
#[test]
fn serde_round_trip() {
    let mut w = World::new();
    w.naod(A, &[X, Y], "take").unwrap();
    w.aoaia(B, &[X], "b willing").unwrap();
    w.aoa(C, &[X, Z], "c pending").unwrap();
    w.uaod(A, &[P], "left").unwrap();
    assert!(w.table.values().all(|state| !state.is_idle()));

    let bytes = postcard::to_stdvec(&w.table).expect("serializable");
    let restored: Table = postcard::from_bytes(&bytes).expect("deserializable");
    assert_eq!(restored, w.table);
    assert_eq!(postcard::to_stdvec(&restored).unwrap(), bytes);

    let mut copy = World { table: restored, facts: w.facts.clone(), leftover: Outcome::default() };
    let original = w.confirm(A, &[X], "done").unwrap();
    assert_eq!(copy.confirm(A, &[X], "done").unwrap(), original);
    assert_eq!(original.events, vec![notification(B, &[X], "done"), release_request(B, &[X], "c pending")]);
    assert_eq!(copy.table, w.table);

    // Idle attributes cost one owner each.
    let idle = at_registration(ALL, A, &set(&[X]));
    let restored: Table = postcard::from_bytes(&postcard::to_stdvec(&idle).unwrap()).unwrap();
    assert_eq!(restored, idle);
    assert!(std::mem::size_of::<AttributeOwnership>() <= 16);
}
