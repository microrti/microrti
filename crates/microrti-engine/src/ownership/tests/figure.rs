//! Figure 16 as a table: for every state of instance attribute X at federate A and every event, the
//! state afterwards, the callback A gets, or the exception. Transitions that the figure does not show
//! are the rows with an exception.

use ExceptionKind as E;
use OwnershipState as S;

use super::*;

/// What happens to instance attribute X, seen from federate A.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    // Services A invokes.
    Uaod,
    Naod,
    Confirm,
    Aoa,
    Aoaia,
    ReleaseDenied,
    Aodiw,
    CancelNaod,
    CancelAoa,
    Unpublish,
    Publish,
    // While A owns X: C asks for it.
    PeerAcquires,
    PeerWilling,
    // While B owns X: what the owner does.
    OwnerUaod,
    OwnerNaod,
    OwnerDenies,
    OwnerAodiw,
    OwnerConfirms,
    OwnerCancelsNaod,
    OwnerUnpublishes,
}

/// A world in which X is in the given state at A. When A does not own X, B does.
fn reach(state: OwnershipState) -> World {
    let mut w = match state {
        S::NotDivesting | S::WaitingForNewOwner | S::CompletingDivestiture => World::registered_by(A),
        _ => World::registered_by(B),
    };
    match state {
        S::NotDivesting | S::NotAcquiring => {}
        S::WaitingForNewOwner => {
            w.naod(A, &[X], "a divests").unwrap();
        }
        S::CompletingDivestiture => {
            w.naod(A, &[X], "a divests").unwrap();
            w.aoaia(B, &[X], "b is willing").unwrap();
        }
        S::NotAbleToAcquire => {
            w.unpublish(A, Some(&[X])).unwrap();
        }
        S::AcquisitionPending => {
            w.aoa(A, &[X], "a wants").unwrap();
        }
        S::WillingToAcquire => {
            w.naod(B, &[X], "b divests").unwrap();
            w.aoaia(A, &[X], "a is willing").unwrap();
        }
    }
    assert_eq!(w.state(A, X), state, "fixture");
    w
}

fn apply(w: &mut World, event: Ev) -> Step {
    match event {
        Ev::Uaod => w.uaod(A, &[X], "a"),
        Ev::Naod => w.naod(A, &[X], "a"),
        Ev::Confirm => w.confirm(A, &[X], "a"),
        Ev::Aoa => w.aoa(A, &[X], "a"),
        Ev::Aoaia => w.aoaia(A, &[X], "a"),
        Ev::ReleaseDenied => w.denied(A, &[X], "a"),
        Ev::Aodiw => w.aodiw(A, &[X], "a").map(|(_, out)| out),
        Ev::CancelNaod => w.cancel_naod(A, &[X]),
        Ev::CancelAoa => w.cancel_aoa(A, &[X]),
        Ev::Unpublish => w.unpublish(A, Some(&[X])),
        Ev::Publish => Ok(w.publish(A, &[X])),
        Ev::PeerAcquires => w.aoa(C, &[X], "c"),
        Ev::PeerWilling => w.aoaia(C, &[X], "c"),
        Ev::OwnerUaod => w.uaod(B, &[X], "b"),
        Ev::OwnerNaod => w.naod(B, &[X], "b"),
        Ev::OwnerDenies => w.denied(B, &[X], "b"),
        Ev::OwnerAodiw => w.aodiw(B, &[X], "b").map(|(_, out)| out),
        Ev::OwnerConfirms => w.confirm(B, &[X], "b"),
        Ev::OwnerCancelsNaod => w.cancel_naod(B, &[X]),
        Ev::OwnerUnpublishes => w.unpublish(B, Some(&[X])),
    }
}

/// (state, event, state afterwards or exception, callbacks A gets).
type Row = (OwnershipState, Ev, Result<OwnershipState, ExceptionKind>, &'static [&'static str]);

const TABLE: &[Row] = &[
    // Owned, Not Divesting.
    (S::NotDivesting, Ev::Uaod, Ok(S::NotAcquiring), &[]),
    (S::NotDivesting, Ev::Naod, Ok(S::WaitingForNewOwner), &[]),
    (S::NotDivesting, Ev::Confirm, Err(E::AttributeDivestitureWasNotRequested), &[]),
    (S::NotDivesting, Ev::Aoa, Err(E::FederateOwnsAttributes), &[]),
    (S::NotDivesting, Ev::Aoaia, Err(E::FederateOwnsAttributes), &[]),
    (S::NotDivesting, Ev::ReleaseDenied, Ok(S::NotDivesting), &[]),
    (S::NotDivesting, Ev::Aodiw, Ok(S::NotDivesting), &[]),
    (S::NotDivesting, Ev::CancelNaod, Err(E::AttributeDivestitureWasNotRequested), &[]),
    (S::NotDivesting, Ev::CancelAoa, Err(E::AttributeAlreadyOwned), &[]),
    (S::NotDivesting, Ev::Unpublish, Ok(S::NotAbleToAcquire), &[]),
    (S::NotDivesting, Ev::PeerAcquires, Ok(S::NotDivesting), &["release"]),
    (S::NotDivesting, Ev::PeerWilling, Ok(S::NotDivesting), &[]),
    // Owned, Waiting for a New Owner to be Found.
    (S::WaitingForNewOwner, Ev::Uaod, Ok(S::NotAcquiring), &[]),
    (S::WaitingForNewOwner, Ev::Naod, Err(E::AttributeAlreadyBeingDivested), &[]),
    (S::WaitingForNewOwner, Ev::Confirm, Err(E::AttributeDivestitureWasNotRequested), &[]),
    (S::WaitingForNewOwner, Ev::Aoa, Err(E::FederateOwnsAttributes), &[]),
    (S::WaitingForNewOwner, Ev::Aoaia, Err(E::FederateOwnsAttributes), &[]),
    (S::WaitingForNewOwner, Ev::ReleaseDenied, Ok(S::WaitingForNewOwner), &[]),
    (S::WaitingForNewOwner, Ev::Aodiw, Ok(S::WaitingForNewOwner), &[]),
    (S::WaitingForNewOwner, Ev::CancelNaod, Ok(S::NotDivesting), &[]),
    (S::WaitingForNewOwner, Ev::CancelAoa, Err(E::AttributeAlreadyOwned), &[]),
    (S::WaitingForNewOwner, Ev::Unpublish, Ok(S::NotAbleToAcquire), &[]),
    (S::WaitingForNewOwner, Ev::PeerAcquires, Ok(S::CompletingDivestiture), &["confirmation"]),
    (S::WaitingForNewOwner, Ev::PeerWilling, Ok(S::CompletingDivestiture), &["confirmation"]),
    // Owned, Completing Divestiture (B is willing to acquire).
    (S::CompletingDivestiture, Ev::Uaod, Ok(S::NotAcquiring), &[]),
    (S::CompletingDivestiture, Ev::Naod, Err(E::AttributeAlreadyBeingDivested), &[]),
    (S::CompletingDivestiture, Ev::Confirm, Ok(S::NotAcquiring), &[]),
    (S::CompletingDivestiture, Ev::Aoa, Err(E::FederateOwnsAttributes), &[]),
    (S::CompletingDivestiture, Ev::Aoaia, Err(E::FederateOwnsAttributes), &[]),
    (S::CompletingDivestiture, Ev::ReleaseDenied, Ok(S::CompletingDivestiture), &[]),
    (S::CompletingDivestiture, Ev::Aodiw, Ok(S::NotAcquiring), &[]),
    (S::CompletingDivestiture, Ev::CancelNaod, Ok(S::NotDivesting), &[]),
    (S::CompletingDivestiture, Ev::CancelAoa, Err(E::AttributeAlreadyOwned), &[]),
    (S::CompletingDivestiture, Ev::Unpublish, Ok(S::NotAbleToAcquire), &[]),
    (S::CompletingDivestiture, Ev::PeerAcquires, Ok(S::CompletingDivestiture), &[]),
    (S::CompletingDivestiture, Ev::PeerWilling, Ok(S::CompletingDivestiture), &[]),
    // Unowned, Not Able to Acquire (B owns X, A does not publish it).
    (S::NotAbleToAcquire, Ev::Uaod, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::Naod, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::Confirm, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::Aoa, Err(E::AttributeNotPublished), &[]),
    (S::NotAbleToAcquire, Ev::Aoaia, Err(E::AttributeNotPublished), &[]),
    (S::NotAbleToAcquire, Ev::ReleaseDenied, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::Aodiw, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::CancelNaod, Err(E::AttributeNotOwned), &[]),
    (S::NotAbleToAcquire, Ev::CancelAoa, Err(E::AttributeAcquisitionWasNotRequested), &[]),
    (S::NotAbleToAcquire, Ev::Unpublish, Ok(S::NotAbleToAcquire), &[]),
    (S::NotAbleToAcquire, Ev::Publish, Ok(S::NotAcquiring), &[]),
    (S::NotAbleToAcquire, Ev::OwnerUaod, Ok(S::NotAbleToAcquire), &[]),
    (S::NotAbleToAcquire, Ev::OwnerNaod, Ok(S::NotAbleToAcquire), &[]),
    (S::NotAbleToAcquire, Ev::OwnerUnpublishes, Ok(S::NotAbleToAcquire), &[]),
    // Unowned, Able to Acquire: Not Acquiring and Not Trying to Acquire (B owns X).
    (S::NotAcquiring, Ev::Uaod, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::Naod, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::Confirm, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::Aoa, Ok(S::AcquisitionPending), &[]),
    (S::NotAcquiring, Ev::Aoaia, Ok(S::NotAcquiring), &["unavailable"]),
    (S::NotAcquiring, Ev::ReleaseDenied, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::Aodiw, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::CancelNaod, Err(E::AttributeNotOwned), &[]),
    (S::NotAcquiring, Ev::CancelAoa, Err(E::AttributeAcquisitionWasNotRequested), &[]),
    (S::NotAcquiring, Ev::Unpublish, Ok(S::NotAbleToAcquire), &[]),
    (S::NotAcquiring, Ev::Publish, Ok(S::NotAcquiring), &[]),
    (S::NotAcquiring, Ev::OwnerUaod, Ok(S::NotAcquiring), &["assumption"]),
    (S::NotAcquiring, Ev::OwnerNaod, Ok(S::NotAcquiring), &["assumption"]),
    (S::NotAcquiring, Ev::OwnerDenies, Ok(S::NotAcquiring), &[]),
    (S::NotAcquiring, Ev::OwnerAodiw, Ok(S::NotAcquiring), &[]),
    (S::NotAcquiring, Ev::OwnerUnpublishes, Ok(S::NotAcquiring), &[]),
    // Unowned, Able to Acquire: Acquisition Pending (B owns X and was asked to release it).
    (S::AcquisitionPending, Ev::Uaod, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::Naod, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::Confirm, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::Aoa, Ok(S::AcquisitionPending), &[]),
    (S::AcquisitionPending, Ev::Aoaia, Err(E::AttributeAlreadyBeingAcquired), &[]),
    (S::AcquisitionPending, Ev::ReleaseDenied, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::Aodiw, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::CancelNaod, Err(E::AttributeNotOwned), &[]),
    (S::AcquisitionPending, Ev::CancelAoa, Ok(S::NotAcquiring), &["cancellation"]),
    (S::AcquisitionPending, Ev::Unpublish, Err(E::OwnershipAcquisitionPending), &[]),
    (S::AcquisitionPending, Ev::OwnerUaod, Ok(S::NotDivesting), &["notification"]),
    (S::AcquisitionPending, Ev::OwnerNaod, Ok(S::AcquisitionPending), &[]),
    (S::AcquisitionPending, Ev::OwnerDenies, Ok(S::NotAcquiring), &["unavailable"]),
    (S::AcquisitionPending, Ev::OwnerAodiw, Ok(S::NotDivesting), &["notification"]),
    (S::AcquisitionPending, Ev::OwnerUnpublishes, Ok(S::NotDivesting), &["notification"]),
    // Unowned, Able to Acquire: Willing to Acquire (B owns X and is completing its divestiture).
    (S::WillingToAcquire, Ev::Uaod, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::Naod, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::Confirm, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::Aoa, Ok(S::AcquisitionPending), &[]),
    (S::WillingToAcquire, Ev::Aoaia, Ok(S::WillingToAcquire), &[]),
    (S::WillingToAcquire, Ev::ReleaseDenied, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::Aodiw, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::CancelNaod, Err(E::AttributeNotOwned), &[]),
    (S::WillingToAcquire, Ev::CancelAoa, Err(E::AttributeAcquisitionWasNotRequested), &[]),
    (S::WillingToAcquire, Ev::Unpublish, Err(E::OwnershipAcquisitionPending), &[]),
    (S::WillingToAcquire, Ev::OwnerUaod, Ok(S::NotDivesting), &["notification"]),
    (S::WillingToAcquire, Ev::OwnerDenies, Ok(S::NotAcquiring), &["unavailable"]),
    (S::WillingToAcquire, Ev::OwnerAodiw, Ok(S::NotDivesting), &["notification"]),
    (S::WillingToAcquire, Ev::OwnerConfirms, Ok(S::NotDivesting), &["notification"]),
    (S::WillingToAcquire, Ev::OwnerCancelsNaod, Ok(S::NotAcquiring), &["unavailable"]),
    (S::WillingToAcquire, Ev::OwnerUnpublishes, Ok(S::NotDivesting), &["notification"]),
];

#[test]
fn transitions_of_figure_16() {
    for (state, event, expected, callbacks) in TABLE {
        let row = format!("{state:?} x {event:?}");
        let mut w = reach(*state);
        let result = apply(&mut w, *event);
        match (expected, &result) {
            (Ok(after), Ok(out)) => {
                assert_eq!(w.state(A, X), *after, "{row}");
                assert_eq!(names_for(out, A), *callbacks, "{row}");
                // A callback that hands over X is the only way A becomes its owner (7.1).
                let acquired = after.is_owned() && !state.is_owned();
                assert_eq!(callbacks.contains(&"notification"), acquired, "{row}");
                assert_eq!(out.acquired_by(A).contains(&X), acquired, "{row}");
                assert_eq!(out.lost_by(A).contains(&X), state.is_owned() && !after.is_owned(), "{row}");
            }
            (Err(kind), Err(raised)) => {
                assert_eq!(raised, kind, "{row}");
                assert_eq!(w.state(A, X), *state, "{row}: an illegal operation changes nothing");
            }
            _ => panic!("{row}: expected {expected:?}, got {result:?}"),
        }
    }
}

/// Every state is the start of at least ten rows and every event is used: the table has no hole.
#[test]
fn the_table_covers_every_state_and_event() {
    let states = [
        S::NotDivesting,
        S::WaitingForNewOwner,
        S::CompletingDivestiture,
        S::NotAbleToAcquire,
        S::NotAcquiring,
        S::AcquisitionPending,
        S::WillingToAcquire,
    ];
    for state in states {
        let rows = TABLE.iter().filter(|row| row.0 == state).count();
        assert!(rows >= 10, "{state:?} has only {rows} rows");
        let services = [
            Ev::Uaod,
            Ev::Naod,
            Ev::Confirm,
            Ev::Aoa,
            Ev::Aoaia,
            Ev::ReleaseDenied,
            Ev::Aodiw,
            Ev::CancelNaod,
            Ev::CancelAoa,
            Ev::Unpublish,
        ];
        for service in services {
            assert!(TABLE.iter().any(|row| row.0 == state && row.1 == service), "{state:?} x {service:?}");
        }
    }
    let reached: BTreeSet<OwnershipState> = TABLE.iter().filter_map(|row| row.2.ok()).collect();
    assert_eq!(reached, BTreeSet::from(states), "every state is the target of a transition");
    for (index, row) in TABLE.iter().enumerate() {
        let duplicate = TABLE[..index].iter().any(|other| other.0 == row.0 && other.1 == row.1);
        assert!(!duplicate, "{:?} x {:?} is listed twice", row.0, row.1);
    }
}

/// The start of Figure 16: Register with the class attribute published gives Owned; Register without
/// it, and Discover †, give Unowned, where publication decides between the two sub-states.
#[test]
fn initial_states() {
    let mut w = World::new();
    w.table = at_registration(ALL, A, &set(&[P, X]));
    w.facts.know(A, ALL, [P, X]);
    w.facts.know(B, ALL, [X, Y]);
    assert_eq!(w.state(A, X), S::NotDivesting);
    assert_eq!(w.state(A, Y), S::NotAbleToAcquire);
    assert_eq!(w.owner(Y), Owner::Unowned);
    assert!(w.table.values().all(AttributeOwnership::is_idle));
    assert_eq!(w.state(B, X), S::NotAcquiring);
    assert_eq!(w.state(B, Y), S::NotAcquiring);
    assert_eq!(w.state(B, Z), S::NotAbleToAcquire);
    // Not known, or not an attribute of the known class: the figure does not apply.
    let instance = InstanceOwnership::new(&mut w.table, &w.facts);
    assert_eq!(instance.state_of(D, X), None);
    assert_eq!(instance.state_of(A, UNDEFINED), None);
    assert_eq!(instance.get(UNDEFINED), None);
    assert_eq!(instance.get(X).map(AttributeOwnership::owner), Some(owned(A)));
}

/// Trying to Cancel Acquisition is left within the invocation of 7.15: the three replies of 7.15
/// reduce to the confirmation, and a later request starts from Not Acquiring.
#[test]
fn trying_to_cancel_is_never_at_rest() {
    let mut w = reach(S::AcquisitionPending);
    let out = w.cancel_aoa(A, &[X]).unwrap();
    assert_eq!(out.events, vec![cancellation(A, &[X])]);
    assert_eq!(w.state(A, X), S::NotAcquiring);
    assert_eq!(w.cancel_aoa(A, &[X]), Err(E::AttributeAcquisitionWasNotRequested));
    let out = w.aoa(A, &[X], "again").unwrap();
    assert_eq!(out.events, vec![release_request(B, &[X], "again")], "a new request, announced again");
    // Granted before the cancellation arrives: the federate owns, 7.15 says so.
    w.aodiw(B, &[X], "").unwrap();
    assert_eq!(w.cancel_aoa(A, &[X]), Err(E::AttributeAlreadyOwned));
}
