//! Every service of 7.2 to 7.19: the normal case and every exception, in the precedence of the clause.

use ExceptionKind as E;
use OwnershipState as S;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::*;

/// 7.2, 7.3, 7.6, 7.12, 7.13 and 7.14 start with the same three exceptions.
#[test]
fn owner_services_share_their_first_exceptions() {
    type Call = fn(&mut World, FederateHandle, &[AttributeHandle]) -> Result<(), ExceptionKind>;
    let calls: [(&str, Call); 6] = [
        ("7.2", |w, f, a| w.uaod(f, a, "").map(drop)),
        ("7.3", |w, f, a| w.naod(f, a, "").map(drop)),
        ("7.6", |w, f, a| w.confirm(f, a, "").map(drop)),
        ("7.12", |w, f, a| w.denied(f, a, "").map(drop)),
        ("7.13", |w, f, a| w.aodiw(f, a, "").map(drop)),
        ("7.14", |w, f, a| w.cancel_naod(f, a).map(drop)),
    ];
    for (clause, call) in calls {
        let mut w = World::new();
        // D discovered the instance at a superclass that only has X.
        w.facts.know(D, [X], [X]);
        let stranger = FederateHandle(9);
        assert_eq!(call(&mut w, stranger, &[X]), Err(E::ObjectInstanceNotKnown), "{clause}");
        assert_eq!(call(&mut w, stranger, &[UNDEFINED]), Err(E::ObjectInstanceNotKnown), "{clause}");
        assert_eq!(call(&mut w, A, &[X, UNDEFINED]), Err(E::AttributeNotDefined), "{clause}");
        assert_eq!(call(&mut w, D, &[Y]), Err(E::AttributeNotDefined), "{clause}: not at the known class");
        assert_eq!(call(&mut w, B, &[X, UNDEFINED]), Err(E::AttributeNotDefined), "{clause}: precedence");
        assert_eq!(call(&mut w, B, &[X]), Err(E::AttributeNotOwned), "{clause}");
        assert_eq!(call(&mut w, D, &[X]), Err(E::AttributeNotOwned), "{clause}");
        // One attribute of the set is not owned: the whole invocation fails (7.1.5).
        w.table.insert(Y, AttributeOwnership::unowned());
        assert_eq!(call(&mut w, A, &[X, Y]), Err(E::AttributeNotOwned), "{clause}");
        w.table.insert(Z, AttributeOwnership::owned_by_rti());
        assert_eq!(call(&mut w, A, &[Z]), Err(E::AttributeNotOwned), "{clause}: owned by the RTI");
    }
}

#[test]
fn unconditional_divestiture() {
    let mut w = World::new();
    let out = w.uaod(A, &[X, Y], "bye").unwrap();
    // Nobody is acquiring: both attributes are offered, one callback per federate; A is not asked.
    assert_eq!(out.events, vec![assumption(B, &[X, Y], "bye"), assumption(C, &[X, Y], "bye")]);
    assert_eq!(out.changes, vec![change(X, owned(A), Owner::Unowned), change(Y, owned(A), Owner::Unowned)]);
    assert_eq!(out.lost_by(A), set(&[X, Y]));
    assert_eq!(w.owner(X), Owner::Unowned);
    assert_eq!(w.owner(Z), owned(A));
    assert_eq!(w.state(A, X), S::NotAcquiring);
    let search = w.table[&X].search().expect("the RTI looks for an owner");
    assert_eq!(search.tag, tag("bye"));
    assert_eq!(search.divested_by, Some(A));
    assert_eq!(search.asked, BTreeSet::from([B, C]));
    assert!(w.table[&X].is_seeking_owner());
    // No longer owned: the second invocation fails.
    assert_eq!(w.uaod(A, &[X], ""), Err(E::AttributeNotOwned));
    // An empty set is a valid invocation without effect.
    assert!(w.uaod(A, &[], "").unwrap().is_empty());
}

#[test]
fn unconditional_divestiture_ends_a_negotiated_divestiture() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    let out = w.uaod(A, &[X], "bye").unwrap();
    assert_eq!(w.owner(X), Owner::Unowned);
    assert!(w.table[&X].divestiture().is_none());
    // A new search begins with the tag of 7.2: B and C are asked again.
    assert_eq!(out.events, vec![assumption(B, &[X], "bye"), assumption(C, &[X], "bye")]);
}

#[test]
fn negotiated_divestiture() {
    let mut w = World::new();
    let out = w.naod(A, &[X, Y], "take").unwrap();
    assert_eq!(out.events, vec![assumption(B, &[X, Y], "take"), assumption(C, &[X, Y], "take")]);
    assert!(out.changes.is_empty(), "ownership does not change (7.3.4 a)");
    assert_eq!(w.owner(X), owned(A));
    assert_eq!(w.state(A, X), S::WaitingForNewOwner);
    assert_eq!(w.state(A, Z), S::NotDivesting);
    let divestiture = w.table[&X].divestiture().expect("pending");
    assert_eq!((divestiture.tag.clone(), divestiture.confirmation_requested), (tag("take"), false));
    assert_eq!(divestiture.asked, BTreeSet::from([B, C]));

    assert_eq!(w.naod(A, &[X], ""), Err(E::AttributeAlreadyBeingDivested));
    assert_eq!(w.naod(A, &[Z, X], ""), Err(E::AttributeAlreadyBeingDivested), "all or nothing");
    assert_eq!(w.state(A, Z), S::NotDivesting);
    // Precedence: AttributeNotOwned ranks above AttributeAlreadyBeingDivested.
    w.table.insert(P, AttributeOwnership::unowned());
    assert_eq!(w.naod(A, &[P, X], ""), Err(E::AttributeNotOwned));
}

#[test]
fn negotiated_divestiture_with_federates_already_acquiring() {
    let mut w = World::new();
    w.aoa(B, &[X], "b wants").unwrap();
    w.aoa(C, &[X, Y], "c wants").unwrap();
    let out = w.naod(A, &[X, Y, Z], "take").unwrap();
    // X and Y have a new owner in sight: confirmation at once, with the tag of the first request.
    // Z has none: it is offered.
    assert_eq!(
        out.events,
        vec![
            confirmation(A, &[X], "b wants"),
            confirmation(A, &[Y], "c wants"),
            assumption(B, &[Z], "take"),
            assumption(C, &[Z], "take"),
        ]
    );
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    assert_eq!(w.state(A, Y), S::CompletingDivestiture);
    assert_eq!(w.state(A, Z), S::WaitingForNewOwner);
    assert!(w.table[&X].divestiture().unwrap().asked.is_empty(), "nobody is offered X");
}

#[test]
fn confirm_divestiture() {
    let mut w = World::new();
    w.naod(A, &[X, Y], "take").unwrap();
    assert_eq!(w.confirm(A, &[X], "now"), Err(E::AttributeDivestitureWasNotRequested), "still waiting");
    assert_eq!(w.confirm(A, &[Z], "now"), Err(E::AttributeDivestitureWasNotRequested), "not divesting");
    let out = w.aoaia(B, &[X, Y], "b").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X, Y], "b")]);
    assert_eq!(w.confirm(A, &[X, Z], "now"), Err(E::AttributeDivestitureWasNotRequested), "all or nothing");
    assert_eq!(w.owner(X), owned(A));

    let out = w.confirm(A, &[X, Y], "now").unwrap();
    assert_eq!(out.events, vec![notification(B, &[X, Y], "now")]);
    assert_eq!(out.changes, vec![handover(X, A, B), handover(Y, A, B)]);
    assert_eq!(out.acquired_by(B), set(&[X, Y]));
    assert_eq!(out.lost_by(A), set(&[X, Y]));
    assert!(w.table[&X].is_idle());
    assert_eq!(w.state(B, X), S::NotDivesting);
    assert_eq!(w.state(A, X), S::NotAcquiring);
    assert_eq!(w.confirm(A, &[X], "now"), Err(E::AttributeNotOwned));
}

#[test]
fn confirm_divestiture_without_acquirer_goes_back_to_waiting() {
    let mut w = World::new();
    w.facts.unpublish(C, [X, Y]);
    let out = w.naod(A, &[X, Y], "take").unwrap();
    assert_eq!(out.events, vec![assumption(B, &[X, Y], "take")]);
    w.aoa(B, &[X, Y], "b").unwrap();
    // B gives up X. A was asked to confirm and stays in Completing Divestiture (Figure 16).
    w.cancel_aoa(B, &[X]).unwrap();
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    assert!(w.publish(C, &[X, Y]).is_empty(), "nobody is sought while the owner is completing");

    assert_eq!(w.confirm(A, &[X, Y], "now"), Err(E::NoAcquisitionPending));
    // 7.6: X is back in Waiting for a New Owner to be Found; Y is untouched; nothing was divested.
    assert_eq!(w.state(A, X), S::WaitingForNewOwner);
    assert_eq!(w.state(A, Y), S::CompletingDivestiture);
    assert_eq!(w.owner(Y), owned(A));
    assert_eq!(w.state(B, Y), S::AcquisitionPending);
    // The search resumes: C became eligible meanwhile, B was asked when the divestiture began.
    assert_eq!(w.leftover.events, vec![assumption(C, &[X], "take")]);
    assert!(w.leftover.changes.is_empty());
    assert_eq!(w.confirm(A, &[X], "now"), Err(E::AttributeDivestitureWasNotRequested));

    let out = w.aoaia(C, &[X], "c").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X], "c")]);
    let out = w.confirm(A, &[X, Y], "now").unwrap();
    assert_eq!(out.events, vec![notification(C, &[X], "now"), notification(B, &[Y], "now")]);
}

#[test]
fn acquisition() {
    let mut w = World::new();
    let out = w.aoa(B, &[X, Y], "please").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[X, Y], "please")]);
    assert!(out.changes.is_empty());
    assert_eq!(w.state(B, X), S::AcquisitionPending);
    // Repeated for X and Y: unchanged, the owner is not asked again; only Z is new.
    let out = w.aoa(B, &[X, Y, Z], "again").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[Z], "again")]);
    let request = w.table[&X].acquisition_of(B).expect("pending");
    assert_eq!(
        (request.tag.clone(), request.kind, request.release_requested),
        (tag("please"), AcquisitionKind::Acquisition, true)
    );
    assert!(w.aoa(B, &[X, Y, Z], "again").unwrap().is_empty());
    // The request of another federate is announced on its own.
    let out = w.aoa(C, &[X], "me too").unwrap();
    assert_eq!(out.events, vec![release_request(A, &[X], "me too")]);
    let order: Vec<FederateHandle> = w.table[&X].acquirers().iter().map(|request| request.federate).collect();
    assert_eq!(order, vec![B, C]);
}

#[test]
fn acquisition_of_unowned_and_rti_owned_attributes() {
    let mut w = World::new();
    w.table.insert(Y, AttributeOwnership::unowned());
    w.table.insert(Z, AttributeOwnership::owned_by_rti());
    let out = w.aoa(B, &[X, Y, Z], "t").unwrap();
    assert_eq!(
        out.events,
        vec![release_request(A, &[X], "t"), notification(B, &[Y], ""), unavailable(B, &[Z], "")]
    );
    assert_eq!(out.changes, vec![change(Y, Owner::Unowned, owned(B))]);
    assert_eq!(w.state(B, Y), S::NotDivesting);
    assert!(w.table[&Z].is_idle(), "nothing stays pending against the RTI");
    assert_eq!(w.owner(Z), Owner::Rti);
}

#[test]
fn acquisition_exceptions() {
    let mut w = World::new();
    w.facts.know(D, ALL, NONE);
    assert_eq!(w.aoa(FederateHandle(9), &[X], ""), Err(E::ObjectInstanceNotKnown));
    assert_eq!(w.aoa(B, &[X, UNDEFINED], ""), Err(E::AttributeNotDefined));
    assert_eq!(w.aoa(A, &[X], ""), Err(E::FederateOwnsAttributes));
    assert_eq!(w.aoa(D, &[X], ""), Err(E::ObjectClassNotPublished));
    w.facts.unpublish(B, [X]);
    assert_eq!(w.aoa(B, &[X], ""), Err(E::AttributeNotPublished));
    assert_eq!(w.aoa(B, &[X, Y], ""), Err(E::AttributeNotPublished), "all or nothing");
    assert!(w.table[&Y].is_idle());
    // Precedence, highest first: not defined, owns, class not published, attribute not published.
    assert_eq!(w.aoa(A, &[X, UNDEFINED], ""), Err(E::AttributeNotDefined));
    w.facts.unpublish(A, ALL);
    assert_eq!(w.aoa(A, &[X], ""), Err(E::FederateOwnsAttributes));
    w.table.insert(X, AttributeOwnership::unowned());
    assert_eq!(w.aoa(A, &[X], ""), Err(E::ObjectClassNotPublished));
    assert_eq!(w.owner(X), Owner::Unowned, "an unpublished attribute is not acquired");
}

#[test]
fn acquisition_if_available() {
    let mut w = World::new();
    // The owner is in Not Divesting: refused at once, the owner is not told.
    let out = w.aoaia(B, &[X], "b").unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X], "")]);
    assert!(w.table[&X].is_idle());
    assert_eq!(w.state(B, X), S::NotAcquiring);
    // The owner is divesting: the federate is willing to acquire and the owner may confirm.
    w.naod(A, &[X], "take").unwrap();
    let out = w.aoaia(B, &[X], "b").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[X], "b")]);
    assert_eq!(w.state(B, X), S::WillingToAcquire);
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    // Repeated: unchanged. A second federate queues silently.
    assert!(w.aoaia(B, &[X], "b2").unwrap().is_empty());
    assert_eq!(w.table[&X].acquisition_of(B).unwrap().tag, tag("b"));
    assert!(w.aoaia(C, &[X], "c").unwrap().is_empty());
    assert_eq!(w.state(C, X), S::WillingToAcquire);
    // Unowned: granted at once with the tag of the divestiture. Owned by the RTI: refused.
    w.uaod(A, &[Y], "left").unwrap();
    w.table.insert(Z, AttributeOwnership::owned_by_rti());
    let out = w.aoaia(B, &[Y, Z], "b").unwrap();
    assert_eq!(out.events, vec![notification(B, &[Y], "left"), unavailable(B, &[Z], "")]);
    assert_eq!(out.changes, vec![change(Y, Owner::Unowned, owned(B))]);
    assert!(w.table[&Y].is_idle(), "the search ended");
}

#[test]
fn acquisition_if_available_exceptions() {
    let mut w = World::new();
    w.facts.know(D, ALL, NONE);
    assert_eq!(w.aoaia(FederateHandle(9), &[X], ""), Err(E::ObjectInstanceNotKnown));
    assert_eq!(w.aoaia(B, &[X, UNDEFINED], ""), Err(E::AttributeNotDefined));
    assert_eq!(w.aoaia(A, &[X], ""), Err(E::FederateOwnsAttributes));
    assert_eq!(w.aoaia(D, &[X], ""), Err(E::ObjectClassNotPublished));
    w.aoa(B, &[X], "").unwrap();
    assert_eq!(w.aoaia(B, &[X], ""), Err(E::AttributeAlreadyBeingAcquired));
    assert_eq!(w.aoaia(B, &[Y, X], ""), Err(E::AttributeAlreadyBeingAcquired), "all or nothing");
    // Precedence: AttributeNotPublished ranks above AttributeAlreadyBeingAcquired.
    w.facts.unpublish(B, [Y]);
    assert_eq!(w.aoaia(B, &[Y], ""), Err(E::AttributeNotPublished));
    assert_eq!(w.aoaia(B, &[X, Y], ""), Err(E::AttributeNotPublished));
    assert_eq!(w.aoaia(A, &[X, UNDEFINED], ""), Err(E::AttributeNotDefined));
}

#[test]
fn release_denied() {
    let mut w = World::new();
    assert!(w.denied(A, &[X, Y], "no").unwrap().is_empty(), "no effect without a pending acquisition");
    w.aoa(B, &[X, Y], "b").unwrap();
    w.aoa(C, &[X], "c").unwrap();
    let out = w.denied(A, &[X, Y, Z], "no").unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X, Y], "no"), unavailable(C, &[X], "no")]);
    assert!(out.changes.is_empty(), "ownership does not change (7.12.4 a)");
    assert!(w.table[&X].is_idle());
    assert_eq!(w.state(B, X), S::NotAcquiring);
    assert_eq!(w.state(A, X), S::NotDivesting);
}

#[test]
fn release_denied_while_divesting_keeps_the_divestiture() {
    let mut w = World::new();
    w.naod(A, &[X], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    w.aoa(C, &[X], "c").unwrap();
    let out = w.denied(A, &[X], "no").unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[X], "no"), unavailable(C, &[X], "no")]);
    assert_eq!(w.state(A, X), S::CompletingDivestiture);
    assert_eq!(w.confirm(A, &[X], ""), Err(E::NoAcquisitionPending));
    assert_eq!(w.state(A, X), S::WaitingForNewOwner);
    assert!(w.leftover.is_empty(), "B and C were asked when the divestiture began");
}

#[test]
fn divestiture_if_wanted() {
    let mut w = World::new();
    let (divested, out) = w.aodiw(A, &[X, Y], "here").unwrap();
    assert!(divested.is_empty() && out.is_empty(), "nobody wants them: kept");
    w.aoa(B, &[X], "b").unwrap();
    let (divested, out) = w.aodiw(A, &[X, Y], "here").unwrap();
    assert_eq!(divested, set(&[X]));
    assert_eq!(out.events, vec![notification(B, &[X], "here")]);
    assert_eq!(out.changes, vec![handover(X, A, B)]);
    assert_eq!(w.owner(Y), owned(A));
    assert!(w.table[&X].is_idle());
}

#[test]
fn divestiture_if_wanted_keeps_the_state_of_what_is_kept() {
    let mut w = World::new();
    w.naod(A, &[X, Y], "take").unwrap();
    w.aoaia(B, &[X], "b").unwrap();
    let (divested, out) = w.aodiw(A, &[X, Y], "here").unwrap();
    assert_eq!(divested, set(&[X]));
    assert_eq!(out.events, vec![notification(B, &[X], "here")]);
    assert!(w.table[&X].is_idle(), "the negotiated divestiture of X ended with the transfer");
    assert_eq!(w.state(A, Y), S::WaitingForNewOwner, "history state of Figure 16");
}

#[test]
fn cancel_negotiated_divestiture() {
    let mut w = World::new();
    assert_eq!(w.cancel_naod(A, &[X]), Err(E::AttributeDivestitureWasNotRequested));
    w.naod(A, &[X, Y], "take").unwrap();
    assert_eq!(w.cancel_naod(A, &[X, Z]), Err(E::AttributeDivestitureWasNotRequested), "all or nothing");
    assert_eq!(w.state(A, X), S::WaitingForNewOwner);
    // Waiting for a New Owner to be Found -> Not Divesting: nobody to tell.
    assert!(w.cancel_naod(A, &[X]).unwrap().is_empty());
    assert_eq!(w.state(A, X), S::NotDivesting);
    assert!(w.table[&X].is_idle());

    // Completing Divestiture -> Not Divesting, with B willing and C acquiring.
    w.aoaia(B, &[Y], "b").unwrap();
    w.aoa(C, &[Y], "c").unwrap();
    let out = w.cancel_naod(A, &[Y]).unwrap();
    assert_eq!(out.events, vec![unavailable(B, &[Y], ""), release_request(A, &[Y], "c")]);
    assert!(out.changes.is_empty());
    assert_eq!(w.state(A, Y), S::NotDivesting);
    assert_eq!(w.state(B, Y), S::NotAcquiring);
    assert_eq!(w.state(C, Y), S::AcquisitionPending);

    // The request of C is still there for the next negotiated divestiture; cancelling that one
    // does not ask A to release a second time.
    let out = w.naod(A, &[Y], "again").unwrap();
    assert_eq!(out.events, vec![confirmation(A, &[Y], "c")]);
    assert!(w.cancel_naod(A, &[Y]).unwrap().is_empty());
}

#[test]
fn cancel_acquisition() {
    let mut w = World::new();
    w.aoa(B, &[X, Y], "b").unwrap();
    let out = w.cancel_aoa(B, &[X, Y]).unwrap();
    assert_eq!(out.events, vec![cancellation(B, &[X, Y])]);
    assert!(out.changes.is_empty());
    assert!(w.table[&X].is_idle());
    assert_eq!(w.state(B, X), S::NotAcquiring);
    // The owner answers too late: nothing to give.
    let (divested, _) = w.aodiw(A, &[X, Y], "").unwrap();
    assert!(divested.is_empty());

    assert_eq!(w.cancel_aoa(B, &[X]), Err(E::AttributeAcquisitionWasNotRequested));
    assert_eq!(w.cancel_aoa(A, &[X]), Err(E::AttributeAlreadyOwned), "precedence over not requested");
    assert_eq!(w.cancel_aoa(D, &[X]), Err(E::ObjectInstanceNotKnown));
    assert_eq!(w.cancel_aoa(B, &[UNDEFINED]), Err(E::AttributeNotDefined));
    assert_eq!(w.cancel_aoa(A, &[X, UNDEFINED]), Err(E::AttributeNotDefined), "precedence over owned");
    // A request made with 7.9 cannot be cancelled.
    w.naod(A, &[X], "").unwrap();
    w.aoaia(B, &[X], "").unwrap();
    assert_eq!(w.cancel_aoa(B, &[X]), Err(E::AttributeAcquisitionWasNotRequested));
    assert_eq!(w.state(B, X), S::WillingToAcquire);
    // All or nothing.
    w.aoa(C, &[Y], "").unwrap();
    assert_eq!(w.cancel_aoa(C, &[Y, Z]), Err(E::AttributeAcquisitionWasNotRequested));
    assert_eq!(w.state(C, Y), S::AcquisitionPending);
}

#[test]
fn query_attribute_ownership_and_is_attribute_owned() {
    let mut w = World::new();
    w.table.insert(Z, AttributeOwnership::owned_by_rti());
    w.table.insert(Y, AttributeOwnership::unowned());
    w.table.insert(P, AttributeOwnership::new(owned(B)));
    let out = w.query(C, &[P, X, Y, Z]).unwrap();
    // One callback per owner: the federates in ascending order, the RTI, unowned.
    assert_eq!(
        out.events,
        vec![
            inform(C, &[X], owned(A)),
            inform(C, &[P], owned(B)),
            inform(C, &[Z], Owner::Rti),
            inform(C, &[Y], Owner::Unowned),
        ]
    );
    assert!(out.changes.is_empty());
    w.table.insert(Y, AttributeOwnership::new(owned(A)));
    assert_eq!(w.query(A, &[X, Y]).unwrap().events, vec![inform(A, &[X, Y], owned(A))]);
    assert!(w.query(C, &[]).unwrap().is_empty());
    assert_eq!(w.query(D, &[X]), Err(E::ObjectInstanceNotKnown));
    assert_eq!(w.query(C, &[X, UNDEFINED]), Err(E::AttributeNotDefined));
    assert_eq!(w.query(D, &[UNDEFINED]), Err(E::ObjectInstanceNotKnown));

    assert_eq!(w.is_owned(A, X), Ok(true));
    assert_eq!(w.is_owned(B, X), Ok(false));
    assert_eq!(w.is_owned(B, P), Ok(true));
    assert_eq!(w.is_owned(A, Z), Ok(false), "owned by the RTI");
    assert_eq!(w.is_owned(D, X), Err(E::ObjectInstanceNotKnown));
    assert_eq!(w.is_owned(A, UNDEFINED), Err(E::AttributeNotDefined));
}

#[test]
fn hot_path_predicates() {
    let by_a = AttributeOwnership::new(owned(A));
    assert_eq!(by_a.owner(), owned(A));
    assert!(by_a.is_owned_by(A) && !by_a.is_owned_by(B));
    assert!(by_a.is_owned_by_other_than(B) && !by_a.is_owned_by_other_than(A));
    assert!(!by_a.is_unowned() && by_a.is_idle() && !by_a.is_seeking_owner());
    let by_rti = AttributeOwnership::owned_by_rti();
    assert!(!by_rti.is_owned_by(A) && by_rti.is_owned_by_other_than(A) && !by_rti.is_unowned());
    let unowned = AttributeOwnership::unowned();
    assert!(!unowned.is_owned_by(A) && !unowned.is_owned_by_other_than(A) && unowned.is_unowned());
    assert_eq!(owned(A).federate(), Some(A));
    assert_eq!(Owner::Rti.federate(), None);
    assert_eq!(Owner::Unowned.federate(), None);
    assert!(S::CompletingDivestiture.is_owned() && !S::WillingToAcquire.is_owned());
    // HLAprivilegeToDeleteObject is an attribute like the others.
    let w = World::new();
    assert!(owns_privilege_to_delete(&w.table, A, P) && !owns_privilege_to_delete(&w.table, B, P));
    assert!(!owns_privilege_to_delete(&w.table, A, UNDEFINED));
    assert!(owns_any(&w.table, A) && !owns_any(&w.table, B));
    assert_eq!(owned_attributes(&w.table, A), set(&ALL));
}

#[test]
fn callbacks_map_to_the_protobuf_alternatives() {
    let attributes = set(&[X, Y]);
    let encoded: Option<proto::AttributeHandleSet> = Some(crate::convert::encode_handle_set([X, Y]));
    let object_instance = Some(INSTANCE.to_proto());
    let t = tag("t");

    let callback = OwnershipCallback::RequestAttributeOwnershipAssumption {
        attributes: attributes.clone(),
        tag: t.clone(),
    };
    let expected = proto::RequestAttributeOwnershipAssumption {
        object_instance: object_instance.clone(),
        offered_attributes: encoded.clone(),
        user_supplied_tag: t.clone(),
    };
    assert_eq!(callback.to_proto(INSTANCE), Callback::RequestAttributeOwnershipAssumption(expected));
    assert_eq!((callback.attributes(), callback.tag()), (&attributes, Some(&t)));

    let callback =
        OwnershipCallback::RequestDivestitureConfirmation { attributes: attributes.clone(), tag: t.clone() };
    let expected = proto::RequestDivestitureConfirmation {
        object_instance: object_instance.clone(),
        released_attributes: encoded.clone(),
        user_supplied_tag: t.clone(),
    };
    assert_eq!(callback.to_proto(INSTANCE), Callback::RequestDivestitureConfirmation(expected));

    let callback = OwnershipCallback::AttributeOwnershipAcquisitionNotification {
        attributes: attributes.clone(),
        tag: t.clone(),
    };
    let expected = proto::AttributeOwnershipAcquisitionNotification {
        object_instance: object_instance.clone(),
        secured_attributes: encoded.clone(),
        user_supplied_tag: t.clone(),
    };
    assert_eq!(callback.to_proto(INSTANCE), Callback::AttributeOwnershipAcquisitionNotification(expected));

    let callback =
        OwnershipCallback::AttributeOwnershipUnavailable { attributes: attributes.clone(), tag: t.clone() };
    let expected = proto::AttributeOwnershipUnavailable {
        object_instance: object_instance.clone(),
        attributes: encoded.clone(),
        user_supplied_tag: t.clone(),
    };
    assert_eq!(callback.to_proto(INSTANCE), Callback::AttributeOwnershipUnavailable(expected));

    let callback = OwnershipCallback::RequestAttributeOwnershipRelease {
        attributes: attributes.clone(),
        tag: t.clone(),
    };
    let expected = proto::RequestAttributeOwnershipRelease {
        object_instance: object_instance.clone(),
        candidate_attributes: encoded.clone(),
        user_supplied_tag: t.clone(),
    };
    assert_eq!(callback.to_proto(INSTANCE), Callback::RequestAttributeOwnershipRelease(expected));

    let callback = OwnershipCallback::ConfirmAttributeOwnershipAcquisitionCancellation {
        attributes: attributes.clone(),
    };
    let expected = proto::ConfirmAttributeOwnershipAcquisitionCancellation {
        object_instance: object_instance.clone(),
        attributes: encoded.clone(),
    };
    assert_eq!(
        callback.to_proto(INSTANCE),
        Callback::ConfirmAttributeOwnershipAcquisitionCancellation(expected)
    );
    assert_eq!((callback.attributes(), callback.tag()), (&attributes, None));

    let inform =
        |owner| OwnershipCallback::InformAttributeOwnership { attributes: attributes.clone(), owner };
    let expected = proto::InformAttributeOwnership {
        object_instance: object_instance.clone(),
        attributes: encoded.clone(),
        federate: Some(B.to_proto()),
    };
    assert_eq!(inform(owned(B)).to_proto(INSTANCE), Callback::InformAttributeOwnership(expected));
    let expected = proto::AttributeIsOwnedByRti {
        object_instance: object_instance.clone(),
        attributes: encoded.clone(),
    };
    assert_eq!(inform(Owner::Rti).to_proto(INSTANCE), Callback::AttributeIsOwnedByRti(expected));
    let expected = proto::AttributeIsNotOwned { object_instance, attributes: encoded };
    assert_eq!(inform(Owner::Unowned).to_proto(INSTANCE), Callback::AttributeIsNotOwned(expected));
    assert_eq!(inform(Owner::Rti).tag(), None);
}

#[test]
fn broken_records_are_detected() {
    let request = |federate, kind, release_requested| Acquirer {
        request: 1,
        federate,
        kind,
        tag: Bytes::new(),
        release_requested,
    };
    let divestiture = |confirmation_requested| Divestiture {
        request: 1,
        tag: Bytes::new(),
        confirmation_requested,
        asked: BTreeSet::new(),
    };
    let search = || Search { tag: Bytes::new(), divested_by: None, asked: BTreeSet::new() };
    let by_a = || AttributeOwnership::new(owned(A));
    let pending = AcquisitionKind::Acquisition;
    let willing = AcquisitionKind::IfAvailable;

    let mut good = by_a();
    good.edit(|n| {
        n.divestiture = Some(divestiture(true));
        n.acquirers = vec![request(B, willing, false), request(C, pending, false)];
    });
    assert_eq!(good.check_invariants(), Ok(()));
    let mut good = AttributeOwnership::unowned();
    good.edit(|n| n.search = Some(search()));
    assert_eq!(good.check_invariants(), Ok(()));

    let mut broken = AttributeOwnership::unowned();
    broken.edit(|n| n.acquirers.push(request(B, pending, true)));
    assert!(broken.check_invariants().unwrap_err().contains("without an owning federate"));
    let mut broken = AttributeOwnership::owned_by_rti();
    broken.edit(|n| n.divestiture = Some(divestiture(false)));
    assert!(broken.check_invariants().unwrap_err().contains("without an owning federate"));
    let mut broken = by_a();
    broken.edit(|n| n.search = Some(search()));
    assert!(broken.check_invariants().unwrap_err().contains("an attribute that has one"));
    let mut broken = by_a();
    broken.edit(|n| n.acquirers.push(request(A, pending, true)));
    assert!(broken.check_invariants().unwrap_err().contains("its own attribute"));
    let mut broken = by_a();
    broken.edit(|n| n.acquirers = vec![request(B, pending, true), request(B, pending, true)]);
    assert!(broken.check_invariants().unwrap_err().contains("twice"));
    let mut broken = by_a();
    broken.edit(|n| n.acquirers.push(request(B, willing, false)));
    assert!(broken.check_invariants().unwrap_err().contains("not divesting"));
    let mut broken = by_a();
    broken.edit(|n| {
        n.divestiture = Some(divestiture(true));
        n.acquirers.push(request(B, willing, true));
    });
    assert!(broken.check_invariants().unwrap_err().contains("acquisition if available"));
    let mut broken = by_a();
    broken.edit(|n| n.acquirers.push(request(B, pending, false)));
    assert!(broken.check_invariants().unwrap_err().contains("not asked to release"));
    let mut broken = by_a();
    broken.edit(|n| {
        n.divestiture = Some(divestiture(false));
        n.acquirers.push(request(B, pending, true));
    });
    assert!(broken.check_invariants().unwrap_err().contains("waits for a new owner"));
}
