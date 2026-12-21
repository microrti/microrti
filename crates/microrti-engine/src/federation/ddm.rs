//! Data distribution management in a federation execution (clause 9): the region store of the DDM
//! component ([`crate::regions`]) and what the regions are used for.
//!
//! # State
//!
//! [`Ddm`] is one field of [`Federation`] and part of its snapshot:
//!
//! * `regions`: the [`RegionStore`], with the dimension table of the FDD and the Allow Relaxed DDM
//!   switch of the federation execution (9.1.8, 10.55);
//! * the update region associations (9.5, 9.6, 9.7): per object instance and per (federate, attribute)
//!   the regions that federate associated. No entry stands for the default region. Only the entry of
//!   the current owner is in effect; the entry of another federate waits until it owns the attribute
//!   (9.1.3.2 a);
//! * the subscriptions with regions of every federate (9.8 to 9.11), next to and independent of its
//!   subscriptions without regions in `Declarations` (9.1.5): per object class and attribute, and per
//!   interaction class, the regions with their active or passive nature.
//!
//! Every region in an association has the matching [`RegionUsage`] registered in the store, which is
//! what Delete Region (9.4) and the report of a commit (9.3) read.
//!
//! # Seams
//!
//! * Routing ([`super::routing`]): the two DDM predicates call [`Federation::ddm_update_reaches`] and
//!   [`Federation::ddm_interaction_reaches`]; the candidate classes count subscriptions with regions.
//! * Object management ([`super::objects`]): registration with regions, the region set as part of the
//!   passel key, the sent regions of reflect and receive callbacks, deletion.
//! * Time management (`time.rs`, 8.1.8): a message that waits in a queue keeps a copy of its update
//!   region set ([`SentRegions`]) and is decided again when it is delivered, by
//!   [`Federation::ddm_sent_update_reaches`] and [`Federation::ddm_sent_interaction_reaches`], which
//!   share the subscription side with the two routing predicates.
//! * Ownership: [`Federation::ddm_owner_changed`], called by [`Federation::operate_ownership`] for every
//!   change of the owner of an instance attribute.
//! * Resignation: [`Federation::ddm_federate_resigned`].
//! * Advisories and attribute scope, which belong to other service groups: discovery is evaluated
//!   here after every change of regions that can alter them, and it ends with the advisories about
//!   object instances (attribute scope, Turn Updates On / Off, auto provide: `scope.rs`). Then
//!   [`Federation::reevaluate_after_ddm_change`] is called with a [`DdmChange`] for the advisories
//!   about classes.
//!
//! # Subscriptions with regions and the advisories of declaration management
//!
//! An active subscription with regions is an active subscription for Start / Stop Registration For
//! Object Class † (5.14, 5.15) and Turn Interactions On / Off † (5.16, 5.17): the predicates of
//! [`super::advisories`] ask [`Ddm::actively_subscribes_attribute`] and
//! [`Ddm::actively_subscribes_interaction`], which hold while one region of the subscription is active
//! (9.8, 9.10). The candidate discovery class counts a class that is subscribed with regions, whatever
//! their nature (9.1.5).
//!
//! No overlap takes part in these four advisories. They are about a published class: a publication has
//! no regions, the instances whose registration is advised do not exist yet, and an interaction gets its
//! regions when it is sent. The conditions of 5.14.3 and 5.16.3 name an active subscription at a class
//! and nothing else, 9.8 and 9.10 tie the advisories to the active or passive nature of the invocation,
//! and 9.1.8 lists the advisories that depend on overlap: the ones of instance attributes (6.19, 6.20,
//! 6.23, 6.24). Range bounds are therefore no part of the condition, and Commit Region Modifications
//! (9.3) cannot change it.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::RtiResult;
use microrti_fom::{DimensionId, Fdd};
use microrti_proto as proto;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::advisories::AdvisoryScope;
use super::discovery::DiscoveryScope;
use super::federate::Federate;
use super::objects::ObjectInstance;
use super::ownership::Owner;
use super::scope::InstanceAttributes;
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle,
    RegionHandle,
};
use crate::regions::{
    CommitReport, DimensionTable, RegionStore, RegionUsage, Relaxation, SentRegions, UsedRegions,
};

/// The interpreted form of a collection of attribute set / region set pairs (9.1.1): for every
/// attribute the union of the region sets it is paired with. An attribute that is only paired with
/// empty region sets has no entry, because an empty region set changes nothing in any service.
pub(crate) type AttributeRegions = BTreeMap<AttributeHandle, BTreeSet<RegionHandle>>;

/// The region part of the key of a passel (6.1.12): the regions the sender uses for update of an
/// instance attribute, `None` for the default region.
pub(crate) type PasselRegions = Option<BTreeSet<RegionHandle>>;

/// The available dimensions of a class the FDD does not know: none.
static NO_DIMENSIONS: BTreeSet<DimensionId> = BTreeSet::new();

/// The regions of one subscription with regions and their active or passive nature (9.8, 9.10): the
/// nature is a property of each region of the subscription.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SubscriptionRegions {
    /// The subscription region set: every region, actively or passively subscribed.
    all: BTreeSet<RegionHandle>,
    /// The regions of `all` that are subscribed passively.
    passive: BTreeSet<RegionHandle>,
}

// Part of the read API is for the advisories (5.14 to 5.17, 6.23, 6.24).
#[allow(dead_code)]
impl SubscriptionRegions {
    /// The subscription region set, which decides about discovery, reflection and receipt.
    pub(crate) fn regions(&self) -> &BTreeSet<RegionHandle> {
        &self.all
    }

    /// The actively subscribed regions: the ones that count for the advisories of the publishers.
    pub(crate) fn active(&self) -> impl Iterator<Item = RegionHandle> + '_ {
        self.all.difference(&self.passive).copied()
    }

    /// Whether the region is used and subscribed actively.
    pub(crate) fn is_active(&self, region: RegionHandle) -> bool {
        self.all.contains(&region) && !self.passive.contains(&region)
    }

    /// Whether at least one region is subscribed actively: the subscription then is an active one for
    /// the advisories of the publishers.
    pub(crate) fn has_active(&self) -> bool {
        self.passive.len() < self.all.len()
    }

    /// Whether no region is left.
    pub(crate) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Adds a region or changes its nature; true when something changed.
    fn insert(&mut self, region: RegionHandle, active: bool) -> bool {
        let added = self.all.insert(region);
        let nature = if active { self.passive.remove(&region) } else { self.passive.insert(region) };
        added || nature
    }

    /// Removes a region; true when it was there.
    fn remove(&mut self, region: RegionHandle) -> bool {
        self.passive.remove(&region);
        self.all.remove(&region)
    }
}

/// The subscription of one class attribute at one object class with regions (9.8).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AttributeRegionSubscription {
    /// The regions; never empty while the subscription exists.
    pub(crate) regions: SubscriptionRegions,
    /// Update rate designator of the last invocation that named the attribute; `None` is the default
    /// update rate (no reduction).
    pub(crate) update_rate: Option<String>,
}

/// The subscriptions with regions of one federate. A class without a region has no entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RegionSubscriptions {
    attributes: BTreeMap<ObjectClassHandle, BTreeMap<AttributeHandle, AttributeRegionSubscription>>,
    interactions: BTreeMap<InteractionClassHandle, SubscriptionRegions>,
}

impl RegionSubscriptions {
    fn is_empty(&self) -> bool {
        self.attributes.is_empty() && self.interactions.is_empty()
    }
}

/// The update region associations of one object instance: who associated which regions with which
/// instance attribute.
type UpdateAssociations = BTreeMap<(FederateHandle, AttributeHandle), BTreeSet<RegionHandle>>;

/// The DDM state of a federation execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ddm {
    /// The regions, their committed and pending range bounds and their usages.
    pub(crate) regions: RegionStore,
    /// Update region associations per object instance; an instance without association has no entry.
    updates: BTreeMap<ObjectInstanceHandle, UpdateAssociations>,
    /// Subscriptions with regions per federate; a federate without such a subscription has no entry.
    subscriptions: BTreeMap<FederateHandle, RegionSubscriptions>,
}

// Part of the read API is for the advisories, attribute scope and MOM.
#[allow(dead_code)]
impl Ddm {
    /// The DDM state of a new federation execution: no region, the dimensions of the FDD and the Allow
    /// Relaxed DDM switch of the federation execution, which never changes afterwards (9.1.8).
    pub(crate) fn new(fdd: &Fdd, allow_relaxed_ddm: bool) -> Self {
        Self {
            regions: RegionStore::new(DimensionTable::from_fdd(fdd), allow_relaxed_ddm),
            updates: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
        }
    }

    // -----------------------------------------------------------------------------------------------
    // reading

    /// The regions `federate` associated with an instance attribute for update; `None` when it
    /// associated none, which stands for the default region. The association is in effect only while
    /// that federate owns the instance attribute.
    pub(crate) fn update_regions(
        &self,
        instance: ObjectInstanceHandle,
        federate: FederateHandle,
        attribute: AttributeHandle,
    ) -> Option<&BTreeSet<RegionHandle>> {
        self.updates.get(&instance)?.get(&(federate, attribute))
    }

    /// The subscription with regions of a federate to a class attribute at exactly this object class.
    pub(crate) fn attribute_subscription(
        &self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
    ) -> Option<&AttributeRegionSubscription> {
        self.subscriptions.get(&federate)?.attributes.get(&class)?.get(&attribute)
    }

    /// The attributes a federate subscribes with regions at exactly this object class.
    pub(crate) fn subscribed_attributes(
        &self,
        federate: FederateHandle,
        class: ObjectClassHandle,
    ) -> Option<&BTreeMap<AttributeHandle, AttributeRegionSubscription>> {
        self.subscriptions.get(&federate)?.attributes.get(&class)
    }

    /// Whether the federate is subscribed with regions to at least one attribute of exactly this object
    /// class (the second way for an object class to be subscribed, 9.1.5).
    pub(crate) fn is_class_subscribed(&self, federate: FederateHandle, class: ObjectClassHandle) -> bool {
        self.subscribed_attributes(federate, class).is_some()
    }

    /// Whether the federate subscribes the class attribute at exactly this object class with at least
    /// one active region (9.8): an active subscription for the registration advisories (5.14, 5.15).
    pub(crate) fn actively_subscribes_attribute(
        &self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
    ) -> bool {
        self.attribute_subscription(federate, class, attribute)
            .is_some_and(|subscription| subscription.regions.has_active())
    }

    /// Whether the federate subscribes exactly this interaction class with at least one active region
    /// (9.10): an active subscription for the interaction relevance advisories (5.16, 5.17).
    pub(crate) fn actively_subscribes_interaction(
        &self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> bool {
        self.interaction_subscription(federate, class).is_some_and(SubscriptionRegions::has_active)
    }

    /// The subscription with regions of a federate to exactly this interaction class.
    pub(crate) fn interaction_subscription(
        &self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> Option<&SubscriptionRegions> {
        self.subscriptions.get(&federate)?.interactions.get(&class)
    }

    /// Every object class a federate subscribes with regions, with the subscribed attributes (MOM).
    pub(crate) fn attribute_subscriptions_of(
        &self,
        federate: FederateHandle,
    ) -> impl Iterator<Item = (ObjectClassHandle, &BTreeMap<AttributeHandle, AttributeRegionSubscription>)> + '_
    {
        let subscriptions = self.subscriptions.get(&federate);
        subscriptions.into_iter().flat_map(|s| s.attributes.iter().map(|(class, map)| (*class, map)))
    }

    /// Every interaction class a federate subscribes with regions (MOM).
    pub(crate) fn interaction_subscriptions_of(
        &self,
        federate: FederateHandle,
    ) -> impl Iterator<Item = (InteractionClassHandle, &SubscriptionRegions)> + '_ {
        let subscriptions = self.subscriptions.get(&federate);
        subscriptions
            .into_iter()
            .flat_map(|s| s.interactions.iter().map(|(class, regions)| (*class, regions)))
    }

    /// Every update region association a federate made, by object instance and attribute, ascending:
    /// in effect while the federate owns the instance attribute, waiting otherwise (9.1.3.2 a).
    pub(crate) fn update_associations_of(
        &self,
        federate: FederateHandle,
    ) -> Vec<(ObjectInstanceHandle, AttributeHandle, &BTreeSet<RegionHandle>)> {
        let mut associations = Vec::new();
        for (instance, by_federate) in &self.updates {
            for ((associating, attribute), regions) in by_federate {
                if *associating == federate {
                    associations.push((*instance, *attribute, regions));
                }
            }
        }
        associations
    }

    /// Whether the federate is subscribed with regions to exactly this interaction class (9.1.5).
    pub(crate) fn is_interaction_subscribed(
        &self,
        federate: FederateHandle,
        class: InteractionClassHandle,
    ) -> bool {
        self.interaction_subscription(federate, class).is_some()
    }

    // -----------------------------------------------------------------------------------------------
    // update region associations
    //
    // The callers have validated the regions (`RegionStore::check_region_designators`). A region that
    // is not a region specification cannot be used and is left out, so that every association has its
    // usage registered.

    /// Adds regions to the association of `federate` with an instance attribute; true when one was
    /// added.
    fn associate(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
        regions: &BTreeSet<RegionHandle>,
    ) -> bool {
        let usage = RegionUsage::Update { object: instance, attribute };
        let mut changed = false;
        for region in regions {
            if self.regions.register_usage(*region, usage).is_ok() {
                let associations = self.updates.entry(instance).or_default();
                changed |= associations.entry((federate, attribute)).or_default().insert(*region);
            }
        }
        changed
    }

    /// Removes regions from the association of `federate` with an instance attribute, all of them for
    /// `None`; regions that are not associated are ignored. True when one was removed. An association
    /// without regions is dropped: the default region is used again.
    fn unassociate(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
        regions: Option<&BTreeSet<RegionHandle>>,
    ) -> bool {
        let Some(associations) = self.updates.get_mut(&instance) else { return false };
        let Some(associated) = associations.get_mut(&(federate, attribute)) else { return false };
        let removed: Vec<RegionHandle> = match regions {
            Some(regions) => associated.intersection(regions).copied().collect(),
            None => associated.iter().copied().collect(),
        };
        let usage = RegionUsage::Update { object: instance, attribute };
        for region in &removed {
            associated.remove(region);
            self.regions.unregister_usage(*region, usage);
        }
        if associated.is_empty() {
            associations.remove(&(federate, attribute));
        }
        if associations.is_empty() {
            self.updates.remove(&instance);
        }
        !removed.is_empty()
    }

    /// Drops every association with the instance attributes of an object instance that is gone.
    fn forget_object(&mut self, instance: ObjectInstanceHandle) {
        let Some(associations) = self.updates.remove(&instance) else { return };
        for ((_, attribute), regions) in associations {
            let usage = RegionUsage::Update { object: instance, attribute };
            for region in regions {
                self.regions.unregister_usage(region, usage);
            }
        }
    }

    // -----------------------------------------------------------------------------------------------
    // subscriptions with regions

    /// Adds regions to the subscription of a class attribute, or changes their nature; the attribute
    /// takes the update rate of the invocation. True when something changed.
    fn subscribe_attribute(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
        regions: &BTreeSet<RegionHandle>,
        active: bool,
        update_rate: Option<&str>,
    ) -> bool {
        let usage = RegionUsage::AttributeSubscription { class, attribute };
        let usable: Vec<RegionHandle> = regions
            .iter()
            .copied()
            .filter(|region| self.regions.register_usage(*region, usage).is_ok())
            .collect();
        if usable.is_empty() {
            return false;
        }
        let subscriptions = self.subscriptions.entry(federate).or_default();
        let subscription = subscriptions.attributes.entry(class).or_default().entry(attribute).or_default();
        let mut changed = subscription.update_rate.as_deref() != update_rate;
        subscription.update_rate = update_rate.map(str::to_owned);
        for region in usable {
            changed |= subscription.regions.insert(region, active);
        }
        changed
    }

    /// Removes regions from the subscription of a class attribute; regions that are not subscribed are
    /// ignored. True when one was removed. The attribute is not subscribed with regions any more when
    /// its last region goes.
    fn unsubscribe_attribute(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
        regions: &BTreeSet<RegionHandle>,
    ) -> bool {
        let Some(subscriptions) = self.subscriptions.get_mut(&federate) else { return false };
        let Some(attributes) = subscriptions.attributes.get_mut(&class) else { return false };
        let Some(subscription) = attributes.get_mut(&attribute) else { return false };
        let usage = RegionUsage::AttributeSubscription { class, attribute };
        let mut changed = false;
        for region in regions {
            if subscription.regions.remove(*region) {
                self.regions.unregister_usage(*region, usage);
                changed = true;
            }
        }
        if subscription.regions.is_empty() {
            attributes.remove(&attribute);
        }
        if attributes.is_empty() {
            subscriptions.attributes.remove(&class);
        }
        if subscriptions.is_empty() {
            self.subscriptions.remove(&federate);
        }
        changed
    }

    /// Adds regions to the subscription of an interaction class, or changes their nature. True when
    /// something changed.
    fn subscribe_interaction(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        regions: &BTreeSet<RegionHandle>,
        active: bool,
    ) -> bool {
        let usage = RegionUsage::InteractionSubscription { class };
        let usable: Vec<RegionHandle> = regions
            .iter()
            .copied()
            .filter(|region| self.regions.register_usage(*region, usage).is_ok())
            .collect();
        if usable.is_empty() {
            return false;
        }
        let subscription =
            self.subscriptions.entry(federate).or_default().interactions.entry(class).or_default();
        let mut changed = false;
        for region in usable {
            changed |= subscription.insert(region, active);
        }
        changed
    }

    /// Removes regions from the subscription of an interaction class; regions that are not subscribed
    /// are ignored. True when one was removed.
    fn unsubscribe_interaction(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        regions: &BTreeSet<RegionHandle>,
    ) -> bool {
        let Some(subscriptions) = self.subscriptions.get_mut(&federate) else { return false };
        let Some(subscription) = subscriptions.interactions.get_mut(&class) else { return false };
        let usage = RegionUsage::InteractionSubscription { class };
        let mut changed = false;
        for region in regions {
            if subscription.remove(*region) {
                self.regions.unregister_usage(*region, usage);
                changed = true;
            }
        }
        if subscription.is_empty() {
            subscriptions.interactions.remove(&class);
        }
        if subscriptions.is_empty() {
            self.subscriptions.remove(&federate);
        }
        changed
    }

    /// Drops everything of a federate that leaves the federation execution: its subscriptions with
    /// regions, its update region associations, in effect or not, and the regions it created, used or
    /// not. Returns the deleted regions.
    fn forget_federate(&mut self, federate: FederateHandle) -> BTreeSet<RegionHandle> {
        self.subscriptions.remove(&federate);
        self.updates.retain(|_, associations| {
            associations.retain(|(associating, _), _| *associating != federate);
            !associations.is_empty()
        });
        // Only the federate itself could use its regions, so no usage of them is left.
        self.regions.remove_federate(federate)
    }
}

/// What a DDM service changed, for the evaluations that belong to other service groups
/// ([`Federation::reevaluate_after_ddm_change`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DdmChange {
    /// The update region set in effect for instance attributes changed: their owner associated or
    /// unassociated regions (9.6, 9.7) or committed a region it uses for them (9.3), or the attributes
    /// changed owner.
    UpdateRegions {
        /// The object instance.
        instance: ObjectInstanceHandle,
        /// The instance attributes.
        attributes: BTreeSet<AttributeHandle>,
    },
    /// The subscription region sets of a federate for class attributes at an object class changed: it
    /// subscribed or unsubscribed with regions (9.8, 9.9), changed the nature of a region, or committed
    /// a region it uses there (9.3).
    AttributeSubscription {
        /// The subscribing federate.
        federate: FederateHandle,
        /// The object class of the subscription.
        class: ObjectClassHandle,
        /// The class attributes.
        attributes: BTreeSet<AttributeHandle>,
    },
    /// The subscription region set of a federate for an interaction class changed (9.10, 9.11, 9.3).
    InteractionSubscription {
        /// The subscribing federate.
        federate: FederateHandle,
        /// The interaction class of the subscription.
        class: InteractionClassHandle,
    },
}

impl Federation {
    // -----------------------------------------------------------------------------------------------
    // reading the FDD and the configuration

    /// The available dimensions of an object class (clause 3, 10.21).
    pub(crate) fn available_object_dimensions(&self, class: ObjectClassHandle) -> &BTreeSet<DimensionId> {
        self.fdd.object_class_dimensions(class.into()).unwrap_or(&NO_DIMENSIONS)
    }

    /// The available dimensions of an interaction class (clause 3, 10.22).
    pub(crate) fn available_interaction_dimensions(
        &self,
        class: InteractionClassHandle,
    ) -> &BTreeSet<DimensionId> {
        self.fdd.interaction_class_dimensions(class.into()).unwrap_or(&NO_DIMENSIONS)
    }

    /// Chooses the implementation-specific criterion that the Allow Relaxed DDM switch permits (9.1.8).
    /// It only takes effect in a federation execution whose FDD enables the switch; without a call the
    /// comparison of ranges is strict in every federation execution.
    #[cfg_attr(not(test), allow(dead_code))] // for the RTI configuration
    pub(crate) fn set_ddm_relaxation(&mut self, relaxation: Relaxation) {
        self.ddm.regions.set_relaxation(relaxation);
    }

    // -----------------------------------------------------------------------------------------------
    // routing predicates

    /// The update region set of an instance attribute (9.1.3.2 a): the regions its owner associated
    /// with it, or the default region, with the available dimensions of the known class of the object
    /// instance at the owner (clause 3, available dimensions of an instance attribute). The RTI uses
    /// a point for the standard attributes of an HLAfederate MOM object (11.4.1 h).
    pub(crate) fn update_region_set(
        &self,
        object: &ObjectInstance,
        attribute: AttributeHandle,
    ) -> UsedRegions<'_> {
        let owner = match object.attributes.get(&attribute).map(|state| state.ownership.owner()) {
            Some(Owner::Federate(owner)) => Some(owner),
            Some(Owner::Rti) if Some(attribute) != self.privilege_to_delete() => {
                let available = self.available_object_dimensions(object.class());
                return self.mom_federate_point(object.handle()).map_or_else(
                    || UsedRegions::default_region(available),
                    |point| UsedRegions::point(point, available),
                );
            }
            _ => None,
        };
        let regions = owner.and_then(|owner| self.ddm.update_regions(object.handle(), owner, attribute));
        let class =
            owner.and_then(|owner| self.known_class(owner, object.handle())).unwrap_or(object.class());
        UsedRegions::new(regions, self.available_object_dimensions(class))
    }

    /// Does the subscription of `subscriber` to the class attribute at `class` (its known class or
    /// candidate discovery class of the object instance) cover the instance attribute (6.1.1, 6.1.2,
    /// 6.10)?
    ///
    /// * Subscribed without regions (5.8): yes, without any overlap test.
    /// * Subscribed with regions (9.8): when the update region set of the instance attribute overlaps
    ///   the subscription region set, on committed range bounds (9.1.4).
    /// * Not subscribed at this class: no.
    pub(crate) fn ddm_update_reaches(
        &self,
        object: &ObjectInstance,
        attribute: AttributeHandle,
        subscriber: &Federate,
        class: ObjectClassHandle,
    ) -> bool {
        self.attribute_subscription_covers(attribute, subscriber, class, |subscribed| {
            self.ddm.regions.overlaps(self.update_region_set(object, attribute), subscribed)
        })
    }

    /// [`Federation::ddm_update_reaches`] for an update that waited in a queue (8.1.8): the same
    /// decision with the subscriptions of now and the range bounds committed now on the subscription
    /// side, against the copy of the update region set taken when the update was sent (9.1.5 s 2).
    pub(crate) fn ddm_sent_update_reaches(
        &self,
        sent: &SentRegions,
        attribute: AttributeHandle,
        subscriber: &Federate,
        class: ObjectClassHandle,
    ) -> bool {
        self.attribute_subscription_covers(attribute, subscriber, class, |subscribed| {
            self.ddm.regions.sent_regions_overlap(sent, subscribed)
        })
    }

    /// The subscription side of [`Federation::ddm_update_reaches`] and
    /// [`Federation::ddm_sent_update_reaches`]: `overlaps` is asked, with the subscription region set,
    /// only for a federate that is subscribed with regions and not without.
    fn attribute_subscription_covers(
        &self,
        attribute: AttributeHandle,
        subscriber: &Federate,
        class: ObjectClassHandle,
        overlaps: impl FnOnce(UsedRegions<'_>) -> bool,
    ) -> bool {
        if subscriber.declarations.attribute_subscription(class, attribute).is_some() {
            return true;
        }
        let Some(subscription) = self.ddm.attribute_subscription(subscriber.handle(), class, attribute)
        else {
            return false;
        };
        overlaps(UsedRegions::set(subscription.regions.regions(), self.available_object_dimensions(class)))
    }

    /// Does the subscription of `subscriber` to `received_class` (its candidate received class) cover
    /// an interaction of class `sent_class` (6.1.7, 6.13)? `sent_regions` is `None` for Send
    /// Interaction, which uses the default region, and the region set of Send Interaction With Regions
    /// (9.12) otherwise.
    ///
    /// * Subscribed without regions (5.10): yes, without any overlap test.
    /// * Subscribed with regions (9.10): when the region set used for sending overlaps the subscription
    ///   region set, on committed range bounds (9.1.4).
    /// * Not subscribed at this class: no.
    pub(crate) fn ddm_interaction_reaches(
        &self,
        sent_class: InteractionClassHandle,
        sent_regions: Option<&BTreeSet<RegionHandle>>,
        subscriber: &Federate,
        received_class: InteractionClassHandle,
    ) -> bool {
        self.interaction_subscription_covers(subscriber, received_class, |subscribed| {
            let sent = UsedRegions::new(sent_regions, self.available_interaction_dimensions(sent_class));
            self.ddm.regions.overlaps(sent, subscribed)
        })
    }

    /// [`Federation::ddm_interaction_reaches`] for an interaction that waited in a queue (8.1.8): the
    /// same decision with the subscriptions of now and the range bounds committed now on the
    /// subscription side, against the copy of the regions the interaction was sent with (9.1.3.3 a).
    pub(crate) fn ddm_sent_interaction_reaches(
        &self,
        sent: &SentRegions,
        subscriber: &Federate,
        received_class: InteractionClassHandle,
    ) -> bool {
        self.interaction_subscription_covers(subscriber, received_class, |subscribed| {
            self.ddm.regions.sent_regions_overlap(sent, subscribed)
        })
    }

    /// The subscription side of [`Federation::ddm_interaction_reaches`] and
    /// [`Federation::ddm_sent_interaction_reaches`]: `overlaps` is asked, with the subscription region
    /// set, only for a federate that is subscribed with regions and not without.
    fn interaction_subscription_covers(
        &self,
        subscriber: &Federate,
        received_class: InteractionClassHandle,
        overlaps: impl FnOnce(UsedRegions<'_>) -> bool,
    ) -> bool {
        if subscriber.declarations.is_interaction_subscribed(received_class) {
            return true;
        }
        let Some(subscription) = self.ddm.interaction_subscription(subscriber.handle(), received_class)
        else {
            return false;
        };
        let dimensions = self.available_interaction_dimensions(received_class);
        overlaps(UsedRegions::set(subscription.regions(), dimensions))
    }

    // -----------------------------------------------------------------------------------------------
    // passels and sent regions (6.1.12, 9.1.7)

    /// The region part of the key of a passel (6.1.12): the regions `sender` uses for update of the
    /// instance attribute, `None` for the default region. Attributes with different region sets are
    /// never reflected together.
    pub(crate) fn ddm_passel_regions(
        &self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> PasselRegions {
        self.ddm.update_regions(instance, sender, attribute).cloned()
    }

    /// The Set of Sent Region Designators of a Reflect Attribute Values † callback for `receiver`
    /// (6.11, 9.1.7, 12.10): copies of the realizations of the update regions of the passel, taken now.
    ///
    /// * `None` (the argument is absent): the Convey Region Designator Sets switch of the receiver is
    ///   disabled, or the instance attributes have no available dimensions.
    /// * Present and empty: the default region was used for update.
    pub(crate) fn ddm_sent_regions_of_update(
        &self,
        receiver: FederateHandle,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        regions: Option<&BTreeSet<RegionHandle>>,
    ) -> Option<proto::ConveyedRegionSet> {
        if !self.federate(receiver)?.switches.convey_region_designator_sets {
            return None;
        }
        let class =
            self.known_class(sender, instance).or_else(|| Some(self.objects.get(instance)?.class()))?;
        self.ddm
            .regions
            .conveyed_region_set(UsedRegions::new(regions, self.available_object_dimensions(class)))
    }

    /// The Set of Sent Region Designators of a Receive Interaction † callback for `receiver` (6.13,
    /// 9.1.7, 12.10): copies of the realizations of the regions the interaction was sent with, taken
    /// now. Absent and empty as for [`Federation::ddm_sent_regions_of_update`]; the available
    /// dimensions are those of the sent class.
    pub(crate) fn ddm_sent_regions_of_interaction(
        &self,
        receiver: FederateHandle,
        sent_class: InteractionClassHandle,
        regions: Option<&BTreeSet<RegionHandle>>,
    ) -> Option<proto::ConveyedRegionSet> {
        if !self.federate(receiver)?.switches.convey_region_designator_sets {
            return None;
        }
        let sent = UsedRegions::new(regions, self.available_interaction_dimensions(sent_class));
        self.ddm.regions.conveyed_region_set(sent)
    }

    // -----------------------------------------------------------------------------------------------
    // the DDM services. The handlers have validated the arguments in the precedence order of the
    // clause; these methods perform the service.

    /// Commit Region Modifications (9.3): commits the pending range bounds of the regions, all or
    /// none, and evaluates what the modified region realizations change: object instances of which the
    /// federate owns an attribute that uses a modified region may be discovered, and the federate may
    /// discover object instances through its modified subscriptions.
    pub(crate) fn commit_region_modifications(
        &mut self,
        federate: FederateHandle,
        regions: &BTreeSet<RegionHandle>,
    ) -> RtiResult<()> {
        let report = self.ddm.regions.commit_region_modifications(federate, regions)?;
        self.ddm_after_commit(federate, &report);
        Ok(())
    }

    /// Delete Region (9.4). The region is in use while it is used for subscription, or for update of an
    /// instance attribute that its creator owns (9.1.3.2 a): an association with an attribute the
    /// federate does not own waits for ownership, has no effect, and does not keep the region. The
    /// standard does not say what becomes of such an association when its region is deleted: it goes with
    /// the region, so that acquiring the attribute later brings the other regions of the association
    /// into effect, or the default region when there are none.
    pub(crate) fn delete_region(&mut self, federate: FederateHandle, region: RegionHandle) -> RtiResult<()> {
        let objects = &self.objects;
        let owned = |object: ObjectInstanceHandle, attribute: AttributeHandle| {
            objects
                .get(object)
                .and_then(|instance| instance.attributes.get(&attribute))
                .is_some_and(|state| state.ownership.is_owned_by(federate))
        };
        let released = self.ddm.regions.delete_region_unless(federate, region, |usage| match usage {
            RegionUsage::Update { object, attribute } => owned(object, attribute),
            RegionUsage::AttributeSubscription { .. } | RegionUsage::InteractionSubscription { .. } => true,
        })?;
        let deleted = BTreeSet::from([region]);
        for usage in released {
            if let RegionUsage::Update { object, attribute } = usage {
                // Not owned: no update region set in effect changes, nothing to evaluate.
                self.ddm.unassociate(federate, object, attribute, Some(&deleted));
            }
        }
        Ok(())
    }

    fn ddm_after_commit(&mut self, federate: FederateHandle, report: &CommitReport) {
        let mut updates: BTreeMap<ObjectInstanceHandle, BTreeSet<AttributeHandle>> = BTreeMap::new();
        let mut subscriptions: BTreeMap<ObjectClassHandle, BTreeSet<AttributeHandle>> = BTreeMap::new();
        let mut interactions = BTreeSet::new();
        for usage in &report.affected {
            match *usage {
                // An association that waits for ownership has no effect yet.
                RegionUsage::Update { object, attribute } => {
                    if self.owns(federate, object, attribute) {
                        updates.entry(object).or_default().insert(attribute);
                    }
                }
                RegionUsage::AttributeSubscription { class, attribute } => {
                    subscriptions.entry(class).or_default().insert(attribute);
                }
                RegionUsage::InteractionSubscription { class } => {
                    interactions.insert(class);
                }
            }
        }
        for (instance, attributes) in updates {
            self.evaluate_discovery(DiscoveryScope::Instance(instance));
            self.reevaluate_after_ddm_change(&DdmChange::UpdateRegions { instance, attributes });
        }
        if !subscriptions.is_empty() {
            self.evaluate_discovery(DiscoveryScope::Federate(federate));
        }
        for (class, attributes) in subscriptions {
            self.reevaluate_after_ddm_change(&DdmChange::AttributeSubscription {
                federate,
                class,
                attributes,
            });
        }
        for class in interactions {
            self.reevaluate_after_ddm_change(&DdmChange::InteractionSubscription { federate, class });
        }
    }

    /// The associations of Register Object Instance With Regions (9.5), made by the registration itself
    /// before anybody can discover the new object instance.
    pub(crate) fn ddm_associate_at_registration(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        regions: &AttributeRegions,
    ) {
        for (attribute, regions) in regions {
            self.ddm.associate(federate, instance, *attribute, regions);
        }
    }

    /// Associate Regions For Updates (9.6): adds the regions to the associations of the federate with
    /// the instance attributes. Regions that are associated already change nothing. For the attributes
    /// the federate owns the associations take effect at once, and the other federates may discover the
    /// object instance; the others wait until the federate owns the attribute (9.1.3.2 a).
    pub(crate) fn associate_regions_for_updates(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        regions: &AttributeRegions,
    ) {
        let mut changed = BTreeSet::new();
        for (attribute, regions) in regions {
            if self.ddm.associate(federate, instance, *attribute, regions) {
                changed.insert(*attribute);
            }
        }
        self.ddm_update_regions_changed(federate, instance, changed);
    }

    /// Unassociate Regions For Updates (9.7): removes the regions from the associations of the
    /// federate with the instance attributes; regions that are not associated are ignored. An instance
    /// attribute without associated region uses the default region again.
    pub(crate) fn unassociate_regions_for_updates(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        regions: &AttributeRegions,
    ) {
        let mut changed = BTreeSet::new();
        for (attribute, regions) in regions {
            if self.ddm.unassociate(federate, instance, *attribute, Some(regions)) {
                changed.insert(*attribute);
            }
        }
        self.ddm_update_regions_changed(federate, instance, changed);
    }

    /// `federate` changed its associations with these instance attributes: evaluates what follows for
    /// the ones it owns, whose associations are in effect.
    fn ddm_update_regions_changed(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        mut attributes: BTreeSet<AttributeHandle>,
    ) {
        attributes.retain(|attribute| self.owns(federate, instance, *attribute));
        if attributes.is_empty() {
            return;
        }
        self.evaluate_discovery(DiscoveryScope::Instance(instance));
        self.reevaluate_after_ddm_change(&DdmChange::UpdateRegions { instance, attributes });
    }

    /// Subscribe Object Class Attributes With Regions (9.8): adds the regions to the subscription of
    /// every attribute, each region with the nature (active or passive) of this invocation, which also
    /// replaces the nature of a region that was subscribed before; the attributes take the update rate
    /// of this invocation. The subscriptions without regions (5.8) are not touched. Object instances
    /// that the subscription makes discoverable are discovered at once.
    pub(crate) fn subscribe_object_class_attributes_with_regions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        regions: &AttributeRegions,
        active: bool,
        update_rate: Option<&str>,
    ) {
        let mut changed = BTreeSet::new();
        for (attribute, regions) in regions {
            if self.ddm.subscribe_attribute(federate, class, *attribute, regions, active, update_rate) {
                changed.insert(*attribute);
            }
        }
        self.ddm_attribute_subscription_changed(federate, class, changed);
    }

    /// Unsubscribe Object Class Attributes With Regions (9.9): removes the regions from the
    /// subscription of every attribute; regions that are not subscribed are ignored. The subscriptions
    /// without regions are not touched, and the object instances the federate knows stay known to it.
    pub(crate) fn unsubscribe_object_class_attributes_with_regions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        regions: &AttributeRegions,
    ) {
        let mut changed = BTreeSet::new();
        for (attribute, regions) in regions {
            if self.ddm.unsubscribe_attribute(federate, class, *attribute, regions) {
                changed.insert(*attribute);
            }
        }
        self.ddm_attribute_subscription_changed(federate, class, changed);
    }

    /// The subscription region sets of `federate` at `class` changed. Discovery is evaluated also when
    /// regions were removed: the candidate discovery class of an object instance may now be a
    /// superclass, at which the federate subscribes differently (6.1.1).
    fn ddm_attribute_subscription_changed(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        attributes: BTreeSet<AttributeHandle>,
    ) {
        if attributes.is_empty() {
            return;
        }
        self.evaluate_discovery(DiscoveryScope::Federate(federate));
        self.reevaluate_after_ddm_change(&DdmChange::AttributeSubscription { federate, class, attributes });
    }

    /// Subscribe Interaction Class With Regions (9.10): adds the regions to the subscription of the
    /// interaction class, each with the nature of this invocation. The subscription without regions
    /// (5.10) is not touched.
    pub(crate) fn subscribe_interaction_class_with_regions(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        regions: &BTreeSet<RegionHandle>,
        active: bool,
    ) {
        if self.ddm.subscribe_interaction(federate, class, regions, active) {
            self.reevaluate_after_ddm_change(&DdmChange::InteractionSubscription { federate, class });
        }
    }

    /// Unsubscribe Interaction Class With Regions (9.11): removes the regions from the subscription of
    /// the interaction class; regions that are not subscribed are ignored.
    pub(crate) fn unsubscribe_interaction_class_with_regions(
        &mut self,
        federate: FederateHandle,
        class: InteractionClassHandle,
        regions: &BTreeSet<RegionHandle>,
    ) {
        if self.ddm.unsubscribe_interaction(federate, class, regions) {
            self.reevaluate_after_ddm_change(&DdmChange::InteractionSubscription { federate, class });
        }
    }

    /// Request Attribute Value Update With Regions (9.13): asks the owners for the values of the
    /// attributes of every object instance registered at `class` or at a subclass of it whose update
    /// region set overlaps the region set of the request for that attribute. The owners are asked by
    /// [`Federation::solicit_updates`], like for Request Attribute Value Update (6.21): the requesting
    /// federate is not asked for what it owns itself, unowned attributes are not asked for, and each
    /// owner gets one Provide Attribute Value Update † (6.22) per object instance, in the order of the
    /// object instance handles.
    pub(crate) fn request_attribute_value_update_with_regions(
        &mut self,
        requester: FederateHandle,
        class: ObjectClassHandle,
        regions: &AttributeRegions,
        tag: &Bytes,
    ) {
        let available = self.available_object_dimensions(class);
        let mut wanted = InstanceAttributes::new();
        for object in self.objects.iter() {
            if !self.fdd.is_object_class_or_subclass(object.class().into(), class.into()) {
                continue;
            }
            for (attribute, requested) in regions {
                // The RTI answers for its MOM attributes through the same solicitation path.
                let owned = object.attributes.get(attribute).map(|state| state.ownership.owner());
                if !matches!(owned, Some(Owner::Federate(_) | Owner::Rti)) {
                    continue;
                }
                let update = self.update_region_set(object, *attribute);
                if self.ddm.regions.overlaps(update, UsedRegions::set(requested, available)) {
                    wanted.entry(object.handle()).or_default().insert(*attribute);
                }
            }
        }
        self.solicit_updates(Some(requester), &wanted, tag);
    }

    // -----------------------------------------------------------------------------------------------
    // lifecycle hooks, called by the other parts of the federation state

    /// Removes the former owner's update association before the caller reevaluates discovery for
    /// the whole batch of changed attributes (9.1.3.2 a).
    pub(crate) fn ddm_drop_owner_association(
        &mut self,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
        previous: FederateHandle,
    ) {
        self.ddm.unassociate(previous, instance, attribute, None);
    }

    /// Ownership hook for a single attribute (used by time-managed removal and its tests).
    /// `previous` is the federate that owned the attribute before, if a federate did.
    ///
    /// The update region associations of the previous owner with the attribute are lost for good
    /// (9.1.3.2 a). The associations the new owner made earlier are in effect from now on; when the
    /// attribute has an owner, discovery is evaluated for the object instance, because its update region
    /// set is another one now. A resigning federate needs no call:
    /// [`Federation::ddm_federate_resigned`] drops all it had.
    pub(crate) fn ddm_owner_changed(
        &mut self,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
        previous: Option<FederateHandle>,
    ) {
        let Some(object) = self.objects.get(instance) else { return };
        let owner = object.attributes.get(&attribute).map_or(Owner::Unowned, |state| state.ownership.owner());
        if let Some(previous) = previous
            && owner != Owner::Federate(previous)
        {
            self.ddm_drop_owner_association(instance, attribute, previous);
        }
        if owner != Owner::Unowned {
            self.evaluate_discovery(DiscoveryScope::Instance(instance));
        }
        let attributes = BTreeSet::from([attribute]);
        self.reevaluate_after_ddm_change(&DdmChange::UpdateRegions { instance, attributes });
    }

    /// Object management hook: the object instance left the federation execution (6.16, 6.1.6). The
    /// regions that were associated with its instance attributes are not in use for them any more.
    pub(crate) fn ddm_object_deleted(&mut self, instance: ObjectInstanceHandle) {
        self.ddm.forget_object(instance);
    }

    /// Resign hook (4.12, 4.1.6): the federate leaves the federation execution. Its subscriptions with
    /// regions, its update region associations and all regions it created are dropped; the standard
    /// does not say what becomes of the regions, and nobody else could ever name them.
    pub(crate) fn ddm_federate_resigned(&mut self, federate: FederateHandle) {
        self.ddm.forget_federate(federate);
    }

    /// Re-evaluates what a change of regions can alter besides discovery and the advisories about
    /// object instances. It is called after the DDM state has changed and after discovery was
    /// evaluated.
    ///
    /// Done by the evaluation of discovery that precedes every call, which ends with
    /// [`Federation::reevaluate_object_advisories`] for the same scope (`scope.rs`, where the
    /// subscriptions with regions and their overlap are read): attribute scope (6.19, 6.20), Turn
    /// Updates On / Off For Object Instance † (6.23, 6.24) with the active regions only, and auto
    /// provide (6.1.9). That is once per object instance for [`DdmChange::UpdateRegions`] and once for
    /// the federate for [`DdmChange::AttributeSubscription`], however many classes one commit touches;
    /// a call from here would evaluate the same scope a second time. The one change without a
    /// preceding discovery is an instance attribute that lost its owner
    /// ([`Federation::ddm_owner_changed`]): the operation that released it evaluates the object
    /// instance, once for all attributes.
    ///
    /// Done here, after the above, for the changes on the subscription side:
    ///
    /// * Start / Stop Registration For Object Class † (5.14, 5.15) at the publishers of the class and
    ///   of its subclasses, after [`DdmChange::AttributeSubscription`];
    /// * Turn Interactions On / Off † (5.16, 5.17) at the publishers of the class and of its
    ///   subclasses, after [`DdmChange::InteractionSubscription`].
    ///
    /// Both follow the active subscriptions with regions, not the range bounds (see the module
    /// documentation): the evaluation after a commit finds no change. [`DdmChange::UpdateRegions`]
    /// needs none, because no subscription changed. The subscriptions of a federate that resigns or is
    /// lost are evaluated by [`resign`](super::resign::resign) for all classes and all object instances,
    /// after [`Federation::ddm_federate_resigned`]. Delete Region (9.4) only takes regions no subscription
    /// and no association in effect uses.
    pub(crate) fn reevaluate_after_ddm_change(&mut self, change: &DdmChange) {
        match change {
            DdmChange::AttributeSubscription { class, .. } => {
                self.evaluate_registration_advisories(AdvisoryScope::Classes(&[*class]));
            }
            DdmChange::InteractionSubscription { class, .. } => {
                self.evaluate_interaction_advisories(AdvisoryScope::Classes(&[*class]));
            }
            DdmChange::UpdateRegions { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};
    use crate::handles::DimensionHandle;

    fn dimension(federation: &Federation, name: &str) -> DimensionHandle {
        federation.fdd().dimension_by_name(name).expect("dimension").into()
    }

    /// A region specification of `federate` with the given ranges.
    fn region(
        federation: &mut Federation,
        federate: FederateHandle,
        ranges: &[(&str, u32, u32)],
    ) -> RegionHandle {
        let ranges: Vec<(DimensionHandle, u32, u32)> =
            ranges.iter().map(|(name, lower, upper)| (dimension(federation, name), *lower, *upper)).collect();
        let dimensions = ranges.iter().map(|(dimension, _, _)| *dimension).collect();
        let store = &mut federation.ddm.regions;
        let region = store.create_region(federate, &dimensions).expect("create");
        for (dimension, lower, upper) in ranges {
            store.set_range_bounds(federate, region, dimension, lower, upper).expect("bounds");
        }
        federation.commit_region_modifications(federate, &BTreeSet::from([region])).expect("commit");
        region
    }

    fn one(attributes: &BTreeSet<AttributeHandle>, regions: &[RegionHandle]) -> AttributeRegions {
        attributes.iter().map(|attribute| (*attribute, regions.iter().copied().collect())).collect()
    }

    #[test]
    fn subscription_regions_keep_the_nature_per_region() {
        let (r1, r2) = (RegionHandle(1), RegionHandle(2));
        let mut regions = SubscriptionRegions::default();
        assert!(regions.is_empty());
        assert!(regions.insert(r1, true));
        assert!(!regions.insert(r1, true), "nothing changes");
        assert!(regions.insert(r2, false));
        assert_eq!(regions.regions(), &BTreeSet::from([r1, r2]));
        assert_eq!(regions.active().collect::<Vec<_>>(), [r1]);
        assert!(regions.is_active(r1) && !regions.is_active(r2) && !regions.is_active(RegionHandle(3)));
        assert!(regions.has_active());
        // A later invocation replaces the nature of a region.
        assert!(regions.insert(r1, false));
        assert!(!regions.has_active(), "two passive regions");
        assert!(regions.insert(r2, true));
        assert!(regions.has_active());
        assert_eq!(regions.active().collect::<Vec<_>>(), [r2]);
        assert!(regions.remove(r1) && !regions.remove(r1));
        assert!(regions.remove(r2));
        assert_eq!(regions, SubscriptionRegions::default());
        assert!(!regions.has_active());
    }

    #[test]
    fn active_subscriptions_with_regions_drive_the_declaration_advisories() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        let served = f.fdd().interaction_class_by_name("CustomerTransactions.FoodServed").unwrap().into();
        let transactions = f.fdd().interaction_class_by_name("CustomerTransactions").unwrap().into();
        f.publish_object_class_attributes(a, soda, &cups).unwrap();
        f.publish_interaction_class(a, served).unwrap();
        let advised = |f: &Federation| {
            let declarations = &f.federate(a).unwrap().declarations;
            (declarations.is_registration_advised(soda), declarations.are_interactions_turned_on(served))
        };
        let (r1, r2) = (region(&mut f, b, &[("SodaFlavor", 0, 1)]), region(&mut f, b, &[]));

        // Passive regions advise nothing; one active region does.
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[r1]), false, None);
        f.subscribe_interaction_class_with_regions(b, transactions, &BTreeSet::from([r2]), false);
        assert!(!f.ddm.actively_subscribes_attribute(b, soda, cup));
        assert!(!f.ddm.actively_subscribes_interaction(b, transactions));
        assert_eq!(advised(&f), (false, false));
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[r2]), true, None);
        f.subscribe_interaction_class_with_regions(b, transactions, &BTreeSet::from([r1, r2]), true);
        assert!(f.ddm.actively_subscribes_attribute(b, soda, cup));
        assert!(!f.ddm.actively_subscribes_attribute(a, soda, cup), "another federate");
        assert!(f.ddm.actively_subscribes_interaction(b, transactions));
        assert!(!f.ddm.actively_subscribes_interaction(b, served), "exactly this class");
        assert_eq!(advised(&f), (true, true), "the interaction class through its superclass");

        // A commit changes range bounds, which are no part of the conditions.
        let flavor = dimension(&f, "SodaFlavor");
        f.ddm.regions.set_range_bounds(b, r1, flavor, 2, 3).unwrap();
        f.commit_region_modifications(b, &BTreeSet::from([r1, r2])).unwrap();
        assert_eq!(advised(&f), (true, true));
        // The conditions survive a snapshot, so that nothing is told twice.
        f.discard_staged_deliveries();
        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let mut restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        restored.evaluate_declaration_advisories();
        assert!(restored.take_staged_deliveries().is_empty());

        // The last active region leaves.
        f.unsubscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[r2]));
        f.subscribe_interaction_class_with_regions(b, transactions, &BTreeSet::from([r1, r2]), false);
        assert_eq!(advised(&f), (false, false));
        // An update region is no subscription.
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        let of_a = region(&mut f, a, &[("SodaFlavor", 0, 1)]);
        f.associate_regions_for_updates(a, instance, &one(&cups, &[of_a]));
        assert_eq!(advised(&f), (false, false));
    }

    #[test]
    fn associations_register_their_usages() {
        let (mut f, [a, b, _]) = restaurant();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        let (r1, r2) =
            (region(&mut f, a, &[("SodaFlavor", 0, 1)]), region(&mut f, a, &[("SodaFlavor", 1, 2)]));
        let template = f.ddm.regions.create_region(a, &BTreeSet::new()).unwrap();

        f.associate_regions_for_updates(a, instance, &one(&cups, &[r1, r2, template]));
        assert_eq!(f.ddm.update_regions(instance, a, cup), Some(&BTreeSet::from([r1, r2])), "no template");
        assert_eq!(f.ddm.update_regions(instance, b, cup), None);
        assert!(
            f.ddm.regions.is_in_use(r1) && f.ddm.regions.is_in_use(r2) && !f.ddm.regions.is_in_use(template)
        );

        // Regions that are not associated are ignored; the last one gives the default region back.
        f.unassociate_regions_for_updates(a, instance, &one(&cups, &[r1, RegionHandle(99)]));
        assert_eq!(f.ddm.update_regions(instance, a, cup), Some(&BTreeSet::from([r2])));
        assert!(!f.ddm.regions.is_in_use(r1));
        f.unassociate_regions_for_updates(a, instance, &one(&cups, &[r2]));
        assert_eq!(f.ddm.update_regions(instance, a, cup), None);
        assert!(f.ddm.updates.is_empty(), "no empty entries are kept");
        assert!(!f.ddm.regions.is_in_use(r2));
    }

    #[test]
    fn subscriptions_register_their_usages_and_leave_no_empty_entries() {
        let (mut f, [a, b, _]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let both = attributes(&f, soda, &["NumberCups", "Flavor"]);
        let cup = *attributes(&f, soda, &["NumberCups"]).first().unwrap();
        let (r1, r2) = (region(&mut f, b, &[("SodaFlavor", 0, 1)]), region(&mut f, b, &[]));
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&both, &[r1]), true, Some("Low"));
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&both, &[r2]), false, None);
        let subscription = f.ddm.attribute_subscription(b, soda, cup).expect("subscribed");
        assert_eq!(subscription.regions.regions(), &BTreeSet::from([r1, r2]));
        assert_eq!(subscription.regions.active().collect::<Vec<_>>(), [r1]);
        assert_eq!(subscription.update_rate, None, "the rate of the last invocation");
        assert!(f.ddm.is_class_subscribed(b, soda) && !f.ddm.is_class_subscribed(a, soda));
        assert!(!f.ddm.is_class_subscribed(b, class(&f, "Food.Drink")), "exactly this class");
        assert_eq!(f.ddm.subscribed_attributes(b, soda).unwrap().len(), 2);
        assert_eq!(f.ddm.regions.usages(r1).count(), 2);
        // The subscriptions without regions are another matter (9.1.5).
        assert!(!f.federate(b).unwrap().declarations.is_class_subscribed(soda));

        let interaction =
            f.fdd().interaction_class_by_name("CustomerTransactions.FoodServed").unwrap().into();
        f.subscribe_interaction_class_with_regions(b, interaction, &BTreeSet::from([r2]), false);
        assert!(f.ddm.is_interaction_subscribed(b, interaction));
        assert!(!f.ddm.interaction_subscription(b, interaction).unwrap().is_active(r2));
        f.subscribe_interaction_class_with_regions(b, interaction, &BTreeSet::from([r2]), true);
        assert!(f.ddm.interaction_subscription(b, interaction).unwrap().is_active(r2));

        f.unsubscribe_object_class_attributes_with_regions(b, soda, &one(&both, &[r1, r2]));
        f.unsubscribe_interaction_class_with_regions(b, interaction, &BTreeSet::from([r1, r2]));
        assert!(f.ddm.subscriptions.is_empty());
        assert!(!f.ddm.regions.is_in_use(r1) && !f.ddm.regions.is_in_use(r2));
    }

    #[test]
    fn owner_change_drops_the_associations_of_the_previous_owner_only() {
        let (mut f, [a, b, _]) = restaurant();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        let of_a = region(&mut f, a, &[("SodaFlavor", 0, 1)]);
        let of_b = region(&mut f, b, &[("SodaFlavor", 1, 2)]);
        f.associate_regions_for_updates(a, instance, &one(&cups, &[of_a]));
        // b does not own the attribute: its association waits (9.1.3.2 a).
        f.federate_mut(b).unwrap().known.insert(instance, soda);
        f.associate_regions_for_updates(b, instance, &one(&cups, &[of_b]));
        let object = f.objects.get(instance).unwrap();
        assert_eq!(f.update_region_set(object, cup).regions(), Some(&BTreeSet::from([of_a])));

        // a loses the attribute (the kernel calls the hook from `release_ownership`).
        assert_eq!(f.release_ownership(a, instance, &cups), cups);
        assert_eq!(f.ddm.update_regions(instance, a, cup), None);
        assert!(!f.ddm.regions.is_in_use(of_a));
        assert_eq!(f.ddm.update_regions(instance, b, cup), Some(&BTreeSet::from([of_b])), "still waiting");
        let object = f.objects.get(instance).unwrap();
        assert_eq!(f.update_region_set(object, cup).regions(), None, "unowned: the default region");

        // b acquires it: its association is in effect.
        f.objects
            .get_mut(instance)
            .unwrap()
            .attributes
            .get_mut(&cup)
            .unwrap()
            .ownership
            .set_owner(Owner::Federate(b));
        f.ddm_owner_changed(instance, cup, None);
        let object = f.objects.get(instance).unwrap();
        assert_eq!(f.update_region_set(object, cup).regions(), Some(&BTreeSet::from([of_b])));
        // A call without change of owner keeps the association.
        f.ddm_owner_changed(instance, cup, Some(b));
        assert_eq!(f.ddm.update_regions(instance, b, cup), Some(&BTreeSet::from([of_b])));
        f.ddm_owner_changed(ObjectInstanceHandle(99), cup, Some(b));
    }

    #[test]
    fn deleted_objects_and_resigned_federates_leave_nothing_behind() {
        let (mut f, [a, b, c]) = restaurant();
        let first = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let second = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let of_a = region(&mut f, a, &[("SodaFlavor", 0, 1)]);
        let of_b = region(&mut f, b, &[("SodaFlavor", 0, 4)]);
        f.associate_regions_for_updates(a, first, &one(&cups, &[of_a]));
        f.associate_regions_for_updates(a, second, &one(&cups, &[of_a]));
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[of_b]), true, None);
        assert_eq!(f.known_class(b, first), Some(soda), "discovered through the regions");
        assert_eq!(f.ddm.regions.usages(of_a).count(), 2);

        f.delete_object_instance(first, Some(a), &Bytes::new(), None);
        assert_eq!(f.ddm.regions.usages(of_a).count(), 1, "only the second instance uses it");
        assert!(!f.ddm.updates.contains_key(&first));

        crate::federation::resign::resign(&mut f, b, microrti_fom::ResignAction::NoAction);
        assert!(f.ddm.subscriptions.is_empty());
        assert!(!f.ddm.regions.contains(of_b) && f.ddm.regions.contains(of_a));

        crate::federation::resign::resign(&mut f, a, microrti_fom::ResignAction::DeleteObjects);
        assert!(f.ddm.updates.is_empty() && f.ddm.regions.is_empty());
        assert!(f.federate(c).is_some());
    }

    #[test]
    fn relaxation_needs_the_switch_of_the_federation_execution() {
        let run = |allow: bool, relaxation: Option<Relaxation>| {
            let (mut f, [a, b, _]) = restaurant();
            f.switches.allow_relaxed_ddm = allow;
            f.ddm = Ddm::new(&f.fdd, f.switches.allow_relaxed_ddm);
            if let Some(relaxation) = relaxation {
                f.set_ddm_relaxation(relaxation);
            }
            let soda = class(&f, "Food.Drink.Soda");
            let cups = attributes(&f, soda, &["NumberCups"]);
            // b discovers the instance while a uses the default region; then a narrows its updates to
            // a range that touches the one b subscribes.
            let subscribed = region(&mut f, b, &[("SodaFlavor", 2, 3)]);
            f.subscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[subscribed]), true, None);
            let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
            assert_eq!(f.known_class(b, instance), Some(soda));
            let used = region(&mut f, a, &[("SodaFlavor", 3, 4)]);
            f.associate_regions_for_updates(a, instance, &one(&cups, &[used]));
            f.route_update(Some(a), instance, &cups).len()
        };
        let grid = Some(Relaxation::Grid { cell: 2 });
        assert_eq!(run(false, None), 0, "touching ranges do not overlap");
        assert_eq!(run(false, grid), 0, "the switch is disabled");
        assert_eq!(run(true, None), 0, "strict unless a criterion is configured (E.9.1.8)");
        assert_eq!(run(true, grid), 1, "[2, 3) and [3, 4) share a cell of the grid");
    }

    #[test]
    fn the_ddm_state_survives_a_postcard_snapshot() {
        let (mut f, [a, b, _]) = restaurant();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let soda = class(&f, "Food.Drink.Soda");
        let cups = attributes(&f, soda, &["NumberCups"]);
        let of_a = region(&mut f, a, &[("SodaFlavor", 0, 1)]);
        let of_b = region(&mut f, b, &[("BarQuantity", 0, 5)]);
        f.associate_regions_for_updates(a, instance, &one(&cups, &[of_a]));
        f.subscribe_object_class_attributes_with_regions(b, soda, &one(&cups, &[of_b]), false, Some("Low"));
        let interaction = f.fdd().interaction_class_by_name("CustomerTransactions").unwrap().into();
        f.subscribe_interaction_class_with_regions(b, interaction, &BTreeSet::from([of_b]), true);
        let dimension = dimension(&f, "SodaFlavor");
        f.ddm.regions.set_range_bounds(a, of_a, dimension, 2, 3).unwrap();
        f.discard_staged_deliveries();

        let bytes = postcard::to_stdvec(&f).expect("serialize");
        let restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored, f);
        assert_eq!(restored.ddm.regions.pending_range_bounds(of_a, dimension).map(|r| r.lower()), Some(2));
        let subscription = restored.ddm.attribute_subscription(b, soda, *cups.first().unwrap()).unwrap();
        assert_eq!(subscription.update_rate.as_deref(), Some("Low"));
        assert!(!subscription.regions.is_active(of_b));
        assert!(restored.ddm.interaction_subscription(b, interaction).unwrap().is_active(of_b));
        assert_eq!(postcard::to_stdvec(&restored).expect("serialize again"), bytes, "stable encoding");
    }
}
