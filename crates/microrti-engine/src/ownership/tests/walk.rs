//! A seeded random walk over all services and triggers. After every step: the invariants hold, an
//! error left no effect (checked by `World`), the callbacks fit the state, the reported changes are
//! exactly the difference of the owners, and the state survives a serialization round trip. At the
//! end every exception and every callback must have occurred.

use super::*;

/// xorshift64: deterministic and dependency-free.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

struct Walk {
    world: World,
    /// The joined federates; resigned ones are replaced by new handles.
    federates: Vec<FederateHandle>,
    next_handle: u32,
    exceptions: BTreeMap<ExceptionKind, u32>,
    callbacks: BTreeMap<&'static str, u32>,
    resignations: BTreeMap<&'static str, u32>,
}

impl Walk {
    fn new() -> Self {
        let mut world = World::new();
        // D knows the instance at a superclass that only has X, and publishes nothing yet.
        world.facts.know(D, [X], NONE);
        Self {
            world,
            federates: vec![A, B, C, D],
            next_handle: 5,
            exceptions: BTreeMap::new(),
            callbacks: BTreeMap::new(),
            resignations: BTreeMap::new(),
        }
    }

    fn owners(&self) -> BTreeMap<AttributeHandle, Owner> {
        self.world.table.iter().map(|(attribute, state)| (*attribute, state.owner())).collect()
    }

    /// Checks one step and counts what it produced.
    fn verify(&mut self, before: &BTreeMap<AttributeHandle, Owner>, result: Step, label: &str, step: &str) {
        let out = match result {
            Ok(out) => out,
            Err(kind) => {
                *self.exceptions.entry(kind).or_default() += 1;
                std::mem::take(&mut self.world.leftover)
            }
        };
        let world = &self.world;
        // The changes are the difference of the owners, each attribute once.
        let after = self.owners();
        let mut expected = Vec::new();
        for (attribute, previous) in before {
            let current = after.get(attribute).copied().unwrap_or(Owner::Unowned);
            if *previous != current {
                // Only 7.6 and 7.13 hand an attribute over; they never leave it unowned.
                let continuous = matches!(label, "7.6" | "7.13");
                expected.push(OwnershipChange {
                    attribute: *attribute,
                    previous: *previous,
                    current,
                    continuous,
                });
            }
        }
        assert_eq!(out.changes, expected, "{step}");
        let handed_over = |change: &OwnershipChange| {
            !change.continuous
                || (change.previous.federate().is_some() && change.current.federate().is_some())
        };
        assert!(out.changes.iter().all(handed_over), "{step}");
        for event in &out.events {
            let to = event.recipient;
            assert!(
                world.facts.knows(to),
                "{step}: {event:?} for a federate that does not know the instance"
            );
            assert!(!event.callback.attributes().is_empty(), "{step}: {event:?}");
            *self.callbacks.entry(name(&event.callback)).or_default() += 1;
            for attribute in event.callback.attributes() {
                let state = &world.table[attribute];
                let context = format!("{step}: {event:?} with {state:?}");
                assert!(world.facts.is_available(to, *attribute), "{context}");
                match &event.callback {
                    OwnershipCallback::RequestAttributeOwnershipAssumption { .. } => {
                        assert!(world.facts.publishes(to, *attribute), "{context}");
                        assert!(!state.is_owned_by(to) && !state.is_acquiring(to), "{context}");
                        assert!(state.is_seeking_owner(), "{context}");
                    }
                    OwnershipCallback::RequestDivestitureConfirmation { .. } => {
                        assert!(state.is_owned_by(to), "{context}");
                        assert!(state.divestiture().is_some_and(|d| d.confirmation_requested), "{context}");
                        assert!(!state.acquirers().is_empty(), "{context}");
                    }
                    OwnershipCallback::AttributeOwnershipAcquisitionNotification { .. } => {
                        assert!(state.is_owned_by(to) && state.divestiture().is_none(), "{context}");
                        assert!(world.facts.publishes(to, *attribute), "{context}");
                        assert_ne!(before[attribute], owned(to), "{context}");
                    }
                    OwnershipCallback::AttributeOwnershipUnavailable { .. }
                    | OwnershipCallback::ConfirmAttributeOwnershipAcquisitionCancellation { .. } => {
                        assert!(!state.is_owned_by(to) && !state.is_acquiring(to), "{context}");
                    }
                    OwnershipCallback::RequestAttributeOwnershipRelease { .. } => {
                        assert!(state.is_owned_by(to) && state.divestiture().is_none(), "{context}");
                        assert!(state.acquirers().iter().any(|r| r.release_requested), "{context}");
                    }
                    OwnershipCallback::InformAttributeOwnership { owner, .. } => {
                        assert_eq!(state.owner(), *owner, "{context}");
                    }
                }
            }
        }
        // A federate owns only what it publishes at its known class (5.1.2 r).
        for (attribute, state) in &world.table {
            if let Owner::Federate(owner) = state.owner() {
                assert!(world.facts.publishes(owner, *attribute), "{step}: {attribute} of {owner}");
            }
            for request in state.acquirers() {
                assert!(world.facts.publishes(request.federate, *attribute), "{step}: {request:?}");
            }
        }
        let bytes = postcard::to_stdvec(&world.table).expect("serializable");
        let restored: Table = postcard::from_bytes(&bytes).expect("deserializable");
        assert_eq!(restored, world.table, "{step}");
    }

    /// The federate resigns (with the preconditions of 4.12) or is lost (without); a new federate
    /// joins in its place and discovers the instance.
    fn replace(&mut self, rng: &mut Rng, index: usize) -> Step {
        let federate = self.federates[index];
        let directive = rng.pick(&[
            ResignAction::UnconditionallyDivestAttributes,
            ResignAction::DeleteObjects,
            ResignAction::CancelPendingOwnershipAcquisitions,
            ResignAction::DeleteObjectsThenDivest,
            ResignAction::CancelThenDeleteThenDivest,
            ResignAction::NoAction,
        ]);
        let lost = rng.below(4) == 0;
        let (effect, mut out) = if lost {
            self.world.leave(federate, ResignActions::of(directive).delete)
        } else {
            self.world.resign(federate, directive)?
        };
        *self.resignations.entry(if lost { "lost" } else { "resigned" }).or_default() += 1;
        if effect == ResignEffect::DeleteObject {
            *self.resignations.entry("deleted").or_default() += 1;
            let ((), deletion) = self.world.trigger(|i, out| i.object_deleted(out));
            out.changes.extend(deletion.changes);
        }
        assert!(
            !owns_any(&self.world.table, federate) && !has_pending_acquisition(&self.world.table, federate)
        );
        for state in self.world.table.values() {
            let asked = state.search().is_some_and(|search| search.asked.contains(&federate))
                || state.divestiture().is_some_and(|divestiture| divestiture.asked.contains(&federate));
            assert!(!asked, "a resigned federate is still listed: {state:?}");
        }
        let joined = FederateHandle(self.next_handle);
        self.next_handle += 1;
        self.federates[index] = joined;
        let published: Vec<AttributeHandle> = ALL.into_iter().filter(|_| rng.below(4) != 0).collect();
        let offers = self.world.discover(joined, &published);
        out.events.extend(offers.events);
        Ok(out)
    }

    fn step(&mut self, rng: &mut Rng, number: u32) {
        let index = rng.below(self.federates.len() as u64) as usize;
        // Now and then a federate that is not joined, or does not know the instance.
        let federate = if rng.below(200) == 0 { FederateHandle(1000) } else { self.federates[index] };
        let mut attributes: Vec<AttributeHandle> = ALL.into_iter().filter(|_| rng.below(3) == 0).collect();
        if attributes.is_empty() {
            attributes.push(rng.pick(&ALL));
        }
        if rng.below(100) == 0 {
            attributes.push(UNDEFINED);
        }
        let text = rng.pick(&["", "red", "green"]);
        let before = self.owners();
        let choice = rng.below(64);
        // An unbiased walk hardly ever completes a negotiation: most invocations of the owner's
        // services come from the owner of the first attribute, for the attributes it owns, and half
        // of the cancellations from a federate that is acquiring.
        let (mut federate, mut attributes) = (federate, attributes);
        let state = &self.world.table[&attributes[0]];
        if matches!(choice, 0..=16 | 34..=46)
            && rng.below(4) != 0
            && let Owner::Federate(owner) = state.owner()
        {
            federate = owner;
            attributes.retain(|a| self.world.table.get(a).is_some_and(|s| s.is_owned_by(owner)));
        } else if matches!(choice, 47..=50)
            && rng.below(2) == 0
            && let Some(request) = state.acquirers().first()
        {
            federate = request.federate;
            attributes.truncate(1);
        }
        let world = &mut self.world;
        let (label, result) = match choice {
            0..=3 => ("7.2", world.uaod(federate, &attributes, text)),
            4..=10 => ("7.3", world.naod(federate, &attributes, text)),
            11..=16 => ("7.6", world.confirm(federate, &attributes, text)),
            17..=26 => ("7.8", world.aoa(federate, &attributes, text)),
            27..=33 => ("7.9", world.aoaia(federate, &attributes, text)),
            34..=37 => ("7.12", world.denied(federate, &attributes, text)),
            38..=42 => ("7.13", world.aodiw(federate, &attributes, text).map(|(_, out)| out)),
            43..=46 => ("7.14", world.cancel_naod(federate, &attributes)),
            47..=50 => ("7.15", world.cancel_aoa(federate, &attributes)),
            51..=53 => ("7.17", world.query(federate, &attributes)),
            54 => ("7.19", world.is_owned(federate, attributes[0]).map(|_| Outcome::default())),
            55..=57 => ("5.2", Ok(world.publish(federate, &attributes))),
            58..=59 => ("5.3", world.unpublish(federate, Some(&attributes))),
            60 => ("5.3 class", world.unpublish(federate, None)),
            61 => {
                // The RTI takes an attribute (a MOM instance would start like this), or gives it up.
                let attribute = attributes[0];
                let state = if rng.below(2) == 0 {
                    AttributeOwnership::owned_by_rti()
                } else {
                    AttributeOwnership::unowned()
                };
                if world.table[&attribute].is_unowned() && world.table[&attribute].is_idle()
                    || world.owner(attribute) == Owner::Rti
                {
                    world.table.insert(attribute, state);
                }
                ("RTI", Ok(Outcome { events: Vec::new(), changes: Vec::new() }))
            }
            62 => {
                let attribute = attributes[0];
                let owned = rng.below(2) == 0;
                let (result, out) =
                    world.trigger(|i, out| i.modify_attribute_state(federate, attribute, owned, out));
                ("11.4", Ok(if result.is_ok() { out } else { Outcome::default() }))
            }
            _ => ("4.12", self.replace(rng, index)),
        };
        let step = format!("step {number}, {label} by {federate} on {attributes:?}");
        if label == "RTI" {
            // Not an ownership operation: the owners moved under the component.
            return;
        }
        self.verify(&before, result, label, &step);
    }
}

#[test]
fn random_walk() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut walk = Walk::new();
    for number in 0..40_000 {
        walk.step(&mut rng, number);
    }
    println!("exceptions: {:?}", walk.exceptions);
    println!("callbacks: {:?}", walk.callbacks);
    println!("resignations: {:?}", walk.resignations);
    let exceptions = [
        ExceptionKind::ObjectInstanceNotKnown,
        ExceptionKind::AttributeNotDefined,
        ExceptionKind::AttributeNotOwned,
        ExceptionKind::AttributeAlreadyBeingDivested,
        ExceptionKind::AttributeDivestitureWasNotRequested,
        ExceptionKind::NoAcquisitionPending,
        ExceptionKind::FederateOwnsAttributes,
        ExceptionKind::ObjectClassNotPublished,
        ExceptionKind::AttributeNotPublished,
        ExceptionKind::AttributeAlreadyBeingAcquired,
        ExceptionKind::AttributeAlreadyOwned,
        ExceptionKind::AttributeAcquisitionWasNotRequested,
        ExceptionKind::OwnershipAcquisitionPending,
    ];
    for kind in exceptions {
        assert!(walk.exceptions.get(&kind).is_some_and(|count| *count >= 5), "{kind} was hardly raised");
    }
    assert_eq!(walk.exceptions.len(), exceptions.len(), "no other exception: {:?}", walk.exceptions);
    let callbacks = [
        "assumption",
        "confirmation",
        "notification",
        "unavailable",
        "release",
        "cancellation",
        "inform",
        "owned by RTI",
        "not owned",
    ];
    for callback in callbacks {
        assert!(
            walk.callbacks.get(callback).is_some_and(|count| *count >= 20),
            "{callback} was hardly issued"
        );
    }
    for outcome in ["resigned", "lost", "deleted"] {
        assert!(walk.resignations.get(outcome).is_some_and(|count| *count >= 5), "{outcome} hardly happened");
    }
}
