//! Conversions between the typed API values and the protobuf messages of Annex D.
//!
//! [`ToWire`] turns an argument into the type of a request field, [`FromWire`] turns a response or callback
//! field into the API type. Both get a [`WireCx`], which knows the time representation of the federation
//! execution the federate is joined to.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiError, RtiResult, TimeKind};
use microrti_proto as proto;

use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, MessageRetractionHandle,
    ParameterHandle, RegionHandle,
};
use crate::types::{
    AdditionalSettingsResultCode, AttributeHandleValueMap, AttributeSetRegionSetPair, ConfigurationResult,
    ConveyedRegionSet, Credentials, FederateHandleSaveStatusPair, FederateRestoreStatus,
    FederationExecutionInformation, FederationExecutionMemberInformation, FomModule, MessageRetractionReturn,
    ParameterHandleValueMap, RangeBounds, RestoreStatus, RtiConfiguration, SaveStatus,
    SupplementalReceiveInfo, SupplementalReflectInfo, TimeQueryReturn,
};

/// The logical time implementation of a federation execution the federate joined (4.1.5), as the RTI
/// ambassador keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JoinedTime {
    /// One of the two standardized implementations (12.4): the library encodes and decodes its times.
    Known(TimeKind),
    /// Another implementation, by the name the RTI gave: its times are bytes for the federate to decode
    /// ([`crate::RtiAmbassador::join_raw`]).
    Foreign(Arc<str>),
}

impl JoinedTime {
    /// The implementation the RTI names in the result of Join. The empty name, which the Federate Protocol
    /// does not allow there (12.13.3.3 b), is the default of 4.5.1 d, `HLAfloat64Time`, as for the standard
    /// Java API (`LogicalTimeFactoryFactory`). Any other name is compared as it is.
    pub(crate) fn from_name(name: &str) -> Self {
        if name.is_empty() {
            return JoinedTime::Known(TimeKind::Float64);
        }
        match TimeKind::from_name(name) {
            Some(kind) => JoinedTime::Known(kind),
            None => JoinedTime::Foreign(Arc::from(name)),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            JoinedTime::Known(kind) => kind.name(),
            JoinedTime::Foreign(name) => name,
        }
    }

    pub(crate) fn kind(&self) -> Option<TimeKind> {
        match self {
            JoinedTime::Known(kind) => Some(*kind),
            JoinedTime::Foreign(_) => None,
        }
    }
}

/// What a conversion needs to know about the federate's situation.
#[derive(Clone, Debug, Default)]
pub(crate) struct WireCx {
    /// Time representation of the federation execution; `None` while not joined, and while joined to one
    /// whose logical time implementation this library does not provide.
    pub(crate) time: Option<TimeKind>,
    /// The name of that other implementation, while joined to such a federation execution: a typed logical
    /// time is sent without bytes and cannot be decoded then.
    pub(crate) foreign_time: Option<Arc<str>>,
}

impl WireCx {
    /// The context of a federate joined with `time`, or not joined.
    pub(crate) fn joined(time: Option<&JoinedTime>) -> Self {
        match time {
            None => WireCx::default(),
            Some(JoinedTime::Known(kind)) => WireCx { time: Some(*kind), foreign_time: None },
            Some(JoinedTime::Foreign(name)) => WireCx { time: None, foreign_time: Some(Arc::clone(name)) },
        }
    }

    /// True when a typed time or interval of representation `kind` is one of the federation execution, or
    /// when the federate is not joined (the RTI then raises `FederateNotExecutionMember`).
    fn sends(&self, kind: TimeKind) -> bool {
        self.foreign_time.is_none() && self.time.is_none_or(|time| time == kind)
    }
}

/// The error for a logical time received while joined to a federation execution whose logical time
/// implementation this library does not provide.
fn foreign_time(name: &str, what: &str) -> RtiError {
    RtiError::internal(format!(
        "the federation execution uses logical time implementation {name:?}, whose {what} this API cannot \
         decode: they are only available as bytes, to a federate that joined for raw logical times"
    ))
}

/// Converts an API argument into the type of a request field.
pub(crate) trait ToWire<W> {
    /// Performs the conversion; fails when the argument cannot be sent (wrong time type, unreadable file).
    fn to_wire(self, cx: &WireCx) -> RtiResult<W>;
}

/// Converts a response or callback field into the API type.
pub(crate) trait FromWire<W>: Sized {
    /// Performs the conversion; fails with `RTIinternalError` on messages no conforming RTI sends.
    fn from_wire(wire: W, cx: &WireCx) -> RtiResult<Self>;
}

/// The error for a message that does not have the shape Annex D requires.
pub(crate) fn malformed(what: impl AsRef<str>) -> RtiError {
    RtiError::internal(format!("malformed message from the RTI: {}", what.as_ref()))
}

macro_rules! identity {
    ($($ty:ty),+) => {$(
        impl ToWire<$ty> for $ty {
            fn to_wire(self, _: &WireCx) -> RtiResult<$ty> {
                Ok(self)
            }
        }

        impl FromWire<$ty> for $ty {
            fn from_wire(wire: $ty, _: &WireCx) -> RtiResult<Self> {
                Ok(wire)
            }
        }
    )+};
}

identity!(bool, u32, f64, String, Bytes);

impl ToWire<String> for &str {
    fn to_wire(self, _: &WireCx) -> RtiResult<String> {
        Ok(self.to_owned())
    }
}

impl ToWire<Bytes> for &[u8] {
    fn to_wire(self, _: &WireCx) -> RtiResult<Bytes> {
        Ok(Bytes::copy_from_slice(self))
    }
}

impl ToWire<Vec<String>> for &BTreeSet<String> {
    fn to_wire(self, _: &WireCx) -> RtiResult<Vec<String>> {
        Ok(self.iter().cloned().collect())
    }
}

impl FromWire<Vec<String>> for BTreeSet<String> {
    fn from_wire(wire: Vec<String>, _: &WireCx) -> RtiResult<Self> {
        Ok(wire.into_iter().collect())
    }
}

macro_rules! handle_sets {
    ($($handle:ident => $set:ident . $field:ident;)+) => {$(
        impl ToWire<Option<proto::$set>> for &BTreeSet<$handle> {
            fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::$set>> {
                let handles = self.iter().map(|handle| proto::$handle { data: handle.encode() }).collect();
                Ok(Some(proto::$set { $field: handles }))
            }
        }

        /// An absent set message is read as the empty set.
        impl FromWire<Option<proto::$set>> for BTreeSet<$handle> {
            fn from_wire(wire: Option<proto::$set>, _: &WireCx) -> RtiResult<Self> {
                let handles = wire.map(|set| set.$field).unwrap_or_default();
                Ok(handles.into_iter().map(|handle| $handle::from_encoded(handle.data)).collect())
            }
        }
    )+};
}

handle_sets! {
    FederateHandle => FederateHandleSet.federate_handle;
    AttributeHandle => AttributeHandleSet.attribute_handle;
    InteractionClassHandle => InteractionClassHandleSet.interaction_class_handle;
    DimensionHandle => DimensionHandleSet.dimension_handle;
    RegionHandle => RegionHandleSet.region_handle;
}

macro_rules! value_maps {
    ($($map:ident : $handle:ident => $entry:ident . $list:ident . $key:ident;)+) => {$(
        impl ToWire<Option<proto::$map>> for &$map {
            fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::$map>> {
                let entries = self
                    .iter()
                    .map(|(handle, value)| proto::$entry {
                        $key: Some(proto::$handle { data: handle.encode() }),
                        value: value.clone(),
                    })
                    .collect();
                Ok(Some(proto::$map { $list: entries }))
            }
        }

        /// An absent map message is read as the empty map.
        impl FromWire<Option<proto::$map>> for $map {
            fn from_wire(wire: Option<proto::$map>, cx: &WireCx) -> RtiResult<Self> {
                let mut map = BTreeMap::new();
                for entry in wire.map(|map| map.$list).unwrap_or_default() {
                    map.insert($handle::from_wire(entry.$key, cx)?, entry.value);
                }
                Ok(map)
            }
        }
    )+};
}

value_maps! {
    AttributeHandleValueMap: AttributeHandle => AttributeHandleValue.attribute_handle_value.attribute_handle;
    ParameterHandleValueMap: ParameterHandle => ParameterHandleValue.parameter_handle_value.parameter_handle;
}

impl ToWire<Option<proto::AttributeSetRegionSetPairList>> for &[AttributeSetRegionSetPair] {
    fn to_wire(self, cx: &WireCx) -> RtiResult<Option<proto::AttributeSetRegionSetPairList>> {
        let mut pairs = Vec::with_capacity(self.len());
        for pair in self {
            pairs.push(proto::AttributeSetRegionSetPair {
                attribute_set: (&pair.attributes).to_wire(cx)?,
                region_set: (&pair.regions).to_wire(cx)?,
            });
        }
        Ok(Some(proto::AttributeSetRegionSetPairList { attribute_set_region_set_pair: pairs }))
    }
}

/// A time of the other representation, or any typed time in a federation execution using a logical time
/// implementation this library does not provide, would be misread by the RTI: it is sent without bytes,
/// which no time representation reads as a time. The RTI raises `InvalidLogicalTime` for it, or an
/// exception that has precedence (1.6), such as `SaveInProgress` (8.8.5): only the RTI knows the whole
/// state of the federate.
impl ToWire<Option<proto::LogicalTime>> for LogicalTime {
    fn to_wire(self, cx: &WireCx) -> RtiResult<Option<proto::LogicalTime>> {
        let data = if cx.sends(self.kind()) { Bytes::copy_from_slice(&self.encode()) } else { Bytes::new() };
        Ok(Some(proto::LogicalTime { data }))
    }
}

impl FromWire<Option<proto::LogicalTime>> for LogicalTime {
    fn from_wire(wire: Option<proto::LogicalTime>, cx: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing logical time"))?;
        if let Some(name) = &cx.foreign_time {
            return Err(foreign_time(name, "times"));
        }
        let kind = cx.time.ok_or_else(|| malformed("logical time received while not joined"))?;
        kind.decode_time(&wire.data).map_err(|error| malformed(error.message))
    }
}

/// The only services taking an interval are the two that set the lookahead (8.2, 8.20). An interval the
/// federation execution cannot use is sent without bytes, as a time is: the RTI raises `InvalidLookahead`,
/// or an exception that has precedence (1.6).
impl ToWire<Option<proto::LogicalTimeInterval>> for LogicalTimeInterval {
    fn to_wire(self, cx: &WireCx) -> RtiResult<Option<proto::LogicalTimeInterval>> {
        let data = if cx.sends(self.kind()) { Bytes::copy_from_slice(&self.encode()) } else { Bytes::new() };
        Ok(Some(proto::LogicalTimeInterval { data }))
    }
}

impl FromWire<Option<proto::LogicalTimeInterval>> for LogicalTimeInterval {
    fn from_wire(wire: Option<proto::LogicalTimeInterval>, cx: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing logical time interval"))?;
        if let Some(name) = &cx.foreign_time {
            return Err(foreign_time(name, "intervals"));
        }
        let kind = cx.time.ok_or_else(|| malformed("logical time interval received while not joined"))?;
        kind.decode_interval(&wire.data).map_err(|error| malformed(error.message))
    }
}

impl ToWire<Option<proto::RangeBounds>> for RangeBounds {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::RangeBounds>> {
        Ok(Some(proto::RangeBounds { lower: self.lower, upper: self.upper }))
    }
}

impl FromWire<Option<proto::RangeBounds>> for RangeBounds {
    fn from_wire(wire: Option<proto::RangeBounds>, _: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing range bounds"))?;
        Ok(RangeBounds { lower: wire.lower, upper: wire.upper })
    }
}

impl ToWire<Option<proto::FomModule>> for &FomModule {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::FomModule>> {
        self.to_proto(ExceptionKind::CouldNotOpenFOM).map(Some)
    }
}

/// A FOM module designator used for the MIM argument: reading it fails with `CouldNotOpenMIM`.
pub(crate) struct Mim<'a>(pub(crate) &'a FomModule);

impl ToWire<Option<proto::FomModule>> for Mim<'_> {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::FomModule>> {
        self.0.to_proto(ExceptionKind::CouldNotOpenMIM).map(Some)
    }
}

impl ToWire<Option<proto::FomModuleSet>> for &[FomModule] {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::FomModuleSet>> {
        let mut modules = Vec::with_capacity(self.len());
        for module in self {
            modules.push(module.to_proto(ExceptionKind::CouldNotOpenFOM)?);
        }
        Ok(Some(proto::FomModuleSet { fom_module: modules }))
    }
}

impl ToWire<Option<proto::RtiConfiguration>> for &RtiConfiguration {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::RtiConfiguration>> {
        Ok(Some(proto::RtiConfiguration {
            configuration_name: self.configuration_name().to_owned(),
            rti_address: self.rti_address().to_owned(),
            additional_settings: self.additional_settings().to_owned(),
        }))
    }
}

impl ToWire<Option<proto::Credentials>> for &Credentials {
    fn to_wire(self, _: &WireCx) -> RtiResult<Option<proto::Credentials>> {
        Ok(Some(proto::Credentials { r#type: self.credentials_type().to_owned(), data: self.data_bytes() }))
    }
}

impl FromWire<Option<proto::ConfigurationResult>> for ConfigurationResult {
    fn from_wire(wire: Option<proto::ConfigurationResult>, cx: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing configuration result"))?;
        Ok(ConfigurationResult {
            configuration_used: wire.configuration_used,
            address_used: wire.address_used,
            additional_settings_result_code: AdditionalSettingsResultCode::from_wire(
                wire.additional_settings_result_code,
                cx,
            )?,
            message: wire.message,
        })
    }
}

impl FromWire<Option<proto::MessageRetractionReturn>> for MessageRetractionReturn {
    fn from_wire(wire: Option<proto::MessageRetractionReturn>, cx: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing message retraction return"))?;
        if !wire.retraction_handle_is_valid {
            return Ok(MessageRetractionReturn { handle: None });
        }
        let handle = MessageRetractionHandle::from_wire(wire.message_retraction_handle, cx)?;
        Ok(MessageRetractionReturn { handle: Some(handle) })
    }
}

impl FromWire<Option<proto::TimeQueryReturn>> for TimeQueryReturn {
    fn from_wire(wire: Option<proto::TimeQueryReturn>, cx: &WireCx) -> RtiResult<Self> {
        let wire = wire.ok_or_else(|| malformed("missing time query return"))?;
        if !wire.logical_time_is_valid {
            return Ok(TimeQueryReturn { time: None });
        }
        Ok(TimeQueryReturn { time: Some(LogicalTime::from_wire(wire.logical_time, cx)?) })
    }
}

/// An absent set of conveyed regions is "no value" (12.10).
impl FromWire<Option<proto::ConveyedRegionSet>> for Option<ConveyedRegionSet> {
    fn from_wire(wire: Option<proto::ConveyedRegionSet>, cx: &WireCx) -> RtiResult<Self> {
        let Some(wire) = wire else {
            return Ok(None);
        };
        let mut regions = BTreeSet::new();
        for region in wire.conveyed_regions {
            let mut ranges = BTreeMap::new();
            for entry in region.dimension_and_range {
                let dimension = DimensionHandle::from_wire(entry.dimension_handle, cx)?;
                ranges.insert(dimension, RangeBounds::from_wire(entry.range_bounds, cx)?);
            }
            regions.insert(ranges);
        }
        Ok(Some(regions))
    }
}

macro_rules! supplemental {
    ($($name:ident),+) => {$(
        impl FromWire<Option<proto::$name>> for $name {
            fn from_wire(wire: Option<proto::$name>, cx: &WireCx) -> RtiResult<Self> {
                let wire = wire.ok_or_else(|| malformed(concat!("missing ", stringify!($name))))?;
                let regions = if wire.conveyed_regions_is_valid { wire.conveyed_regions } else { None };
                Ok($name {
                    producing_federate: FederateHandle::from_wire(wire.producing_federate, cx)?,
                    sent_regions: FromWire::from_wire(regions, cx)?,
                })
            }
        }
    )+};
}

supplemental!(SupplementalReflectInfo, SupplementalReceiveInfo);

impl FromWire<Option<proto::FederationExecutionInformationSet>> for BTreeSet<FederationExecutionInformation> {
    fn from_wire(wire: Option<proto::FederationExecutionInformationSet>, _: &WireCx) -> RtiResult<Self> {
        let entries = wire.map(|set| set.federation_execution_information).unwrap_or_default();
        Ok(entries
            .into_iter()
            .map(|entry| FederationExecutionInformation {
                federation_execution_name: entry.federation_execution_name,
                logical_time_implementation_name: entry.logical_time_implementation_name,
            })
            .collect())
    }
}

impl FromWire<Option<proto::FederationExecutionMemberInformationSet>>
    for BTreeSet<FederationExecutionMemberInformation>
{
    fn from_wire(
        wire: Option<proto::FederationExecutionMemberInformationSet>,
        _: &WireCx,
    ) -> RtiResult<Self> {
        let entries = wire.map(|set| set.federation_execution_member_information).unwrap_or_default();
        Ok(entries
            .into_iter()
            .map(|entry| FederationExecutionMemberInformation {
                federate_name: entry.federate_name,
                federate_type: entry.federate_type,
            })
            .collect())
    }
}

impl FromWire<Option<proto::FederateHandleSaveStatusPairArray>> for Vec<FederateHandleSaveStatusPair> {
    fn from_wire(wire: Option<proto::FederateHandleSaveStatusPairArray>, cx: &WireCx) -> RtiResult<Self> {
        let mut pairs = Vec::new();
        for entry in wire.map(|array| array.federate_handle_save_status_pair).unwrap_or_default() {
            pairs.push(FederateHandleSaveStatusPair {
                federate: FederateHandle::from_wire(entry.federate_handle, cx)?,
                save_status: SaveStatus::from_wire(entry.save_status, cx)?,
            });
        }
        Ok(pairs)
    }
}

impl FromWire<Option<proto::FederateRestoreStatusArray>> for Vec<FederateRestoreStatus> {
    fn from_wire(wire: Option<proto::FederateRestoreStatusArray>, cx: &WireCx) -> RtiResult<Self> {
        let mut statuses = Vec::new();
        for entry in wire.map(|array| array.federate_restore_status).unwrap_or_default() {
            statuses.push(FederateRestoreStatus {
                pre_restore_handle: FederateHandle::from_wire(entry.pre_restore_handle, cx)?,
                post_restore_handle: Option::<FederateHandle>::from_wire(entry.post_restore_handle, cx)?,
                restore_status: RestoreStatus::from_wire(entry.restore_status, cx)?,
            });
        }
        Ok(statuses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ConveyedRegion;

    fn handle(byte: u8) -> Bytes {
        Bytes::from(vec![byte])
    }

    #[test]
    fn a_restore_status_without_restore_has_no_post_restore_handle() {
        // 4.35: the descriptor of a federate that takes no part in a restore has a null post-restore
        // designator, which is an absent field on the wire.
        let cx = WireCx::default();
        let wire = proto::FederateRestoreStatusArray {
            federate_restore_status: vec![
                proto::FederateRestoreStatus {
                    pre_restore_handle: Some(proto::FederateHandle { data: handle(1) }),
                    post_restore_handle: None,
                    restore_status: proto::RestoreStatus::NoRestoreInProgress as i32,
                },
                proto::FederateRestoreStatus {
                    pre_restore_handle: Some(proto::FederateHandle { data: handle(2) }),
                    post_restore_handle: Some(proto::FederateHandle { data: handle(9) }),
                    restore_status: proto::RestoreStatus::FederateRestoring as i32,
                },
            ],
        };
        let statuses = Vec::<FederateRestoreStatus>::from_wire(Some(wire), &cx).unwrap();
        assert_eq!(statuses[0].pre_restore_handle, FederateHandle::from_encoded(handle(1)));
        assert_eq!(statuses[0].post_restore_handle, None);
        assert_eq!(statuses[0].restore_status, RestoreStatus::NoRestoreInProgress);
        assert_eq!(statuses[1].post_restore_handle, Some(FederateHandle::from_encoded(handle(9))));
    }

    #[test]
    fn supplemental_info_records_of_the_datatypes_file() {
        let cx = WireCx::default();
        let regions = proto::ConveyedRegionSet {
            conveyed_regions: vec![proto::ConveyedRegion {
                dimension_and_range: vec![proto::DimensionAndRange {
                    dimension_handle: Some(proto::DimensionHandle { data: handle(7) }),
                    range_bounds: Some(proto::RangeBounds { lower: 1, upper: 5 }),
                }],
            }],
        };
        let wire = proto::SupplementalReflectInfo {
            producing_federate: Some(proto::FederateHandle { data: handle(1) }),
            conveyed_regions_is_valid: true,
            conveyed_regions: Some(regions.clone()),
        };
        let info = SupplementalReflectInfo::from_wire(Some(wire.clone()), &cx).unwrap();
        assert_eq!(info.producing_federate, FederateHandle::from_encoded(handle(1)));
        let region =
            ConveyedRegion::from([(DimensionHandle::from_encoded(handle(7)), RangeBounds::new(1, 5))]);
        assert_eq!(info.sent_regions, Some(ConveyedRegionSet::from([region])));

        // The validity flag decides, whatever the optional field holds.
        let invalid = proto::SupplementalReflectInfo { conveyed_regions_is_valid: false, ..wire };
        assert_eq!(SupplementalReflectInfo::from_wire(Some(invalid), &cx).unwrap().sent_regions, None);

        let wire = proto::SupplementalReceiveInfo {
            producing_federate: Some(proto::FederateHandle { data: handle(2) }),
            conveyed_regions_is_valid: false,
            conveyed_regions: None,
        };
        let info = SupplementalReceiveInfo::from_wire(Some(wire), &cx).unwrap();
        assert_eq!(info.producing_federate, FederateHandle::from_encoded(handle(2)));
        assert_eq!(info.sent_regions, None);
        assert_eq!(
            SupplementalReceiveInfo::from_wire(None, &cx).unwrap_err().kind,
            ExceptionKind::RTIinternalError
        );
    }

    #[test]
    fn a_region_without_bounds_is_malformed() {
        let regions = proto::ConveyedRegionSet {
            conveyed_regions: vec![proto::ConveyedRegion {
                dimension_and_range: vec![proto::DimensionAndRange {
                    dimension_handle: Some(proto::DimensionHandle { data: handle(7) }),
                    range_bounds: None,
                }],
            }],
        };
        let decoded: RtiResult<Option<ConveyedRegionSet>> =
            FromWire::from_wire(Some(regions), &WireCx::default());
        assert_eq!(decoded.unwrap_err().kind, ExceptionKind::RTIinternalError);
    }
}
