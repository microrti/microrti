//! Conversions between protobuf values and engine values: handles, handle sets, handle-value maps,
//! logical times, enumerations, range bounds and conveyed regions.
//!
//! # Malformed input
//!
//! Decoding never panics. A handle with the wrong number of bytes, or a mandatory handle field that is
//! missing, becomes the exception the caller passes in, because the right one differs from service to
//! service. A set or map field that is missing altogether is read as empty: an empty protobuf message
//! and an absent one are the same thing for many encoders.
//!
//! # Duplicates in sets and maps
//!
//! The protobuf encoding does not enforce that a `...Set` is free of duplicates and that a `...Map` has
//! unique keys; that is left to the sender (12.13.3.3 h). The engine is tolerant on input and strict on
//! output:
//!
//! * decoding a set drops duplicate elements silently;
//! * decoding a map keeps the last value of a duplicated key, like a protobuf `map` field does;
//! * encoding always produces sets and maps without duplicates, in ascending order of the handles, so
//!   that the output of the RTI is deterministic.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiError, RtiResult, TimeKind};
use serde::{Deserialize, Serialize};

use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, Handle, InteractionClassHandle,
    MessageRetractionHandle, ParameterHandle, RegionHandle,
};
use crate::meta::ServiceGroup;

// ---------------------------------------------------------------------------------------------------
// handles and handle sets

/// Decodes a mandatory handle field; a missing or malformed handle becomes the exception `invalid`.
pub fn decode_handle<H: Handle>(value: Option<&H::Proto>, invalid: ExceptionKind) -> RtiResult<H> {
    let Some(value) = value else {
        return Err(RtiError::new(invalid, format!("the {} handle is missing", H::KIND)));
    };
    decode_wire(H::wire(value), invalid)
}

fn decode_wire<H: Handle>(wire: &[u8], invalid: ExceptionKind) -> RtiResult<H> {
    H::decode(wire).ok_or_else(|| {
        let message =
            format!("malformed {} handle: {} bytes instead of {}", H::KIND, wire.len(), H::WIRE_LEN);
        RtiError::new(invalid, message)
    })
}

/// A protobuf message that is a set of handles.
pub trait HandleSet: Sized {
    /// The kind of handle in the set.
    type Handle: Handle;

    /// The elements as they are in the message.
    fn handles(&self) -> &[<Self::Handle as Handle>::Proto];

    /// Builds the message from its elements.
    fn from_handles(handles: Vec<<Self::Handle as Handle>::Proto>) -> Self;
}

macro_rules! handle_sets {
    ($($set:ident { $field:ident: $handle:ident })+) => {$(
        impl HandleSet for microrti_proto::$set {
            type Handle = $handle;

            fn handles(&self) -> &[microrti_proto::$handle] {
                &self.$field
            }

            fn from_handles(handles: Vec<microrti_proto::$handle>) -> Self {
                Self { $field: handles }
            }
        }
    )+};
}

handle_sets! {
    AttributeHandleSet { attribute_handle: AttributeHandle }
    DimensionHandleSet { dimension_handle: DimensionHandle }
    FederateHandleSet { federate_handle: FederateHandle }
    InteractionClassHandleSet { interaction_class_handle: InteractionClassHandle }
    RegionHandleSet { region_handle: RegionHandle }
}

/// Decodes a set of handles. A missing set is empty, duplicates are dropped, a malformed element
/// becomes the exception `invalid`.
pub fn decode_handle_set<S: HandleSet>(
    set: Option<&S>,
    invalid: ExceptionKind,
) -> RtiResult<BTreeSet<S::Handle>> {
    let Some(set) = set else { return Ok(BTreeSet::new()) };
    set.handles().iter().map(|h| decode_wire(<S::Handle as Handle>::wire(h), invalid)).collect()
}

/// Encodes a set of handles in ascending order without duplicates.
pub fn encode_handle_set<S: HandleSet>(handles: impl IntoIterator<Item = S::Handle>) -> S {
    let sorted: BTreeSet<S::Handle> = handles.into_iter().collect();
    S::from_handles(sorted.into_iter().map(Handle::to_proto).collect())
}

// ---------------------------------------------------------------------------------------------------
// handle-value maps

/// Decodes an attribute handle-value map. A missing map is empty, the last value of a duplicated key
/// wins, a missing or malformed key becomes the exception `invalid`.
pub fn decode_attribute_values(
    map: Option<&microrti_proto::AttributeHandleValueMap>,
    invalid: ExceptionKind,
) -> RtiResult<BTreeMap<AttributeHandle, Bytes>> {
    let mut values = BTreeMap::new();
    for entry in map.map(|m| m.attribute_handle_value.as_slice()).unwrap_or_default() {
        values.insert(decode_handle(entry.attribute_handle.as_ref(), invalid)?, entry.value.clone());
    }
    Ok(values)
}

/// Encodes an attribute handle-value map in ascending order of the handles; the last value of a
/// duplicated key wins.
pub fn encode_attribute_values(
    values: impl IntoIterator<Item = (AttributeHandle, Bytes)>,
) -> microrti_proto::AttributeHandleValueMap {
    let sorted: BTreeMap<AttributeHandle, Bytes> = values.into_iter().collect();
    let entry = |(handle, value): (AttributeHandle, Bytes)| microrti_proto::AttributeHandleValue {
        attribute_handle: Some(handle.to_proto()),
        value,
    };
    microrti_proto::AttributeHandleValueMap {
        attribute_handle_value: sorted.into_iter().map(entry).collect(),
    }
}

/// Decodes a parameter handle-value map. A missing map is empty, the last value of a duplicated key
/// wins, a missing or malformed key becomes the exception `invalid`.
pub fn decode_parameter_values(
    map: Option<&microrti_proto::ParameterHandleValueMap>,
    invalid: ExceptionKind,
) -> RtiResult<BTreeMap<ParameterHandle, Bytes>> {
    let mut values = BTreeMap::new();
    for entry in map.map(|m| m.parameter_handle_value.as_slice()).unwrap_or_default() {
        values.insert(decode_handle(entry.parameter_handle.as_ref(), invalid)?, entry.value.clone());
    }
    Ok(values)
}

/// Encodes a parameter handle-value map in ascending order of the handles; the last value of a
/// duplicated key wins.
pub fn encode_parameter_values(
    values: impl IntoIterator<Item = (ParameterHandle, Bytes)>,
) -> microrti_proto::ParameterHandleValueMap {
    let sorted: BTreeMap<ParameterHandle, Bytes> = values.into_iter().collect();
    let entry = |(handle, value): (ParameterHandle, Bytes)| microrti_proto::ParameterHandleValue {
        parameter_handle: Some(handle.to_proto()),
        value,
    };
    microrti_proto::ParameterHandleValueMap {
        parameter_handle_value: sorted.into_iter().map(entry).collect(),
    }
}

/// One element of an attribute set / region set pair list: attributes and the regions used with them.
pub type AttributeRegionPair = (BTreeSet<AttributeHandle>, BTreeSet<RegionHandle>);

/// Decodes a list of attribute set / region set pairs (9.5 and the other DDM services). The list is a
/// collection: its order and repeated pairs are kept. Malformed attribute handles become
/// `invalid_attribute`, malformed region handles `invalid_region`.
pub fn decode_attribute_region_pairs(
    list: Option<&microrti_proto::AttributeSetRegionSetPairList>,
    invalid_attribute: ExceptionKind,
    invalid_region: ExceptionKind,
) -> RtiResult<Vec<AttributeRegionPair>> {
    let pairs = list.map(|l| l.attribute_set_region_set_pair.as_slice()).unwrap_or_default();
    pairs
        .iter()
        .map(|pair| {
            let attributes = decode_handle_set(pair.attribute_set.as_ref(), invalid_attribute)?;
            let regions = decode_handle_set(pair.region_set.as_ref(), invalid_region)?;
            Ok((attributes, regions))
        })
        .collect()
}

/// Encodes a list of attribute set / region set pairs, keeping the order of the pairs.
pub fn encode_attribute_region_pairs(
    pairs: impl IntoIterator<Item = AttributeRegionPair>,
) -> microrti_proto::AttributeSetRegionSetPairList {
    let pair = |(attributes, regions): AttributeRegionPair| microrti_proto::AttributeSetRegionSetPair {
        attribute_set: Some(encode_handle_set(attributes)),
        region_set: Some(encode_handle_set(regions)),
    };
    microrti_proto::AttributeSetRegionSetPairList {
        attribute_set_region_set_pair: pairs.into_iter().map(pair).collect(),
    }
}

// ---------------------------------------------------------------------------------------------------
// logical time

/// Decodes a logical time of the federation's time representation; `InvalidLogicalTime` when the field
/// is missing, has the wrong length or is not a number.
pub fn decode_time(kind: TimeKind, time: Option<&microrti_proto::LogicalTime>) -> RtiResult<LogicalTime> {
    let Some(time) = time else {
        return Err(RtiError::new(ExceptionKind::InvalidLogicalTime, "the logical time is missing"));
    };
    kind.decode_time(&time.data).map_err(|e| RtiError::new(ExceptionKind::InvalidLogicalTime, e.message))
}

/// Encodes a logical time.
pub fn encode_time(time: LogicalTime) -> microrti_proto::LogicalTime {
    microrti_proto::LogicalTime { data: Bytes::copy_from_slice(&time.encode()) }
}

/// Decodes a logical time interval of the federation's time representation;
/// `InvalidLogicalTimeInterval` when the field is missing, has the wrong length or is not a number.
pub fn decode_interval(
    kind: TimeKind,
    interval: Option<&microrti_proto::LogicalTimeInterval>,
) -> RtiResult<LogicalTimeInterval> {
    let Some(interval) = interval else {
        let message = "the logical time interval is missing";
        return Err(RtiError::new(ExceptionKind::InvalidLogicalTimeInterval, message));
    };
    kind.decode_interval(&interval.data)
        .map_err(|e| RtiError::new(ExceptionKind::InvalidLogicalTimeInterval, e.message))
}

/// Encodes a logical time interval.
pub fn encode_interval(interval: LogicalTimeInterval) -> microrti_proto::LogicalTimeInterval {
    microrti_proto::LogicalTimeInterval { data: Bytes::copy_from_slice(&interval.encode()) }
}

/// The return value of the time queries (8.17, 8.19): a time, or the indication that there is none.
pub fn time_query_return(time: Option<LogicalTime>) -> microrti_proto::TimeQueryReturn {
    microrti_proto::TimeQueryReturn {
        logical_time_is_valid: time.is_some(),
        logical_time: time.map(encode_time),
    }
}

/// The return value of the services that send timestamped messages: a retraction handle, or the
/// indication that the message cannot be retracted.
pub fn retraction_return(handle: Option<MessageRetractionHandle>) -> microrti_proto::MessageRetractionReturn {
    microrti_proto::MessageRetractionReturn {
        retraction_handle_is_valid: handle.is_some(),
        message_retraction_handle: handle.map(MessageRetractionHandle::to_proto),
    }
}

// ---------------------------------------------------------------------------------------------------
// enumerations

/// Converts an order type field; `InvalidOrderType` for a value that is not an enumerator.
pub fn order_type(value: i32) -> RtiResult<microrti_proto::OrderType> {
    microrti_proto::OrderType::try_from(value)
        .map_err(|_| RtiError::new(ExceptionKind::InvalidOrderType, format!("{value} is not an order type")))
}

/// Converts a resign action field; `InvalidResignAction` for a value that is not an enumerator.
pub fn resign_action(value: i32) -> RtiResult<microrti_proto::ResignAction> {
    microrti_proto::ResignAction::try_from(value).map_err(|_| {
        RtiError::new(ExceptionKind::InvalidResignAction, format!("{value} is not a resign action"))
    })
}

/// The protobuf enumerator of an order type of the FDD.
pub fn order_type_to_proto(order: microrti_fom::OrderType) -> microrti_proto::OrderType {
    match order {
        microrti_fom::OrderType::Receive => microrti_proto::OrderType::Receive,
        microrti_fom::OrderType::TimeStamp => microrti_proto::OrderType::Timestamp,
    }
}

/// The order type of the FDD model for a protobuf enumerator.
pub fn order_type_from_proto(order: microrti_proto::OrderType) -> microrti_fom::OrderType {
    match order {
        microrti_proto::OrderType::Receive => microrti_fom::OrderType::Receive,
        microrti_proto::OrderType::Timestamp => microrti_fom::OrderType::TimeStamp,
    }
}

/// The protobuf enumerator of a resign action of the FDD model (switches table, 10.44).
pub fn resign_action_to_proto(action: microrti_fom::ResignAction) -> microrti_proto::ResignAction {
    use microrti_fom::ResignAction as Fdd;
    use microrti_proto::ResignAction as Proto;
    match action {
        Fdd::UnconditionallyDivestAttributes => Proto::UnconditionallyDivestAttributes,
        Fdd::DeleteObjects => Proto::DeleteObjects,
        Fdd::CancelPendingOwnershipAcquisitions => Proto::CancelPendingOwnershipAcquisitions,
        Fdd::DeleteObjectsThenDivest => Proto::DeleteObjectsThenDivest,
        Fdd::CancelThenDeleteThenDivest => Proto::CancelThenDeleteThenDivest,
        Fdd::NoAction => Proto::NoAction,
    }
}

/// The resign action of the FDD model for a protobuf enumerator (4.12, 10.45).
pub fn resign_action_from_proto(action: microrti_proto::ResignAction) -> microrti_fom::ResignAction {
    use microrti_fom::ResignAction as Fdd;
    use microrti_proto::ResignAction as Proto;
    match action {
        Proto::UnconditionallyDivestAttributes => Fdd::UnconditionallyDivestAttributes,
        Proto::DeleteObjects => Fdd::DeleteObjects,
        Proto::CancelPendingOwnershipAcquisitions => Fdd::CancelPendingOwnershipAcquisitions,
        Proto::DeleteObjectsThenDivest => Fdd::DeleteObjectsThenDivest,
        Proto::CancelThenDeleteThenDivest => Fdd::CancelThenDeleteThenDivest,
        Proto::NoAction => Fdd::NoAction,
    }
}

/// Converts a service group field; `InvalidServiceGroup` for a value that is not an enumerator.
pub fn service_group(value: i32) -> RtiResult<ServiceGroup> {
    ServiceGroup::from_proto(value).ok_or_else(|| {
        RtiError::new(ExceptionKind::InvalidServiceGroup, format!("{value} is not a service group"))
    })
}

// ---------------------------------------------------------------------------------------------------
// ranges and conveyed regions

/// A range on a dimension: the semi-open interval from `lower` (included) to `upper` (excluded), with
/// `lower < upper` (9.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Range {
    lower: u32,
    upper: u32,
}

impl Range {
    /// A range; `InvalidRangeBound` unless `lower < upper`. Whether the upper bound fits the dimension is
    /// for the caller to check, it needs the FDD.
    pub fn new(lower: u32, upper: u32) -> RtiResult<Self> {
        if lower < upper {
            Ok(Self { lower, upper })
        } else {
            let message = format!("range lower bound {lower} is not less than range upper bound {upper}");
            Err(RtiError::new(ExceptionKind::InvalidRangeBound, message))
        }
    }

    /// Range lower bound (included).
    pub const fn lower(self) -> u32 {
        self.lower
    }

    /// Range upper bound (excluded).
    pub const fn upper(self) -> u32 {
        self.upper
    }

    /// The protobuf form.
    pub fn to_proto(self) -> microrti_proto::RangeBounds {
        microrti_proto::RangeBounds { lower: self.lower, upper: self.upper }
    }

    /// Decodes a mandatory range bounds field; `InvalidRangeBound` when it is missing or not a range.
    pub fn from_proto(value: Option<&microrti_proto::RangeBounds>) -> RtiResult<Self> {
        match value {
            Some(bounds) => Self::new(bounds.lower, bounds.upper),
            None => Err(RtiError::new(ExceptionKind::InvalidRangeBound, "the range bounds are missing")),
        }
    }
}

/// The extent of a region: one range for each of its dimensions.
pub type Extent = BTreeMap<DimensionHandle, Range>;

/// Encodes the extent of one region as conveyed with a reflect or receive callback (12.13.3.3 c),
/// dimensions in ascending order.
pub fn conveyed_region(extent: &Extent) -> microrti_proto::ConveyedRegion {
    let dimension_and_range = extent
        .iter()
        .map(|(dimension, range)| microrti_proto::DimensionAndRange {
            dimension_handle: Some(dimension.to_proto()),
            range_bounds: Some(range.to_proto()),
        })
        .collect();
    microrti_proto::ConveyedRegion { dimension_and_range }
}

/// Encodes a set of conveyed regions: equal extents are conveyed once, in ascending order.
pub fn conveyed_region_set<'a>(
    extents: impl IntoIterator<Item = &'a Extent>,
) -> microrti_proto::ConveyedRegionSet {
    let sorted: BTreeSet<&Extent> = extents.into_iter().collect();
    microrti_proto::ConveyedRegionSet { conveyed_regions: sorted.into_iter().map(conveyed_region).collect() }
}

/// Decodes a set of conveyed regions (for clients and tests; the RTI only sends them). `None` when a
/// dimension handle or a range is missing or malformed.
pub fn decode_conveyed_region_set(set: &microrti_proto::ConveyedRegionSet) -> Option<BTreeSet<Extent>> {
    let extent = |region: &microrti_proto::ConveyedRegion| -> Option<Extent> {
        let pair = |d: &microrti_proto::DimensionAndRange| {
            let dimension = DimensionHandle::from_proto(d.dimension_handle.as_ref())?;
            Some((dimension, Range::from_proto(d.range_bounds.as_ref()).ok()?))
        };
        region.dimension_and_range.iter().map(pair).collect()
    };
    set.conveyed_regions.iter().map(extent).collect()
}
