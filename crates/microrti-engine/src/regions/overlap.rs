//! Region realizations, the overlap of region sets (9.1.4) and the regions conveyed with reflect and
//! receive callbacks (9.1.7).
//!
//! Everything here reads committed bounds only. Realizations are not stored: a realization is the
//! region specification plus the default ranges of the class dimensions it leaves unspecified
//! (9.1.3.1 f), and is produced on the fly as a sorted iterator. A commit therefore changes every
//! derived realization at once (9.3) without any bookkeeping.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::collections::btree_set;
use std::iter::Peekable;
use std::slice;

use microrti_fom::DimensionId;
use serde::{Deserialize, Serialize};

use super::dimensions::{DimensionTable, ranges_overlap_on_grid};
use super::store::{Region, RegionStore};
use crate::convert::{self, Extent, Range};
use crate::handles::{DimensionHandle, RegionHandle};

/// Subscription region sets up to this size are looked up once per overlap test and kept on the stack;
/// larger sets are looked up again for every update region. Neither path allocates.
pub(super) const INLINE_REGIONS: usize = 8;

/// A region set as it is used with a class: for update of an instance attribute, for a sent
/// interaction, for a subscription or for a request (9.13).
///
/// * `source`: the default region (9.1.1 f), a set of handles for region specifications from which
///   the realizations are derived, or a single RTI-internal point specification (11.4.1 h). A set of
///   handles can be empty, in which case it overlaps nothing.
/// * `available`: the available dimensions of the class the realizations belong to (clause 3, 9.1.2), as
///   the FDD gives them. The two sides of an overlap test may belong to different classes of one
///   inheritance path.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UsedRegions<'a> {
    source: RegionSource<'a>,
    available: &'a BTreeSet<DimensionId>,
}

#[derive(Clone, Copy, Debug)]
enum RegionSource<'a> {
    Default,
    Handles(&'a BTreeSet<RegionHandle>),
    // An internal, immutable specification; no federate owns a region handle for it.
    Point((DimensionHandle, Range)),
}

impl<'a> UsedRegions<'a> {
    /// A region set, or the default region when `regions` is `None`.
    pub(crate) fn new(
        regions: Option<&'a BTreeSet<RegionHandle>>,
        available: &'a BTreeSet<DimensionId>,
    ) -> Self {
        Self { source: regions.map_or(RegionSource::Default, RegionSource::Handles), available }
    }

    /// The default region.
    pub(crate) fn default_region(available: &'a BTreeSet<DimensionId>) -> Self {
        Self::new(None, available)
    }

    /// The realizations derived from a set of region specifications.
    pub(crate) fn set(regions: &'a BTreeSet<RegionHandle>, available: &'a BTreeSet<DimensionId>) -> Self {
        Self::new(Some(regions), available)
    }

    /// A set containing one internal region specifying only this point (11.4.1 h).
    pub(crate) fn point(point: (DimensionHandle, Range), available: &'a BTreeSet<DimensionId>) -> Self {
        Self { source: RegionSource::Point(point), available }
    }

    /// The externally associated region handles, when present.
    #[cfg(test)]
    pub(crate) fn regions(&self) -> Option<&'a BTreeSet<RegionHandle>> {
        match self.source {
            RegionSource::Handles(regions) => Some(regions),
            _ => None,
        }
    }

    /// The available dimensions of the class.
    pub(crate) fn available(&self) -> &'a BTreeSet<DimensionId> {
        self.available
    }
}

/// The ranges of a region realization in ascending order of the dimensions (9.1.3.1 f, g): every
/// specified dimension with its committed range, and every other available dimension of the class with
/// its default range unless the FDD excludes it. A merge of two sorted sequences; no allocation.
pub(super) struct Realization<'a> {
    table: &'a DimensionTable,
    specified: Peekable<slice::Iter<'a, (DimensionHandle, Range)>>,
    available: Peekable<btree_set::Iter<'a, DimensionId>>,
}

impl Iterator for Realization<'_> {
    type Item = (DimensionHandle, Range);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let specified = self.specified.peek().map(|entry| entry.0);
            let available = self.available.peek().map(|dimension| DimensionHandle(dimension.0));
            let unspecified_first = match (specified, available) {
                (None, None) => return None,
                (None, Some(_)) => true,
                (Some(_), None) => false,
                (Some(specified), Some(available)) => available < specified,
            };
            if !unspecified_first {
                if specified == available {
                    self.available.next();
                }
                return self.specified.next().copied();
            }
            let dimension = DimensionHandle(self.available.next()?.0);
            if let Some(range) = self.table.unspecified_range(dimension) {
                return Some((dimension, range));
            }
        }
    }
}

/// Two realizations overlap when they have at least one dimension in common and their ranges overlap
/// in every common dimension (9.1.4). One pass over both sorted sequences.
fn realizations_overlap(
    mut a: impl Iterator<Item = (DimensionHandle, Range)>,
    mut b: impl Iterator<Item = (DimensionHandle, Range)>,
    cell: u32,
) -> bool {
    let mut common = false;
    let (mut left, mut right) = (a.next(), b.next());
    while let (Some((left_dimension, left_range)), Some((right_dimension, right_range))) = (left, right) {
        match left_dimension.cmp(&right_dimension) {
            Ordering::Less => left = a.next(),
            Ordering::Greater => right = b.next(),
            Ordering::Equal => {
                if !ranges_overlap_on_grid(left_range, right_range, cell) {
                    return false;
                }
                common = true;
                left = a.next();
                right = b.next();
            }
        }
    }
    common
}

impl RegionStore {
    /// The region when it is a region specification; templates and unknown handles give `None`.
    fn specification(&self, region: RegionHandle) -> Option<&Region> {
        self.regions.get(&region).filter(|entry| entry.specification)
    }

    fn realization<'a>(
        &'a self,
        region: &'a Region,
        available: &'a BTreeSet<DimensionId>,
    ) -> Realization<'a> {
        self.realize_ranges(&region.committed, available)
    }

    fn realize_ranges<'a>(
        &'a self,
        specified: &'a [(DimensionHandle, Range)],
        available: &'a BTreeSet<DimensionId>,
    ) -> Realization<'a> {
        Realization {
            table: &self.dimensions,
            specified: specified.iter().peekable(),
            available: available.iter().peekable(),
        }
    }

    /// The realization of a region specification for a class with the given available dimensions, as
    /// dimension / range pairs. `None` for a template or an unknown region. The extent is empty when
    /// the region has no specified dimension and every available dimension is excluded (9.1.3.1 g).
    pub(crate) fn realization_extent(
        &self,
        region: RegionHandle,
        available: &BTreeSet<DimensionId>,
    ) -> Option<Extent> {
        self.specification(region).map(|entry| self.realization(entry, available).collect())
    }

    /// Does the realization of this region overlap the default region? The default region has every
    /// dimension of the FDD with its whole interval (9.1.1 f) and all ranges lie inside their
    /// dimension, so this holds exactly when the realization has at least one dimension (9.1.3.1 g).
    /// False for a template or an unknown region.
    pub(crate) fn region_overlaps_default(
        &self,
        region: RegionHandle,
        available: &BTreeSet<DimensionId>,
    ) -> bool {
        self.specification(region).is_some_and(|entry| self.realization(entry, available).next().is_some())
    }

    /// Do the realizations of two region specifications overlap (9.1.4)? Each region is realized with
    /// the available dimensions of its own class. False when either region is a template or unknown.
    ///
    /// Cost: one map lookup per region plus one step per specified or available dimension of either
    /// side; no allocation.
    pub(crate) fn regions_overlap(
        &self,
        update: RegionHandle,
        update_available: &BTreeSet<DimensionId>,
        subscription: RegionHandle,
        subscription_available: &BTreeSet<DimensionId>,
    ) -> bool {
        let (Some(update), Some(subscription)) =
            (self.specification(update), self.specification(subscription))
        else {
            return false;
        };
        realizations_overlap(
            self.realization(update, update_available),
            self.realization(subscription, subscription_available),
            self.grid_cell(),
        )
    }

    /// Does an update region set overlap a subscription region set (9.1.4)? True when a region of one
    /// set overlaps a region of the other.
    ///
    /// * Both sides without regions: true (two default regions).
    /// * One side without regions: the default region against the realizations of the other side; true
    ///   when one of them has at least one dimension.
    /// * An empty set on either side: false, also against the default region.
    /// * Handles of deleted regions or templates in a set are skipped.
    ///
    /// The comparison of ranges is strict unless the Allow Relaxed DDM switch is enabled and a
    /// relaxation is configured (9.1.8); a relaxed result is never false where the strict one is true.
    ///
    /// Cost: with `u` update regions, `s` subscription regions, `d` dimensions per realization (specified
    /// plus available) and `n` regions in the store, at most `u * s * d` range comparisons and
    /// `(u + s) * log n` lookups for `s <= 8`, `u * s * log n` lookups beyond. The test stops at the
    /// first overlapping pair and never allocates.
    pub(crate) fn overlaps(&self, update: UsedRegions<'_>, subscription: UsedRegions<'_>) -> bool {
        use RegionSource::{Default, Handles, Point};
        match (update.source, subscription.source) {
            (Default, Default | Point(_)) | (Point(_), Default) => true,
            (Handles(regions), Default) => self.any_overlaps_default(regions, update.available),
            (Default, Handles(regions)) => self.any_overlaps_default(regions, subscription.available),
            (Handles(updates), Handles(subscriptions)) => {
                self.sets_overlap(updates, update.available, subscriptions, subscription.available)
            }
            (Point(point), Handles(regions)) => {
                self.point_overlaps_set(&point, update.available, regions, subscription.available)
            }
            (Handles(regions), Point(point)) => {
                self.point_overlaps_set(&point, subscription.available, regions, update.available)
            }
            (Point(a), Point(b)) => realizations_overlap(
                self.realize_ranges(slice::from_ref(&a), update.available),
                self.realize_ranges(slice::from_ref(&b), subscription.available),
                self.grid_cell(),
            ),
        }
    }

    fn point_overlaps_set(
        &self,
        point: &(DimensionHandle, Range),
        point_available: &BTreeSet<DimensionId>,
        regions: &BTreeSet<RegionHandle>,
        available: &BTreeSet<DimensionId>,
    ) -> bool {
        let cell = self.grid_cell();
        regions.iter().filter_map(|region| self.specification(*region)).any(|region| {
            realizations_overlap(
                self.realize_ranges(slice::from_ref(point), point_available),
                self.realization(region, available),
                cell,
            )
        })
    }

    fn any_overlaps_default(
        &self,
        regions: &BTreeSet<RegionHandle>,
        available: &BTreeSet<DimensionId>,
    ) -> bool {
        regions.iter().any(|region| self.region_overlaps_default(*region, available))
    }

    fn sets_overlap(
        &self,
        updates: &BTreeSet<RegionHandle>,
        update_available: &BTreeSet<DimensionId>,
        subscriptions: &BTreeSet<RegionHandle>,
        subscription_available: &BTreeSet<DimensionId>,
    ) -> bool {
        if updates.is_empty() || subscriptions.is_empty() {
            return false;
        }
        let cell = self.grid_cell();
        let pair = |update: &Region, subscription: &Region| {
            realizations_overlap(
                self.realization(update, update_available),
                self.realization(subscription, subscription_available),
                cell,
            )
        };
        if subscriptions.len() <= INLINE_REGIONS {
            let mut resolved: [Option<&Region>; INLINE_REGIONS] = [None; INLINE_REGIONS];
            for (slot, handle) in resolved.iter_mut().zip(subscriptions) {
                *slot = self.specification(*handle);
            }
            updates
                .iter()
                .filter_map(|handle| self.specification(*handle))
                .any(|update| resolved.iter().flatten().any(|subscription| pair(update, subscription)))
        } else {
            updates.iter().filter_map(|handle| self.specification(*handle)).any(|update| {
                subscriptions
                    .iter()
                    .filter_map(|handle| self.specification(*handle))
                    .any(|subscription| pair(update, subscription))
            })
        }
    }

    /// The copies of the update region realizations that Reflect Attribute Values and Receive
    /// Interaction carry for a federate whose Convey Region Designator Sets switch is enabled (9.1.7,
    /// 6.11, 6.13). The caller checks the switch of the receiving federate and takes the copies when it
    /// routes the update or the interaction, so that they hold the ranges the overlap test used.
    ///
    /// * `None`: the class has no available dimensions; the argument is absent (12.10).
    /// * `Some` and empty: the default region was used on the sending side.
    /// * Otherwise one extent per update region: its specified dimensions with the committed ranges
    ///   plus the default ranges of the unspecified available dimensions that the FDD does not exclude.
    ///   Regions with equal realizations give one element (a set has no duplicates); a realization
    ///   without dimensions is conveyed as an extent without ranges.
    pub(crate) fn conveyed_regions(&self, update: UsedRegions<'_>) -> Option<BTreeSet<Extent>> {
        (!update.available.is_empty()).then(|| self.sent_regions(update).copies.unwrap_or_default())
    }

    /// [`RegionStore::conveyed_regions`] as the protobuf value of the callbacks; `None` leaves the
    /// optional field unset.
    pub(crate) fn conveyed_region_set(
        &self,
        update: UsedRegions<'_>,
    ) -> Option<microrti_proto::ConveyedRegionSet> {
        self.conveyed_regions(update).map(|copies| convert::conveyed_region_set(&copies))
    }
}

// ---------------------------------------------------------------------------------------------------
// TIME MANAGEMENT (8.1.8): the update region set of a message that waits in a queue

/// A copy of an update region set, taken when an update or an interaction is sent: the realizations
/// with the range bounds committed at that moment (9.1.5 s 2, 9.1.7). It goes with the message into the
/// queues of time management and into a snapshot, and no later commit, deletion of a region or
/// resignation of the sender changes it. The default value is the default region used with a class that
/// has no available dimensions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SentRegions {
    /// Whether the class of the sent data has available dimensions: only then is the set conveyed.
    dimensioned: bool,
    /// The copies of the region realizations; `None` when the default region was used.
    copies: Option<BTreeSet<Extent>>,
}

impl SentRegions {
    /// The Set of Sent Region Designators for a receiver whose Convey Region Designator Sets switch is
    /// enabled (9.1.7): what [`RegionStore::conveyed_region_set`] gave when the copy was taken.
    pub(crate) fn conveyed(&self) -> Option<microrti_proto::ConveyedRegionSet> {
        self.dimensioned.then(|| convert::conveyed_region_set(self.copies.iter().flatten()))
    }
}

impl SentRegions {
    /// The copy of a region set with one RTI-internal region that specifies exactly these ranges: what
    /// the RTI sends the MOM reports of a federate with (11.4.1 i, j). The report classes have no
    /// available dimension besides the ones given here, so the specification is its own realization.
    pub(crate) fn internal(ranges: impl IntoIterator<Item = (DimensionHandle, Range)>) -> Self {
        let extent: Extent = ranges.into_iter().collect();
        Self { dimensioned: true, copies: Some(BTreeSet::from([extent])) }
    }
}

impl RegionStore {
    /// Copies an update region set as it is now, for a message that may wait in a queue.
    pub(crate) fn sent_regions(&self, update: UsedRegions<'_>) -> SentRegions {
        let copies = match update.source {
            RegionSource::Default => None,
            RegionSource::Handles(regions) => Some(
                regions
                    .iter()
                    .filter_map(|handle| self.specification(*handle))
                    .map(|entry| self.realization(entry, update.available).collect::<Extent>())
                    .collect(),
            ),
            RegionSource::Point(point) => {
                let extent = self.realize_ranges(slice::from_ref(&point), update.available).collect();
                Some(BTreeSet::from([extent]))
            }
        };
        SentRegions { dimensioned: !update.available.is_empty(), copies }
    }

    /// [`RegionStore::overlaps`] with a copy as the update side: does the update region set a message
    /// was sent with overlap a subscription region set as it is committed now (8.1.8, 9.1.4)? The
    /// answer is the one `overlaps` gave when the copy was taken, as long as the subscription side has
    /// not changed since.
    pub(crate) fn sent_regions_overlap(&self, sent: &SentRegions, subscription: UsedRegions<'_>) -> bool {
        use RegionSource::{Default, Handles, Point};
        let cell = self.grid_cell();
        let overlaps = |copy: &Extent, subscribed| {
            let sent = copy.iter().map(|(&dimension, &range)| (dimension, range));
            realizations_overlap(sent, subscribed, cell)
        };
        match (&sent.copies, subscription.source) {
            (None, Default | Point(_)) => true,
            (None, Handles(regions)) => self.any_overlaps_default(regions, subscription.available),
            (Some(copies), Default) => copies.iter().any(|copy| !copy.is_empty()),
            (Some(copies), Handles(regions)) => copies.iter().any(|copy| {
                regions.iter().filter_map(|handle| self.specification(*handle)).any(|subscribed| {
                    let subscribed = self.realization(subscribed, subscription.available);
                    overlaps(copy, subscribed)
                })
            }),
            (Some(copies), Point(point)) => copies.iter().any(|copy| {
                let subscribed = self.realize_ranges(slice::from_ref(&point), subscription.available);
                overlaps(copy, subscribed)
            }),
        }
    }
}
