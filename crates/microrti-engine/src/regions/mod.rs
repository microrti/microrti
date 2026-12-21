//! Data distribution management (clause 9) as a self-contained component: regions, their range bounds,
//! committed and pending modifications, and the overlap computations between region sets.
//!
//! The component knows nothing about objects, subscriptions or connections. It holds the regions of one
//! federation execution in a [`RegionStore`] and answers three kinds of questions: is this region
//! argument valid for this service, do these two region sets overlap, and which regions are conveyed
//! with a callback. The federation owns the associations (which region is used for what) and tells the
//! store about them through [`RegionUsage`] keys.
//!
//! # Terms (9.1.1, 9.1.3.1)
//!
//! * *Region template*: a region after Create Region. No committed bounds; only Set Range Bounds,
//!   Commit Region Modifications, Delete Region and Get Dimension Handle Set accept it.
//! * *Region specification*: a region after its first successful commit. The commit needs pending
//!   bounds for every specified dimension; a region created without dimensions needs the commit too.
//! * *Region realization*: a specification as used with a class: its committed ranges plus, for every
//!   available dimension of the class that the specification leaves out, the default range of the FDD
//!   unless the FDD excludes the dimension. Realizations are computed, never stored.
//! * *Default region*: what is used when no region is named; every dimension of the FDD with its whole
//!   interval. In this API it is the absence of a region set (`None`).
//!
//! # Crate-internal API
//!
//! | Service or need | Call |
//! | --- | --- |
//! | new federation execution | [`RegionStore::for_fdd`], optionally [`RegionStore::with_relaxation`] |
//! | FDD extended by a join | [`RegionStore::sync_dimensions`] |
//! | Create Region (9.2) | [`RegionStore::create_region`] |
//! | Commit Region Modifications (9.3) | [`RegionStore::commit_region_modifications`] -> [`CommitReport`] |
//! | Delete Region (9.4) | [`RegionStore::delete_region_unless`] |
//! | Get Dimension Upper Bound (10.25) | `store.dimensions().upper_bound(dimension)` |
//! | Get Dimension Handle Set (10.26) | [`RegionStore::dimension_handle_set`] |
//! | Get Range Bounds (10.27) | [`RegionStore::get_range_bounds`] |
//! | Set Range Bounds (10.28) | [`RegionStore::set_range_bounds`] |
//! | Get Allow Relaxed DDM Switch (10.55) | [`RegionStore::allow_relaxed_ddm`] |
//! | region arguments of 9.5 to 9.13 | [`RegionStore::validate_regions`] with a [`RegionService`] |
//! | an association appears or disappears | [`RegionStore::register_usage`], [`RegionStore::unregister_usage`], [`RegionStore::unregister_object`] |
//! | routing, discovery, scope, 9.13 | [`RegionStore::overlaps`] with two [`UsedRegions`]; per pair [`RegionStore::regions_overlap`], [`RegionStore::region_overlaps_default`] |
//! | sent regions of 6.11 and 6.13 | [`RegionStore::conveyed_region_set`] ([`RegionStore::conveyed_regions`]) |
//! | a message that waits in a queue (8.1.8) | [`RegionStore::sent_regions`] -> [`SentRegions`], [`RegionStore::sent_regions_overlap`], [`SentRegions::conveyed`] |
//! | resign, lost federate | [`RegionStore::remove_federate`] |
//!
//! The exception precedence of every operation is documented on the method. Range bounds are `u32`,
//! as in the Federate Protocol messages.
//!
//! # Decisions where the standard leaves room
//!
//! * **Upper bound of a dimension without one in the FDD** (four MOM dimensions, clause 11):
//!   [`RTI_DEFINED_UPPER_BOUND`] = `u32::MAX`, the largest bound the protocol can carry. A FOM bound
//!   above `u32::MAX` is clamped to it.
//! * **Missing "value when unspecified"**: the whole dimension, like the default region. A default
//!   range reaching past the upper bound is cut; one entirely outside counts as excluded.
//! * **Get Range Bounds reads committed bounds.** Pending bounds have no effect before the commit
//!   (9.1.3.1), and a template, which only has pending bounds, is refused with `InvalidRegion`.
//! * **`InvalidDimensionHandle` in 10.27 and 10.28**: the clause text lists it, the API throws lists do
//!   not. The store raises it for a handle that is no dimension of the FDD, with the highest precedence.
//! * **Regions of other federates**: `InvalidRegion` in 10.26 and 10.27 (no other exception is listed),
//!   `RegionNotCreatedByThisFederate` everywhere else. `InvalidRegion` is evaluated for every region of
//!   an argument before ownership is, because it has the higher precedence.
//! * **Absent region set = default region on either side**, whatever the class. Two default regions
//!   overlap. A realization without dimensions overlaps nothing, not even the default region
//!   (9.1.3.1 g); an empty region set overlaps nothing either (9.12: nothing is sent).
//! * **Resign**: all regions of the federate are removed (the standard is silent).
//! * **Relaxed DDM** (9.1.8, E.9.1.8): strict by default even with the switch enabled; an optional fixed
//!   grid ([`Relaxation::Grid`]) is applied only while the switch is enabled.
//!
//! # Cost
//!
//! Overlap tests are on the path of every update and interaction. A test of `u` update regions against
//! `s` subscription regions looks every region up once in the ordered region map (subscription sets of
//! more than eight regions are looked up once per update region instead) and compares at most `u * s`
//! pairs, stopping at the first that overlaps. One pair is a single merge pass over the specified
//! dimensions of both regions and the available dimensions of both classes. Nothing is allocated;
//! realizations are iterators over committed data. Validation is three passes over the region
//! argument; a commit is linear in the regions committed and their usages.
//!
//! # Invariants
//!
//! * Region handles start at 1, grow by one per created region and are never reused.
//! * The specified dimensions of a region never change after creation and are dimensions of the FDD.
//! * A specification has exactly one committed range per specified dimension; a template has none.
//!   Every stored range satisfies `lower < upper <= upper bound of the dimension`.
//! * Only specifications have usages; a region with a usage in effect cannot be deleted, only removed
//!   together with its creator. An update association that waits for ownership does not put its region
//!   in use (9.1.3.2 a, 9.4): it goes with the region.
//! * Overlap tests and conveyed regions read committed ranges only. Overlap tests never allocate;
//!   conveyed regions allocate their result only.
//! * The state is `Clone + Debug + PartialEq + Serialize + Deserialize` and uses ordered collections
//!   only: equal call sequences give equal stores and equal answers.
//!
//! # Integration notes
//!
//! The component is plugged into the engine by `federation::ddm` (the state, the operations of the
//! services, the hooks for ownership, deletion and resignation) and `services::ddm` (the handlers of
//! 9.2 to 9.13); 10.26 to 10.28 are in `services::support`. The notes below are the contract that
//! integration follows.
//!
//! ## State the federation holds
//!
//! * `regions: RegionStore` in the federation execution, part of its save / restore snapshot. Create it
//!   with [`RegionStore::for_fdd`]; call [`RegionStore::sync_dimensions`] whenever a join added FOM
//!   modules.
//! * Per object instance, `update_regions: BTreeMap<(FederateHandle, AttributeHandle),
//!   BTreeSet<RegionHandle>>`. No entry means the default region; an entry is never empty. Only the
//!   entry of the current owner is in effect; entries of other federates wait for ownership (9.1.3.2 a).
//! * Per federate, the subscriptions with regions, separate from the plain subscriptions (9.1.5):
//!   for `(ObjectClassHandle, AttributeHandle)` two sets `active` and `passive` of `RegionHandle` (a
//!   region is in at most one) plus the update rate, and the same two sets per `InteractionClassHandle`.
//!   The triple or pair is unsubscribed when both sets are empty.
//! * Per federate, the Convey Region Designator Sets switch (10.42, 10.43), initially the FDD value.
//!
//! ## Available dimensions to pass
//!
//! `fdd.object_class_dimensions(class)` / `fdd.interaction_class_dimensions(class)`, with the class
//! being (clause 3): the class named in the invocation for 9.5, 9.8, 9.9, 9.10, 9.11, 9.12, 9.13; the
//! known class of the object instance at the owning or associating federate for update associations
//! (9.6, updates, conveyed regions); the class of the subscription for the subscription side.
//!
//! ## Calls per service
//!
//! In every service the class, attribute, object, publication and ownership exceptions rank above the
//! region exceptions and are checked first; then [`RegionStore::validate_regions`] once with all regions
//! of all pairs; then the exceptions that rank below (name of 9.5, MOM reporting of 9.10, timestamp of
//! 9.12). A pair list is read as the union of the cross products (9.1.1 g).
//!
//! * **9.5 Register Object Instance With Regions**: validate with the dimensions of the class. For
//!   every attribute whose united region set is not empty store the set under `(caller, attribute)`
//!   and register `RegionUsage::Update { object, attribute }` on each region. Attributes that are not
//!   named or only paired with empty sets use the default region.
//! * **9.6 Associate Regions For Updates**: validate with the dimensions of the known class. Add the
//!   regions to `(caller, attribute)` and register the usages; an empty set changes nothing. When the
//!   caller owns the attribute, evaluate discovery and attribute scope again for that attribute.
//! * **9.7 Unassociate Regions For Updates**: validate (no context check). Remove the regions that are
//!   associated, unregister their usages, drop the entry when it becomes empty (default region again),
//!   then re-evaluate as in 9.6.
//! * **9.8 Subscribe Object Class Attributes With Regions**: validate with the dimensions of the class.
//!   Put every region into `active` or `passive` as the invocation says, removing it from the other
//!   set; register `RegionUsage::AttributeSubscription { class, attribute }`; set the update rate;
//!   re-evaluate discovery, scope and the relevance advisories.
//! * **9.9 Unsubscribe Object Class Attributes With Regions**: validate (no context check). Remove the
//!   regions from both sets, unregister the usages, re-evaluate; going out of scope is not announced.
//! * **9.10 / 9.11 Subscribe / Unsubscribe Interaction Class With Regions**: the same with
//!   `RegionUsage::InteractionSubscription { class }` and the Turn Interactions On / Off advisories.
//! * **9.12 Send Interaction With Regions**: validate with the dimensions of the sent class. An empty
//!   set sends nothing. Otherwise route with `UsedRegions::set(regions, sent class dimensions)` as the
//!   update side. Nothing is registered: the realizations live only for the duration of the call.
//! * **9.13 Request Attribute Value Update With Regions**: validate with the dimensions of the class.
//!   For every attribute with a non-empty region set and every instance of the class or a subclass
//!   owned by another federate, ask the owner when `overlaps(update regions of the instance attribute,
//!   UsedRegions::set(request regions, class dimensions))`.
//! * **Ownership** (clause 7): when a federate loses or divests an instance attribute, remove its
//!   `(federate, attribute)` entry and unregister the usages (9.1.3.2 a). When it acquires one, an entry
//!   it made earlier takes effect: re-evaluate.
//! * **Delete / Remove Object Instance**: [`RegionStore::unregister_object`].
//! * **Resign or lost federate**: drop its subscriptions with regions and its update entries on all
//!   object instances, then [`RegionStore::remove_federate`].
//! * **9.4 Delete Region**: the registered usages decide, except an update usage of an instance attribute
//!   the creator of the region does not own: that association waits for ownership, is not in use, and
//!   is dropped with the region.
//! * **MOM** (clause 11, items h to j): the RTI updates and sends with point ranges on `HLAfederate` and
//!   `HLAserviceGroup`. It creates these regions in the store under a federate handle reserved for the
//!   RTI and passes them as the update side like any federate.
//!
//! ## Routing
//!
//! * Update Attribute Values: the update side is `UsedRegions::new(owner entry of the attribute, known
//!   class dimensions at the owner)`. Attributes with different region sets go into different passels
//!   (6.1.12); the region handle set, or its absence, is the passel key.
//! * Send Interaction: the update side is the default region.
//! * A receiver with a plain subscription at its known class or candidate received class gets the
//!   message without an overlap test (6.10, 6.11, 6.13 name it as an alternative of its own).
//! * A receiver with a subscription with regions gets it when [`RegionStore::overlaps`] holds for the
//!   update side and `UsedRegions::set(active or passive regions, subscription class dimensions)`.
//! * The advisories for the publishing side use the `active` sets only. Start / Stop Registration For
//!   Object Class and Turn Interactions On / Off (5.14 to 5.17) follow the existence of an active
//!   region, whatever its bounds: a publication has no regions to overlap. Turn Updates On / Off For
//!   Object Instance (6.23, 6.24) are about instance attributes and follow the overlap (9.1.8).
//! * Conveyed regions: for a receiver whose switch is enabled, attach
//!   `store.conveyed_region_set(update side)`, taken at the time of routing and kept with a queued
//!   message. `None` leaves the field unset.
//!
//! ## Re-evaluation after a commit
//!
//! [`CommitReport::affected`] lists the associations of the committing federate whose realizations
//! changed:
//!
//! * `Update { object, attribute }`: when the federate owns the attribute, evaluate again for every
//!   other federate with a subscription with regions for that attribute: discovery (6.1.1), Attributes
//!   In Scope / Out Of Scope (6.1.2), and Turn Updates On / Off for the owner.
//! * `AttributeSubscription { class, attribute }`: evaluate again for the committing federate every
//!   object instance whose known or candidate discovery class is `class`, and Turn Updates On / Off at
//!   the owners when the region is in the `active` set.
//! * `InteractionSubscription { class }`: nothing depends on the new bounds until the next interaction
//!   is sent, which is matched then. Turn Interactions On / Off, like Start / Stop Registration For
//!   Object Class, change when an active region is added, removed or made passive, not at a commit.
// Part of the API is for the service groups to come (advisories, MOM regions, the RTI configuration).
#![allow(dead_code)]

mod dimensions;
mod overlap;
mod store;
#[cfg(test)]
mod tests;

// `RegionService` is used by the handlers, the other exports by `federation::ddm`.
#[allow(unused_imports)]
pub(crate) use dimensions::{DimensionEntry, DimensionTable, RTI_DEFINED_UPPER_BOUND, Relaxation};
pub(crate) use overlap::{SentRegions, UsedRegions};
pub(crate) use store::{CommitReport, RegionService, RegionStore, RegionUsage};
