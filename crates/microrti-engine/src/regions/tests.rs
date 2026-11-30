//! Unit tests of the DDM core: every operation with its normal case and each of its exceptions, pending
//! against committed bounds, the overlap matrix, usage tracking, resign cleanup, conveyed regions,
//! relaxed DDM and the serde round trip.

use std::collections::BTreeSet;

use microrti_core::{ExceptionKind, RtiResult};
use microrti_fom::{DimensionDefault, DimensionId, Fdd, FomModule};

use super::dimensions::{expanded_on_grid, ranges_overlap, ranges_overlap_on_grid};
use super::overlap::INLINE_REGIONS;
use super::*;
use crate::convert::{self, Extent, Range};
use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle,
    ObjectInstanceHandle, RegionHandle,
};

const F1: FederateHandle = FederateHandle(1);
const F2: FederateHandle = FederateHandle(2);

/// Upper bound 100, unspecified: the whole dimension `[0, 100)`.
const X: u32 = 0;
/// Upper bound 100, unspecified: `[10, 20)`.
const Y: u32 = 1;
/// Upper bound 50, excluded when unspecified.
const Z: u32 = 2;
/// No upper bound in the FDD, excluded when unspecified (like the MOM dimensions).
const W: u32 = 3;
/// Upper bound 10, no value when unspecified in the FDD.
const V: u32 = 4;
/// Upper bound 8, unspecified: the single value 3.
const P: u32 = 5;

fn table() -> DimensionTable {
    DimensionTable::from_rows([
        (Some(100), Some(DimensionDefault::Range { lower: 0, upper: 100 })),
        (Some(100), Some(DimensionDefault::Range { lower: 10, upper: 20 })),
        (Some(50), Some(DimensionDefault::Excluded)),
        (None, Some(DimensionDefault::Excluded)),
        (Some(10), None),
        (Some(8), Some(DimensionDefault::Value(3))),
    ])
}

fn new_store() -> RegionStore {
    RegionStore::new(table(), false)
}

fn dims(handles: &[u32]) -> BTreeSet<DimensionHandle> {
    handles.iter().map(|handle| DimensionHandle(*handle)).collect()
}

fn avail(handles: &[u32]) -> BTreeSet<DimensionId> {
    handles.iter().map(|handle| DimensionId(*handle)).collect()
}

fn set(handles: &[RegionHandle]) -> BTreeSet<RegionHandle> {
    handles.iter().copied().collect()
}

fn range(lower: u32, upper: u32) -> Range {
    Range::new(lower, upper).unwrap()
}

fn extent(ranges: &[(u32, u32, u32)]) -> Extent {
    ranges
        .iter()
        .map(|(dimension, lower, upper)| (DimensionHandle(*dimension), range(*lower, *upper)))
        .collect()
}

fn kind<T: std::fmt::Debug>(result: RtiResult<T>) -> ExceptionKind {
    result.unwrap_err().kind
}

/// A region specification: Create Region, Set Range Bounds for every `(dimension, lower, upper)`, commit.
fn spec(store: &mut RegionStore, federate: FederateHandle, ranges: &[(u32, u32, u32)]) -> RegionHandle {
    let dimensions: BTreeSet<DimensionHandle> = ranges.iter().map(|(d, _, _)| DimensionHandle(*d)).collect();
    let region = store.create_region(federate, &dimensions).unwrap();
    for (dimension, lower, upper) in ranges {
        store.set_range_bounds(federate, region, DimensionHandle(*dimension), *lower, *upper).unwrap();
    }
    store.commit_region_modifications(federate, &set(&[region])).unwrap();
    region
}

fn update_usage(object: u64, attribute: u32) -> RegionUsage {
    RegionUsage::Update { object: ObjectInstanceHandle(object), attribute: AttributeHandle(attribute) }
}

fn attribute_subscription(class: u32, attribute: u32) -> RegionUsage {
    RegionUsage::AttributeSubscription {
        class: ObjectClassHandle(class),
        attribute: AttributeHandle(attribute),
    }
}

fn interaction_subscription(class: u32) -> RegionUsage {
    RegionUsage::InteractionSubscription { class: InteractionClassHandle(class) }
}

/// Overlap of two regions used with the same class; the set form and the reverse order must agree.
fn pair(
    store: &RegionStore,
    class: &BTreeSet<DimensionId>,
    update: RegionHandle,
    subscription: RegionHandle,
) -> bool {
    let result = store.regions_overlap(update, class, subscription, class);
    let (updates, subscriptions) = (set(&[update]), set(&[subscription]));
    assert_eq!(
        store.overlaps(UsedRegions::set(&updates, class), UsedRegions::set(&subscriptions, class)),
        result
    );
    assert_eq!(store.regions_overlap(subscription, class, update, class), result);
    result
}

/// All ranges `[lower, upper)` with `upper <= limit`.
fn small_ranges(limit: u32) -> Vec<Range> {
    (0..limit).flat_map(|lower| (lower + 1..=limit).map(move |upper| range(lower, upper))).collect()
}

fn restaurant_module() -> FomModule {
    let content = include_bytes!("../../../../fom/RestaurantFOMmodule-2025.xml");
    microrti_fom::parse_module("RestaurantFOMmodule-2025.xml", content).unwrap()
}

fn restaurant_fdd() -> Fdd {
    Fdd::create(None, &[restaurant_module()]).unwrap().0
}

// ---------------------------------------------------------------------------------------------------
// dimensions

#[test]
fn dimension_entries_follow_the_fdd_columns() {
    let table = table();
    assert_eq!(table.len(), 6);
    assert!(!table.is_empty());
    assert!(DimensionTable::default().is_empty());
    assert_eq!(table.handles().collect::<Vec<_>>(), (0..6).map(DimensionHandle).collect::<Vec<_>>());

    assert_eq!(table.upper_bound(DimensionHandle(X)), Some(100));
    assert!(!table.get(DimensionHandle(X)).unwrap().is_rti_defined());
    assert_eq!(table.unspecified_range(DimensionHandle(X)), Some(range(0, 100)));
    assert_eq!(table.unspecified_range(DimensionHandle(Y)), Some(range(10, 20)));
    assert_eq!(table.upper_bound(DimensionHandle(Z)), Some(50));
    assert_eq!(table.unspecified_range(DimensionHandle(Z)), None);

    // No upper bound in the FDD: the bound of the RTI.
    let rti_defined = table.get(DimensionHandle(W)).unwrap();
    assert!(rti_defined.is_rti_defined());
    assert_eq!(rti_defined.upper_bound(), RTI_DEFINED_UPPER_BOUND);
    assert_eq!(rti_defined.upper_bound(), u32::MAX);
    assert_eq!(rti_defined.unspecified_range(), None);
    assert_eq!(rti_defined.full_range(), Some(range(0, u32::MAX)));

    // No value when unspecified: the whole dimension. A single value n: [n, n+1).
    assert_eq!(table.unspecified_range(DimensionHandle(V)), Some(range(0, 10)));
    assert_eq!(table.unspecified_range(DimensionHandle(P)), Some(range(3, 4)));

    // Not a dimension.
    assert!(table.get(DimensionHandle(6)).is_none());
    assert!(!table.contains(DimensionHandle(6)));
    assert_eq!(table.upper_bound(DimensionHandle(u32::MAX)), None);
    assert_eq!(table.unspecified_range(DimensionHandle(6)), None);
}

#[test]
fn dimension_entries_clamp_values_outside_the_dimension() {
    let big = DimensionEntry::new(Some(u64::from(u32::MAX) + 10), None);
    assert_eq!(big.upper_bound(), u32::MAX);
    assert!(!big.is_rti_defined());
    assert_eq!(big.unspecified_range(), Some(range(0, u32::MAX)));
    assert_eq!(DimensionEntry::new(Some(0), None).upper_bound(), 1);

    let default = |bound, value| DimensionEntry::new(bound, Some(value)).unspecified_range();
    assert_eq!(default(Some(10), DimensionDefault::Range { lower: 5, upper: 50 }), Some(range(5, 10)));
    assert_eq!(default(Some(10), DimensionDefault::Range { lower: 10, upper: 20 }), None);
    assert_eq!(default(Some(10), DimensionDefault::Value(9)), Some(range(9, 10)));
    assert_eq!(default(Some(10), DimensionDefault::Value(10)), None);
    assert_eq!(default(Some(10), DimensionDefault::Value(u64::MAX)), None);
    assert_eq!(default(Some(10), DimensionDefault::Excluded), None);
    assert_eq!(default(None, DimensionDefault::Value(7)), Some(range(7, 8)));
}

#[test]
fn dimension_table_of_a_real_fdd() {
    let fdd = restaurant_fdd();
    let store = RegionStore::for_fdd(&fdd);
    assert!(!store.allow_relaxed_ddm());
    assert_eq!(store.relaxation(), Relaxation::Exact);
    let handle = |name: &str| DimensionHandle(fdd.dimension_by_name(name).unwrap().0);
    let table = store.dimensions();
    assert_eq!(table.len(), fdd.dimensions().len());

    for name in ["HLAfederate", "HLAobjectClass", "HLAinteractionClass", "HLAobjectInstance"] {
        let entry = table.get(handle(name)).unwrap();
        assert!(entry.is_rti_defined(), "{name}");
        assert_eq!(entry.upper_bound(), u32::MAX, "{name}");
        assert_eq!(entry.unspecified_range(), None, "{name}");
    }
    let service_group = table.get(handle("HLAserviceGroup")).unwrap();
    assert_eq!(service_group.upper_bound(), 7);
    assert!(!service_group.is_rti_defined());
    assert_eq!(service_group.unspecified_range(), None);

    assert_eq!(table.upper_bound(handle("SodaFlavor")), Some(4));
    assert_eq!(table.unspecified_range(handle("SodaFlavor")), Some(range(0, 4)));
    assert_eq!(table.upper_bound(handle("BarQuantity")), Some(25));
    assert_eq!(table.unspecified_range(handle("BarQuantity")), Some(range(0, 1)));
    assert_eq!(table.unspecified_range(handle("Sweetener")), Some(range(0, 3)));
    assert_eq!(table.upper_bound(handle("ServerId")), Some(20));
    assert_eq!(table.unspecified_range(handle("ServerId")), None);
}

#[test]
fn sync_dimensions_adds_the_dimensions_of_new_modules() {
    let mut fdd = Fdd::with_standard_mim();
    let mut store = RegionStore::for_fdd(&fdd);
    let service_group = DimensionHandle(fdd.dimension_by_name("HLAserviceGroup").unwrap().0);
    let before = spec(&mut store, F1, &[(service_group.0, 1, 2)]);
    let count = store.dimensions().len();

    fdd.merge(&[restaurant_module()]).unwrap();
    let soda_flavor = DimensionHandle(fdd.dimension_by_name("SodaFlavor").unwrap().0);
    assert_eq!(kind(store.create_region(F1, &[soda_flavor].into())), ExceptionKind::InvalidDimensionHandle);

    store.sync_dimensions(&fdd);
    assert!(store.dimensions().len() > count);
    assert_eq!(store.dimensions().len(), fdd.dimensions().len());
    let after = store.create_region(F1, &[soda_flavor].into()).unwrap();
    assert_eq!(store.set_range_bounds(F1, after, soda_flavor, 0, 4), Ok(()));
    assert_eq!(kind(store.set_range_bounds(F1, after, soda_flavor, 0, 5)), ExceptionKind::InvalidRangeBound);
    assert_eq!(store.get_range_bounds(F1, before, service_group), Ok(range(1, 2)));
}

// ---------------------------------------------------------------------------------------------------
// Create Region (9.2)

#[test]
fn create_region_makes_templates_with_fresh_handles() {
    let mut store = new_store();
    assert!(store.is_empty());
    let a = store.create_region(F1, &dims(&[X, Y])).unwrap();
    let b = store.create_region(F2, &dims(&[Z])).unwrap();
    let c = store.create_region(F1, &dims(&[])).unwrap();
    assert_eq!((a, b, c), (RegionHandle(1), RegionHandle(2), RegionHandle(3)));
    assert_eq!(store.len(), 3);
    assert!(store.contains(a));
    assert!(!store.contains(RegionHandle(4)));
    assert_eq!(store.creator(a), Some(F1));
    assert_eq!(store.creator(b), Some(F2));
    assert_eq!(store.creator(RegionHandle(4)), None);
    assert_eq!(store.regions_of(F1).collect::<Vec<_>>(), [a, c]);
    assert_eq!(store.regions_of(F2).collect::<Vec<_>>(), [b]);
    assert_eq!(store.regions_of(FederateHandle(3)).count(), 0);

    // A new region is a template: its dimensions are known, it has no bounds and no usage.
    for region in [a, b, c] {
        assert!(!store.is_specification(region));
        assert!(!store.is_in_use(region));
    }
    assert_eq!(store.dimension_handle_set(F1, a), Ok(dims(&[X, Y])));
    assert_eq!(store.dimension_handle_set(F1, c), Ok(dims(&[])));
    assert_eq!(store.pending_range_bounds(a, DimensionHandle(X)), None);
    assert_eq!(kind(store.get_range_bounds(F1, a, DimensionHandle(X))), ExceptionKind::InvalidRegion);
    assert_eq!(store.realization_extent(a, &avail(&[X, Y])), None);
}

#[test]
fn create_region_refuses_unknown_dimensions() {
    let mut store = new_store();
    let untouched = store.clone();
    assert_eq!(kind(store.create_region(F1, &dims(&[X, 6]))), ExceptionKind::InvalidDimensionHandle);
    assert_eq!(kind(store.create_region(F1, &dims(&[u32::MAX]))), ExceptionKind::InvalidDimensionHandle);
    assert_eq!(store, untouched);
    assert_eq!(store.create_region(F1, &dims(&[X])), Ok(RegionHandle(1)));
}

// ---------------------------------------------------------------------------------------------------
// Set Range Bounds (10.28), Get Range Bounds (10.27), Get Dimension Handle Set (10.26)

#[test]
fn set_range_bounds_is_pending_and_the_last_call_wins() {
    let mut store = new_store();
    let region = store.create_region(F1, &dims(&[X, Y])).unwrap();
    let (x, y) = (DimensionHandle(X), DimensionHandle(Y));
    assert_eq!(store.set_range_bounds(F1, region, x, 5, 10), Ok(()));
    assert_eq!(store.pending_range_bounds(region, x), Some(range(5, 10)));
    assert_eq!(store.pending_range_bounds(region, y), None);
    assert_eq!(store.set_range_bounds(F1, region, x, 7, 8), Ok(()));
    assert_eq!(store.pending_range_bounds(region, x), Some(range(7, 8)));

    // Setting bounds does not make a specification, not even for all dimensions.
    assert_eq!(store.set_range_bounds(F1, region, y, 0, 100), Ok(()));
    assert_eq!(store.set_range_bounds(F1, region, y, 99, 100), Ok(()));
    assert!(!store.is_specification(region));
    assert_eq!(kind(store.get_range_bounds(F1, region, x)), ExceptionKind::InvalidRegion);

    assert_eq!(store.pending_range_bounds(RegionHandle(77), x), None);
    assert_eq!(store.pending_range_bounds(region, DimensionHandle(Z)), None);
}

#[test]
fn set_range_bounds_exceptions_in_precedence_order() {
    let mut store = new_store();
    let own = store.create_region(F1, &dims(&[X, W])).unwrap();
    let foreign = store.create_region(F2, &dims(&[X])).unwrap();
    let unknown = RegionHandle(99);
    let (x, y, no_dimension) = (DimensionHandle(X), DimensionHandle(Y), DimensionHandle(6));
    let untouched = store.clone();

    for (lower, upper) in [(5, 5), (6, 5), (0, 0), (0, 101), (100, 101), (u32::MAX, u32::MAX)] {
        let result = store.set_range_bounds(F1, own, x, lower, upper);
        assert_eq!(kind(result), ExceptionKind::InvalidRangeBound, "[{lower}, {upper})");
    }

    // Each exception also wins over everything of lower precedence.
    let missing = ExceptionKind::RegionDoesNotContainSpecifiedDimension;
    assert_eq!(kind(store.set_range_bounds(F1, own, y, 0, 1)), missing);
    assert_eq!(kind(store.set_range_bounds(F1, own, y, 9, 1)), missing);

    let not_created = ExceptionKind::RegionNotCreatedByThisFederate;
    assert_eq!(kind(store.set_range_bounds(F1, foreign, x, 0, 1)), not_created);
    assert_eq!(kind(store.set_range_bounds(F1, foreign, y, 9, 1)), not_created);

    assert_eq!(kind(store.set_range_bounds(F1, unknown, x, 0, 1)), ExceptionKind::InvalidRegion);
    assert_eq!(kind(store.set_range_bounds(F1, unknown, x, 9, 1)), ExceptionKind::InvalidRegion);

    for region in [own, foreign, unknown] {
        let result = store.set_range_bounds(F1, region, no_dimension, 9, 1);
        assert_eq!(kind(result), ExceptionKind::InvalidDimensionHandle);
    }
    assert_eq!(store, untouched);

    // The bound of the RTI applies to a dimension without one in the FDD.
    let w = DimensionHandle(W);
    assert_eq!(store.set_range_bounds(F1, own, w, u32::MAX - 1, u32::MAX), Ok(()));
    assert_eq!(store.set_range_bounds(F1, own, w, 0, u32::MAX), Ok(()));
    assert_eq!(store.pending_range_bounds(own, w), Some(range(0, u32::MAX)));
}

#[test]
fn get_range_bounds_exceptions_in_precedence_order() {
    let mut store = new_store();
    let own = spec(&mut store, F1, &[(X, 1, 2)]);
    let foreign = spec(&mut store, F2, &[(X, 3, 4)]);
    // A template with bounds for all its dimensions is still a template.
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    store.set_range_bounds(F1, template, DimensionHandle(X), 5, 6).unwrap();
    let (x, y, no_dimension) = (DimensionHandle(X), DimensionHandle(Y), DimensionHandle(6));

    assert_eq!(store.get_range_bounds(F1, own, x), Ok(range(1, 2)));
    assert_eq!(store.get_range_bounds(F2, foreign, x), Ok(range(3, 4)));

    let missing = ExceptionKind::RegionDoesNotContainSpecifiedDimension;
    assert_eq!(kind(store.get_range_bounds(F1, own, y)), missing);

    // Unknown region, region of another federate, template: all InvalidRegion, also for a dimension
    // the region does not have.
    for region in [RegionHandle(99), foreign, template] {
        assert_eq!(kind(store.get_range_bounds(F1, region, x)), ExceptionKind::InvalidRegion, "{region}");
        assert_eq!(kind(store.get_range_bounds(F1, region, y)), ExceptionKind::InvalidRegion, "{region}");
    }
    for region in [own, RegionHandle(99), foreign, template] {
        let result = store.get_range_bounds(F1, region, no_dimension);
        assert_eq!(kind(result), ExceptionKind::InvalidDimensionHandle, "{region}");
    }
}

#[test]
fn dimension_handle_set_of_own_regions_only() {
    let mut store = new_store();
    let template = store.create_region(F1, &dims(&[Z, X])).unwrap();
    let specification = spec(&mut store, F1, &[(Y, 0, 1)]);
    assert_eq!(store.dimension_handle_set(F1, template), Ok(dims(&[X, Z])));
    assert_eq!(store.dimension_handle_set(F1, specification), Ok(dims(&[Y])));
    assert_eq!(kind(store.dimension_handle_set(F2, template)), ExceptionKind::InvalidRegion);
    assert_eq!(kind(store.dimension_handle_set(F1, RegionHandle(99))), ExceptionKind::InvalidRegion);
}

// ---------------------------------------------------------------------------------------------------
// Commit Region Modifications (9.3)

#[test]
fn commit_turns_a_template_into_a_specification() {
    let mut store = new_store();
    let region = store.create_region(F1, &dims(&[X, Y])).unwrap();
    let (x, y) = (DimensionHandle(X), DimensionHandle(Y));
    store.set_range_bounds(F1, region, x, 5, 10).unwrap();
    store.set_range_bounds(F1, region, y, 0, 1).unwrap();

    let report = store.commit_region_modifications(F1, &set(&[region])).unwrap();
    assert_eq!(report.modified, set(&[region]));
    assert!(report.affected.is_empty());
    assert!(store.is_specification(region));
    assert_eq!(store.get_range_bounds(F1, region, x), Ok(range(5, 10)));
    assert_eq!(store.get_range_bounds(F1, region, y), Ok(range(0, 1)));
    assert_eq!(store.pending_range_bounds(region, x), None);
    assert_eq!(store.pending_range_bounds(region, y), None);
    // Neither Set Range Bounds nor the commit changes the specified dimensions (9.1.3.1 c).
    assert_eq!(store.dimension_handle_set(F1, region), Ok(dims(&[X, Y])));

    // Committing again without pending bounds is accepted and changes nothing.
    assert_eq!(store.commit_region_modifications(F1, &set(&[region])), Ok(CommitReport::default()));
}

#[test]
fn commit_of_a_region_without_dimensions_and_of_an_empty_set() {
    let mut store = new_store();
    let region = store.create_region(F1, &dims(&[])).unwrap();
    assert_eq!(store.commit_region_modifications(F1, &set(&[])), Ok(CommitReport::default()));
    assert!(!store.is_specification(region));

    let report = store.commit_region_modifications(F1, &set(&[region])).unwrap();
    assert_eq!(report.modified, set(&[region]));
    assert!(store.is_specification(region));
    assert_eq!(store.dimension_handle_set(F1, region), Ok(dims(&[])));
}

#[test]
fn commit_refuses_incomplete_templates_and_keeps_their_pending_bounds() {
    let mut store = new_store();
    let region = store.create_region(F1, &dims(&[X, Y])).unwrap();
    let (x, y) = (DimensionHandle(X), DimensionHandle(Y));
    let regions = set(&[region]);

    assert_eq!(kind(store.commit_region_modifications(F1, &regions)), ExceptionKind::InvalidRegion);
    store.set_range_bounds(F1, region, x, 5, 10).unwrap();
    assert_eq!(kind(store.commit_region_modifications(F1, &regions)), ExceptionKind::InvalidRegion);
    assert!(!store.is_specification(region));
    // The bounds set so far stay pending (9.1.3.1 h) and take effect with a later commit.
    assert_eq!(store.pending_range_bounds(region, x), Some(range(5, 10)));

    store.set_range_bounds(F1, region, y, 1, 2).unwrap();
    assert_eq!(store.commit_region_modifications(F1, &regions).unwrap().modified, regions);
    assert_eq!(store.get_range_bounds(F1, region, x), Ok(range(5, 10)));
    assert_eq!(store.get_range_bounds(F1, region, y), Ok(range(1, 2)));
}

#[test]
fn commit_exceptions_in_precedence_order_without_partial_effect() {
    let mut store = new_store();
    let x = DimensionHandle(X);
    let good = spec(&mut store, F1, &[(X, 0, 10)]);
    store.set_range_bounds(F1, good, x, 20, 30).unwrap();
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    let foreign = spec(&mut store, F2, &[(X, 0, 10)]);
    let foreign_template = store.create_region(F2, &dims(&[X])).unwrap();
    let unknown = RegionHandle(99);
    let untouched = store.clone();
    let mut commit = |regions: &[RegionHandle]| kind(store.commit_region_modifications(F1, &set(regions)));

    assert_eq!(commit(&[good, unknown]), ExceptionKind::InvalidRegion);
    assert_eq!(commit(&[good, template]), ExceptionKind::InvalidRegion);
    assert_eq!(commit(&[good, foreign]), ExceptionKind::RegionNotCreatedByThisFederate);
    // InvalidRegion has the higher precedence, wherever the regions are in the set.
    assert_eq!(commit(&[foreign, unknown]), ExceptionKind::InvalidRegion);
    assert_eq!(commit(&[template, foreign]), ExceptionKind::InvalidRegion);
    assert_eq!(commit(&[foreign_template]), ExceptionKind::InvalidRegion);

    // The valid region of a refused set was not committed.
    assert_eq!(store, untouched);
    assert_eq!(store.get_range_bounds(F1, good, x), Ok(range(0, 10)));
    assert_eq!(store.pending_range_bounds(good, x), Some(range(20, 30)));
}

#[test]
fn modifications_of_a_specification_wait_for_the_commit() {
    let mut store = new_store();
    let class = avail(&[X, Y]);
    let (x, y) = (DimensionHandle(X), DimensionHandle(Y));
    let update = spec(&mut store, F1, &[(X, 0, 10), (Y, 0, 10)]);
    let subscription = spec(&mut store, F2, &[(X, 50, 60), (Y, 0, 10)]);
    assert!(!pair(&store, &class, update, subscription));

    // Moving the update region onto the subscription region is pending first.
    store.set_range_bounds(F1, update, x, 55, 56).unwrap();
    assert_eq!(store.get_range_bounds(F1, update, x), Ok(range(0, 10)));
    assert_eq!(store.pending_range_bounds(update, x), Some(range(55, 56)));
    assert_eq!(store.realization_extent(update, &class), Some(extent(&[(X, 0, 10), (Y, 0, 10)])));
    assert!(!pair(&store, &class, update, subscription));

    let report = store.commit_region_modifications(F1, &set(&[update])).unwrap();
    assert_eq!(report.modified, set(&[update]));
    assert_eq!(store.get_range_bounds(F1, update, x), Ok(range(55, 56)));
    // The dimension without pending bounds keeps its range.
    assert_eq!(store.get_range_bounds(F1, update, y), Ok(range(0, 10)));
    assert_eq!(store.pending_range_bounds(update, x), None);
    assert_eq!(store.realization_extent(update, &class), Some(extent(&[(X, 55, 56), (Y, 0, 10)])));
    assert!(pair(&store, &class, update, subscription));

    // Committing the bounds a range already has is not a modification.
    store.set_range_bounds(F1, update, x, 55, 56).unwrap();
    assert_eq!(store.commit_region_modifications(F1, &set(&[update])), Ok(CommitReport::default()));
    assert_eq!(store.pending_range_bounds(update, x), None);
}

#[test]
fn commit_reports_the_usages_of_modified_regions_only() {
    let mut store = new_store();
    let x = DimensionHandle(X);
    let moved = spec(&mut store, F1, &[(X, 0, 10)]);
    let unchanged = spec(&mut store, F1, &[(X, 0, 10)]);
    let unused = spec(&mut store, F1, &[(X, 0, 10)]);
    let (update, subscription, interaction) =
        (update_usage(7, 1), attribute_subscription(3, 1), interaction_subscription(4));
    store.register_usage(moved, update).unwrap();
    store.register_usage(moved, subscription).unwrap();
    store.register_usage(unchanged, interaction).unwrap();
    store.set_range_bounds(F1, moved, x, 1, 2).unwrap();
    store.set_range_bounds(F1, unused, x, 1, 2).unwrap();

    let report = store.commit_region_modifications(F1, &set(&[moved, unchanged, unused])).unwrap();
    assert_eq!(report.modified, set(&[moved, unused]));
    assert_eq!(report.affected, BTreeSet::from([update, subscription]));
    // The associations themselves are not touched by a commit.
    assert_eq!(store.usages(moved).collect::<Vec<_>>(), [update, subscription]);
    assert_eq!(store.usages(unchanged).collect::<Vec<_>>(), [interaction]);
}

// ---------------------------------------------------------------------------------------------------
// Delete Region (9.4), usage tracking, resign

#[test]
fn delete_region_removes_templates_and_specifications() {
    let mut store = new_store();
    let x = DimensionHandle(X);
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    let specification = spec(&mut store, F1, &[(X, 0, 1)]);
    assert_eq!(store.delete_region(F1, template), Ok(()));
    assert_eq!(store.delete_region(F1, specification), Ok(()));
    assert!(store.is_empty());
    assert_eq!(store.regions_of(F1).count(), 0);

    // The handles designate nothing any more, in every service.
    assert_eq!(kind(store.delete_region(F1, template)), ExceptionKind::InvalidRegion);
    assert_eq!(kind(store.get_range_bounds(F1, specification, x)), ExceptionKind::InvalidRegion);
    assert_eq!(kind(store.set_range_bounds(F1, specification, x, 0, 1)), ExceptionKind::InvalidRegion);
    assert_eq!(kind(store.dimension_handle_set(F1, template)), ExceptionKind::InvalidRegion);
    let commit = store.commit_region_modifications(F1, &set(&[specification]));
    assert_eq!(kind(commit), ExceptionKind::InvalidRegion);
    // Handles are not reused.
    assert_eq!(store.create_region(F1, &dims(&[X])), Ok(RegionHandle(3)));
}

#[test]
fn delete_region_exceptions_in_precedence_order() {
    let mut store = new_store();
    let own = spec(&mut store, F1, &[(X, 0, 1)]);
    let foreign = spec(&mut store, F2, &[(X, 0, 1)]);
    let usage = update_usage(1, 1);
    store.register_usage(own, usage).unwrap();
    store.register_usage(foreign, usage).unwrap();
    let untouched = store.clone();
    let in_use = ExceptionKind::RegionInUseForUpdateOrSubscription;

    let error = store.delete_region(F1, own).unwrap_err();
    assert_eq!(error.kind, in_use);
    assert!(error.message.contains("object instance 1"), "{}", error.message);
    // A used region of another federate: the creator check comes first.
    assert_eq!(kind(store.delete_region(F1, foreign)), ExceptionKind::RegionNotCreatedByThisFederate);
    assert_eq!(kind(store.delete_region(F1, RegionHandle(99))), ExceptionKind::InvalidRegion);
    assert_eq!(store, untouched);

    // Each of the three kinds of use blocks the deletion until it is released.
    for usage in [update_usage(2, 2), attribute_subscription(1, 2), interaction_subscription(3)] {
        let region = spec(&mut store, F1, &[]);
        store.register_usage(region, usage).unwrap();
        assert_eq!(kind(store.delete_region(F1, region)), in_use, "{usage}");
        assert!(store.unregister_usage(region, usage));
        assert_eq!(store.delete_region(F1, region), Ok(()));
    }
    assert!(store.unregister_usage(own, usage));
    assert_eq!(store.delete_region(F1, own), Ok(()));
    assert!(store.contains(foreign));
}

#[test]
fn usages_are_registered_per_region() {
    let mut store = new_store();
    let a = spec(&mut store, F1, &[(X, 0, 1)]);
    let b = spec(&mut store, F1, &[(X, 0, 1)]);
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    let (first, second, third) = (update_usage(10, 1), update_usage(10, 2), update_usage(11, 1));
    let subscription = attribute_subscription(5, 1);

    assert!(!store.is_in_use(a));
    assert_eq!(store.register_usage(a, first), Ok(true));
    assert_eq!(store.register_usage(a, first), Ok(false));
    assert_eq!(store.register_usage(a, second), Ok(true));
    assert_eq!(store.register_usage(a, subscription), Ok(true));
    assert_eq!(store.register_usage(b, first), Ok(true));
    assert_eq!(store.register_usage(b, third), Ok(true));
    assert!(store.is_in_use(a));
    assert!(store.is_in_use(b));
    assert_eq!(store.usages(a).collect::<Vec<_>>(), [first, second, subscription]);
    assert_eq!(store.usages(RegionHandle(99)).count(), 0);

    // Only region specifications can be used.
    assert_eq!(kind(store.register_usage(template, first)), ExceptionKind::RTIinternalError);
    assert_eq!(kind(store.register_usage(RegionHandle(99), first)), ExceptionKind::RTIinternalError);
    assert!(!store.is_in_use(template));
    assert!(!store.is_in_use(RegionHandle(99)));

    assert!(store.unregister_usage(a, second));
    assert!(!store.unregister_usage(a, second));
    assert!(!store.unregister_usage(RegionHandle(99), second));

    // An object instance goes away: all its update usages go, on every region.
    assert_eq!(store.unregister_object(ObjectInstanceHandle(10)), 2);
    assert_eq!(store.usages(a).collect::<Vec<_>>(), [subscription]);
    assert_eq!(store.usages(b).collect::<Vec<_>>(), [third]);
    assert_eq!(store.unregister_object(ObjectInstanceHandle(10)), 0);

    assert!(store.unregister_usage(b, third));
    assert!(!store.is_in_use(b));
    assert_eq!(store.delete_region(F1, b), Ok(()));
}

#[test]
fn remove_federate_removes_all_its_regions() {
    let mut store = new_store();
    let class = avail(&[X]);
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    let used = spec(&mut store, F1, &[(X, 0, 10)]);
    let other = spec(&mut store, F2, &[(X, 0, 10)]);
    store.register_usage(used, update_usage(1, 1)).unwrap();
    store.register_usage(other, attribute_subscription(1, 1)).unwrap();
    assert!(store.regions_overlap(used, &class, other, &class));

    // Resign: templates and specifications go, used or not.
    assert_eq!(store.remove_federate(F1), set(&[template, used]));
    assert_eq!(store.len(), 1);
    assert_eq!(store.regions_of(F1).count(), 0);
    assert!(!store.contains(template));
    assert!(!store.contains(used));
    assert!(!store.is_in_use(used));

    // The regions of the other federate are untouched.
    assert!(store.is_in_use(other));
    assert_eq!(store.get_range_bounds(F2, other, DimensionHandle(X)), Ok(range(0, 10)));

    // A removed region overlaps nothing and is an invalid argument.
    assert!(!store.regions_overlap(used, &class, other, &class));
    let (gone, kept) = (set(&[used]), set(&[other]));
    assert!(!store.overlaps(UsedRegions::set(&gone, &class), UsedRegions::set(&kept, &class)));
    let service = RegionService::SendInteractionWithRegions;
    assert_eq!(kind(store.validate_regions(F1, service, [used], &class)), ExceptionKind::InvalidRegion);

    assert!(store.remove_federate(F1).is_empty());
    assert!(store.remove_federate(FederateHandle(9)).is_empty());
    assert_eq!(store.create_region(F1, &dims(&[X])), Ok(RegionHandle(4)));
}

// ---------------------------------------------------------------------------------------------------
// region arguments of 9.5 to 9.13

#[test]
fn region_services_know_their_clause_and_context_rule() {
    let clauses: Vec<_> = RegionService::ALL.iter().map(|service| service.clause()).collect();
    assert_eq!(clauses, ["9.5", "9.6", "9.7", "9.8", "9.9", "9.10", "9.11", "9.12", "9.13"]);
    let checking: Vec<_> = RegionService::ALL
        .iter()
        .filter(|service| service.checks_region_context())
        .map(|service| service.clause())
        .collect();
    assert_eq!(checking, ["9.5", "9.6", "9.8", "9.10", "9.12", "9.13"]);
}

#[test]
fn validate_regions_for_every_service() {
    let mut store = new_store();
    let class = avail(&[X, Y]);
    let inside = spec(&mut store, F1, &[(X, 0, 1)]);
    let whole = spec(&mut store, F1, &[(X, 0, 1), (Y, 0, 1)]);
    let no_dimension = spec(&mut store, F1, &[]);
    let outside = spec(&mut store, F1, &[(X, 0, 1), (Z, 0, 1)]);
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    store.set_range_bounds(F1, template, DimensionHandle(X), 0, 1).unwrap();
    let foreign = spec(&mut store, F2, &[(X, 0, 1)]);
    let foreign_outside = spec(&mut store, F2, &[(Z, 0, 1)]);
    let unknown = RegionHandle(99);
    let untouched = store.clone();
    let not_created = ExceptionKind::RegionNotCreatedByThisFederate;

    for service in RegionService::ALL {
        let check =
            |regions: &[RegionHandle]| store.validate_regions(F1, service, regions.iter().copied(), &class);
        assert_eq!(check(&[]), Ok(()), "{service:?}");
        assert_eq!(check(&[inside, whole, no_dimension]), Ok(()), "{service:?}");

        assert_eq!(kind(check(&[inside, unknown])), ExceptionKind::InvalidRegion, "{service:?}");
        assert_eq!(kind(check(&[inside, template])), ExceptionKind::InvalidRegion, "{service:?}");
        assert_eq!(kind(check(&[inside, foreign])), not_created, "{service:?}");

        // Only the services that create realizations compare the dimensions with the class.
        let context = check(&[inside, outside]);
        if service.checks_region_context() {
            assert_eq!(kind(context), ExceptionKind::InvalidRegionContext, "{service:?}");
        } else {
            assert_eq!(context, Ok(()), "{service:?}");
        }

        // The precedence holds over the whole argument, whatever the order of the regions.
        assert_eq!(kind(check(&[outside, foreign, unknown])), ExceptionKind::InvalidRegion, "{service:?}");
        assert_eq!(kind(check(&[outside, foreign_outside, template])), ExceptionKind::InvalidRegion);
        assert_eq!(kind(check(&[outside, foreign_outside])), not_created, "{service:?}");
        assert_eq!(kind(check(&[outside, foreign])), not_created, "{service:?}");

        assert_eq!(store.validate_regions(F2, service, [foreign], &class), Ok(()), "{service:?}");
    }
    assert_eq!(store, untouched);
}

#[test]
fn validate_regions_for_classes_without_dimensions_and_for_pair_lists() {
    let mut store = new_store();
    let none = avail(&[]);
    let no_dimension = spec(&mut store, F1, &[]);
    let with_dimension = spec(&mut store, F1, &[(X, 0, 1)]);
    let register = RegionService::RegisterObjectInstanceWithRegions;
    let unassociate = RegionService::UnassociateRegionsForUpdates;

    // A region without dimensions fits any class; any other region needs its dimensions in the class.
    assert_eq!(store.validate_regions(F1, register, [no_dimension], &none), Ok(()));
    let context = store.validate_regions(F1, register, [with_dimension], &none);
    assert_eq!(kind(context), ExceptionKind::InvalidRegionContext);
    assert_eq!(store.validate_regions(F1, unassociate, [with_dimension], &none), Ok(()));

    // All pairs of an attribute set / region set pair list are validated together.
    let class = avail(&[X]);
    let foreign = spec(&mut store, F2, &[(X, 0, 1)]);
    let pairs: [convert::AttributeRegionPair; 3] = [
        ([AttributeHandle(1)].into(), set(&[with_dimension])),
        ([AttributeHandle(2)].into(), set(&[])),
        ([AttributeHandle(3)].into(), set(&[no_dimension, foreign])),
    ];
    let all = pairs.iter().flat_map(|(_, regions)| regions.iter().copied());
    let result = store.validate_regions(F1, register, all, &class);
    assert_eq!(kind(result), ExceptionKind::RegionNotCreatedByThisFederate);
    let own = pairs[..2].iter().flat_map(|(_, regions)| regions.iter().copied());
    assert_eq!(store.validate_regions(F1, register, own, &class), Ok(()));
}

// ---------------------------------------------------------------------------------------------------
// overlap of ranges (9.1.4)

#[test]
fn ranges_overlap_as_semi_open_intervals() {
    let cases = [
        ((0, 10), (10, 20), false), // touching
        ((0, 10), (9, 20), true),
        ((0, 10), (0, 10), true), // identical
        ((0, 10), (0, 1), true),  // equal lower bounds
        ((0, 10), (3, 4), true),  // nested
        ((0, 1), (1, 2), false),  // neighbours of width one
        ((5, 6), (5, 6), true),
        ((0, 5), (7, 9), false), // apart
        ((0, u32::MAX), (u32::MAX - 1, u32::MAX), true),
        ((0, u32::MAX - 1), (u32::MAX - 1, u32::MAX), false),
    ];
    for ((a_lower, a_upper), (b_lower, b_upper), expected) in cases {
        let (a, b) = (range(a_lower, a_upper), range(b_lower, b_upper));
        assert_eq!(ranges_overlap(a, b), expected, "{a:?} {b:?}");
        assert_eq!(ranges_overlap(b, a), expected, "{b:?} {a:?}");
        // A grid of width one or zero is the strict comparison.
        assert_eq!(ranges_overlap_on_grid(a, b, 1), expected, "{a:?} {b:?}");
        assert_eq!(ranges_overlap_on_grid(b, a, 0), expected, "{b:?} {a:?}");
    }
}

#[test]
fn ranges_overlap_exactly_when_they_share_a_value() {
    let ranges = small_ranges(7);
    assert_eq!(ranges.len(), 28);
    for a in &ranges {
        for b in &ranges {
            let shared = (a.lower()..a.upper()).any(|value| (b.lower()..b.upper()).contains(&value));
            assert_eq!(ranges_overlap(*a, *b), shared, "{a:?} {b:?}");
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// overlap of regions and region sets (9.1.3.1, 9.1.4)

#[test]
fn regions_overlap_in_one_dimension() {
    let mut store = new_store();
    let class = avail(&[X]);
    let a = spec(&mut store, F1, &[(X, 10, 20)]);
    let cases = [
        ((20, 30), false), // touching above
        ((0, 10), false),  // touching below
        ((19, 30), true),
        ((0, 11), true),
        ((12, 13), true),  // nested
        ((0, 100), true),  // enclosing
        ((10, 20), true),  // identical
        ((10, 11), true),  // equal lower bounds
        ((40, 50), false), // apart
    ];
    for ((lower, upper), expected) in cases {
        let b = spec(&mut store, F2, &[(X, lower, upper)]);
        assert_eq!(pair(&store, &class, a, b), expected, "[{lower}, {upper})");
    }
    assert!(pair(&store, &class, a, a));
}

#[test]
fn regions_overlap_only_when_every_common_dimension_overlaps() {
    let mut store = new_store();
    let class = avail(&[X, Y, Z]);
    let a = spec(&mut store, F1, &[(X, 0, 10), (Y, 0, 10), (Z, 0, 10)]);
    let everywhere = spec(&mut store, F2, &[(X, 5, 6), (Y, 9, 20), (Z, 0, 50)]);
    let apart_in_y = spec(&mut store, F2, &[(X, 5, 6), (Y, 10, 20), (Z, 0, 50)]);
    let apart_in_z = spec(&mut store, F2, &[(X, 5, 6), (Y, 9, 20), (Z, 10, 50)]);
    assert!(pair(&store, &class, a, everywhere));
    assert!(!pair(&store, &class, a, apart_in_y));
    assert!(!pair(&store, &class, a, apart_in_z));
}

#[test]
fn unspecified_dimensions_take_the_default_range_of_the_fdd() {
    let mut store = new_store();
    let class = avail(&[X, Y]);
    // Different dimension sets: each side gets the default range of the dimension it leaves out.
    let in_x = spec(&mut store, F1, &[(X, 0, 10)]);
    let in_y_hit = spec(&mut store, F2, &[(Y, 15, 30)]);
    let in_y_touching = spec(&mut store, F2, &[(Y, 20, 30)]);
    let in_y_below = spec(&mut store, F2, &[(Y, 0, 10)]);
    assert_eq!(store.realization_extent(in_x, &class), Some(extent(&[(X, 0, 10), (Y, 10, 20)])));
    assert_eq!(store.realization_extent(in_y_hit, &class), Some(extent(&[(X, 0, 100), (Y, 15, 30)])));
    assert!(pair(&store, &class, in_x, in_y_hit));
    assert!(!pair(&store, &class, in_x, in_y_touching));
    assert!(!pair(&store, &class, in_x, in_y_below));

    // Only available dimensions of the class are added.
    assert_eq!(store.realization_extent(in_x, &avail(&[X])), Some(extent(&[(X, 0, 10)])));

    // No value when unspecified in the FDD: the whole dimension. A single value: that value.
    let wide = avail(&[X, V, P]);
    assert_eq!(store.realization_extent(in_x, &wide), Some(extent(&[(X, 0, 10), (V, 0, 10), (P, 3, 4)])));
    let at_three = spec(&mut store, F2, &[(P, 3, 4)]);
    let at_four = spec(&mut store, F2, &[(P, 4, 5)]);
    assert!(pair(&store, &wide, in_x, at_three));
    assert!(!pair(&store, &wide, in_x, at_four));

    assert_eq!(store.realization_extent(RegionHandle(99), &class), None);
}

#[test]
fn excluded_dimensions_are_left_out_of_realizations() {
    let mut store = new_store();
    let class = avail(&[X, Z, W]);
    let in_x = spec(&mut store, F1, &[(X, 0, 10)]);
    let in_x_and_z = spec(&mut store, F2, &[(X, 5, 6), (Z, 40, 50)]);
    assert_eq!(store.realization_extent(in_x, &class), Some(extent(&[(X, 0, 10)])));
    // The only common dimension is X: the range in Z does not filter.
    assert!(pair(&store, &class, in_x, in_x_and_z));

    // No dimension in common: no overlap.
    let in_z = spec(&mut store, F1, &[(Z, 0, 50)]);
    let in_w = spec(&mut store, F2, &[(W, 0, 10)]);
    assert!(!pair(&store, &avail(&[Z, W]), in_z, in_w));
    // With X available both realizations get its default range and meet there.
    assert!(pair(&store, &class, in_z, in_w));
}

#[test]
fn regions_without_specified_dimensions() {
    let mut store = new_store();
    let empty = spec(&mut store, F1, &[]);
    let other_empty = spec(&mut store, F2, &[]);
    let in_x = spec(&mut store, F2, &[(X, 0, 10)]);
    let in_y_low = spec(&mut store, F2, &[(Y, 0, 5)]);
    let in_y_default = spec(&mut store, F2, &[(Y, 19, 30)]);

    // A class with default ranges: the realization consists of exactly these.
    let class = avail(&[X, Y]);
    assert_eq!(store.realization_extent(empty, &class), Some(extent(&[(X, 0, 100), (Y, 10, 20)])));
    assert!(pair(&store, &class, empty, in_x));
    assert!(!pair(&store, &class, empty, in_y_low));
    assert!(pair(&store, &class, empty, in_y_default));
    assert!(pair(&store, &class, empty, other_empty));
    assert!(store.region_overlaps_default(empty, &class));

    // A class whose dimensions are all excluded, or a class without dimensions: a realization without
    // dimensions, which overlaps nothing, not itself and not the default region (9.1.3.1 g).
    for class in [avail(&[Z, W]), avail(&[])] {
        assert_eq!(store.realization_extent(empty, &class), Some(Extent::new()));
        assert!(!pair(&store, &class, empty, other_empty));
        assert!(!pair(&store, &class, empty, empty));
        assert!(!store.region_overlaps_default(empty, &class));
        let regions = set(&[empty, other_empty]);
        let (used, default_region) =
            (UsedRegions::set(&regions, &class), UsedRegions::default_region(&class));
        assert!(!store.overlaps(used, default_region));
        assert!(!store.overlaps(default_region, used));
    }
}

#[test]
fn region_sets_overlap_when_one_pair_of_regions_does() {
    let mut store = new_store();
    let class = avail(&[X]);
    let u1 = spec(&mut store, F1, &[(X, 0, 10)]);
    let u2 = spec(&mut store, F1, &[(X, 20, 30)]);
    let s1 = spec(&mut store, F2, &[(X, 10, 20)]);
    let s2 = spec(&mut store, F2, &[(X, 29, 40)]);
    let s3 = spec(&mut store, F2, &[(X, 50, 60)]);
    let template = store.create_region(F2, &dims(&[X])).unwrap();
    store.set_range_bounds(F2, template, DimensionHandle(X), 0, 100).unwrap();
    let unknown = RegionHandle(99);
    let test = |updates: &[RegionHandle], subscriptions: &[RegionHandle]| {
        let (updates, subscriptions) = (set(updates), set(subscriptions));
        store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&subscriptions, &class))
    };

    assert!(test(&[u1, u2], &[s1, s2, s3]));
    assert!(test(&[u2], &[s2]));
    assert!(!test(&[u1], &[s1, s2, s3]));
    assert!(!test(&[u1, u2], &[s1, s3]));

    // An empty set has no region that could overlap.
    assert!(!test(&[], &[s1, s2]));
    assert!(!test(&[u1], &[]));
    assert!(!test(&[], &[]));

    // Templates and unknown handles are skipped.
    assert!(!test(&[u1], &[template, unknown]));
    assert!(!test(&[template, unknown], &[s1]));
    assert!(test(&[u2, unknown], &[template, s2]));
    assert!(!store.regions_overlap(u1, &class, template, &class));
    assert!(!store.regions_overlap(unknown, &class, s1, &class));
    assert!(!store.region_overlaps_default(template, &class));
    assert!(!store.region_overlaps_default(unknown, &class));
}

#[test]
fn default_region_on_one_side_or_on_both() {
    let mut store = new_store();
    let class = avail(&[X, Z]);
    let in_x = spec(&mut store, F1, &[(X, 0, 1)]);
    let in_z = spec(&mut store, F1, &[(Z, 49, 50)]);
    let no_dimension = spec(&mut store, F1, &[]);
    let template = store.create_region(F1, &dims(&[X])).unwrap();
    let default_region = UsedRegions::default_region(&class);
    assert!(default_region.regions().is_none());
    assert_eq!(default_region.available(), &class);

    // No regions on both sides.
    assert!(store.overlaps(default_region, default_region));
    let no_dimensions = avail(&[]);
    assert!(store.overlaps(UsedRegions::new(None, &no_dimensions), UsedRegions::new(None, &no_dimensions)));

    // No regions on one side: the default region overlaps every realization that has a dimension.
    for region in [in_x, in_z, no_dimension] {
        let one = set(&[region]);
        let used = UsedRegions::new(Some(&one), &class);
        assert_eq!(used.regions(), Some(&one));
        assert!(store.overlaps(default_region, used), "{region}");
        assert!(store.overlaps(used, default_region), "{region}");
        assert!(store.region_overlaps_default(region, &class), "{region}");
    }

    // An empty set, templates and unknown handles do not overlap the default region.
    for regions in [set(&[]), set(&[template]), set(&[RegionHandle(99)])] {
        assert!(!store.overlaps(default_region, UsedRegions::set(&regions, &class)));
        assert!(!store.overlaps(UsedRegions::set(&regions, &class), default_region));
    }

    // A region with every dimension of the FDD at its whole interval behaves like the default region
    // (9.1.1 f).
    let whole: Vec<(u32, u32, u32)> = store
        .dimensions()
        .handles()
        .map(|dimension| (dimension.0, 0, store.dimensions().upper_bound(dimension).unwrap()))
        .collect();
    let explicit = spec(&mut store, F2, &whole);
    let all = avail(&[X, Y, Z, W, V, P]);
    for class in [&class, &avail(&[Z, W]), &avail(&[])] {
        for region in [in_x, in_z, no_dimension] {
            let expected = store.region_overlaps_default(region, class);
            assert_eq!(store.regions_overlap(region, class, explicit, &all), expected, "{region} {class:?}");
            assert_eq!(store.regions_overlap(explicit, &all, region, class), expected, "{region} {class:?}");
        }
    }
    assert!(!store.region_overlaps_default(no_dimension, &avail(&[Z, W])));
    assert!(store.region_overlaps_default(in_z, &avail(&[Z, W])));
}

/// The internal point of 11.4.1 h gives the answers of a committed region specification with the same
/// single range, on either side, live and as a queued copy.
#[test]
fn an_internal_point_behaves_like_the_equivalent_region_specification() {
    let mut store = new_store();
    let point = (DimensionHandle(W), range(7, 8));
    let equivalent = set(&[spec(&mut store, F1, &[(W, 7, 8)])]);
    let others = [
        set(&[spec(&mut store, F2, &[(W, 7, 8)])]),
        set(&[spec(&mut store, F2, &[(W, 8, 9)])]),
        set(&[spec(&mut store, F2, &[(W, 0, 100), (X, 5, 6)])]),
        set(&[spec(&mut store, F2, &[(X, 5, 6)])]),
        set(&[spec(&mut store, F2, &[(W, 8, 9)]), spec(&mut store, F2, &[(W, 6, 8)])]),
        set(&[spec(&mut store, F2, &[])]),
        set(&[]),
    ];
    for class in [avail(&[W]), avail(&[X, W]), avail(&[X, Y, Z, W]), avail(&[])] {
        let as_point = UsedRegions::point(point, &class);
        let as_set = UsedRegions::set(&equivalent, &class);
        assert!(as_point.regions().is_none());
        assert_eq!(store.sent_regions(as_point), store.sent_regions(as_set), "{class:?}");
        assert_eq!(store.conveyed_regions(as_point), store.conveyed_regions(as_set), "{class:?}");
        let sent = store.sent_regions(as_point);
        let mut sides: Vec<UsedRegions<'_>> =
            others.iter().map(|other| UsedRegions::set(other, &class)).collect();
        sides.extend([UsedRegions::default_region(&class), as_set, as_point]);
        for other in sides {
            let expected = store.overlaps(as_set, other);
            assert_eq!(store.overlaps(as_point, other), expected, "{class:?} {other:?}");
            assert_eq!(store.overlaps(other, as_point), expected, "{class:?} {other:?}");
            assert_eq!(store.sent_regions_overlap(&sent, other), expected, "{class:?} {other:?}");
        }
    }
    // The point is the only range of its dimension that reaches a subscriber of a neighbouring point.
    let class = avail(&[W]);
    assert!(store.overlaps(UsedRegions::point(point, &class), UsedRegions::set(&others[0], &class)));
    assert!(!store.overlaps(UsedRegions::point(point, &class), UsedRegions::set(&others[1], &class)));
}

#[test]
fn update_and_subscription_may_belong_to_different_classes() {
    let mut store = new_store();
    // A subclass with the dimensions X and Y is updated, the subscription is at the superclass with X.
    let subclass = avail(&[X, Y]);
    let superclass = avail(&[X]);
    let update_in_y = spec(&mut store, F1, &[(Y, 0, 5)]);
    let update_in_x = spec(&mut store, F1, &[(X, 50, 60)]);
    let near = spec(&mut store, F2, &[(X, 55, 56)]);
    let far = spec(&mut store, F2, &[(X, 0, 10)]);

    assert!(store.regions_overlap(update_in_y, &subclass, near, &superclass));
    assert!(store.regions_overlap(update_in_y, &subclass, far, &superclass));
    assert!(store.regions_overlap(update_in_x, &subclass, near, &superclass));
    assert!(!store.regions_overlap(update_in_x, &subclass, far, &superclass));
    // The same subscription at the subclass would get the default range of Y and miss the update.
    assert!(!store.regions_overlap(update_in_y, &subclass, near, &subclass));

    let (updates, subscriptions) = (set(&[update_in_x]), set(&[far, near]));
    assert!(
        store.overlaps(UsedRegions::set(&updates, &subclass), UsedRegions::set(&subscriptions, &superclass))
    );
    let far_only = set(&[far]);
    assert!(!store.overlaps(UsedRegions::set(&updates, &subclass), UsedRegions::set(&far_only, &superclass)));
}

#[test]
fn large_region_sets_give_the_same_answers() {
    let mut store = new_store();
    let class = avail(&[X]);
    let update = spec(&mut store, F1, &[(X, 90, 91)]);
    let updates = set(&[update]);
    let count = u32::try_from(INLINE_REGIONS).unwrap() + 4;
    let mut subscriptions: BTreeSet<RegionHandle> =
        (0..count).map(|value| spec(&mut store, F2, &[(X, value, value + 1)])).collect();
    assert!(subscriptions.len() > INLINE_REGIONS);
    assert!(!store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&subscriptions, &class)));
    assert!(!store.overlaps(UsedRegions::set(&subscriptions, &class), UsedRegions::set(&updates, &class)));

    // The region with the highest handle decides.
    let last = spec(&mut store, F2, &[(X, 90, 100)]);
    subscriptions.insert(last);
    assert!(store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&subscriptions, &class)));
    assert!(store.overlaps(UsedRegions::set(&subscriptions, &class), UsedRegions::set(&updates, &class)));

    // Exactly at the limit of the stack buffer.
    let few: BTreeSet<RegionHandle> = subscriptions.iter().rev().take(INLINE_REGIONS).copied().collect();
    assert_eq!(few.len(), INLINE_REGIONS);
    assert!(store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&few, &class)));

    // Unknown handles are skipped in large sets too.
    subscriptions.remove(&last);
    subscriptions.insert(RegionHandle(9999));
    assert!(!store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&subscriptions, &class)));
}

#[test]
fn overlap_with_classes_of_a_real_fdd() {
    let fdd = restaurant_fdd();
    let mut store = RegionStore::for_fdd(&fdd);
    let dimension = |name: &str| fdd.dimension_by_name(name).unwrap().0;
    let object_class =
        |name: &str| fdd.object_class_dimensions(fdd.object_class_by_name(name).unwrap()).unwrap();
    let (soda_flavor, bar_quantity) = (dimension("SodaFlavor"), dimension("BarQuantity"));
    let (drink, soda) = (object_class("Food.Drink"), object_class("Food.Drink.Soda"));

    // The update region of a soda names the flavour only; the bar quantity gets its default [0, 1).
    let update = spec(&mut store, F1, &[(soda_flavor, 2, 3)]);
    let expected = extent(&[(bar_quantity, 0, 1), (soda_flavor, 2, 3)]);
    assert_eq!(store.realization_extent(update, soda), Some(expected));
    let near = spec(&mut store, F2, &[(bar_quantity, 0, 5)]);
    let far = spec(&mut store, F2, &[(bar_quantity, 1, 5)]);
    assert!(store.regions_overlap(update, soda, near, drink));
    assert!(!store.regions_overlap(update, soda, far, drink));

    // The flavour is no available dimension of the superclass.
    let subscribe = RegionService::SubscribeObjectClassAttributesWithRegions;
    assert_eq!(store.validate_regions(F1, subscribe, [update], soda), Ok(()));
    let context = store.validate_regions(F1, subscribe, [update], drink);
    assert_eq!(kind(context), ExceptionKind::InvalidRegionContext);

    // MOM: the dimension HLAfederate is excluded when unspecified and has the bound of the RTI.
    let federate = dimension("HLAfederate");
    let mom = object_class("HLAmanager.HLAfederate");
    assert_eq!(mom.len(), 1);
    let point = spec(&mut store, F1, &[(federate, 3, 4)]);
    let same = spec(&mut store, F2, &[(federate, 3, 4)]);
    let other = spec(&mut store, F2, &[(federate, 4, 5)]);
    let unspecified = spec(&mut store, F2, &[]);
    let highest = spec(&mut store, F2, &[(federate, u32::MAX - 1, u32::MAX)]);
    assert!(store.regions_overlap(point, mom, same, mom));
    assert!(!store.regions_overlap(point, mom, other, mom));
    assert!(!store.regions_overlap(point, mom, highest, mom));
    assert_eq!(store.realization_extent(unspecified, mom), Some(Extent::new()));
    assert!(!store.regions_overlap(point, mom, unspecified, mom));
    let (points, unspecified_only) = (set(&[point]), set(&[unspecified]));
    let default_region = UsedRegions::default_region(mom);
    assert!(store.overlaps(UsedRegions::set(&points, mom), default_region));
    assert!(!store.overlaps(default_region, UsedRegions::set(&unspecified_only, mom)));
}

// ---------------------------------------------------------------------------------------------------
// the merging iterators against the definitions

/// A realization by its definition (9.1.3.1 f): the specified ranges, plus the default range of every
/// other available dimension that has one.
fn realization_by_definition(
    store: &RegionStore,
    region: RegionHandle,
    available: &BTreeSet<DimensionId>,
) -> Extent {
    let creator = store.creator(region).unwrap();
    let specified = store.dimension_handle_set(creator, region).unwrap();
    let mut extent: Extent = specified
        .iter()
        .map(|dimension| (*dimension, store.get_range_bounds(creator, region, *dimension).unwrap()))
        .collect();
    for dimension in available.iter().map(|dimension| DimensionHandle(dimension.0)) {
        if !specified.contains(&dimension)
            && let Some(default) = store.dimensions().unspecified_range(dimension)
        {
            extent.insert(dimension, default);
        }
    }
    extent
}

/// Overlap by its definition (9.1.4): a common dimension exists and all common dimensions overlap.
fn overlap_by_definition(a: &Extent, b: &Extent) -> bool {
    let mut common = a.iter().filter_map(|(dimension, range)| b.get(dimension).map(|other| (*range, *other)));
    let mut any = false;
    common.all(|(left, right)| {
        any = true;
        ranges_overlap(left, right)
    }) && any
}

#[test]
fn overlap_agrees_with_the_definition_on_generated_regions() {
    let mut store = new_store();
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |limit: u32| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        u32::try_from((state >> 33) % u64::from(limit)).unwrap()
    };
    let bounds: [u32; 6] = [100, 100, 50, 60, 10, 8];
    let mut regions = Vec::new();
    for index in 0..40 {
        let federate = if index % 2 == 0 { F1 } else { F2 };
        let mask = next(64);
        let mut ranges = Vec::new();
        for (dimension, bound) in (0..).zip(bounds) {
            if mask & (1 << dimension) != 0 {
                let lower = next(bound);
                ranges.push((dimension, lower, lower + 1 + next(bound - lower)));
            }
        }
        regions.push(spec(&mut store, federate, &ranges));
    }
    let classes = [
        avail(&[X, Y, Z, W, V, P]),
        avail(&[X, Y]),
        avail(&[Z, W]),
        avail(&[X, V, P]),
        avail(&[W]),
        avail(&[]),
    ];

    let (mut overlapping, mut total) = (0, 0);
    for update_class in &classes {
        for subscription_class in &classes {
            for update in &regions {
                let a = realization_by_definition(&store, *update, update_class);
                assert_eq!(store.realization_extent(*update, update_class).as_ref(), Some(&a));
                assert_eq!(store.region_overlaps_default(*update, update_class), !a.is_empty());
                for subscription in &regions {
                    let b = realization_by_definition(&store, *subscription, subscription_class);
                    let expected = overlap_by_definition(&a, &b);
                    let actual =
                        store.regions_overlap(*update, update_class, *subscription, subscription_class);
                    assert_eq!(actual, expected, "{a:?} {b:?}");
                    overlapping += usize::from(expected);
                    total += 1;
                }
            }
        }
    }
    assert_eq!(total, 6 * 6 * 40 * 40);
    assert!(overlapping > total / 20, "{overlapping}");
    assert!(overlapping < total - total / 20, "{overlapping}");

    // Region sets: some region of one set overlaps some region of the other.
    for start in 0..30 {
        let updates: BTreeSet<RegionHandle> = regions[start..start + 3].iter().copied().collect();
        let subscriptions: BTreeSet<RegionHandle> = regions[start + 3..start + 10].iter().copied().collect();
        for class in &classes {
            let expected = updates
                .iter()
                .any(|update| subscriptions.iter().any(|s| store.regions_overlap(*update, class, *s, class)));
            let (update, subscription) =
                (UsedRegions::set(&updates, class), UsedRegions::set(&subscriptions, class));
            assert_eq!(store.overlaps(update, subscription), expected, "{updates:?} {subscriptions:?}");
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// Allow Relaxed DDM (9.1.8)

#[test]
fn relaxation_needs_the_switch_and_a_grid() {
    let run = |allow_relaxed_ddm: bool, relaxation: Relaxation| {
        let mut store = RegionStore::new(table(), allow_relaxed_ddm).with_relaxation(relaxation);
        let class = avail(&[X]);
        let a = spec(&mut store, F1, &[(X, 0, 5)]);
        let same_cell = spec(&mut store, F2, &[(X, 5, 10)]);
        let next_cell = spec(&mut store, F2, &[(X, 10, 20)]);
        assert_eq!(store.allow_relaxed_ddm(), allow_relaxed_ddm);
        assert_eq!(store.relaxation(), relaxation);
        (pair(&store, &class, a, same_cell), pair(&store, &class, a, next_cell))
    };
    let grid = Relaxation::Grid { cell: 10 };

    // Switch disabled: strict, whatever is configured.
    assert_eq!(run(false, grid), (false, false));
    assert_eq!(run(false, Relaxation::Exact), (false, false));
    // Switch enabled without a criterion: strict as well (E.9.1.8).
    assert_eq!(run(true, Relaxation::Exact), (false, false));
    // Switch enabled with a grid: ranges that touch inside one cell overlap.
    assert_eq!(run(true, grid), (true, false));
    // A grid of width zero or one is no relaxation.
    assert_eq!(run(true, Relaxation::Grid { cell: 0 }), (false, false));
    assert_eq!(run(true, Relaxation::Grid { cell: 1 }), (false, false));

    assert_eq!(Relaxation::default(), Relaxation::Exact);
    assert_eq!(Relaxation::Exact.cell(), 1);
    assert_eq!(Relaxation::Grid { cell: 0 }.cell(), 1);
    assert_eq!(grid.cell(), 10);
}

#[test]
fn relaxed_overlap_is_a_superset_and_never_reduces_a_range() {
    let ranges = small_ranges(9);
    for cell in 1..=5 {
        for a in &ranges {
            let (lower, upper) = expanded_on_grid(*a, cell);
            assert!(lower <= u64::from(a.lower()), "{a:?} on {cell}");
            assert!(u64::from(a.upper()) <= upper, "{a:?} on {cell}");
            assert_eq!((lower % u64::from(cell), upper % u64::from(cell)), (0, 0), "{a:?} on {cell}");
            for b in &ranges {
                let relaxed = ranges_overlap_on_grid(*a, *b, cell);
                assert!(relaxed || !ranges_overlap(*a, *b), "{a:?} {b:?} on {cell}");
                assert_eq!(relaxed, ranges_overlap_on_grid(*b, *a, cell), "{a:?} {b:?} on {cell}");
                // The relaxed test is the strict test on the widened ranges.
                let (b_lower, b_upper) = expanded_on_grid(*b, cell);
                assert_eq!(relaxed, lower < b_upper && b_lower < upper, "{a:?} {b:?} on {cell}");
            }
        }
    }

    // At the top of the value space the widened bound passes 32 bits without harm.
    let top = range(u32::MAX - 1, u32::MAX);
    let (lower, upper) = expanded_on_grid(top, 1000);
    assert_eq!((lower, upper), (4_294_967_000, 4_294_968_000));
    assert!(ranges_overlap_on_grid(top, range(u32::MAX - 295, u32::MAX - 285), 1000));
    assert!(!ranges_overlap_on_grid(top, range(u32::MAX - 500, u32::MAX - 400), 1000));
}

#[test]
fn relaxed_region_overlap_keeps_the_structural_rules() {
    let mut strict = new_store();
    let mut relaxed = RegionStore::new(table(), true).with_relaxation(Relaxation::Grid { cell: 10 });
    let mut both = |federate: FederateHandle, ranges: &[(u32, u32, u32)]| {
        let region = spec(&mut strict, federate, ranges);
        assert_eq!(spec(&mut relaxed, federate, ranges), region);
        region
    };
    let a = both(F1, &[(X, 0, 5), (Y, 0, 5)]);
    let close = both(F2, &[(X, 5, 9), (Y, 6, 7)]);
    let apart_in_y = both(F2, &[(X, 5, 9), (Y, 10, 11)]);
    let overlapping = both(F2, &[(X, 4, 6), (Y, 4, 6)]);
    let in_z = both(F1, &[(Z, 0, 5)]);
    let in_w = both(F2, &[(W, 3, 4)]);
    let no_dimension = both(F1, &[]);

    let class = avail(&[X, Y]);
    assert!(!pair(&strict, &class, a, close));
    assert!(pair(&relaxed, &class, a, close));
    // Every common dimension must still overlap.
    assert!(!pair(&relaxed, &class, a, apart_in_y));
    assert!(pair(&strict, &class, a, overlapping));
    assert!(pair(&relaxed, &class, a, overlapping));

    // No common dimension, or no dimension at all: no overlap, relaxed or not.
    let excluded = avail(&[Z, W]);
    assert!(!pair(&relaxed, &excluded, in_z, in_w));
    assert!(!pair(&relaxed, &excluded, no_dimension, in_w));
    assert!(!relaxed.region_overlaps_default(no_dimension, &excluded));

    // Whatever overlaps strictly also overlaps relaxed.
    let regions = [a, close, apart_in_y, overlapping, in_z, in_w, no_dimension];
    for class in [class, excluded, avail(&[X, Y, Z, W])] {
        for update in regions {
            for subscription in regions {
                let strictly = pair(&strict, &class, update, subscription);
                assert!(pair(&relaxed, &class, update, subscription) || !strictly, "{update} {subscription}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// conveyed regions (9.1.7)

#[test]
fn conveyed_regions_are_copies_of_the_update_realizations() {
    let mut store = new_store();
    let class = avail(&[X, Y, Z]);
    let in_x = spec(&mut store, F1, &[(X, 1, 2)]);
    let in_z = spec(&mut store, F1, &[(Z, 3, 4)]);
    let no_dimension = spec(&mut store, F1, &[]);
    let regions = set(&[in_x, in_z]);

    // A class without available dimensions: the argument is absent, with or without regions.
    let none = avail(&[]);
    let only_empty = set(&[no_dimension]);
    assert_eq!(store.conveyed_regions(UsedRegions::default_region(&none)), None);
    assert_eq!(store.conveyed_region_set(UsedRegions::default_region(&none)), None);
    assert_eq!(store.conveyed_regions(UsedRegions::set(&only_empty, &none)), None);

    // The default region was used: present and empty.
    assert_eq!(store.conveyed_regions(UsedRegions::default_region(&class)), Some(BTreeSet::new()));
    let wire = store.conveyed_region_set(UsedRegions::default_region(&class));
    assert_eq!(wire, Some(microrti_proto::ConveyedRegionSet { conveyed_regions: Vec::new() }));

    // One copy per region: its specified dimensions and the defaults of the unspecified ones; the
    // excluded dimension Z only where it is specified.
    let copies = store.conveyed_regions(UsedRegions::set(&regions, &class)).unwrap();
    let expected =
        BTreeSet::from([extent(&[(X, 1, 2), (Y, 10, 20)]), extent(&[(X, 0, 100), (Y, 10, 20), (Z, 3, 4)])]);
    assert_eq!(copies, expected);

    // Pending bounds are not conveyed, and a copy does not follow a later commit.
    store.set_range_bounds(F1, in_x, DimensionHandle(X), 50, 60).unwrap();
    assert_eq!(store.conveyed_regions(UsedRegions::set(&regions, &class)), Some(expected.clone()));
    store.commit_region_modifications(F1, &set(&[in_x])).unwrap();
    assert_eq!(copies, expected);
    let after = store.conveyed_regions(UsedRegions::set(&regions, &class)).unwrap();
    assert!(after.contains(&extent(&[(X, 50, 60), (Y, 10, 20)])));
    assert!(!after.contains(&extent(&[(X, 1, 2), (Y, 10, 20)])));
    assert_eq!(after.len(), 2);
}

#[test]
fn conveyed_region_set_on_the_wire() {
    let mut store = new_store();
    let class = avail(&[X, Z]);
    let a = spec(&mut store, F1, &[(X, 1, 2), (Z, 3, 4)]);
    let twin = spec(&mut store, F1, &[(X, 1, 2), (Z, 3, 4)]);
    let no_dimension = spec(&mut store, F1, &[]);
    let template = store.create_region(F1, &dims(&[X])).unwrap();

    // Regions with equal realizations are conveyed once; dimensions in ascending order.
    let regions = set(&[a, twin]);
    let wire = store.conveyed_region_set(UsedRegions::set(&regions, &class)).unwrap();
    assert_eq!(wire.conveyed_regions.len(), 1);
    let pairs: Vec<_> = wire.conveyed_regions[0]
        .dimension_and_range
        .iter()
        .map(|entry| {
            let bounds = entry.range_bounds.as_ref().unwrap();
            (DimensionHandle::from_proto(entry.dimension_handle.as_ref()), bounds.lower, bounds.upper)
        })
        .collect();
    assert_eq!(pairs, [(Some(DimensionHandle(X)), 1, 2), (Some(DimensionHandle(Z)), 3, 4)]);
    let decoded = convert::decode_conveyed_region_set(&wire);
    assert_eq!(decoded, store.conveyed_regions(UsedRegions::set(&regions, &class)));

    // A realization without dimensions is a conveyed region without ranges: not the same as the
    // empty set that stands for the default region.
    let excluded = avail(&[Z]);
    let only_empty = set(&[no_dimension]);
    let wire = store.conveyed_region_set(UsedRegions::set(&only_empty, &excluded)).unwrap();
    assert_eq!(wire.conveyed_regions.len(), 1);
    assert!(wire.conveyed_regions[0].dimension_and_range.is_empty());

    // Templates and unknown handles have no realization.
    let invalid = set(&[template, RegionHandle(99)]);
    assert_eq!(store.conveyed_regions(UsedRegions::set(&invalid, &class)), Some(BTreeSet::new()));
}

// ---------------------------------------------------------------------------------------------------
// state

#[test]
fn state_survives_a_serde_round_trip() {
    let mut store = RegionStore::new(table(), true).with_relaxation(Relaxation::Grid { cell: 4 });
    let (x, z) = (DimensionHandle(X), DimensionHandle(Z));
    let committed = spec(&mut store, F1, &[(X, 1, 2), (W, 5, u32::MAX)]);
    store.set_range_bounds(F1, committed, x, 3, 4).unwrap();
    let template = store.create_region(F2, &dims(&[Y, Z])).unwrap();
    store.set_range_bounds(F2, template, z, 0, 50).unwrap();
    let no_dimension = spec(&mut store, F2, &[]);
    let deleted = spec(&mut store, F2, &[(X, 0, 1)]);
    store.delete_region(F2, deleted).unwrap();
    store.register_usage(committed, update_usage(u64::MAX, 3)).unwrap();
    store.register_usage(committed, attribute_subscription(2, 3)).unwrap();
    store.register_usage(no_dimension, interaction_subscription(9)).unwrap();

    let bytes = postcard::to_stdvec(&store).unwrap();
    let mut restored: RegionStore = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(restored, store);
    assert_eq!(postcard::to_stdvec(&restored).unwrap(), bytes);

    // The restored store answers and continues like the original.
    assert!(restored.allow_relaxed_ddm());
    assert_eq!(restored.relaxation(), Relaxation::Grid { cell: 4 });
    assert_eq!(restored.get_range_bounds(F1, committed, x), Ok(range(1, 2)));
    assert_eq!(restored.pending_range_bounds(committed, x), Some(range(3, 4)));
    assert_eq!(restored.pending_range_bounds(template, z), Some(range(0, 50)));
    assert!(!restored.is_specification(template));
    let in_use = ExceptionKind::RegionInUseForUpdateOrSubscription;
    assert_eq!(kind(restored.delete_region(F1, committed)), in_use);
    assert_eq!(restored.create_region(F1, &dims(&[])), Ok(RegionHandle(5)));
    assert_eq!(store.create_region(F1, &dims(&[])), Ok(RegionHandle(5)));

    let report = restored.commit_region_modifications(F1, &set(&[committed])).unwrap();
    assert_eq!(store.commit_region_modifications(F1, &set(&[committed])), Ok(report.clone()));
    assert_eq!(report.affected.len(), 2);
    assert_eq!(restored, store);
    let bytes = postcard::to_stdvec(&report).unwrap();
    assert_eq!(postcard::from_bytes::<CommitReport>(&bytes).unwrap(), report);
}

#[test]
fn equal_call_sequences_give_equal_stores() {
    let run = || {
        let mut store = new_store();
        let a = spec(&mut store, F2, &[(Y, 3, 9), (X, 1, 2)]);
        let b = spec(&mut store, F1, &[(Z, 0, 50)]);
        store.register_usage(b, interaction_subscription(1)).unwrap();
        store.register_usage(b, update_usage(4, 2)).unwrap();
        store.set_range_bounds(F2, a, DimensionHandle(X), 7, 8).unwrap();
        assert!(store.delete_region(F1, b).is_err());
        store.remove_federate(FederateHandle(3));
        (store, a, b)
    };
    let (first, second) = (run(), run());
    assert_eq!(first, second);
    assert_eq!(postcard::to_stdvec(&first.0).unwrap(), postcard::to_stdvec(&second.0).unwrap());
    // Dimensions are kept in ascending order whatever the order of the calls.
    assert_eq!(first.0.dimension_handle_set(F2, first.1), Ok(dims(&[X, Y])));
}

// ---------------------------------------------------------------------------------------------------
// copies of an update region set for queued messages (8.1.8, 9.1.7)

#[test]
fn sent_regions_decide_like_the_regions_they_were_copied_from() {
    let mut store = new_store();
    let regions = [
        spec(&mut store, F1, &[(X, 0, 10)]),
        spec(&mut store, F1, &[(X, 10, 20), (Y, 0, 5)]),
        spec(&mut store, F1, &[(Y, 15, 30)]),
        spec(&mut store, F1, &[(Z, 3, 4)]),
        spec(&mut store, F1, &[]),
        store.create_region(F1, &dims(&[X])).unwrap(),
    ];
    // The default region, the empty set, every region alone and every pair of regions.
    let mut sets: Vec<Option<BTreeSet<RegionHandle>>> = vec![None, Some(set(&[]))];
    for (index, first) in regions.iter().enumerate() {
        sets.push(Some(set(&[*first])));
        sets.extend(regions[index + 1..].iter().map(|second| Some(set(&[*first, *second]))));
    }
    let classes = [avail(&[X, Y, Z]), avail(&[Y]), avail(&[])];
    let (mut overlapping, mut disjoint) = (0, 0);
    for update_class in &classes {
        for update in &sets {
            let update = UsedRegions::new(update.as_ref(), update_class);
            let sent = store.sent_regions(update);
            assert_eq!(sent.conveyed(), store.conveyed_region_set(update), "{update:?}");
            for subscription_class in &classes {
                for subscription in &sets {
                    let subscription = UsedRegions::new(subscription.as_ref(), subscription_class);
                    let expected = store.overlaps(update, subscription);
                    assert_eq!(
                        store.sent_regions_overlap(&sent, subscription),
                        expected,
                        "{update:?} against {subscription:?}"
                    );
                    if expected {
                        overlapping += 1;
                    } else {
                        disjoint += 1;
                    }
                }
            }
        }
    }
    assert!(overlapping > 500 && disjoint > 500, "{overlapping} overlapping, {disjoint} disjoint");
}

#[test]
fn sent_regions_keep_the_bounds_of_the_send_and_meet_the_subscription_of_now() {
    let mut store = new_store();
    let class = avail(&[X]);
    let update = spec(&mut store, F1, &[(X, 0, 10)]);
    let subscription = spec(&mut store, F2, &[(X, 5, 15)]);
    let (updates, subscriptions) = (set(&[update]), set(&[subscription]));
    let sent = store.sent_regions(UsedRegions::set(&updates, &class));
    assert!(store.sent_regions_overlap(&sent, UsedRegions::set(&subscriptions, &class)));
    let copy = Some(convert::conveyed_region_set([&extent(&[(X, 0, 10)])]));
    assert_eq!(sent.conveyed(), copy);

    // The sender moves its region away: the copy still has the bounds of the send.
    store.set_range_bounds(F1, update, DimensionHandle(X), 50, 60).unwrap();
    store.commit_region_modifications(F1, &updates).unwrap();
    assert!(!store.overlaps(UsedRegions::set(&updates, &class), UsedRegions::set(&subscriptions, &class)));
    assert!(store.sent_regions_overlap(&sent, UsedRegions::set(&subscriptions, &class)));
    // The sender deletes the region, or resigns.
    store.delete_region(F1, update).unwrap();
    assert!(store.sent_regions_overlap(&sent, UsedRegions::set(&subscriptions, &class)));
    assert_eq!(sent.conveyed(), copy);

    // The subscription side is read as it is committed now: pending bounds do not count.
    store.set_range_bounds(F2, subscription, DimensionHandle(X), 20, 30).unwrap();
    assert!(store.sent_regions_overlap(&sent, UsedRegions::set(&subscriptions, &class)));
    store.commit_region_modifications(F2, &subscriptions).unwrap();
    assert!(!store.sent_regions_overlap(&sent, UsedRegions::set(&subscriptions, &class)));
    assert!(store.sent_regions_overlap(&sent, UsedRegions::default_region(&class)));

    // The default region of a class without available dimensions is the default value; a copy
    // survives a snapshot.
    assert_eq!(store.sent_regions(UsedRegions::default_region(&avail(&[]))), SentRegions::default());
    assert_eq!(SentRegions::default().conveyed(), None);
    let bytes = postcard::to_stdvec(&sent).unwrap();
    assert_eq!(postcard::from_bytes::<SentRegions>(&bytes).unwrap(), sent);
}
