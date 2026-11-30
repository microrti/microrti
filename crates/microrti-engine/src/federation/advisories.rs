//! The relevance advisories of declaration management: Start / Stop Registration For Object Class †
//! (5.14, 5.15) and Turn Interactions On / Off † (5.16, 5.17).
//!
//! One evaluation function per kind of advisory. It computes the condition of the advisory for every
//! publication in its scope, compares it with what the last evaluation found (kept per federate in
//! [`Declarations`](super::declaration::Declarations)) and reports the changes:
//!
//! ```ignore
//! federation.evaluate_registration_advisories(AdvisoryScope::Classes(&[class]));
//! federation.evaluate_interaction_advisories(AdvisoryScope::All);
//! ```
//!
//! # The conditions
//!
//! * Registration of instances of a class is advised to a federate that publishes the class when
//!   another federate has a candidate discovery class for such instances (6.1.1) and actively
//!   subscribes, at that class, one of the attributes the first one publishes (5.14.3 c, 5.15.3 d).
//!   The implicitly published `HLAprivilegeToDeleteObject` counts as published (5.1.2 g).
//! * An interaction class is relevant to a federate that publishes it when another federate actively
//!   subscribes the class or one of its superclasses (5.16.3 d, 5.17.3 d). This is not the candidate
//!   received class: a passive subscription closer to the class does not hide an active one above it.
//!
//! # The switches
//!
//! The condition is followed whatever the advisory switch of the federate says (10.35, 10.41); the
//! switch decides whether a change is told. A change that happens while the switch is disabled is
//! lost: nothing is sent when the switch is enabled later, and the next change is told (10.1.2.1,
//! the state `Interaction Relevance Unknown` of figure 13). Setting a switch therefore needs no
//! evaluation. Before a class is published its condition counts as off (10.1.2.1 a, b): publishing a
//! class somebody actively subscribes is told at once, and the end of a publication is never told
//! (5.15.3 c, 5.17.3 c).
//!
//! The Advisories Use Known Class Switch (10.54) plays no part here: it is about the attribute
//! relevance advisories of instances (6.1.5, 6.23). A registration advisory is about instances that do
//! not exist yet, and 5.14.3 c always takes the candidate discovery class.
//!
//! # When to evaluate
//!
//! After every change of a publication or a subscription, with the classes at which it happened, and
//! after a federate left with `AdvisoryScope::All`. The operations of
//! [`declaration`](super::declaration) and [`resign`](super::resign) do so. A federate that joins
//! changes nothing. Evaluating too often is harmless: only changes are reported.
//!
//! DDM (clause 9): a subscription with regions is one more way to subscribe actively or passively
//! (9.8, 9.10). The two predicates below count the active ones, whatever their range bounds, and
//! `Federation::reevaluate_after_ddm_change` evaluates after a region subscription changed, with the
//! class it is for (see `ddm.rs`).

use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::Federation;
use super::delivery::DeliveryClass;
use super::federate::Federate;
use crate::handles::{AttributeHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle};

/// Which publications an advisory evaluation looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdvisoryScope<'a, C> {
    /// Every publication of every federate.
    All,
    /// The classes at which a publication or a subscription changed. The publications of these classes
    /// and of their subclasses are looked at, because a subscription reaches the subclasses.
    Classes(&'a [C]),
}

/// A condition that changed, found by an advisory evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdvisoryChange<C> {
    /// The publishing federate.
    pub(crate) federate: FederateHandle,
    /// The published class.
    pub(crate) class: C,
    /// The new condition: registration is advised, or the interactions are relevant.
    pub(crate) relevant: bool,
    /// Whether the federate was told: its advisory switch is enabled.
    pub(crate) notified: bool,
}

/// Does `subscriber` actively subscribe the class attribute at exactly this object class (5.1.2 c)?
///
/// DDM: an active subscription with regions of the attribute at the class counts as well (9.8).
pub(crate) fn actively_subscribes_attribute(
    federation: &Federation,
    subscriber: &Federate,
    class: ObjectClassHandle,
    attribute: AttributeHandle,
) -> bool {
    subscriber.declarations.attribute_subscription(class, attribute).is_some_and(|s| s.active)
        || federation.ddm.actively_subscribes_attribute(subscriber.handle(), class, attribute)
}

/// Does `subscriber` actively subscribe exactly this interaction class (5.1.3 b)?
///
/// DDM: an active subscription with regions of the class counts as well (9.10).
pub(crate) fn actively_subscribes_interaction(
    federation: &Federation,
    subscriber: &Federate,
    class: InteractionClassHandle,
) -> bool {
    subscriber.declarations.interaction_subscription(class).is_some_and(|s| s.active)
        || federation.ddm.actively_subscribes_interaction(subscriber.handle(), class)
}

impl Federation {
    /// The condition of 5.14.3 c for a federate and an object class it publishes.
    pub(crate) fn registration_is_advised(&self, publisher: &Federate, class: ObjectClassHandle) -> bool {
        let published = publisher.declarations.published_attributes(class);
        self.federates.values().any(|subscriber| {
            subscriber.handle() != publisher.handle()
                && self.candidate_discovery_class(subscriber, class).is_some_and(|candidate| {
                    published.iter().any(|attribute| {
                        actively_subscribes_attribute(self, subscriber, candidate, *attribute)
                    })
                })
        })
    }

    /// The condition of 5.16.3 d for a federate and an interaction class it publishes.
    pub(crate) fn interactions_are_relevant(
        &self,
        publisher: &Federate,
        class: InteractionClassHandle,
    ) -> bool {
        // MOM: the RTI is an active subscriber of the interactions it acts upon (11.4.1 f).
        self.mom_subscribes_interaction(class)
            || self.federates.values().any(|subscriber| {
                if subscriber.handle() == publisher.handle() {
                    return false;
                }
                let mut ancestor = Some(class);
                while let Some(candidate) = ancestor {
                    if actively_subscribes_interaction(self, subscriber, candidate) {
                        return true;
                    }
                    ancestor = self.fdd.interaction_class_parent(candidate.into()).map(Into::into);
                }
                false
            })
    }

    /// Re-evaluates the registration advisories of the object class publications in `scope`. Where the
    /// condition changed it is recorded, and the publishing federate gets Start Registration For Object
    /// Class † (5.14) or Stop Registration For Object Class † (5.15) through the delivery seam if its
    /// Object Class Relevance Advisory Switch is enabled. Returns the changes, ordered by federate and
    /// then by class.
    pub(crate) fn evaluate_registration_advisories(
        &mut self,
        scope: AdvisoryScope<'_, ObjectClassHandle>,
    ) -> Vec<AdvisoryChange<ObjectClassHandle>> {
        let mut changes = Vec::new();
        for publisher in self.federates.values() {
            for class in publisher.declarations.published_classes() {
                let in_scope = match scope {
                    AdvisoryScope::All => true,
                    AdvisoryScope::Classes(changed) => changed
                        .iter()
                        .any(|changed| self.fdd.is_object_class_or_subclass(class.into(), (*changed).into())),
                };
                if !in_scope {
                    continue;
                }
                let relevant = self.registration_is_advised(publisher, class);
                if relevant != publisher.declarations.is_registration_advised(class) {
                    changes.push(AdvisoryChange {
                        federate: publisher.handle(),
                        class,
                        relevant,
                        notified: publisher.switches.object_class_relevance_advisory,
                    });
                }
            }
        }
        for change in &changes {
            let Some(publisher) = self.federates.get_mut(&change.federate) else { continue };
            publisher.declarations.set_registration_advised(change.class, change.relevant);
            if !change.notified {
                continue;
            }
            let object_class = Some(change.class.to_proto());
            let callback = if change.relevant {
                Callback::StartRegistrationForObjectClass(proto::StartRegistrationForObjectClass {
                    object_class,
                })
            } else {
                Callback::StopRegistrationForObjectClass(proto::StopRegistrationForObjectClass {
                    object_class,
                })
            };
            self.deliver(change.federate, callback, DeliveryClass::Callback);
        }
        changes
    }

    /// Re-evaluates the relevance advisories of the interaction class publications in `scope`. Where
    /// the condition changed it is recorded, and the publishing federate gets Turn Interactions On †
    /// (5.16) or Turn Interactions Off † (5.17) through the delivery seam if its Interaction Relevance
    /// Advisory Switch is enabled. Returns the changes, ordered by federate and then by class.
    pub(crate) fn evaluate_interaction_advisories(
        &mut self,
        scope: AdvisoryScope<'_, InteractionClassHandle>,
    ) -> Vec<AdvisoryChange<InteractionClassHandle>> {
        let mut changes = Vec::new();
        for publisher in self.federates.values() {
            for class in publisher.declarations.published_interactions() {
                let in_scope = match scope {
                    AdvisoryScope::All => true,
                    AdvisoryScope::Classes(changed) => changed.iter().any(|changed| {
                        self.fdd.is_interaction_class_or_subclass(class.into(), (*changed).into())
                    }),
                };
                if !in_scope {
                    continue;
                }
                let relevant = self.interactions_are_relevant(publisher, class);
                if relevant != publisher.declarations.are_interactions_turned_on(class) {
                    changes.push(AdvisoryChange {
                        federate: publisher.handle(),
                        class,
                        relevant,
                        notified: publisher.switches.interaction_relevance_advisory,
                    });
                }
            }
        }
        for change in &changes {
            let Some(publisher) = self.federates.get_mut(&change.federate) else { continue };
            publisher.declarations.set_interactions_turned_on(change.class, change.relevant);
            if !change.notified {
                continue;
            }
            let interaction_class = Some(change.class.to_proto());
            let callback = if change.relevant {
                Callback::TurnInteractionsOn(proto::TurnInteractionsOn { interaction_class })
            } else {
                Callback::TurnInteractionsOff(proto::TurnInteractionsOff { interaction_class })
            };
            self.deliver(change.federate, callback, DeliveryClass::Callback);
        }
        changes
    }

    /// Re-evaluates every advisory of this file: for the events that take the declarations of a whole
    /// federate away (resignation, a lost federate).
    pub(crate) fn evaluate_declaration_advisories(&mut self) {
        self.evaluate_registration_advisories(AdvisoryScope::All);
        self.evaluate_interaction_advisories(AdvisoryScope::All);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::federation::resign;
    use crate::federation::tests::{attributes, class, restaurant};

    fn interaction(federation: &Federation, name: &str) -> InteractionClassHandle {
        federation.fdd().interaction_class_by_name(name).expect("interaction class").into()
    }

    /// The staged callbacks as (federate, short description), then discarded.
    fn staged(federation: &mut Federation) -> Vec<(u64, String)> {
        federation
            .take_staged_deliveries()
            .into_iter()
            .map(|(conn, callback)| {
                let text = match callback {
                    Callback::StartRegistrationForObjectClass(m) => {
                        format!("start {}", ObjectClassHandle::from_proto(m.object_class.as_ref()).unwrap())
                    }
                    Callback::StopRegistrationForObjectClass(m) => {
                        format!("stop {}", ObjectClassHandle::from_proto(m.object_class.as_ref()).unwrap())
                    }
                    Callback::TurnInteractionsOn(m) => {
                        let class = InteractionClassHandle::from_proto(m.interaction_class.as_ref());
                        format!("on {}", class.unwrap())
                    }
                    Callback::TurnInteractionsOff(m) => {
                        let class = InteractionClassHandle::from_proto(m.interaction_class.as_ref());
                        format!("off {}", class.unwrap())
                    }
                    other => format!("{other:?}"),
                };
                (conn, text)
            })
            .collect()
    }

    #[test]
    fn registration_follows_the_candidate_discovery_class_of_the_subscriber() {
        let (mut f, [a, b, _]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, drink, &["NumberCups"]);
        let flavor = attributes(&f, soda, &["Flavor"]);
        f.publish_object_class_attributes(a, soda, &cups).unwrap();
        assert_eq!(staged(&mut f), [], "nobody subscribes");

        // An active subscription at the superclass: it is the candidate discovery class of a Soda.
        f.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("start {soda}"))]);
        assert!(f.federate(a).unwrap().declarations.is_registration_advised(soda));
        // A subscription at Soda itself, to an attribute a does not publish, becomes the candidate
        // discovery class and hides the one at Drink.
        f.subscribe_object_class_attributes(b, soda, &flavor, true, None).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("stop {soda}"))]);
        f.unsubscribe_object_class_attributes(b, soda, None).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("start {soda}"))]);
        // Evaluating again reports nothing.
        assert_eq!(f.evaluate_registration_advisories(AdvisoryScope::All), []);
        assert_eq!(staged(&mut f), []);
    }

    #[test]
    fn scope_selects_the_publications_at_and_below_the_changed_classes() {
        let (mut f, [a, b, c]) = restaurant();
        let food = class(&f, "Food");
        let drink = class(&f, "Food.Drink");
        let soda = class(&f, "Food.Drink.Soda");
        let employee = class(&f, "Employee");
        let cups = attributes(&f, drink, &["NumberCups"]);
        let privilege: BTreeSet<AttributeHandle> = f.privilege_to_delete().into_iter().collect();
        // Declarations made behind the back of the evaluation, as a component with its own
        // subscriptions (DDM) would find them.
        let privilege_handle = f.privilege_to_delete();
        for publisher in [a, c] {
            let declarations = &mut f.federate_mut(publisher).unwrap().declarations;
            declarations.publish_attributes(soda, &cups, privilege_handle);
            declarations.publish_attributes(employee, &privilege, privilege_handle);
        }
        let declarations = &mut f.federate_mut(b).unwrap().declarations;
        declarations.subscribe_attributes(drink, &cups, true, None);
        declarations.subscribe_attributes(employee, &privilege, true, None);

        // Food is above Employee's sibling tree only: Soda is looked at, Employee is not.
        let changes = f.evaluate_registration_advisories(AdvisoryScope::Classes(&[food]));
        let expected = |federate| AdvisoryChange { federate, class: soda, relevant: true, notified: true };
        assert_eq!(changes, [expected(a), expected(c)]);
        assert_eq!(staged(&mut f), [(1, format!("start {soda}")), (3, format!("start {soda}"))]);
        assert_eq!(f.evaluate_registration_advisories(AdvisoryScope::Classes(&[soda, drink])), []);
        let changes = f.evaluate_registration_advisories(AdvisoryScope::Classes(&[]));
        assert_eq!(changes, [], "no class, nothing to look at");
        let changes = f.evaluate_registration_advisories(AdvisoryScope::All);
        assert_eq!(
            changes.iter().map(|c| (c.federate, c.class)).collect::<Vec<_>>(),
            [(a, employee), (c, employee)]
        );
        assert_eq!(staged(&mut f).len(), 2);
    }

    #[test]
    fn a_disabled_switch_loses_the_change_but_not_the_condition() {
        let (mut f, [a, b, _]) = restaurant();
        let served = interaction(&f, "CustomerTransactions.FoodServed");
        let transactions = interaction(&f, "CustomerTransactions");
        f.federate_mut(a).unwrap().switches.interaction_relevance_advisory = false;
        f.publish_interaction_class(a, served).unwrap();
        f.subscribe_interaction_class(b, transactions, true).unwrap();
        assert_eq!(staged(&mut f), [], "not told");
        assert!(f.federate(a).unwrap().declarations.are_interactions_turned_on(served), "but followed");

        // Enabling the switch tells nothing about the past; the next change is told.
        f.federate_mut(a).unwrap().switches.interaction_relevance_advisory = true;
        assert_eq!(f.evaluate_interaction_advisories(AdvisoryScope::All), []);
        f.subscribe_interaction_class(b, transactions, false).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("off {served}"))]);
    }

    #[test]
    fn a_passive_subscription_below_does_not_hide_an_active_one_above() {
        let (mut f, [a, b, _]) = restaurant();
        let served = interaction(&f, "CustomerTransactions.FoodServed");
        let transactions = interaction(&f, "CustomerTransactions");
        f.publish_interaction_class(a, served).unwrap();
        f.subscribe_interaction_class(b, served, false).unwrap();
        assert_eq!(staged(&mut f), []);
        f.subscribe_interaction_class(b, transactions, true).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("on {served}"))]);
        // The publisher's own subscription never counts.
        f.unsubscribe_interaction_class(b, transactions).unwrap();
        f.subscribe_interaction_class(a, served, true).unwrap();
        assert_eq!(staged(&mut f), [(1, format!("off {served}"))]);
    }

    #[test]
    fn a_resigned_subscriber_is_not_relevant_any_more() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let served = interaction(&f, "CustomerTransactions.FoodServed");
        f.publish_object_class_attributes(a, soda, &cups).unwrap();
        f.publish_interaction_class(a, served).unwrap();
        for subscriber in [b, c] {
            f.subscribe_object_class_attributes(subscriber, soda, &cups, true, None).unwrap();
            f.subscribe_interaction_class(subscriber, served, true).unwrap();
        }
        assert_eq!(staged(&mut f), [(1, format!("start {soda}")), (1, format!("on {served}"))]);
        resign::resign(&mut f, b, microrti_fom::ResignAction::NoAction).expect("b was joined");
        assert_eq!(staged(&mut f), [], "c still subscribes");
        resign::resign(&mut f, c, microrti_fom::ResignAction::NoAction).expect("c was joined");
        assert_eq!(staged(&mut f), [(1, format!("stop {soda}")), (1, format!("off {served}"))]);
    }

    #[test]
    fn the_conditions_are_part_of_a_snapshot() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let served = interaction(&f, "CustomerTransactions.FoodServed");
        f.publish_object_class_attributes(a, soda, &cups).unwrap();
        f.publish_interaction_class(a, served).unwrap();
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        f.subscribe_interaction_class(b, served, true).unwrap();
        f.discard_staged_deliveries();
        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let mut restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored, f);
        // The restored federation execution knows what was told: nothing is told twice.
        restored.evaluate_declaration_advisories();
        assert_eq!(staged(&mut restored), []);
    }
}
