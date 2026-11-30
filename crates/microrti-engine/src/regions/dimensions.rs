//! Dimensions as the DDM core needs them (9.1.1 a, 9.1.2 d, 10.25) and the comparison of two ranges
//! (9.1.4), strict or relaxed (9.1.8).
//!
//! The table is a compact copy of the dimension table of the FDD, indexed by the dimension handle. It is
//! part of the region store so that overlap tests never touch the FDD itself.

use microrti_fom::{DimensionDefault, Fdd};
use serde::{Deserialize, Serialize};

use crate::convert::Range;
use crate::handles::DimensionHandle;

/// Upper bound of a dimension whose FDD entry gives none.
///
/// The standard leaves the bound of four MOM dimensions (`HLAfederate`, `HLAobjectClass`,
/// `HLAinteractionClass`, `HLAobjectInstance`) to the RTI (clause 11, MOM dimension table). The Federate
/// Protocol carries dimension upper bounds, range bounds and normalized values as unsigned 32-bit
/// integers, so microrti takes the largest bound that fits: `[0, 4294967295)`. The normalization
/// services (10.30 to 10.33) must therefore answer values below `u32::MAX`.
pub(crate) const RTI_DEFINED_UPPER_BOUND: u32 = u32::MAX;

/// One dimension: the interval `[0, upper bound)` and the range a region realization gets for the
/// dimension when its region specification leaves it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DimensionEntry {
    upper_bound: u32,
    rti_defined: bool,
    unspecified: Option<Range>,
}

impl DimensionEntry {
    /// Builds the entry from the two columns of the FDD dimension table that matter for DDM.
    ///
    /// * `upper_bound`: `None` becomes [`RTI_DEFINED_UPPER_BOUND`]; a bound that does not fit 32 bits is
    ///   clamped to `u32::MAX` (no wire message could carry more), and a bound of zero, which a valid
    ///   FOM never has, is raised to one so that `[0, bound)` is always a range.
    /// * `value` (value when unspecified): `Excluded` gives no default range; a value `n` gives
    ///   `[n, n+1)`; a range is cut to `[0, bound)` and counts as excluded when nothing is left; a
    ///   missing column gives the whole dimension `[0, bound)`, the same range the default region has.
    pub(crate) fn new(upper_bound: Option<u64>, value: Option<DimensionDefault>) -> Self {
        let (bound, rti_defined) = match upper_bound {
            Some(bound) => (u32::try_from(bound).unwrap_or(u32::MAX).max(1), false),
            None => (RTI_DEFINED_UPPER_BOUND, true),
        };
        let unspecified = match value {
            None => Range::new(0, bound).ok(),
            Some(default) => default.range().and_then(|(lower, upper)| {
                let lower = u32::try_from(lower).ok()?;
                let upper = u32::try_from(upper.min(u64::from(bound))).ok()?;
                Range::new(lower, upper).ok()
            }),
        };
        Self { upper_bound: bound, rti_defined, unspecified }
    }

    /// The upper bound of the dimension (10.25): range upper bounds may reach it, not exceed it.
    pub(crate) fn upper_bound(&self) -> u32 {
        self.upper_bound
    }

    /// True when the FDD gave no upper bound and [`RTI_DEFINED_UPPER_BOUND`] applies.
    pub(crate) fn is_rti_defined(&self) -> bool {
        self.rti_defined
    }

    /// The default range for a region realization that does not specify this dimension (9.1.2 d);
    /// `None` when the dimension is excluded from such realizations.
    pub(crate) fn unspecified_range(&self) -> Option<Range> {
        self.unspecified
    }

    /// The whole dimension `[0, upper bound)`: the range of the default region (9.1.1 f).
    pub(crate) fn full_range(&self) -> Option<Range> {
        Range::new(0, self.upper_bound).ok()
    }
}

/// The dimensions of one federation execution, indexed by dimension handle.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DimensionTable {
    entries: Vec<DimensionEntry>,
}

impl DimensionTable {
    /// The dimension table of an FDD. Dimension handles are the indices of the FDD, which is append-only:
    /// building the table again after FOM modules were added keeps every existing entry.
    pub(crate) fn from_fdd(fdd: &Fdd) -> Self {
        Self::from_rows(fdd.dimensions().iter().map(|dimension| (dimension.upper_bound, dimension.value)))
    }

    /// A table from rows `(upper bound, value when unspecified)`; the position is the dimension handle.
    pub(crate) fn from_rows(rows: impl IntoIterator<Item = (Option<u64>, Option<DimensionDefault>)>) -> Self {
        Self { entries: rows.into_iter().map(|(bound, value)| DimensionEntry::new(bound, value)).collect() }
    }

    /// Number of dimensions.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the FDD has no dimension at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry of a dimension; `None` for a handle that is not a dimension of the FDD.
    pub(crate) fn get(&self, dimension: DimensionHandle) -> Option<&DimensionEntry> {
        self.entries.get(usize::try_from(dimension.0).ok()?)
    }

    /// True when the handle designates a dimension of the FDD.
    pub(crate) fn contains(&self, dimension: DimensionHandle) -> bool {
        self.get(dimension).is_some()
    }

    /// Upper bound of a dimension (10.25); `None` for an unknown handle.
    pub(crate) fn upper_bound(&self, dimension: DimensionHandle) -> Option<u32> {
        self.get(dimension).map(DimensionEntry::upper_bound)
    }

    /// Default range of a dimension for realizations that leave it unspecified; `None` when the
    /// dimension is excluded or unknown.
    pub(crate) fn unspecified_range(&self, dimension: DimensionHandle) -> Option<Range> {
        self.get(dimension).and_then(DimensionEntry::unspecified_range)
    }

    /// All dimension handles in ascending order.
    pub(crate) fn handles(&self) -> impl Iterator<Item = DimensionHandle> + '_ {
        (0..self.entries.len()).filter_map(|index| u32::try_from(index).ok().map(DimensionHandle))
    }
}

/// The implementation-specific criterion that the Allow Relaxed DDM switch permits (9.1.4, 9.1.8).
///
/// It only takes effect while the switch of the federation execution is enabled. With the switch
/// disabled, and with [`Relaxation::Exact`], ranges are compared exactly as 9.1.4 states. Annex E.9.1.8
/// allows an RTI to keep the strict behaviour with the switch enabled; that is the default here, because
/// the exact test is already cheap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Relaxation {
    /// No relaxation: the strict comparison.
    #[default]
    Exact,
    /// Fixed grid: every dimension is cut into cells of `cell` values starting at zero, and two ranges
    /// overlap when they touch a common cell. This is the same as widening both ranges to cell
    /// boundaries, so no range is ever reduced and every strict overlap remains an overlap. A cell
    /// width of zero or one is the strict comparison.
    Grid {
        /// Width of a grid cell.
        cell: u32,
    },
}

impl Relaxation {
    /// Width of the grid cells; one stands for the strict comparison.
    pub(crate) fn cell(self) -> u32 {
        match self {
            Relaxation::Exact => 1,
            Relaxation::Grid { cell } => cell.max(1),
        }
    }
}

/// The strict overlap of two ranges of one dimension, as 9.1.4 states it: equal lower bounds, or each
/// lower bound below the other upper bound. Ranges are semi-open, so ranges that only touch
/// (`a.upper == b.lower`) do not overlap.
pub(crate) fn ranges_overlap(a: Range, b: Range) -> bool {
    a.lower() == b.lower() || (a.lower() < b.upper() && b.lower() < a.upper())
}

/// Overlap of two ranges on a grid of `cell` wide cells; `cell <= 1` is [`ranges_overlap`].
pub(crate) fn ranges_overlap_on_grid(a: Range, b: Range, cell: u32) -> bool {
    if cell <= 1 {
        return ranges_overlap(a, b);
    }
    // A range is never empty, so `upper - 1` is its last member.
    let last_cell = |range: Range| range.upper().saturating_sub(1) / cell;
    a.lower() / cell <= last_cell(b) && b.lower() / cell <= last_cell(a)
}

/// The range widened to the boundaries of a grid of `cell` wide cells, as `(lower, upper)`. The result
/// always contains the range. 64 bits, because the widened upper bound may pass `u32::MAX`.
pub(crate) fn expanded_on_grid(range: Range, cell: u32) -> (u64, u64) {
    let cell = u64::from(cell.max(1));
    (u64::from(range.lower()) / cell * cell, u64::from(range.upper()).div_ceil(cell) * cell)
}
