//! Handle newtypes and their wire codecs (`handles.rs`).

use crate::common;

use std::collections::{BTreeSet, HashSet};

use common::*;

/// Checks one handle type through the generic interface.
fn check<H: Handle + serde::Serialize + serde::de::DeserializeOwned>(
    make: fn(u64) -> H,
    width: usize,
    kind: &str,
    proto_bytes: fn(&H::Proto) -> Vec<u8>,
) {
    assert_eq!(H::WIRE_LEN, width);
    assert_eq!(H::KIND, kind);
    let max = if width == 4 { u64::from(u32::MAX) } else { u64::MAX };
    for value in [0, 1, 0x0102_0304, max - 1, max] {
        let handle = make(value);
        let wire = handle.encode();
        assert_eq!(wire.len(), width);
        // Big-endian, fixed width.
        assert_eq!(wire.as_ref(), &value.to_be_bytes()[8 - width..]);
        assert_eq!(H::decode(&wire), Some(handle));
        let message = handle.to_proto();
        assert_eq!(proto_bytes(&message), wire.to_vec());
        assert_eq!(H::wire(&message), wire.as_ref());
        assert_eq!(H::from_proto(Some(&message)), Some(handle));
        assert_eq!(handle.to_string(), value.to_string());
        let snapshot = postcard::to_stdvec(&handle).unwrap();
        assert_eq!(postcard::from_bytes::<H>(&snapshot).unwrap(), handle);
    }
    // Wrong lengths are refused, whatever the content.
    for len in [0, 1, 3, 4, 5, 7, 8, 9, 16] {
        let wire = vec![0u8; len];
        assert_eq!(H::decode(&wire).is_some(), len == width, "{kind}: {len} bytes");
    }
    assert_eq!(H::from_proto(None), None);
    // Ordering and hashing follow the value.
    assert!(make(1) < make(2));
    let ordered: BTreeSet<H> = [make(3), make(1), make(2), make(1)].into_iter().collect();
    assert_eq!(ordered.into_iter().collect::<Vec<_>>(), [make(1), make(2), make(3)]);
    let hashed: HashSet<H> = [make(5), make(5)].into_iter().collect();
    assert_eq!(hashed.len(), 1);
}

fn narrow(value: u64) -> u32 {
    u32::try_from(value).expect("test value fits a 32-bit handle")
}

#[test]
fn four_byte_handles() {
    check(|v| FederateHandle(narrow(v)), 4, "federate", |p: &proto::FederateHandle| p.data.to_vec());
    check(
        |v| ObjectClassHandle(narrow(v)),
        4,
        "object class",
        |p: &proto::ObjectClassHandle| p.data.to_vec(),
    );
    check(|v| AttributeHandle(narrow(v)), 4, "attribute", |p: &proto::AttributeHandle| p.data.to_vec());
    check(
        |v| InteractionClassHandle(narrow(v)),
        4,
        "interaction class",
        |p: &proto::InteractionClassHandle| p.data.to_vec(),
    );
    check(|v| ParameterHandle(narrow(v)), 4, "parameter", |p: &proto::ParameterHandle| p.data.to_vec());
    check(|v| DimensionHandle(narrow(v)), 4, "dimension", |p: &proto::DimensionHandle| p.data.to_vec());
    check(
        |v| TransportationTypeHandle(narrow(v)),
        4,
        "transportation type",
        |p: &proto::TransportationTypeHandle| p.data.to_vec(),
    );
}

#[test]
fn eight_byte_handles() {
    check(ObjectInstanceHandle, 8, "object instance", |p: &proto::ObjectInstanceHandle| p.data.to_vec());
    check(RegionHandle, 8, "region", |p: &proto::RegionHandle| p.data.to_vec());
    check(MessageRetractionHandle, 8, "message retraction", |p: &proto::MessageRetractionHandle| {
        p.data.to_vec()
    });
}

#[test]
fn inherent_api() {
    let class = ObjectClassHandle(0x0A0B_0C0D);
    assert_eq!(class.encode().as_ref(), [0x0A, 0x0B, 0x0C, 0x0D]);
    assert_eq!(
        class.to_proto(),
        proto::ObjectClassHandle { data: Bytes::from_static(&[0x0A, 0x0B, 0x0C, 0x0D]) }
    );
    assert_eq!(ObjectClassHandle::decode(&[0x0A, 0x0B, 0x0C, 0x0D]), Some(class));
    assert_eq!(ObjectClassHandle::from_proto(Some(&class.to_proto())), Some(class));
    assert_eq!(ObjectClassHandle::from_proto(None), None);
    assert_eq!(ObjectClassHandle::WIRE_LEN, 4);
    assert_eq!(class.value(), 0x0A0B_0C0D);
    assert_eq!(u32::from(class), 0x0A0B_0C0D);
    assert_eq!(ObjectClassHandle::from(7), ObjectClassHandle(7));

    let instance = ObjectInstanceHandle(0x0102_0304_0506_0708);
    assert_eq!(instance.encode().as_ref(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(ObjectInstanceHandle::decode(&[1, 2, 3, 4, 5, 6, 7, 8]), Some(instance));
    assert_eq!(
        ObjectInstanceHandle::decode(&[1, 2, 3, 4]),
        None,
        "a 4-byte handle is not an object instance"
    );
    assert_eq!(ObjectInstanceHandle::WIRE_LEN, 8);
    assert_eq!(u64::from(instance), 0x0102_0304_0506_0708);
    assert_eq!(
        format!("{instance} {instance:?}"),
        "72623859790382856 ObjectInstanceHandle(72623859790382856)"
    );
}

#[test]
fn handle_types_do_not_mix() {
    // Same bytes, different types: the type system keeps an attribute from being used as a class.
    let wire = AttributeHandle(9).encode();
    assert_eq!(ObjectClassHandle::decode(&wire), Some(ObjectClassHandle(9)));
    assert_eq!(RegionHandle::decode(&wire), None);
    // The harness constructors produce what the engine decodes.
    assert_eq!(handle_of::<AttributeHandle>(Some(&attribute(9))), AttributeHandle(9));
    assert_eq!(handle_of::<RegionHandle>(Some(&region(u64::MAX))), RegionHandle(u64::MAX));
    assert_eq!(handle_of::<FederateHandle>(Some(&federate(1))), FederateHandle(1));
    assert_eq!(handle_of::<ObjectInstanceHandle>(Some(&object_instance(2))), ObjectInstanceHandle(2));
    assert_eq!(handle_of::<InteractionClassHandle>(Some(&interaction_class(3))), InteractionClassHandle(3));
    assert_eq!(handle_of::<ParameterHandle>(Some(&parameter(4))), ParameterHandle(4));
    assert_eq!(handle_of::<DimensionHandle>(Some(&dimension(5))), DimensionHandle(5));
    assert_eq!(
        handle_of::<TransportationTypeHandle>(Some(&transportation_type(6))),
        TransportationTypeHandle(6)
    );
    assert_eq!(handle_of::<MessageRetractionHandle>(Some(&retraction(7))), MessageRetractionHandle(7));
}
