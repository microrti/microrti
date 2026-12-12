//! Conversions between protobuf values and engine values (`convert.rs`).

use crate::common;

use std::collections::{BTreeMap, BTreeSet};

use ExceptionKind as E;
use common::*;
use convert::{Extent, Range};

fn raw_attribute(data: &'static [u8]) -> proto::AttributeHandle {
    proto::AttributeHandle { data: Bytes::from_static(data) }
}

#[test]
fn mandatory_handle() {
    let good = object_class(5);
    assert_eq!(
        convert::decode_handle::<ObjectClassHandle>(Some(&good), E::ObjectClassNotDefined),
        Ok(ObjectClassHandle(5))
    );

    // The caller chooses the exception; the message says what was wrong.
    let missing = convert::decode_handle::<ObjectClassHandle>(None, E::ObjectClassNotDefined).unwrap_err();
    assert_eq!(missing.kind, E::ObjectClassNotDefined);
    assert!(
        missing.message.contains("object class") && missing.message.contains("missing"),
        "{}",
        missing.message
    );

    let short = proto::ObjectInstanceHandle { data: Bytes::from_static(&[1, 2, 3]) };
    let malformed =
        convert::decode_handle::<ObjectInstanceHandle>(Some(&short), E::ObjectInstanceNotKnown).unwrap_err();
    assert_eq!(malformed.kind, E::ObjectInstanceNotKnown);
    assert!(malformed.message.contains("3 bytes instead of 8"), "{}", malformed.message);

    let other = convert::decode_handle::<ObjectInstanceHandle>(Some(&short), E::InvalidObjectInstanceHandle)
        .unwrap_err();
    assert_eq!(other.kind, E::InvalidObjectInstanceHandle);
}

#[test]
fn handle_sets_roundtrip_sorted() {
    let set: proto::AttributeHandleSet = convert::encode_handle_set([3, 1, 2].map(AttributeHandle));
    let wire: Vec<&[u8]> = set.attribute_handle.iter().map(|h| h.data.as_ref()).collect();
    assert_eq!(wire, [[0, 0, 0, 1], [0, 0, 0, 2], [0, 0, 0, 3]]);
    let decoded = convert::decode_handle_set(Some(&set), E::AttributeNotDefined).unwrap();
    assert_eq!(decoded, [1, 2, 3].map(AttributeHandle).into_iter().collect::<BTreeSet<_>>());

    // Every kind of set.
    assert_eq!(set_of(&federates([2, 1])), [1, 2].map(FederateHandle).into_iter().collect());
    assert_eq!(set_of(&interaction_classes([9])), [InteractionClassHandle(9)].into_iter().collect());
    assert_eq!(set_of(&dimensions([4, 5])), [4, 5].map(DimensionHandle).into_iter().collect());
    assert_eq!(set_of(&regions([u64::MAX, 0])), [0, u64::MAX].map(RegionHandle).into_iter().collect());
    assert_eq!(set_of(&attributes([])), BTreeSet::new());
}

#[test]
fn handle_set_duplicates_and_bad_elements() {
    // Duplicates on input are dropped (12.13.3.3 h leaves them to the sender).
    let received = proto::AttributeHandleSet {
        attribute_handle: vec![attribute(2), attribute(1), attribute(2), attribute(2)],
    };
    let decoded = convert::decode_handle_set(Some(&received), E::AttributeNotDefined).unwrap();
    assert_eq!(decoded.into_iter().collect::<Vec<_>>(), [AttributeHandle(1), AttributeHandle(2)]);

    // Duplicates never go out.
    let sent: proto::AttributeHandleSet = convert::encode_handle_set([2, 1, 2, 1].map(AttributeHandle));
    assert_eq!(sent, attributes([1, 2]));

    // A missing set is empty.
    let nothing = convert::decode_handle_set::<proto::RegionHandleSet>(None, E::InvalidRegion).unwrap();
    assert!(nothing.is_empty());

    // One malformed element spoils the set, with the exception of the caller.
    let received = proto::AttributeHandleSet { attribute_handle: vec![attribute(1), raw_attribute(&[1, 2])] };
    let e = convert::decode_handle_set(Some(&received), E::AttributeNotDefined).unwrap_err();
    assert_eq!(e.kind, E::AttributeNotDefined);
    assert!(e.message.contains("attribute"), "{}", e.message);
}

#[test]
fn attribute_value_maps() {
    let map = attribute_values([(2, "two"), (1, "one")]);
    let keys: Vec<_> = map
        .attribute_handle_value
        .iter()
        .map(|e| handle_of::<AttributeHandle>(e.attribute_handle.as_ref()))
        .collect();
    assert_eq!(keys, [AttributeHandle(1), AttributeHandle(2)], "encoded in ascending order");
    let decoded = convert::decode_attribute_values(Some(&map), E::AttributeNotDefined).unwrap();
    assert_eq!(
        decoded,
        BTreeMap::from([(AttributeHandle(1), bytes("one")), (AttributeHandle(2), bytes("two"))])
    );
    assert_eq!(attribute_values_of(&map), decoded);

    // Empty values are values.
    let map = attribute_values([(1, "")]);
    assert_eq!(attribute_values_of(&map)[&AttributeHandle(1)], Bytes::new());

    // A duplicated key: the last value wins, on input and on output.
    let entry = |id, value: &str| proto::AttributeHandleValue {
        attribute_handle: Some(attribute(id)),
        value: bytes(value),
    };
    let received = proto::AttributeHandleValueMap {
        attribute_handle_value: vec![entry(1, "first"), entry(2, "x"), entry(1, "last")],
    };
    let decoded = convert::decode_attribute_values(Some(&received), E::AttributeNotDefined).unwrap();
    assert_eq!(
        decoded,
        BTreeMap::from([(AttributeHandle(1), bytes("last")), (AttributeHandle(2), bytes("x"))])
    );
    let sent = convert::encode_attribute_values([
        (AttributeHandle(1), bytes("first")),
        (AttributeHandle(1), bytes("last")),
    ]);
    assert_eq!(sent, attribute_values([(1, "last")]));

    // Missing map, missing key, malformed key.
    assert!(convert::decode_attribute_values(None, E::AttributeNotDefined).unwrap().is_empty());
    let no_key = proto::AttributeHandleValue { attribute_handle: None, value: bytes("v") };
    let received = proto::AttributeHandleValueMap { attribute_handle_value: vec![no_key] };
    assert_eq!(
        convert::decode_attribute_values(Some(&received), E::AttributeNotDefined).unwrap_err().kind,
        E::AttributeNotDefined
    );
    let bad_key =
        proto::AttributeHandleValue { attribute_handle: Some(raw_attribute(&[9; 5])), value: bytes("v") };
    let received = proto::AttributeHandleValueMap { attribute_handle_value: vec![bad_key] };
    assert_eq!(
        convert::decode_attribute_values(Some(&received), E::InvalidAttributeHandle).unwrap_err().kind,
        E::InvalidAttributeHandle
    );
}

#[test]
fn parameter_value_maps() {
    let map = parameter_values([(7, [1u8, 2, 3].as_slice()), (3, [].as_slice())]);
    let decoded = convert::decode_parameter_values(Some(&map), E::InteractionParameterNotDefined).unwrap();
    assert_eq!(
        decoded,
        BTreeMap::from([(ParameterHandle(3), Bytes::new()), (ParameterHandle(7), bytes([1u8, 2, 3]))])
    );
    assert_eq!(parameter_values_of(&map), decoded);

    let entry = |id, value: &str| proto::ParameterHandleValue {
        parameter_handle: Some(parameter(id)),
        value: bytes(value),
    };
    let received =
        proto::ParameterHandleValueMap { parameter_handle_value: vec![entry(1, "first"), entry(1, "last")] };
    let decoded =
        convert::decode_parameter_values(Some(&received), E::InteractionParameterNotDefined).unwrap();
    assert_eq!(decoded, BTreeMap::from([(ParameterHandle(1), bytes("last"))]));
    let sent = convert::encode_parameter_values([
        (ParameterHandle(1), bytes("a")),
        (ParameterHandle(1), bytes("b")),
    ]);
    assert_eq!(sent, parameter_values([(1, "b")]));

    assert!(convert::decode_parameter_values(None, E::InteractionParameterNotDefined).unwrap().is_empty());
    let no_key = proto::ParameterHandleValue { parameter_handle: None, value: bytes("v") };
    let received = proto::ParameterHandleValueMap { parameter_handle_value: vec![no_key] };
    let e = convert::decode_parameter_values(Some(&received), E::InteractionParameterNotDefined).unwrap_err();
    assert_eq!(e.kind, E::InteractionParameterNotDefined);
}

#[test]
fn attribute_region_pairs_keep_their_order() {
    let list = attribute_region_pairs([(vec![2, 1], vec![9]), (vec![3], vec![8, 7]), (vec![2, 1], vec![9])]);
    let decoded =
        convert::decode_attribute_region_pairs(Some(&list), E::AttributeNotDefined, E::InvalidRegion)
            .unwrap();
    assert_eq!(decoded.len(), 3, "a collection: the repeated pair stays");
    let attrs = |ids: &[u32]| ids.iter().copied().map(AttributeHandle).collect::<BTreeSet<_>>();
    let regs = |ids: &[u64]| ids.iter().copied().map(RegionHandle).collect::<BTreeSet<_>>();
    assert_eq!(decoded[0], (attrs(&[1, 2]), regs(&[9])));
    assert_eq!(decoded[1], (attrs(&[3]), regs(&[7, 8])));
    assert_eq!(decoded[2], decoded[0]);
    assert_eq!(convert::encode_attribute_region_pairs(decoded), list);

    assert!(
        convert::decode_attribute_region_pairs(None, E::AttributeNotDefined, E::InvalidRegion)
            .unwrap()
            .is_empty()
    );
    // A pair without its sets is a pair of empty sets.
    let bare =
        proto::AttributeSetRegionSetPairList { attribute_set_region_set_pair: vec![Default::default()] };
    let decoded =
        convert::decode_attribute_region_pairs(Some(&bare), E::AttributeNotDefined, E::InvalidRegion)
            .unwrap();
    assert_eq!(decoded, [(BTreeSet::new(), BTreeSet::new())]);

    // Each side has its own exception.
    let bad_attribute = proto::AttributeSetRegionSetPair {
        attribute_set: Some(proto::AttributeHandleSet { attribute_handle: vec![raw_attribute(&[1])] }),
        region_set: Some(regions([1])),
    };
    let list = proto::AttributeSetRegionSetPairList { attribute_set_region_set_pair: vec![bad_attribute] };
    let e = convert::decode_attribute_region_pairs(Some(&list), E::AttributeNotDefined, E::InvalidRegion)
        .unwrap_err();
    assert_eq!(e.kind, E::AttributeNotDefined);
    let bad_region = proto::AttributeSetRegionSetPair {
        attribute_set: Some(attributes([1])),
        region_set: Some(proto::RegionHandleSet {
            region_handle: vec![proto::RegionHandle { data: bytes([1u8, 2, 3, 4]) }],
        }),
    };
    let list = proto::AttributeSetRegionSetPairList { attribute_set_region_set_pair: vec![bad_region] };
    let e = convert::decode_attribute_region_pairs(Some(&list), E::AttributeNotDefined, E::InvalidRegion)
        .unwrap_err();
    assert_eq!(e.kind, E::InvalidRegion);
}

#[test]
fn logical_times() {
    let float = time_f64(1.5);
    assert_eq!(float.data.as_ref(), 1.5f64.to_be_bytes());
    assert_eq!(convert::decode_time(TimeKind::Float64, Some(&float)), Ok(LogicalTime::Float64(1.5)));
    let integer = time_i64(-3);
    assert_eq!(integer.data.as_ref(), (-3i64).to_be_bytes());
    assert_eq!(convert::decode_time(TimeKind::Integer64, Some(&integer)), Ok(LogicalTime::Integer64(-3)));
    assert_eq!(time_of(TimeKind::Integer64, Some(&integer)), LogicalTime::Integer64(-3));
    // The bytes are read with the representation of the federation execution.
    assert_eq!(
        convert::decode_time(TimeKind::Integer64, Some(&time_i64(i64::MAX))),
        Ok(TimeKind::Integer64.final_time())
    );
    assert_eq!(convert::encode_time(LogicalTime::Float64(0.0)).data.len(), 8);

    for (kind, time) in [
        (TimeKind::Float64, None),
        (TimeKind::Integer64, None),
        (TimeKind::Float64, Some(proto::LogicalTime { data: Bytes::new() })),
        (TimeKind::Integer64, Some(proto::LogicalTime { data: bytes([0u8; 7]) })),
        (TimeKind::Integer64, Some(proto::LogicalTime { data: bytes([0u8; 9]) })),
        (TimeKind::Float64, Some(time_f64(f64::NAN))),
    ] {
        let e = convert::decode_time(kind, time.as_ref()).unwrap_err();
        assert_eq!(e.kind, E::InvalidLogicalTime, "{kind} {time:?}");
        assert!(!e.message.is_empty());
    }
}

#[test]
fn logical_time_intervals() {
    let float = interval_f64(0.25);
    assert_eq!(
        convert::decode_interval(TimeKind::Float64, Some(&float)),
        Ok(LogicalTimeInterval::Float64(0.25))
    );
    let integer = interval_i64(10);
    assert_eq!(
        convert::decode_interval(TimeKind::Integer64, Some(&integer)),
        Ok(LogicalTimeInterval::Integer64(10))
    );
    assert_eq!(convert::encode_interval(LogicalTimeInterval::Integer64(10)), integer);
    // A negative interval decodes: whether it is a valid lookahead is for the service to decide.
    assert_eq!(
        convert::decode_interval(TimeKind::Integer64, Some(&interval_i64(-1))),
        Ok(LogicalTimeInterval::Integer64(-1))
    );

    for (kind, interval) in [
        (TimeKind::Float64, None),
        (TimeKind::Integer64, Some(proto::LogicalTimeInterval { data: bytes([0u8; 4]) })),
        (TimeKind::Float64, Some(interval_f64(f64::NAN))),
    ] {
        let e = convert::decode_interval(kind, interval.as_ref()).unwrap_err();
        assert_eq!(e.kind, E::InvalidLogicalTimeInterval, "{kind} {interval:?}");
    }
}

#[test]
fn optional_return_values() {
    let none = convert::time_query_return(None);
    assert_eq!((none.logical_time_is_valid, none.logical_time), (false, None));
    let some = convert::time_query_return(Some(LogicalTime::Integer64(4)));
    assert!(some.logical_time_is_valid);
    assert_eq!(some.logical_time, Some(time_i64(4)));

    let none = convert::retraction_return(None);
    assert_eq!((none.retraction_handle_is_valid, none.message_retraction_handle), (false, None));
    let some = convert::retraction_return(Some(MessageRetractionHandle(8)));
    assert!(some.retraction_handle_is_valid);
    assert_eq!(some.message_retraction_handle, Some(retraction(8)));
}

#[test]
fn enumerations() {
    assert_eq!(convert::order_type(0), Ok(proto::OrderType::Receive));
    assert_eq!(convert::order_type(1), Ok(proto::OrderType::Timestamp));
    for bad in [2, -1, i32::MIN] {
        assert_eq!(convert::order_type(bad).unwrap_err().kind, E::InvalidOrderType, "{bad}");
    }

    use proto::ResignAction as R;
    let actions = [
        R::UnconditionallyDivestAttributes,
        R::DeleteObjects,
        R::CancelPendingOwnershipAcquisitions,
        R::DeleteObjectsThenDivest,
        R::CancelThenDeleteThenDivest,
        R::NoAction,
    ];
    for (value, action) in actions.into_iter().enumerate() {
        assert_eq!(convert::resign_action(value as i32), Ok(action));
    }
    for bad in [6, -1, 1000] {
        let e = convert::resign_action(bad).unwrap_err();
        assert_eq!(e.kind, E::InvalidResignAction, "{bad}");
        assert!(e.message.contains(&bad.to_string()));
    }

    for (value, group) in ServiceGroup::ALL.into_iter().enumerate() {
        assert_eq!(convert::service_group(value as i32), Ok(group));
    }
    for bad in [7, -1] {
        assert_eq!(convert::service_group(bad).unwrap_err().kind, E::InvalidServiceGroup, "{bad}");
    }
}

#[test]
fn ranges() {
    let r = Range::new(2, 5).unwrap();
    assert_eq!((r.lower(), r.upper()), (2, 5));
    assert_eq!(r.to_proto(), range(2, 5));
    assert_eq!(Range::from_proto(Some(&range(2, 5))), Ok(r));
    assert!(Range::new(0, 1).is_ok(), "the smallest range has width 1");
    assert!(Range::new(0, u32::MAX).is_ok());
    for (lower, upper) in [(5, 5), (6, 5), (u32::MAX, 0), (0, 0)] {
        assert_eq!(Range::new(lower, upper).unwrap_err().kind, E::InvalidRangeBound, "[{lower}, {upper})");
        assert_eq!(Range::from_proto(Some(&range(lower, upper))).unwrap_err().kind, E::InvalidRangeBound);
    }
    assert_eq!(Range::from_proto(None).unwrap_err().kind, E::InvalidRangeBound);
    let snapshot = postcard::to_stdvec(&r).unwrap();
    assert_eq!(postcard::from_bytes::<Range>(&snapshot).unwrap(), r);
}

#[test]
fn conveyed_regions() {
    let extent = |ranges: &[(u32, u32, u32)]| -> Extent {
        ranges
            .iter()
            .map(|&(d, lower, upper)| (DimensionHandle(d), Range::new(lower, upper).unwrap()))
            .collect()
    };
    let a = extent(&[(2, 0, 10), (1, 5, 6)]);
    let b = extent(&[(1, 0, 1)]);

    let region = convert::conveyed_region(&a);
    let dims: Vec<_> = region
        .dimension_and_range
        .iter()
        .map(|d| handle_of::<DimensionHandle>(d.dimension_handle.as_ref()))
        .collect();
    assert_eq!(dims, [DimensionHandle(1), DimensionHandle(2)], "dimensions in ascending order");
    assert_eq!(region.dimension_and_range[0].range_bounds, Some(range(5, 6)));

    // Equal extents are conveyed once; the order does not depend on the order of the input.
    let set = convert::conveyed_region_set([&a, &b, &a]);
    assert_eq!(set.conveyed_regions.len(), 2);
    assert_eq!(set, convert::conveyed_region_set([&b, &a]));
    assert_eq!(convert::decode_conveyed_region_set(&set), Some([a.clone(), b.clone()].into_iter().collect()));

    // A region without dimensions and the empty set are valid.
    let empty = Extent::new();
    assert!(convert::conveyed_region(&empty).dimension_and_range.is_empty());
    let none: [&Extent; 0] = [];
    assert!(convert::conveyed_region_set(none).conveyed_regions.is_empty());
    assert_eq!(
        convert::decode_conveyed_region_set(&proto::ConveyedRegionSet::default()),
        Some(BTreeSet::new())
    );

    // Malformed content is refused when read back.
    let mut broken = convert::conveyed_region_set([&a]);
    broken.conveyed_regions[0].dimension_and_range[0].range_bounds = Some(range(3, 3));
    assert_eq!(convert::decode_conveyed_region_set(&broken), None);
    broken.conveyed_regions[0].dimension_and_range[0].range_bounds = None;
    assert_eq!(convert::decode_conveyed_region_set(&broken), None);
    let mut broken = convert::conveyed_region_set([&a]);
    broken.conveyed_regions[0].dimension_and_range[0].dimension_handle = None;
    assert_eq!(convert::decode_conveyed_region_set(&broken), None);
}

#[test]
fn harness_builders() {
    assert_eq!(credentials("T", "d"), proto::Credentials { r#type: "T".into(), data: bytes("d") });
    assert_eq!(password("pw"), auth::plain_text_password("pw"));
    assert_eq!(bytes("tag").as_ref(), b"tag");
    assert_eq!(range(1, 2), proto::RangeBounds { lower: 1, upper: 2 });
}
