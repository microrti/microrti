//! Shared helpers of the integration tests: a harness around the mock link and sample values.
//!
//! For every protobuf type `X` used by a service there is a pair of functions: `t_x(n)` builds the API value
//! and `p_x(n)` the protobuf field holding the same sample number `n`, written independently of the
//! conversions under test.
#![allow(dead_code, unused_imports)]

pub mod acting;

pub use std::collections::{BTreeMap, BTreeSet};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};

pub use microrti_client::proto::call_request::CallRequest as Call;
pub use microrti_client::proto::call_response::CallResponse as Reply;
pub use microrti_client::proto::callback_request::CallbackRequest as WireCallback;
pub use microrti_client::proto::callback_response::CallbackResponse as CallbackReply;
pub use microrti_client::testing::MockLink;
pub use microrti_client::*;

/// An RTI ambassador on a mock link.
pub struct Harness {
    pub rti: RtiAmbassador,
    pub link: Arc<MockLink>,
}

/// An ambassador that is not connected yet, with the mock link its Connect will use.
pub fn unconnected() -> (RtiAmbassador, Arc<MockLink>) {
    let link = MockLink::new();
    (RtiAmbassador::with_link(link.clone()), link)
}

/// The response to a join naming the given logical time implementation.
pub fn join_reply(time_name: &str) -> Reply {
    Reply::JoinFederationExecutionResponse(proto::JoinFederationExecutionResponse {
        result: Some(proto::JoinResult {
            federate_handle: p_federate_handle(1),
            logical_time_implementation_name: time_name.to_owned(),
        }),
    })
}

impl Harness {
    pub fn connected_with(federate: impl FederateAmbassador + Send + 'static, model: CallbackModel) -> Self {
        let (rti, link) = unconnected();
        rti.connect(federate, model).unwrap();
        Harness { rti, link }
    }

    /// Connected in the EVOKED model with a federate ambassador that ignores everything.
    pub fn connected() -> Self {
        Self::connected_with(NullFederateAmbassador, CallbackModel::Evoked)
    }

    pub fn joined_with(
        federate: impl FederateAmbassador + Send + 'static,
        model: CallbackModel,
        time: TimeKind,
    ) -> Self {
        let h = Self::connected_with(federate, model);
        h.link.push_reply(join_reply(time.name()));
        h.rti.join_federation_execution("TestFederate", "TestFederation").unwrap();
        h
    }

    /// Connected (EVOKED) and joined to a federation execution using `HLAfloat64Time`.
    pub fn joined() -> Self {
        Self::joined_with(NullFederateAmbassador, CallbackModel::Evoked, TimeKind::Float64)
    }

    /// Scripts `reply`, runs `call` and checks that it produced exactly one request equal to `request`.
    pub fn exchange<T>(
        &self,
        request: Call,
        reply: Reply,
        call: impl FnOnce(&RtiAmbassador) -> RtiResult<T>,
    ) -> T {
        let name = request_name(&request);
        let before = self.link.requests().len();
        self.link.push_reply(reply);
        let value = match call(&self.rti) {
            Ok(value) => value,
            Err(error) => panic!("{name} failed: {error}"),
        };
        let requests = self.link.requests();
        assert_eq!(requests.len(), before + 1, "{name} must send exactly one request");
        assert_eq!(requests[before], request, "{name}");
        value
    }

    /// Scripts an exception and returns the error the call maps it to.
    pub fn exception<T: std::fmt::Debug>(
        &self,
        exception_name: &str,
        call: impl FnOnce(&RtiAmbassador) -> RtiResult<T>,
    ) -> RtiError {
        self.link.push_exception(exception_name, "details from the RTI");
        call(&self.rti).unwrap_err()
    }
}

/// A callback collector for closure based federate ambassadors.
pub fn collector() -> (Arc<Mutex<Vec<Callback>>>, impl FederateAmbassador + Send + 'static) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let federate = CallbackFn::new(move |callback: Callback| {
        sink.lock().unwrap().push(callback);
        Ok(())
    });
    (seen, federate)
}

/// Polls `condition` until it holds; false if it does not within `timeout`.
pub fn wait_until(timeout: Duration, condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

// ---- scalar samples ----

pub fn t_string(n: u8) -> String {
    format!("text-{n}")
}
pub fn p_string(n: u8) -> String {
    format!("text-{n}")
}
pub fn t_bytes(n: u8) -> Bytes {
    Bytes::from(format!("tag-{n}"))
}
pub fn p_bytes(n: u8) -> Bytes {
    Bytes::from(format!("tag-{n}"))
}
pub fn t_bool(n: u8) -> bool {
    n % 2 == 1
}
pub fn p_bool(n: u8) -> bool {
    n % 2 == 1
}
pub fn t_uint32(n: u8) -> u32 {
    1000 + u32::from(n)
}
pub fn p_uint32(n: u8) -> u32 {
    1000 + u32::from(n)
}
pub fn t_double(n: u8) -> f64 {
    f64::from(n) + 0.25
}
pub fn p_double(n: u8) -> f64 {
    f64::from(n) + 0.25
}
pub fn t_strings(n: u8) -> BTreeSet<String> {
    BTreeSet::from([format!("name-{n}-a"), format!("name-{n}-b")])
}
pub fn p_strings(n: u8) -> Vec<String> {
    vec![format!("name-{n}-a"), format!("name-{n}-b")]
}

// ---- handles: two bytes, a tag per handle type and the sample number ----

macro_rules! handle_samples {
    ($($t:ident $p:ident $raw:ident $ty:ident $tag:literal;)+) => {$(
        pub fn $t(n: u8) -> $ty {
            $ty::from_encoded(vec![$tag, n])
        }
        pub fn $raw(n: u8) -> proto::$ty {
            proto::$ty { data: Bytes::from(vec![$tag, n]) }
        }
        pub fn $p(n: u8) -> Option<proto::$ty> {
            Some($raw(n))
        }
    )+};
}

handle_samples! {
    t_federate_handle p_federate_handle raw_federate_handle FederateHandle 0xF0;
    t_object_class_handle p_object_class_handle raw_object_class_handle ObjectClassHandle 0xC0;
    t_attribute_handle p_attribute_handle raw_attribute_handle AttributeHandle 0xA0;
    t_interaction_class_handle p_interaction_class_handle raw_interaction_class_handle InteractionClassHandle 0x10;
    t_parameter_handle p_parameter_handle raw_parameter_handle ParameterHandle 0x20;
    t_object_instance_handle p_object_instance_handle raw_object_instance_handle ObjectInstanceHandle 0x30;
    t_dimension_handle p_dimension_handle raw_dimension_handle DimensionHandle 0xD0;
    t_region_handle p_region_handle raw_region_handle RegionHandle 0xE0;
    t_transportation_type_handle p_transportation_type_handle raw_transportation_type_handle TransportationTypeHandle 0x70;
    t_message_retraction_handle p_message_retraction_handle raw_message_retraction_handle MessageRetractionHandle 0x80;
}

// ---- sets of two handles (samples n and n + 1) ----

macro_rules! set_samples {
    ($($t:ident $p:ident $set:ident $field:ident $t_handle:ident $raw_handle:ident;)+) => {$(
        pub fn $t(n: u8) -> $set {
            BTreeSet::from([$t_handle(n), $t_handle(n + 1)])
        }
        pub fn $p(n: u8) -> Option<proto::$set> {
            Some(proto::$set { $field: vec![$raw_handle(n), $raw_handle(n + 1)] })
        }
    )+};
}

set_samples! {
    t_federate_handle_set p_federate_handle_set FederateHandleSet federate_handle t_federate_handle raw_federate_handle;
    t_attribute_handle_set p_attribute_handle_set AttributeHandleSet attribute_handle t_attribute_handle raw_attribute_handle;
    t_interaction_class_handle_set p_interaction_class_handle_set InteractionClassHandleSet interaction_class_handle t_interaction_class_handle raw_interaction_class_handle;
    t_dimension_handle_set p_dimension_handle_set DimensionHandleSet dimension_handle t_dimension_handle raw_dimension_handle;
    t_region_handle_set p_region_handle_set RegionHandleSet region_handle t_region_handle raw_region_handle;
}

// ---- value maps with two entries ----

pub fn t_attribute_handle_value_map(n: u8) -> AttributeHandleValueMap {
    BTreeMap::from([
        (t_attribute_handle(n), Bytes::from(format!("value-{n}-a"))),
        (t_attribute_handle(n + 1), Bytes::from(format!("value-{n}-b"))),
    ])
}
pub fn p_attribute_handle_value_map(n: u8) -> Option<proto::AttributeHandleValueMap> {
    Some(proto::AttributeHandleValueMap {
        attribute_handle_value: vec![
            proto::AttributeHandleValue {
                attribute_handle: p_attribute_handle(n),
                value: Bytes::from(format!("value-{n}-a")),
            },
            proto::AttributeHandleValue {
                attribute_handle: p_attribute_handle(n + 1),
                value: Bytes::from(format!("value-{n}-b")),
            },
        ],
    })
}
pub fn t_parameter_handle_value_map(n: u8) -> ParameterHandleValueMap {
    BTreeMap::from([
        (t_parameter_handle(n), Bytes::from(format!("value-{n}-a"))),
        (t_parameter_handle(n + 1), Bytes::from(format!("value-{n}-b"))),
    ])
}
pub fn p_parameter_handle_value_map(n: u8) -> Option<proto::ParameterHandleValueMap> {
    Some(proto::ParameterHandleValueMap {
        parameter_handle_value: vec![
            proto::ParameterHandleValue {
                parameter_handle: p_parameter_handle(n),
                value: Bytes::from(format!("value-{n}-a")),
            },
            proto::ParameterHandleValue {
                parameter_handle: p_parameter_handle(n + 1),
                value: Bytes::from(format!("value-{n}-b")),
            },
        ],
    })
}

pub fn t_attribute_set_region_set_pair_list(n: u8) -> AttributeSetRegionSetPairList {
    vec![
        AttributeSetRegionSetPair::new(t_attribute_handle_set(n), t_region_handle_set(n)),
        AttributeSetRegionSetPair::new(t_attribute_handle_set(n + 2), t_region_handle_set(n + 2)),
    ]
}
pub fn p_attribute_set_region_set_pair_list(n: u8) -> Option<proto::AttributeSetRegionSetPairList> {
    Some(proto::AttributeSetRegionSetPairList {
        attribute_set_region_set_pair: vec![
            proto::AttributeSetRegionSetPair {
                attribute_set: p_attribute_handle_set(n),
                region_set: p_region_handle_set(n),
            },
            proto::AttributeSetRegionSetPair {
                attribute_set: p_attribute_handle_set(n + 2),
                region_set: p_region_handle_set(n + 2),
            },
        ],
    })
}

// ---- logical time (the harness joins a federation execution using HLAfloat64Time) ----

pub fn t_logical_time(n: u8) -> LogicalTime {
    LogicalTime::Float64(f64::from(n) + 0.5)
}
pub fn p_logical_time(n: u8) -> Option<proto::LogicalTime> {
    Some(proto::LogicalTime { data: Bytes::copy_from_slice(&(f64::from(n) + 0.5).to_be_bytes()) })
}
pub fn t_logical_time_interval(n: u8) -> LogicalTimeInterval {
    LogicalTimeInterval::Float64(f64::from(n) + 0.125)
}
pub fn p_logical_time_interval(n: u8) -> Option<proto::LogicalTimeInterval> {
    Some(proto::LogicalTimeInterval { data: Bytes::copy_from_slice(&(f64::from(n) + 0.125).to_be_bytes()) })
}

// ---- enumerations ----

pub fn t_order_type(n: u8) -> OrderType {
    if n.is_multiple_of(2) { OrderType::Receive } else { OrderType::Timestamp }
}
pub fn p_order_type(n: u8) -> i32 {
    if n.is_multiple_of(2) { proto::OrderType::Receive as i32 } else { proto::OrderType::Timestamp as i32 }
}
pub fn t_resign_action(_: u8) -> ResignAction {
    ResignAction::DeleteObjectsThenDivest
}
pub fn p_resign_action(_: u8) -> i32 {
    proto::ResignAction::DeleteObjectsThenDivest as i32
}
pub fn t_service_group(_: u8) -> ServiceGroup {
    ServiceGroup::TimeManagement
}
pub fn p_service_group(_: u8) -> i32 {
    proto::ServiceGroup::TimeManagement as i32
}
pub fn t_synchronization_point_failure_reason(_: u8) -> SynchronizationPointFailureReason {
    SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined
}
pub fn p_synchronization_point_failure_reason(_: u8) -> i32 {
    proto::SynchronizationPointFailureReason::SynchronizationSetMemberNotJoined as i32
}
pub fn t_save_failure_reason(_: u8) -> SaveFailureReason {
    SaveFailureReason::SaveTimeCannotBeHonored
}
pub fn p_save_failure_reason(_: u8) -> i32 {
    proto::SaveFailureReason::SaveTimeCannotBeHonored as i32
}
pub fn t_restore_failure_reason(_: u8) -> RestoreFailureReason {
    RestoreFailureReason::FederateResignedDuringRestore
}
pub fn p_restore_failure_reason(_: u8) -> i32 {
    proto::RestoreFailureReason::FederateResignedDuringRestore as i32
}

// ---- records ----

pub fn t_range_bounds(n: u8) -> RangeBounds {
    RangeBounds::new(u32::from(n), u32::from(n) + 100)
}
pub fn raw_range_bounds(n: u8) -> proto::RangeBounds {
    proto::RangeBounds { lower: u32::from(n), upper: u32::from(n) + 100 }
}
pub fn p_range_bounds(n: u8) -> Option<proto::RangeBounds> {
    Some(raw_range_bounds(n))
}

pub fn t_fom_module(n: u8) -> FomModule {
    FomModule::content(format!("module{n}.xml"), format!("<objectModel n=\"{n}\"/>"))
}
pub fn raw_fom_module(n: u8) -> proto::FomModule {
    proto::FomModule {
        fom_module: Some(proto::fom_module::FomModule::File(proto::FileFomModule {
            name: format!("module{n}.xml"),
            content: Bytes::from(format!("<objectModel n=\"{n}\"/>")),
        })),
    }
}
pub fn p_fom_module(n: u8) -> Option<proto::FomModule> {
    Some(raw_fom_module(n))
}
pub fn t_fom_module_set(n: u8) -> Vec<FomModule> {
    vec![
        t_fom_module(n),
        FomModule::url(format!("https://example.org/fom{n}.xml")),
        FomModule::compressed(vec![0x50, 0x4b, n]),
    ]
}
pub fn p_fom_module_set(n: u8) -> Option<proto::FomModuleSet> {
    Some(proto::FomModuleSet {
        fom_module: vec![
            raw_fom_module(n),
            proto::FomModule {
                fom_module: Some(proto::fom_module::FomModule::Url(format!(
                    "https://example.org/fom{n}.xml"
                ))),
            },
            proto::FomModule {
                fom_module: Some(proto::fom_module::FomModule::CompressedModule(Bytes::from(vec![
                    0x50, 0x4b, n,
                ]))),
            },
        ],
    })
}

pub fn t_message_retraction_return(n: u8) -> MessageRetractionReturn {
    MessageRetractionReturn { handle: Some(t_message_retraction_handle(n)) }
}
pub fn p_message_retraction_return(n: u8) -> Option<proto::MessageRetractionReturn> {
    Some(proto::MessageRetractionReturn {
        retraction_handle_is_valid: true,
        message_retraction_handle: p_message_retraction_handle(n),
    })
}
pub fn t_time_query_return(n: u8) -> TimeQueryReturn {
    TimeQueryReturn { time: Some(t_logical_time(n)) }
}
pub fn p_time_query_return(n: u8) -> Option<proto::TimeQueryReturn> {
    Some(proto::TimeQueryReturn { logical_time_is_valid: true, logical_time: p_logical_time(n) })
}

pub fn t_federation_execution_information_set(n: u8) -> BTreeSet<FederationExecutionInformation> {
    BTreeSet::from([
        FederationExecutionInformation {
            federation_execution_name: format!("federation-{n}-a"),
            logical_time_implementation_name: "HLAfloat64Time".to_owned(),
        },
        FederationExecutionInformation {
            federation_execution_name: format!("federation-{n}-b"),
            logical_time_implementation_name: "HLAinteger64Time".to_owned(),
        },
    ])
}
pub fn p_federation_execution_information_set(n: u8) -> Option<proto::FederationExecutionInformationSet> {
    Some(proto::FederationExecutionInformationSet {
        federation_execution_information: vec![
            proto::FederationExecutionInformation {
                federation_execution_name: format!("federation-{n}-b"),
                logical_time_implementation_name: "HLAinteger64Time".to_owned(),
            },
            proto::FederationExecutionInformation {
                federation_execution_name: format!("federation-{n}-a"),
                logical_time_implementation_name: "HLAfloat64Time".to_owned(),
            },
        ],
    })
}
pub fn t_federation_execution_member_information_set(
    n: u8,
) -> BTreeSet<FederationExecutionMemberInformation> {
    BTreeSet::from([
        FederationExecutionMemberInformation {
            federate_name: format!("federate-{n}-a"),
            federate_type: "Chef".to_owned(),
        },
        FederationExecutionMemberInformation {
            federate_name: format!("federate-{n}-b"),
            federate_type: "Waiter".to_owned(),
        },
    ])
}
pub fn p_federation_execution_member_information_set(
    n: u8,
) -> Option<proto::FederationExecutionMemberInformationSet> {
    Some(proto::FederationExecutionMemberInformationSet {
        federation_execution_member_information: vec![
            proto::FederationExecutionMemberInformation {
                federate_name: format!("federate-{n}-a"),
                federate_type: "Chef".to_owned(),
            },
            proto::FederationExecutionMemberInformation {
                federate_name: format!("federate-{n}-b"),
                federate_type: "Waiter".to_owned(),
            },
        ],
    })
}

pub fn t_federate_handle_save_status_pair_array(n: u8) -> Vec<FederateHandleSaveStatusPair> {
    vec![
        FederateHandleSaveStatusPair {
            federate: t_federate_handle(n),
            save_status: SaveStatus::FederateSaving,
        },
        FederateHandleSaveStatusPair {
            federate: t_federate_handle(n + 1),
            save_status: SaveStatus::FederateWaitingForFederationToSave,
        },
    ]
}
pub fn p_federate_handle_save_status_pair_array(n: u8) -> Option<proto::FederateHandleSaveStatusPairArray> {
    Some(proto::FederateHandleSaveStatusPairArray {
        federate_handle_save_status_pair: vec![
            proto::FederateHandleSaveStatusPair {
                federate_handle: p_federate_handle(n),
                save_status: proto::SaveStatus::FederateSaving as i32,
            },
            proto::FederateHandleSaveStatusPair {
                federate_handle: p_federate_handle(n + 1),
                save_status: proto::SaveStatus::FederateWaitingForFederationToSave as i32,
            },
        ],
    })
}
pub fn t_federate_restore_status_array(n: u8) -> Vec<FederateRestoreStatus> {
    vec![
        FederateRestoreStatus {
            pre_restore_handle: t_federate_handle(n),
            post_restore_handle: Some(t_federate_handle(n + 10)),
            restore_status: RestoreStatus::FederateRestoring,
        },
        FederateRestoreStatus {
            pre_restore_handle: t_federate_handle(n + 1),
            post_restore_handle: Some(t_federate_handle(n + 11)),
            restore_status: RestoreStatus::FederatePreparedToRestore,
        },
    ]
}
pub fn p_federate_restore_status_array(n: u8) -> Option<proto::FederateRestoreStatusArray> {
    Some(proto::FederateRestoreStatusArray {
        federate_restore_status: vec![
            proto::FederateRestoreStatus {
                pre_restore_handle: p_federate_handle(n),
                post_restore_handle: p_federate_handle(n + 10),
                restore_status: proto::RestoreStatus::FederateRestoring as i32,
            },
            proto::FederateRestoreStatus {
                pre_restore_handle: p_federate_handle(n + 1),
                post_restore_handle: p_federate_handle(n + 11),
                restore_status: proto::RestoreStatus::FederatePreparedToRestore as i32,
            },
        ],
    })
}

/// Two regions: one with two dimensions, one with a single dimension.
pub fn t_conveyed_region_set(n: u8) -> ConveyedRegionSet {
    BTreeSet::from([
        BTreeMap::from([
            (t_dimension_handle(n), t_range_bounds(n)),
            (t_dimension_handle(n + 1), t_range_bounds(n + 1)),
        ]),
        BTreeMap::from([(t_dimension_handle(n + 2), t_range_bounds(n + 2))]),
    ])
}
pub fn p_conveyed_region_set(n: u8) -> Option<proto::ConveyedRegionSet> {
    let range = |n: u8| proto::DimensionAndRange {
        dimension_handle: p_dimension_handle(n),
        range_bounds: p_range_bounds(n),
    };
    Some(proto::ConveyedRegionSet {
        conveyed_regions: vec![
            proto::ConveyedRegion { dimension_and_range: vec![range(n + 2)] },
            proto::ConveyedRegion { dimension_and_range: vec![range(n + 1), range(n)] },
        ],
    })
}
