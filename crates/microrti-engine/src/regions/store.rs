//! The region store of one federation execution: Create Region (9.2), Commit Region Modifications (9.3),
//! Delete Region (9.4), Get Dimension Handle Set (10.26), Get Range Bounds (10.27), Set Range Bounds
//! (10.28), the validation of the region arguments of 9.5 to 9.13, usage tracking and resign cleanup.
//!
//! Every operation checks its exceptions in the precedence order of its clause (1.6: the exception
//! listed last wins) and changes nothing when it fails.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_fom::{DimensionId, Fdd};
use serde::{Deserialize, Serialize};

use super::dimensions::{DimensionTable, Relaxation};
use crate::convert::Range;
use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle,
    ObjectInstanceHandle, RegionHandle,
};

/// What the realizations derived from a region are used for (9.4 names exactly these three uses).
///
/// The federate is not part of the key: a region can only be used by the federate that created it.
/// The federation registers a key when it stores an association and unregisters it when the association
/// goes away; the store never interprets the handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum RegionUsage {
    /// Update of an instance attribute (9.5, 9.6), effective or waiting for ownership.
    Update {
        /// The object instance.
        object: ObjectInstanceHandle,
        /// The instance attribute.
        attribute: AttributeHandle,
    },
    /// Subscription of a class attribute at an object class (9.8), active or passive.
    AttributeSubscription {
        /// The object class named in the subscription.
        class: ObjectClassHandle,
        /// The class attribute.
        attribute: AttributeHandle,
    },
    /// Subscription of an interaction class (9.10), active or passive.
    InteractionSubscription {
        /// The interaction class named in the subscription.
        class: InteractionClassHandle,
    },
}

impl fmt::Display for RegionUsage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegionUsage::Update { object, attribute } => {
                write!(f, "update of attribute {attribute} of object instance {object}")
            }
            RegionUsage::AttributeSubscription { class, attribute } => {
                write!(f, "subscription of attribute {attribute} at object class {class}")
            }
            RegionUsage::InteractionSubscription { class } => {
                write!(f, "subscription of interaction class {class}")
            }
        }
    }
}

/// The services that take region designators which must designate region specifications (9.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum RegionService {
    /// Register Object Instance With Regions (9.5).
    RegisterObjectInstanceWithRegions,
    /// Associate Regions For Updates (9.6).
    AssociateRegionsForUpdates,
    /// Unassociate Regions For Updates (9.7).
    UnassociateRegionsForUpdates,
    /// Subscribe Object Class Attributes With Regions (9.8).
    SubscribeObjectClassAttributesWithRegions,
    /// Unsubscribe Object Class Attributes With Regions (9.9).
    UnsubscribeObjectClassAttributesWithRegions,
    /// Subscribe Interaction Class With Regions (9.10).
    SubscribeInteractionClassWithRegions,
    /// Unsubscribe Interaction Class With Regions (9.11).
    UnsubscribeInteractionClassWithRegions,
    /// Send Interaction With Regions (9.12).
    SendInteractionWithRegions,
    /// Request Attribute Value Update With Regions (9.13).
    RequestAttributeValueUpdateWithRegions,
}

impl RegionService {
    /// All nine services, in clause order.
    pub(crate) const ALL: [RegionService; 9] = [
        RegionService::RegisterObjectInstanceWithRegions,
        RegionService::AssociateRegionsForUpdates,
        RegionService::UnassociateRegionsForUpdates,
        RegionService::SubscribeObjectClassAttributesWithRegions,
        RegionService::UnsubscribeObjectClassAttributesWithRegions,
        RegionService::SubscribeInteractionClassWithRegions,
        RegionService::UnsubscribeInteractionClassWithRegions,
        RegionService::SendInteractionWithRegions,
        RegionService::RequestAttributeValueUpdateWithRegions,
    ];

    /// The clause that specifies the service.
    pub(crate) const fn clause(self) -> &'static str {
        match self {
            RegionService::RegisterObjectInstanceWithRegions => "9.5",
            RegionService::AssociateRegionsForUpdates => "9.6",
            RegionService::UnassociateRegionsForUpdates => "9.7",
            RegionService::SubscribeObjectClassAttributesWithRegions => "9.8",
            RegionService::UnsubscribeObjectClassAttributesWithRegions => "9.9",
            RegionService::SubscribeInteractionClassWithRegions => "9.10",
            RegionService::UnsubscribeInteractionClassWithRegions => "9.11",
            RegionService::SendInteractionWithRegions => "9.12",
            RegionService::RequestAttributeValueUpdateWithRegions => "9.13",
        }
    }

    /// True for the six services that create region realizations and therefore require the specified
    /// dimensions of every region to be available dimensions of the class (`InvalidRegionContext`).
    /// The three services that only remove associations (9.7, 9.9, 9.11) do not list that exception.
    pub(crate) const fn checks_region_context(self) -> bool {
        !matches!(
            self,
            RegionService::UnassociateRegionsForUpdates
                | RegionService::UnsubscribeObjectClassAttributesWithRegions
                | RegionService::UnsubscribeInteractionClassWithRegions
        )
    }
}

/// What a successful Commit Region Modifications changed (9.3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CommitReport {
    /// Regions whose committed state changed: templates that became specifications and specifications
    /// with at least one range that now has other bounds. Regions committed without an effective change
    /// are not listed.
    pub(crate) modified: BTreeSet<RegionHandle>,
    /// The usages of the modified regions: the associations of the committing federate whose region
    /// realizations changed and for which discovery, attribute scope and relevance must be evaluated
    /// again.
    pub(crate) affected: BTreeSet<RegionUsage>,
}

/// One region: a template until its first successful commit, a specification afterwards (9.1.3.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Region {
    /// The federate that created the region.
    pub(super) creator: FederateHandle,
    /// False while the region is a template.
    pub(super) specification: bool,
    /// Committed bounds, ascending by dimension: empty for a template, one entry per specified dimension
    /// for a specification. This is the only range data that overlap tests and conveyed regions read.
    pub(super) committed: Vec<(DimensionHandle, Range)>,
    /// The specified dimensions, ascending, each with the bounds of the last Set Range Bounds since the
    /// creation or the last commit of the region.
    pub(super) pending: Vec<(DimensionHandle, Option<Range>)>,
    /// What the realizations derived from the region are used for.
    pub(super) usages: BTreeSet<RegionUsage>,
}

impl Region {
    fn new(creator: FederateHandle, dimensions: &BTreeSet<DimensionHandle>) -> Self {
        Self {
            creator,
            specification: false,
            committed: Vec::new(),
            pending: dimensions.iter().map(|dimension| (*dimension, None)).collect(),
            usages: BTreeSet::new(),
        }
    }

    /// Position of a specified dimension.
    fn position(&self, dimension: DimensionHandle) -> Option<usize> {
        self.pending.binary_search_by_key(&dimension, |(specified, _)| *specified).ok()
    }

    /// For a template: the first specified dimension that has no pending bounds yet.
    fn dimension_without_bounds(&self) -> Option<DimensionHandle> {
        if self.specification {
            return None;
        }
        self.pending.iter().find(|(_, pending)| pending.is_none()).map(|(dimension, _)| *dimension)
    }

    /// Makes the pending bounds the committed ones; true when the committed state changed.
    fn commit(&mut self) -> bool {
        let mut modified = false;
        if self.specification {
            for ((_, committed), (_, pending)) in self.committed.iter_mut().zip(&self.pending) {
                if let Some(range) = pending
                    && committed != range
                {
                    *committed = *range;
                    modified = true;
                }
            }
        } else {
            self.committed =
                self.pending.iter().filter_map(|(dimension, range)| range.map(|r| (*dimension, r))).collect();
            self.specification = true;
            modified = true;
        }
        for (_, pending) in &mut self.pending {
            *pending = None;
        }
        modified
    }
}

/// The range of a region on one of its specified dimensions, read for the administration inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Extent {
    /// The specified dimension.
    pub(crate) dimension: DimensionHandle,
    /// The committed range; `None` while the region is a template.
    pub(crate) committed: Option<Range>,
    /// The range of the last Set Range Bounds since the creation or the last commit, if any.
    pub(crate) pending: Option<Range>,
}

/// All regions of one federation execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RegionStore {
    pub(super) dimensions: DimensionTable,
    allow_relaxed_ddm: bool,
    relaxation: Relaxation,
    next_handle: u64,
    pub(super) regions: BTreeMap<RegionHandle, Region>,
    by_creator: BTreeMap<FederateHandle, BTreeSet<RegionHandle>>,
}

fn invalid_region(region: RegionHandle, reason: &str) -> RtiError {
    RtiError::new(ExceptionKind::InvalidRegion, format!("region {region} {reason}"))
}

fn not_created_by(region: RegionHandle, federate: FederateHandle) -> RtiError {
    let message = format!("region {region} was not created by federate {federate}");
    RtiError::new(ExceptionKind::RegionNotCreatedByThisFederate, message)
}

fn invalid_dimension(dimension: DimensionHandle) -> RtiError {
    let message = format!("{dimension} is not the handle of a dimension of the FDD");
    RtiError::new(ExceptionKind::InvalidDimensionHandle, message)
}

fn dimension_not_in_region(region: RegionHandle, dimension: DimensionHandle) -> RtiError {
    let message = format!("region {region} does not contain dimension {dimension}");
    RtiError::new(ExceptionKind::RegionDoesNotContainSpecifiedDimension, message)
}

impl RegionStore {
    /// An empty store. `allow_relaxed_ddm` is the Allow Relaxed DDM switch of the federation execution
    /// (9.1.8); it comes from the FDD and cannot change afterwards.
    pub(crate) fn new(dimensions: DimensionTable, allow_relaxed_ddm: bool) -> Self {
        Self {
            dimensions,
            allow_relaxed_ddm,
            relaxation: Relaxation::Exact,
            next_handle: 1,
            regions: BTreeMap::new(),
            by_creator: BTreeMap::new(),
        }
    }

    /// An empty store for the FDD of a new federation execution: its dimensions and its Allow Relaxed
    /// DDM switch.
    pub(crate) fn for_fdd(fdd: &Fdd) -> Self {
        Self::new(DimensionTable::from_fdd(fdd), fdd.switches().allow_relaxed_ddm)
    }

    /// Chooses the criterion used while the Allow Relaxed DDM switch is enabled (RTI configuration).
    pub(crate) fn with_relaxation(mut self, relaxation: Relaxation) -> Self {
        self.relaxation = relaxation;
        self
    }

    /// Changes the criterion used while the Allow Relaxed DDM switch is enabled.
    pub(crate) fn set_relaxation(&mut self, relaxation: Relaxation) {
        self.relaxation = relaxation;
    }

    /// Reads the dimension table again after FOM modules were added to the FDD (4.11). Existing
    /// dimensions keep their handles and properties, so regions are not affected.
    pub(crate) fn sync_dimensions(&mut self, fdd: &Fdd) {
        self.dimensions = DimensionTable::from_fdd(fdd);
    }

    /// The dimension table (10.25 reads upper bounds here so that they agree with 10.28).
    pub(crate) fn dimensions(&self) -> &DimensionTable {
        &self.dimensions
    }

    /// The Allow Relaxed DDM switch of the federation execution (10.55).
    pub(crate) fn allow_relaxed_ddm(&self) -> bool {
        self.allow_relaxed_ddm
    }

    /// The configured relaxation criterion; it is only applied while the switch is enabled.
    pub(crate) fn relaxation(&self) -> Relaxation {
        self.relaxation
    }

    /// Width of the grid used by overlap tests: one (strict) unless the switch is enabled and a grid is
    /// configured.
    pub(super) fn grid_cell(&self) -> u32 {
        if self.allow_relaxed_ddm { self.relaxation.cell() } else { 1 }
    }

    // -----------------------------------------------------------------------------------------------
    // 9.2, 9.3, 9.4

    /// Create Region (9.2): a region template with the given specified dimensions, which may be none
    /// (9.1.3.1 g). No dimension has bounds yet.
    ///
    /// Exception: `InvalidDimensionHandle` for a handle that is not a dimension of the FDD.
    pub(crate) fn create_region(
        &mut self,
        federate: FederateHandle,
        dimensions: &BTreeSet<DimensionHandle>,
    ) -> RtiResult<RegionHandle> {
        if let Some(unknown) = dimensions.iter().find(|dimension| !self.dimensions.contains(**dimension)) {
            return Err(invalid_dimension(*unknown));
        }
        let handle = RegionHandle(self.next_handle);
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .ok_or_else(|| RtiError::internal("region handles are exhausted"))?;
        self.regions.insert(handle, Region::new(federate, dimensions));
        self.by_creator.entry(federate).or_default().insert(handle);
        Ok(handle)
    }

    /// Commit Region Modifications (9.3) for a set of regions, all or nothing.
    ///
    /// A template becomes a specification when every specified dimension has pending bounds (a region
    /// without dimensions qualifies at once); a specification takes over the pending bounds and keeps
    /// its other ranges. Pending bounds are cleared. An empty set is accepted and changes nothing.
    ///
    /// Exceptions, first match wins: `InvalidRegion` (a region does not exist, or is a template with a
    /// dimension that never had Set Range Bounds), `RegionNotCreatedByThisFederate`.
    pub(crate) fn commit_region_modifications(
        &mut self,
        federate: FederateHandle,
        regions: &BTreeSet<RegionHandle>,
    ) -> RtiResult<CommitReport> {
        for handle in regions {
            let Some(region) = self.regions.get(handle) else {
                return Err(invalid_region(*handle, "does not exist"));
            };
            if let Some(dimension) = region.dimension_without_bounds() {
                let reason = format!("is a region template without range bounds for dimension {dimension}");
                return Err(invalid_region(*handle, &reason));
            }
        }
        if let Some(foreign) = regions.iter().find(|handle| self.creator(**handle) != Some(federate)) {
            return Err(not_created_by(*foreign, federate));
        }
        let mut report = CommitReport::default();
        for handle in regions {
            if let Some(region) = self.regions.get_mut(handle)
                && region.commit()
            {
                report.modified.insert(*handle);
                report.affected.extend(region.usages.iter().copied());
            }
        }
        Ok(report)
    }

    /// Delete Region (9.4), for a template or a specification, where every registered usage puts the
    /// region in use.
    #[cfg(test)]
    pub(crate) fn delete_region(&mut self, federate: FederateHandle, region: RegionHandle) -> RtiResult<()> {
        self.delete_region_unless(federate, region, |_| true).map(|_| ())
    }

    /// Delete Region (9.4), for a template or a specification. `in_use` tells which registered usages put
    /// the region in use: the store does not know who owns an instance attribute, and an update
    /// association in effect only while its federate owns it (9.1.3.2 a). The other usages go with the
    /// region; they are returned, so that the caller drops the associations it keeps for them.
    ///
    /// Exceptions, first match wins: `InvalidRegion` (no such region), `RegionNotCreatedByThisFederate`,
    /// `RegionInUseForUpdateOrSubscription` (a usage that `in_use` accepts is registered).
    pub(crate) fn delete_region_unless(
        &mut self,
        federate: FederateHandle,
        region: RegionHandle,
        in_use: impl Fn(RegionUsage) -> bool,
    ) -> RtiResult<Vec<RegionUsage>> {
        let Some(entry) = self.regions.get(&region) else {
            return Err(invalid_region(region, "does not exist"));
        };
        if entry.creator != federate {
            return Err(not_created_by(region, federate));
        }
        let used: Vec<RegionUsage> = entry.usages.iter().copied().filter(|usage| in_use(*usage)).collect();
        if let Some(usage) = used.first() {
            let message = format!("region {region} is used for {usage} ({} usages in total)", used.len());
            return Err(RtiError::new(ExceptionKind::RegionInUseForUpdateOrSubscription, message));
        }
        let released = entry.usages.iter().copied().collect();
        self.regions.remove(&region);
        if let Some(created) = self.by_creator.get_mut(&federate) {
            created.remove(&region);
            if created.is_empty() {
                self.by_creator.remove(&federate);
            }
        }
        Ok(released)
    }

    // -----------------------------------------------------------------------------------------------
    // 10.26, 10.27, 10.28

    /// Get Dimension Handle Set (10.26): the specified dimensions of a region template or specification
    /// of the calling federate.
    ///
    /// Exception: `InvalidRegion` when the region does not exist or was created by another federate.
    /// (Regions conveyed with a callback are answered by the client library: the Federate Protocol
    /// conveys them by value, not by handle.)
    pub(crate) fn dimension_handle_set(
        &self,
        federate: FederateHandle,
        region: RegionHandle,
    ) -> RtiResult<BTreeSet<DimensionHandle>> {
        let entry = self.own_region(federate, region)?;
        Ok(entry.pending.iter().map(|(dimension, _)| *dimension).collect())
    }

    /// Get Range Bounds (10.27): the committed bounds of one dimension of a region specification of the
    /// calling federate. Bounds set with Set Range Bounds are not visible before they are committed.
    ///
    /// Exceptions, first match wins: `InvalidDimensionHandle` (not a dimension of the FDD),
    /// `InvalidRegion` (no such region, created by another federate, or still a template),
    /// `RegionDoesNotContainSpecifiedDimension`.
    pub(crate) fn get_range_bounds(
        &self,
        federate: FederateHandle,
        region: RegionHandle,
        dimension: DimensionHandle,
    ) -> RtiResult<Range> {
        if !self.dimensions.contains(dimension) {
            return Err(invalid_dimension(dimension));
        }
        let entry = self.own_region(federate, region)?;
        if !entry.specification {
            return Err(invalid_region(region, "is a region template, not a region specification"));
        }
        entry
            .committed
            .iter()
            .find(|(specified, _)| *specified == dimension)
            .map(|(_, range)| *range)
            .ok_or_else(|| dimension_not_in_region(region, dimension))
    }

    /// Set Range Bounds (10.28) for a region template or specification: remembers the bounds as
    /// pending; the latest call per dimension wins and nothing takes effect before the commit.
    ///
    /// Exceptions, first match wins: `InvalidDimensionHandle` (not a dimension of the FDD),
    /// `InvalidRegion` (no such region), `RegionNotCreatedByThisFederate`,
    /// `RegionDoesNotContainSpecifiedDimension`, `InvalidRangeBound` (upper bound above the upper bound
    /// of the dimension, or lower bound not below the upper bound).
    pub(crate) fn set_range_bounds(
        &mut self,
        federate: FederateHandle,
        region: RegionHandle,
        dimension: DimensionHandle,
        lower: u32,
        upper: u32,
    ) -> RtiResult<()> {
        let Some(dimension_upper_bound) = self.dimensions.upper_bound(dimension) else {
            return Err(invalid_dimension(dimension));
        };
        let Some(entry) = self.regions.get_mut(&region) else {
            return Err(invalid_region(region, "does not exist"));
        };
        if entry.creator != federate {
            return Err(not_created_by(region, federate));
        }
        let Some(slot) = entry.position(dimension).and_then(|index| entry.pending.get_mut(index)) else {
            return Err(dimension_not_in_region(region, dimension));
        };
        if upper > dimension_upper_bound {
            let message = format!(
                "range upper bound {upper} is above the upper bound {dimension_upper_bound} of dimension \
                 {dimension}"
            );
            return Err(RtiError::new(ExceptionKind::InvalidRangeBound, message));
        }
        slot.1 = Some(Range::new(lower, upper)?);
        Ok(())
    }

    /// The bounds of the last Set Range Bounds for a dimension that are not committed yet, if any.
    pub(crate) fn pending_range_bounds(
        &self,
        region: RegionHandle,
        dimension: DimensionHandle,
    ) -> Option<Range> {
        let entry = self.regions.get(&region)?;
        entry.position(dimension).and_then(|index| entry.pending.get(index)).and_then(|(_, range)| *range)
    }

    // -----------------------------------------------------------------------------------------------
    // region arguments of 9.5 to 9.13

    /// Validates the region designators of one invocation of a service of 9.5 to 9.13: all regions of
    /// all attribute set / region set pairs at once, so that the precedence holds for the whole
    /// argument. `available` are the available dimensions of the class the service refers to (see the
    /// module documentation); it is only read by the services that create realizations.
    ///
    /// Exceptions, first match wins: `InvalidRegion` (a region does not exist or is a template),
    /// `RegionNotCreatedByThisFederate`, `InvalidRegionContext` (a specified dimension of a region is
    /// not an available dimension of the class; not raised by 9.7, 9.9 and 9.11).
    ///
    /// A region without specified dimensions fits every class, also one without available dimensions:
    /// no exception is defined for the rule of 9.1.2 c.
    ///
    /// This is [`RegionStore::check_region_designators`] followed by
    /// [`RegionStore::check_region_context`] for the same regions. A service whose region sets are
    /// paired with attribute sets calls the two parts itself: the designators of every supplied region
    /// must be valid, but only a region that is paired with an attribute has a context.
    pub(crate) fn validate_regions<I>(
        &self,
        federate: FederateHandle,
        service: RegionService,
        regions: I,
        available: &BTreeSet<DimensionId>,
    ) -> RtiResult<()>
    where
        I: IntoIterator<Item = RegionHandle>,
        I::IntoIter: Clone,
    {
        let regions = regions.into_iter();
        self.check_region_designators(federate, regions.clone())?;
        self.check_region_context(service, regions, available)
    }

    /// The first part of the validation of a region argument: every region is a region specification
    /// (`InvalidRegion` for a region that does not exist or is a template) that the federate created
    /// (`RegionNotCreatedByThisFederate`). `InvalidRegion` is looked for in all regions first.
    pub(crate) fn check_region_designators<I>(&self, federate: FederateHandle, regions: I) -> RtiResult<()>
    where
        I: IntoIterator<Item = RegionHandle>,
        I::IntoIter: Clone,
    {
        let regions = regions.into_iter();
        for handle in regions.clone() {
            match self.regions.get(&handle) {
                None => return Err(invalid_region(handle, "does not exist")),
                Some(region) if !region.specification => {
                    return Err(invalid_region(handle, "is a region template, not a region specification"));
                }
                Some(_) => {}
            }
        }
        match regions.into_iter().find(|handle| self.creator(*handle) != Some(federate)) {
            Some(foreign) => Err(not_created_by(foreign, federate)),
            None => Ok(()),
        }
    }

    /// The second part of the validation of a region argument: the specified dimensions of every region
    /// are available dimensions of the class (`InvalidRegionContext`). Always `Ok` for the services that
    /// only remove associations (9.7, 9.9, 9.11). Unknown regions are skipped: the first part reports
    /// them.
    pub(crate) fn check_region_context<I>(
        &self,
        service: RegionService,
        regions: I,
        available: &BTreeSet<DimensionId>,
    ) -> RtiResult<()>
    where
        I: IntoIterator<Item = RegionHandle>,
    {
        if !service.checks_region_context() {
            return Ok(());
        }
        for handle in regions {
            let Some(region) = self.regions.get(&handle) else { continue };
            let outside =
                region.pending.iter().find(|(dimension, _)| !available.contains(&DimensionId(dimension.0)));
            if let Some((dimension, _)) = outside {
                let message = format!(
                    "dimension {dimension} of region {handle} is not an available dimension of the class ({})",
                    service.clause()
                );
                return Err(RtiError::new(ExceptionKind::InvalidRegionContext, message));
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------------
    // usage tracking

    /// Records that a realization derived from the region is used. `Ok(true)` when the usage is new,
    /// `Ok(false)` when it was registered before.
    ///
    /// The caller has validated the region with [`RegionStore::validate_regions`]; an unknown region or
    /// a template is a bug of the caller and answered with `RTIinternalError`.
    pub(crate) fn register_usage(&mut self, region: RegionHandle, usage: RegionUsage) -> RtiResult<bool> {
        match self.regions.get_mut(&region) {
            Some(entry) if entry.specification => Ok(entry.usages.insert(usage)),
            Some(_) => {
                Err(RtiError::internal(format!("region template {region} cannot be used for {usage}")))
            }
            None => Err(RtiError::internal(format!("unknown region {region} cannot be used for {usage}"))),
        }
    }

    /// Forgets a usage; true when it was registered. Unknown regions are ignored.
    pub(crate) fn unregister_usage(&mut self, region: RegionHandle, usage: RegionUsage) -> bool {
        self.regions.get_mut(&region).is_some_and(|entry| entry.usages.remove(&usage))
    }

    /// Forgets every update usage of an object instance (the instance was deleted or is gone for good).
    /// Returns how many usages were removed. Visits all regions; when the caller knows the regions,
    /// [`RegionStore::unregister_usage`] per region is cheaper.
    pub(crate) fn unregister_object(&mut self, object: ObjectInstanceHandle) -> usize {
        let mut removed = 0;
        for entry in self.regions.values_mut() {
            let before = entry.usages.len();
            entry.usages.retain(
                |usage| !matches!(usage, RegionUsage::Update { object: used, .. } if *used == object),
            );
            removed += before - entry.usages.len();
        }
        removed
    }

    /// True when a usage is registered for the region, in effect or waiting for ownership.
    pub(crate) fn is_in_use(&self, region: RegionHandle) -> bool {
        self.regions.get(&region).is_some_and(|entry| !entry.usages.is_empty())
    }

    /// The registered usages of a region in ascending order; empty for an unknown region.
    pub(crate) fn usages(&self, region: RegionHandle) -> impl Iterator<Item = RegionUsage> + '_ {
        self.regions.get(&region).into_iter().flat_map(|entry| entry.usages.iter().copied())
    }

    // -----------------------------------------------------------------------------------------------
    // federates

    /// Removes every region the federate created, used or not, when it resigns or is lost. Returns the
    /// removed handles. The federation drops the associations of the federate itself.
    ///
    /// The standard says nothing about regions of a resigned federate. Nobody else can name them in any
    /// service, so keeping them would only leak state.
    pub(crate) fn remove_federate(&mut self, federate: FederateHandle) -> BTreeSet<RegionHandle> {
        let removed = self.by_creator.remove(&federate).unwrap_or_default();
        for handle in &removed {
            self.regions.remove(handle);
        }
        removed
    }

    /// The regions a federate created and has not deleted, in ascending order.
    pub(crate) fn regions_of(&self, federate: FederateHandle) -> impl Iterator<Item = RegionHandle> + '_ {
        self.by_creator.get(&federate).into_iter().flat_map(|created| created.iter().copied())
    }

    // -----------------------------------------------------------------------------------------------
    // queries

    /// Number of regions.
    pub(crate) fn len(&self) -> usize {
        self.regions.len()
    }

    /// True when there is no region.
    pub(crate) fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// True when the region exists (template or specification).
    pub(crate) fn contains(&self, region: RegionHandle) -> bool {
        self.regions.contains_key(&region)
    }

    /// The federate that created the region.
    pub(crate) fn creator(&self, region: RegionHandle) -> Option<FederateHandle> {
        self.regions.get(&region).map(|entry| entry.creator)
    }

    /// True when the region exists and has been committed at least once (9.1.3.1 a).
    pub(crate) fn is_specification(&self, region: RegionHandle) -> bool {
        self.regions.get(&region).is_some_and(|entry| entry.specification)
    }

    /// The specified dimensions of a region, ascending, each with its committed and its pending range.
    /// `None` for a region that does not exist.
    pub(crate) fn extents(&self, region: RegionHandle) -> Option<Vec<Extent>> {
        let entry = self.regions.get(&region)?;
        let committed = |dimension: DimensionHandle| {
            entry.committed.iter().find(|(specified, _)| *specified == dimension).map(|(_, range)| *range)
        };
        let extent = |(dimension, pending): &(DimensionHandle, Option<Range>)| Extent {
            dimension: *dimension,
            committed: committed(*dimension),
            pending: *pending,
        };
        Some(entry.pending.iter().map(extent).collect())
    }

    /// The region when it exists and was created by the federate, `InvalidRegion` otherwise: the rule
    /// of the two support services that do not list `RegionNotCreatedByThisFederate`.
    fn own_region(&self, federate: FederateHandle, region: RegionHandle) -> RtiResult<&Region> {
        match self.regions.get(&region) {
            None => Err(invalid_region(region, "does not exist")),
            Some(entry) if entry.creator != federate => {
                let reason = format!("was not created by federate {federate} and was not conveyed to it");
                Err(invalid_region(region, &reason))
            }
            Some(entry) => Ok(entry),
        }
    }
}
