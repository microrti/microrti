//! The routing seam: who receives an attribute update, an interaction, a discovery, a removal.
//!
//! Routing combines the publications and subscriptions of declaration management with ownership and
//! with region overlap. It only reads the state and returns recipients; the caller builds the callbacks
//! and hands them to the delivery seam.
//!
//! # Predicates of the other service groups
//!
//! * **Subscription and region overlap (DDM, clause 9)**: [`update_overlaps_subscription`] and
//!   [`interaction_overlaps_subscription`] answer whether a federate is subscribed, at one class, in a
//!   way that covers an instance attribute or an interaction: without regions
//!   ([`Declarations`](super::declaration::Declarations)), which needs no overlap test, or with regions
//!   that overlap ([`Ddm`](super::ddm::Ddm), on committed range bounds). A class counts as subscribed
//!   for the candidate classes in both cases (9.1.5).
//! * **Ownership (clause 7)**: [`may_update`], only the owner provides values for an instance attribute.

use std::collections::BTreeSet;

use super::Federation;
use super::discovery::DiscoveryScope;
use super::federate::Federate;
use super::objects::ObjectInstance;
use super::ownership::{AttributeOwnership, Owner};
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle,
    ParameterHandle, RegionHandle,
};

/// A federate that reflects an attribute update, and the attributes it reflects (6.11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateRecipient {
    /// The reflecting federate.
    pub(crate) federate: FederateHandle,
    /// The updated attributes the federate subscribes at its known class of the instance; never empty.
    pub(crate) attributes: BTreeSet<AttributeHandle>,
}

/// A federate that receives an interaction, its received class and received parameters (6.13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InteractionRecipient {
    /// The receiving federate.
    pub(crate) federate: FederateHandle,
    /// The received class: the sent class if subscribed, else its closest subscribed superclass.
    pub(crate) class: InteractionClassHandle,
    /// The sent parameters that are available parameters of the received class (5.1.3 m).
    pub(crate) parameters: BTreeSet<ParameterHandle>,
}

/// A federate that must discover an object instance, and the discovered class (6.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Discovery {
    /// The discovering federate.
    pub(crate) federate: FederateHandle,
    /// The object instance.
    pub(crate) instance: ObjectInstanceHandle,
    /// The candidate discovery class at the moment of discovery (6.1.1).
    pub(crate) class: ObjectClassHandle,
}

/// DDM predicate (9.1): is `subscriber` subscribed to the class attribute at `class` (its known class or
/// candidate discovery class) so that the instance attribute is covered? A federate that is subscribed
/// without regions always is; one that is subscribed with regions is when the update region set of the
/// instance attribute overlaps its subscription region set; one that is not subscribed at `class` is
/// not ([`Federation::ddm_update_reaches`]).
pub(crate) fn update_overlaps_subscription(
    federation: &Federation,
    instance: &ObjectInstance,
    attribute: AttributeHandle,
    subscriber: &Federate,
    class: ObjectClassHandle,
) -> bool {
    federation.ddm_update_reaches(instance, attribute, subscriber, class)
}

/// DDM predicate (9.1): is `subscriber` subscribed to `received_class` (its candidate received class) so
/// that an interaction of class `sent_class` is covered? A federate that is subscribed without regions
/// always is; one that is subscribed with regions is when the region set the interaction was sent with
/// (`None`: sent without regions, 6.12, the default region) overlaps its subscription region set
/// ([`Federation::ddm_interaction_reaches`]).
pub(crate) fn interaction_overlaps_subscription(
    federation: &Federation,
    sent_class: InteractionClassHandle,
    sent_regions: Option<&BTreeSet<RegionHandle>>,
    subscriber: &Federate,
    received_class: InteractionClassHandle,
) -> bool {
    federation.ddm_interaction_reaches(sent_class, sent_regions, subscriber, received_class)
}

/// Ownership predicate: may `sender` provide values for this instance attribute? Only its owner may
/// (6.10); `None` stands for the RTI, which owns the attributes of the MOM object instances.
pub(crate) fn may_update(
    instance: &ObjectInstance,
    attribute: AttributeHandle,
    sender: Option<FederateHandle>,
) -> bool {
    let Some(state) = instance.attributes.get(&attribute) else { return false };
    match (state.ownership.owner(), sender) {
        (Owner::Federate(owner), Some(sender)) => owner == sender,
        (Owner::Rti, None) => true,
        _ => false,
    }
}

impl Federation {
    /// The candidate discovery class of an object instance of class `registered` at a federate (6.1.1):
    /// the registered class if the federate is subscribed to it, else the closest subscribed superclass.
    /// A class is subscribed without regions (5.8) or with regions (9.8).
    pub(crate) fn candidate_discovery_class(
        &self,
        federate: &Federate,
        registered: ObjectClassHandle,
    ) -> Option<ObjectClassHandle> {
        let mut class = Some(registered);
        while let Some(candidate) = class {
            if federate.declarations.is_class_subscribed(candidate)
                || self.ddm.is_class_subscribed(federate.handle(), candidate)
            {
                return Some(candidate);
            }
            class = self.fdd.object_class_parent(candidate.into()).map(Into::into);
        }
        None
    }

    /// The candidate received class of an interaction of class `sent` at a federate (6.1.7): the sent
    /// class if the federate is subscribed to it, else the closest subscribed superclass. A class is
    /// subscribed without regions (5.10) or with regions (9.10).
    pub(crate) fn candidate_received_class(
        &self,
        federate: &Federate,
        sent: InteractionClassHandle,
    ) -> Option<InteractionClassHandle> {
        let mut class = Some(sent);
        while let Some(candidate) = class {
            if federate.declarations.is_interaction_subscribed(candidate)
                || self.ddm.is_interaction_subscribed(federate.handle(), candidate)
            {
                return Some(candidate);
            }
            class = self.fdd.interaction_class_parent(candidate.into()).map(Into::into);
        }
        None
    }

    /// Who reflects an update of `attributes` of an object instance (6.10, 6.11): every federate other
    /// than the sender that knows the instance, with the attributes it subscribes at its known class and
    /// whose regions overlap. Attributes the sender does not own are never routed. Recipients come in
    /// the order of their federate handles. With delayed subscription evaluation (8.1.8), keep the
    /// full passel for every other joined federate: discovery and subscriptions can change before
    /// the reflection is eligible. This holds for the updates of the RTI (`None`, MOM object
    /// instances) too: 11.4.1 makes no exception. Ownership is still checked at the time of update.
    pub(crate) fn route_update(
        &self,
        sender: Option<FederateHandle>,
        instance: ObjectInstanceHandle,
        attributes: &BTreeSet<AttributeHandle>,
    ) -> Vec<UpdateRecipient> {
        let Some(object) = self.objects.get(instance) else { return Vec::new() };
        let mut recipients = Vec::new();
        let defer = self.switches.delay_subscription_evaluation;
        for federate in self.federates.values() {
            if Some(federate.handle()) == sender {
                continue;
            }
            let known_class = federate.known.class_of(instance);
            let reflected: BTreeSet<AttributeHandle> = attributes
                .iter()
                .copied()
                .filter(|attribute| {
                    may_update(object, *attribute, sender)
                        && (defer
                            || known_class.is_some_and(|class| {
                                update_overlaps_subscription(self, object, *attribute, federate, class)
                            }))
                })
                .collect();
            if !reflected.is_empty() {
                recipients.push(UpdateRecipient { federate: federate.handle(), attributes: reflected });
            }
        }
        recipients
    }

    /// Who receives an interaction of class `sent` (6.12, 6.13): every federate other than the sender
    /// that has a candidate received class whose regions overlap, with that class and the sent
    /// parameters that are available at it. `sent_regions` is `None` for Send Interaction and the region
    /// set of Send Interaction With Regions (9.12). Recipients come in the order of their federate
    /// handles, at most once each. With delayed subscription evaluation (8.1.8), queue candidates
    /// from joined federates with the original class and parameters instead of a send-time match.
    pub(crate) fn route_interaction(
        &self,
        sender: Option<FederateHandle>,
        sent: InteractionClassHandle,
        parameters: &BTreeSet<ParameterHandle>,
        sent_regions: Option<&BTreeSet<RegionHandle>>,
    ) -> Vec<InteractionRecipient> {
        let mut recipients = Vec::new();
        let defer = sender.is_some() && self.switches.delay_subscription_evaluation;
        for federate in self.federates.values() {
            if Some(federate.handle()) == sender {
                continue;
            }
            if defer {
                recipients.push(InteractionRecipient {
                    federate: federate.handle(),
                    class: sent,
                    parameters: parameters.clone(),
                });
                continue;
            }
            let Some(class) = self.candidate_received_class(federate, sent) else { continue };
            if !interaction_overlaps_subscription(self, sent, sent_regions, federate, class) {
                continue;
            }
            let parameters = parameters
                .iter()
                .copied()
                .filter(|parameter| self.fdd.class_has_parameter(class.into(), (*parameter).into()))
                .collect();
            recipients.push(InteractionRecipient { federate: federate.handle(), class, parameters });
        }
        recipients
    }

    /// The ownership condition of discovery (6.1.1) and of scope (6.1.2) for `federate`: another
    /// federate or the RTI owns the instance attribute. The RTI holds the privilege to delete of the MOM
    /// object instances but does not publish it (11.4.1 b: the attributes of the MOM tables and no
    /// more), so that attribute counts for neither.
    pub(crate) fn is_offered_by_another_owner(
        &self,
        attribute: AttributeHandle,
        ownership: &AttributeOwnership,
        federate: FederateHandle,
    ) -> bool {
        (ownership.owner() != Owner::Rti || Some(attribute) != self.privilege_to_delete())
            && ownership.is_owned_by_other_than(federate)
    }

    /// Who must discover which object instance, at which class (6.1.1, 6.9). A federate discovers an
    /// instance it does not know when it has a candidate discovery class for it and subscribes, at that
    /// class, an attribute whose instance attribute is owned by another federate or by the RTI and whose
    /// regions overlap. The result is ordered by object instance, then by federate.
    ///
    /// This only computes: [`Federation::evaluate_discovery`] also performs the discoveries.
    pub(crate) fn route_discovery(&self, scope: DiscoveryScope) -> Vec<Discovery> {
        let mut discoveries = Vec::new();
        match scope {
            DiscoveryScope::All => {
                for object in self.objects.iter() {
                    discoveries.extend(self.discoveries_due(object, self.federates.values()));
                }
            }
            // One lookup: a registration must not cost more in a federation execution with more objects.
            DiscoveryScope::Instance(instance) => {
                if let Some(object) = self.objects.get(instance) {
                    discoveries.extend(self.discoveries_due(object, self.federates.values()));
                }
            }
            DiscoveryScope::Federate(federate) => {
                if let Some(federate) = self.federates.get(&federate) {
                    for object in self.objects.iter() {
                        discoveries.extend(self.discoveries_due(object, [federate]));
                    }
                }
            }
        }
        discoveries
    }

    /// The federates among `federates` that must discover this object instance, in the order given.
    fn discoveries_due<'a>(
        &self,
        object: &ObjectInstance,
        federates: impl IntoIterator<Item = &'a Federate>,
    ) -> Vec<Discovery> {
        // Time management: an instance whose deletion is scheduled is not discovered (6.16.4 c).
        if self.deletion_scheduled(object.handle()) {
            return Vec::new();
        }
        let due = |federate: &Federate| {
            if federate.known.contains(object.handle()) {
                return None;
            }
            let class = self.candidate_discovery_class(federate, object.class())?;
            let discovers = object.attributes.iter().any(|(attribute, state)| {
                self.is_offered_by_another_owner(*attribute, &state.ownership, federate.handle())
                    && update_overlaps_subscription(self, object, *attribute, federate, class)
            });
            discovers.then(|| Discovery { federate: federate.handle(), instance: object.handle(), class })
        };
        federates.into_iter().filter_map(due).collect()
    }

    /// Who is told that an object instance was removed (6.17): every federate that knows it, except
    /// the one that deleted it. Recipients come in the order of their federate handles.
    pub(crate) fn route_removal(
        &self,
        instance: ObjectInstanceHandle,
        deleter: Option<FederateHandle>,
    ) -> Vec<FederateHandle> {
        self.federates
            .values()
            .filter(|federate| Some(federate.handle()) != deleter && federate.known.contains(instance))
            .map(Federate::handle)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    fn interaction(federation: &Federation, name: &str) -> InteractionClassHandle {
        federation.fdd().interaction_class_by_name(name).expect("interaction class").into()
    }

    #[test]
    fn update_goes_to_subscribers_at_their_known_class() {
        let (mut f, [a, b, c]) = restaurant();
        let food = class(&f, "Food");
        let drink = class(&f, "Food.Drink");
        let soda = class(&f, "Food.Drink.Soda");
        // b subscribes at the superclass Drink, c at Soda itself with another attribute.
        let cups = attributes(&f, drink, &["NumberCups"]);
        let flavor = attributes(&f, soda, &["Flavor"]);
        f.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        f.subscribe_object_class_attributes(c, soda, &flavor, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        assert_eq!(f.known_class(b, instance), Some(drink));
        assert_eq!(f.known_class(c, instance), Some(soda));
        assert_eq!(f.candidate_discovery_class(f.federate(b).unwrap(), food), None);

        let both: BTreeSet<AttributeHandle> = cups.union(&flavor).copied().collect();
        let recipients = f.route_update(Some(a), instance, &both);
        assert_eq!(
            recipients,
            [
                UpdateRecipient { federate: b, attributes: cups.clone() },
                UpdateRecipient { federate: c, attributes: flavor.clone() },
            ]
        );
        // Only one attribute updated: c subscribes none of it and is left out.
        assert_eq!(f.route_update(Some(a), instance, &cups).len(), 1);
        // An update by a federate that does not own the attributes reaches nobody.
        assert_eq!(f.route_update(Some(b), instance, &both), []);
        assert_eq!(f.route_update(None, instance, &both), [], "the RTI does not own them either");
        assert_eq!(f.route_update(Some(a), ObjectInstanceHandle(99), &both), []);
    }

    #[test]
    fn interaction_is_promoted_to_the_closest_subscribed_superclass() {
        let (mut f, [a, b, c]) = restaurant();
        let transactions = interaction(&f, "CustomerTransactions");
        let served = interaction(&f, "CustomerTransactions.FoodServed");
        let main_course = interaction(&f, "CustomerTransactions.FoodServed.MainCourseServed");
        f.subscribe_interaction_class(b, transactions, true).unwrap();
        f.subscribe_interaction_class(c, main_course, true).unwrap();
        f.subscribe_interaction_class(c, transactions, false).unwrap();
        f.subscribe_interaction_class(a, main_course, true).unwrap();
        let parameters: BTreeSet<ParameterHandle> =
            f.fdd().parameters_of(main_course.into()).iter().map(|p| (*p).into()).collect();
        assert_eq!(parameters.len(), 3);

        let recipients = f.route_interaction(Some(a), main_course, &parameters, None);
        assert_eq!(
            recipients,
            [
                // The parameters are declared at MainCourseServed: promoted to the root of the
                // transactions b gets none of them.
                InteractionRecipient { federate: b, class: transactions, parameters: BTreeSet::new() },
                InteractionRecipient { federate: c, class: main_course, parameters: parameters.clone() },
            ],
            "the sender is never a recipient"
        );
        // Sent at a class between the two subscriptions of c: its closest subscribed superclass.
        let recipients = f.route_interaction(Some(a), served, &BTreeSet::new(), None);
        assert_eq!(
            recipients.iter().map(|r| (r.federate, r.class)).collect::<Vec<_>>(),
            [(b, transactions), (c, transactions)]
        );
        // A sibling tree nobody subscribes.
        let action = interaction(&f, "ServerAction.TakeOrder");
        assert_eq!(f.route_interaction(Some(a), action, &BTreeSet::new(), None), []);
        // Sent by the RTI itself (MOM): every subscriber receives it.
        assert_eq!(f.route_interaction(None, main_course, &parameters, None).len(), 3);
    }

    #[test]
    fn discovery_needs_a_subscribed_attribute_owned_by_somebody_else() {
        let (mut f, [a, b, c]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let soda = class(&f, "Food.Drink.Soda");
        // a publishes and owns NumberCups only; Flavor of its instance is unowned.
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        assert_eq!(f.route_discovery(DiscoveryScope::All), [], "nobody subscribes");

        let flavor = attributes(&f, soda, &["Flavor"]);
        f.federate_mut(b).unwrap().declarations.subscribe_attributes(soda, &flavor, true, None);
        assert_eq!(f.route_discovery(DiscoveryScope::All), [], "Flavor is unowned");

        let cups = attributes(&f, drink, &["NumberCups"]);
        f.federate_mut(c).unwrap().declarations.subscribe_attributes(drink, &cups, true, None);
        f.federate_mut(a).unwrap().declarations.subscribe_attributes(drink, &cups, true, None);
        let expected = Discovery { federate: c, instance, class: drink };
        assert_eq!(f.route_discovery(DiscoveryScope::All), [expected], "not a: it knows and owns it");
        assert_eq!(f.route_discovery(DiscoveryScope::Instance(instance)), [expected]);
        assert_eq!(f.route_discovery(DiscoveryScope::Federate(c)), [expected]);
        assert_eq!(f.route_discovery(DiscoveryScope::Federate(b)), []);
        assert_eq!(f.route_discovery(DiscoveryScope::Instance(ObjectInstanceHandle(42))), []);

        // Routing computes, evaluation performs: afterwards c knows the instance and nothing is left.
        assert_eq!(f.evaluate_discovery(DiscoveryScope::All), [expected]);
        assert_eq!(f.known_class(c, instance), Some(drink));
        assert_eq!(f.route_discovery(DiscoveryScope::All), []);
    }

    #[test]
    fn removal_goes_to_everybody_who_knows_the_instance() {
        let (mut f, [a, b, c]) = restaurant();
        let drink = class(&f, "Food.Drink");
        let cups = attributes(&f, drink, &["NumberCups"]);
        f.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Water", &["NumberCups"]);
        assert_eq!(f.route_removal(instance, Some(a)), [b]);
        assert_eq!(f.route_removal(instance, None), [a, b], "deleted by the RTI: the owner is told too");
        assert_eq!(f.route_removal(instance, Some(c)), [a, b]);
        assert_eq!(f.route_removal(ObjectInstanceHandle(77), None), []);
    }

    #[test]
    fn ownership_predicate() {
        let (mut f, [a, b, _]) = restaurant();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        let soda = class(&f, "Food.Drink.Soda");
        let cups = *attributes(&f, soda, &["NumberCups"]).first().unwrap();
        let flavor = *attributes(&f, soda, &["Flavor"]).first().unwrap();
        let privilege = f.privilege_to_delete().unwrap();
        let object = f.objects.get(instance).unwrap();
        assert!(may_update(object, cups, Some(a)));
        assert!(may_update(object, privilege, Some(a)), "implicitly published, so owned");
        assert!(!may_update(object, cups, Some(b)));
        assert!(!may_update(object, flavor, Some(a)), "not published at registration: unowned");
        assert!(!may_update(object, AttributeHandle(9999), Some(a)));
        assert!(f.owns(a, instance, cups) && !f.owns(b, instance, cups) && !f.owns(a, instance, flavor));
    }
}
