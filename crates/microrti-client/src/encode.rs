//! The protobuf form of callback arguments, for [`Callback::encode`](crate::Callback::encode) (cargo
//! feature `test-util`): the inverse of the [`FromWire`](crate::wire::FromWire) conversions of the
//! callbacks. Unlike `ToWire`, which checks arguments against the joined federation execution, nothing
//! here can fail.

use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_core::LogicalTime;
use microrti_proto as proto;

use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, MessageRetractionHandle,
    ObjectClassHandle, ObjectInstanceHandle, ParameterHandle, RegionHandle, TransportationTypeHandle,
};
use crate::types::{
    AttributeHandleValueMap, ConveyedRegionSet, FederateHandleSaveStatusPair, FederateRestoreStatus,
    FederationExecutionInformation, FederationExecutionMemberInformation, OrderType, ParameterHandleValueMap,
    RestoreFailureReason, RestoreStatus, SaveFailureReason, SaveStatus, SynchronizationPointFailureReason,
};

/// Converts a callback argument into the type of its protobuf field.
pub(crate) trait Encode<W> {
    fn encode_wire(&self) -> W;
}

macro_rules! cloned {
    ($($ty:ty),+) => {$(
        impl Encode<$ty> for $ty {
            fn encode_wire(&self) -> $ty {
                self.clone()
            }
        }
    )+};
}

cloned!(String, Bytes, bool);

impl Encode<Vec<String>> for BTreeSet<String> {
    fn encode_wire(&self) -> Vec<String> {
        self.iter().cloned().collect()
    }
}

macro_rules! handles {
    ($($handle:ident),+) => {$(
        impl Encode<Option<proto::$handle>> for $handle {
            fn encode_wire(&self) -> Option<proto::$handle> {
                Some(proto::$handle { data: self.encode() })
            }
        }

        /// No value (12.10) is an absent field.
        impl Encode<Option<proto::$handle>> for Option<$handle> {
            fn encode_wire(&self) -> Option<proto::$handle> {
                self.as_ref().and_then(Encode::encode_wire)
            }
        }
    )+};
}

handles!(
    FederateHandle,
    ObjectClassHandle,
    AttributeHandle,
    InteractionClassHandle,
    ParameterHandle,
    ObjectInstanceHandle,
    DimensionHandle,
    RegionHandle,
    TransportationTypeHandle,
    MessageRetractionHandle
);

macro_rules! handle_sets {
    ($($handle:ident => $set:ident . $field:ident;)+) => {$(
        impl Encode<Option<proto::$set>> for BTreeSet<$handle> {
            fn encode_wire(&self) -> Option<proto::$set> {
                let handles = self.iter().map(|handle| proto::$handle { data: handle.encode() }).collect();
                Some(proto::$set { $field: handles })
            }
        }
    )+};
}

handle_sets! {
    FederateHandle => FederateHandleSet.federate_handle;
    AttributeHandle => AttributeHandleSet.attribute_handle;
}

macro_rules! value_maps {
    ($($map:ident : $entry:ident . $list:ident . $key:ident;)+) => {$(
        impl Encode<Option<proto::$map>> for $map {
            fn encode_wire(&self) -> Option<proto::$map> {
                let entries = self
                    .iter()
                    .map(|(handle, value)| proto::$entry { $key: handle.encode_wire(), value: value.clone() })
                    .collect();
                Some(proto::$map { $list: entries })
            }
        }
    )+};
}

value_maps! {
    AttributeHandleValueMap: AttributeHandleValue.attribute_handle_value.attribute_handle;
    ParameterHandleValueMap: ParameterHandleValue.parameter_handle_value.parameter_handle;
}

macro_rules! enums {
    ($($ty:ident),+) => {$(
        impl Encode<i32> for $ty {
            fn encode_wire(&self) -> i32 {
                self.to_i32()
            }
        }
    )+};
}

enums!(
    OrderType,
    SynchronizationPointFailureReason,
    SaveFailureReason,
    RestoreFailureReason,
    SaveStatus,
    RestoreStatus
);

impl Encode<Option<proto::LogicalTime>> for LogicalTime {
    fn encode_wire(&self) -> Option<proto::LogicalTime> {
        Some(proto::LogicalTime { data: Bytes::copy_from_slice(&self.encode()) })
    }
}

/// No conveyed regions (12.10, 9.1.7) is an absent field.
impl Encode<Option<proto::ConveyedRegionSet>> for Option<ConveyedRegionSet> {
    fn encode_wire(&self) -> Option<proto::ConveyedRegionSet> {
        let regions = self.as_ref()?;
        let conveyed_regions = regions
            .iter()
            .map(|region| proto::ConveyedRegion {
                dimension_and_range: region
                    .iter()
                    .map(|(dimension, bounds)| proto::DimensionAndRange {
                        dimension_handle: dimension.encode_wire(),
                        range_bounds: Some(proto::RangeBounds { lower: bounds.lower, upper: bounds.upper }),
                    })
                    .collect(),
            })
            .collect();
        Some(proto::ConveyedRegionSet { conveyed_regions })
    }
}

impl Encode<Option<proto::FederationExecutionInformationSet>> for BTreeSet<FederationExecutionInformation> {
    fn encode_wire(&self) -> Option<proto::FederationExecutionInformationSet> {
        let federation_execution_information = self
            .iter()
            .map(|entry| proto::FederationExecutionInformation {
                federation_execution_name: entry.federation_execution_name.clone(),
                logical_time_implementation_name: entry.logical_time_implementation_name.clone(),
            })
            .collect();
        Some(proto::FederationExecutionInformationSet { federation_execution_information })
    }
}

impl Encode<Option<proto::FederationExecutionMemberInformationSet>>
    for BTreeSet<FederationExecutionMemberInformation>
{
    fn encode_wire(&self) -> Option<proto::FederationExecutionMemberInformationSet> {
        let federation_execution_member_information = self
            .iter()
            .map(|entry| proto::FederationExecutionMemberInformation {
                federate_name: entry.federate_name.clone(),
                federate_type: entry.federate_type.clone(),
            })
            .collect();
        Some(proto::FederationExecutionMemberInformationSet { federation_execution_member_information })
    }
}

impl Encode<Option<proto::FederateHandleSaveStatusPairArray>> for Vec<FederateHandleSaveStatusPair> {
    fn encode_wire(&self) -> Option<proto::FederateHandleSaveStatusPairArray> {
        let federate_handle_save_status_pair = self
            .iter()
            .map(|pair| proto::FederateHandleSaveStatusPair {
                federate_handle: pair.federate.encode_wire(),
                save_status: pair.save_status.encode_wire(),
            })
            .collect();
        Some(proto::FederateHandleSaveStatusPairArray { federate_handle_save_status_pair })
    }
}

impl Encode<Option<proto::FederateRestoreStatusArray>> for Vec<FederateRestoreStatus> {
    fn encode_wire(&self) -> Option<proto::FederateRestoreStatusArray> {
        let federate_restore_status = self
            .iter()
            .map(|status| proto::FederateRestoreStatus {
                pre_restore_handle: status.pre_restore_handle.encode_wire(),
                post_restore_handle: status.post_restore_handle.encode_wire(),
                restore_status: status.restore_status.encode_wire(),
            })
            .collect();
        Some(proto::FederateRestoreStatusArray { federate_restore_status })
    }
}
