//! The datatypes the Management Object Model uses (11.6, MIM datatype tables), built with the dynamic
//! containers the way an RTI or a MOM-aware federate builds them, with byte-exact vectors. Each one is
//! cross-checked against a declaration of the same datatype in the typed layer.

use crate::common;

use common::{check, check_dynamic};
use microrti_core::{LogicalTime, LogicalTimeInterval, TimeKind};
use microrti_encoding::*;

hla_enumerated! {
    /// `HLAsyncPointStatus` of the MIM.
    enum SyncPointStatus: HLAinteger32BE {
        NoActivity = 0,
        AttemptingToRegisterSyncPoint = 1,
        MovingToSyncPoint = 2,
        WaitingForRestOfFederation = 3,
    }
}

hla_fixed_record! {
    /// `HLAinteractionSubscription` of the MIM.
    struct InteractionSubscription {
        interaction_class: HLAinteractionClassHandle,
        active: bool as HLAboolean,
    }
}

hla_fixed_record! {
    /// `HLAobjectClassBasedCount` of the MIM.
    struct ObjectClassBasedCount {
        object_class: HLAobjectClassHandle,
        count: i32 as HLAcount,
    }
}

hla_fixed_record! {
    /// `HLAinteractionCount` of the MIM.
    struct InteractionCount {
        interaction_class: HLAinteractionClassHandle,
        count: i32 as HLAcount,
    }
}

hla_fixed_record! {
    /// `HLAsyncPointFederate` of the MIM.
    struct SyncPointFederate {
        federate: HLAfederateHandle,
        status: SyncPointStatus,
    }
}

hla_fixed_record! {
    /// `HLAargument` of the MIM; the argument type is kept as its representation.
    struct Argument {
        argument_type: HLAinteger32BE,
        name: String,
        value: String,
    }
}

fn subscription(class: &[u8], active: bool) -> HLAfixedRecord {
    HLAfixedRecord::new().with(HLAinteractionClassHandle::new(class)).with(HLAboolean(active))
}

fn class_count(class: &[u8], count: i32) -> HLAfixedRecord {
    HLAfixedRecord::new().with(HLAobjectClassHandle::new(class)).with(HLAcount::new(count))
}

fn argument(argument_type: i32, name: &str, value: &str) -> HLAfixedRecord {
    HLAfixedRecord::new()
        .with(HLAinteger32BE(argument_type))
        .with(HLAunicodeString::new(name))
        .with(HLAunicodeString::new(value))
}

#[test]
fn handle_lists() {
    // HLAfederateHandleList, HLAattributeHandleList, HLAinteractionClassHandleList: arrays of handles.
    let expected = [0, 0, 0, 2, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 2];
    let list = HLAvariableArray::of([
        HLAfederateHandle::new([0u8, 0, 0, 1]),
        HLAfederateHandle::new([0u8, 0, 0, 2]),
    ]);
    assert_eq!(list.octet_boundary(), 4);
    check_dynamic(&list, HLAvariableArray::new(HLAfederateHandle::default()), &expected);
    check(vec![HLAfederateHandle::new([0u8, 0, 0, 1]), HLAfederateHandle::new([0u8, 0, 0, 2])], &expected);

    // Handles whose length is not a multiple of four are followed by padding, except the last one.
    let odd = [0, 0, 0, 2, 0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 0, 3, 4, 5, 6];
    let list =
        HLAvariableArray::of([HLAattributeHandle::new([1u8, 2, 3]), HLAattributeHandle::new([4u8, 5, 6])]);
    check_dynamic(&list, HLAvariableArray::new(HLAattributeHandle::default()), &odd);
    check(vec![HLAattributeHandle::new([1u8, 2, 3]), HLAattributeHandle::new([4u8, 5, 6])], &odd);

    let empty = HLAvariableArray::new(HLAinteractionClassHandle::default());
    check_dynamic(&empty, HLAvariableArray::of([HLAinteractionClassHandle::new([1u8])]), &[0, 0, 0, 0]);
}

#[test]
fn interaction_sub_list() {
    let mut expected = vec![0, 0, 0, 2];
    expected.extend([0, 0, 0, 4, 0, 0, 0, 9, 0, 0, 0, 1]); // handle of four octets, HLAtrue
    expected.extend([0, 0, 0, 2, 0xab, 0xcd, 0, 0, 0, 0, 0, 0]); // handle of two octets, padding, HLAfalse
    let list = HLAvariableArray::from_elements(
        subscription(&[], false),
        [subscription(&[0, 0, 0, 9], true), subscription(&[0xab, 0xcd], false)],
    )
    .unwrap();
    assert_eq!(list.octet_boundary(), 4);
    check_dynamic(&list, HLAvariableArray::new(subscription(&[], false)), &expected);

    check(
        vec![
            InteractionSubscription {
                interaction_class: HLAinteractionClassHandle::new([0u8, 0, 0, 9]),
                active: true,
            },
            InteractionSubscription {
                interaction_class: HLAinteractionClassHandle::new([0xabu8, 0xcd]),
                active: false,
            },
        ],
        &expected,
    );

    // Reading the decoded list back through the dynamic accessors.
    let mut decoded = HLAvariableArray::new(subscription(&[], false));
    decoded.decode_slice_strict(&expected).unwrap();
    assert_eq!(decoded.len(), 2);
    let second = decoded.get_as::<HLAfixedRecord>(1).unwrap();
    assert_eq!(second.get_as::<HLAinteractionClassHandle>(0).unwrap().as_bytes(), [0xab, 0xcd]);
    assert_eq!(second.get_as::<HLAboolean>(1), Some(&HLAboolean(false)));
}

#[test]
fn object_class_based_counts_and_interaction_counts() {
    let mut expected = vec![0, 0, 0, 2];
    expected.extend([0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 3]);
    expected.extend([0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 10]);
    let counts = HLAvariableArray::from_elements(
        class_count(&[], 0),
        [class_count(&[0, 0, 0, 1], 3), class_count(&[0, 0, 0, 2], 10)],
    )
    .unwrap();
    check_dynamic(&counts, HLAvariableArray::new(class_count(&[], 0)), &expected);
    check(
        vec![
            ObjectClassBasedCount { object_class: HLAobjectClassHandle::new([0u8, 0, 0, 1]), count: 3 },
            ObjectClassBasedCount { object_class: HLAobjectClassHandle::new([0u8, 0, 0, 2]), count: 10 },
        ],
        &expected,
    );
    // HLAinteractionCounts has the same shape with an interaction class handle.
    check(
        vec![
            InteractionCount { interaction_class: HLAinteractionClassHandle::new([0u8, 0, 0, 1]), count: 3 },
            InteractionCount { interaction_class: HLAinteractionClassHandle::new([0u8, 0, 0, 2]), count: 10 },
        ],
        &expected,
    );

    // 11.6: classes with a zero count are left out, so "nothing" is the empty array.
    let none = HLAvariableArray::new(class_count(&[], 0));
    check_dynamic(&none, counts.clone(), &[0, 0, 0, 0]);
    check(Vec::<ObjectClassBasedCount>::new(), &[0, 0, 0, 0]);
}

#[test]
fn argument_list() {
    let mut expected = vec![0, 0, 0, 2];
    expected.extend([0, 0, 0, 3]); // HLAargumentType
    expected.extend([0, 0, 0, 1, 0, 0x61, 0, 0]); // name "a", padding to the next string
    expected.extend([0, 0, 0, 1, 0, 0x62, 0, 0]); // value "b", padding to the next record
    expected.extend([0, 0, 0, 4]);
    expected.extend([0, 0, 0, 2, 0, 0x63, 0, 0x64]); // name "cd"
    expected.extend([0, 0, 0, 0]); // empty value
    assert_eq!(expected.len(), 40);

    let list =
        HLAvariableArray::from_elements(argument(0, "", ""), [argument(3, "a", "b"), argument(4, "cd", "")])
            .unwrap();
    check_dynamic(&list, HLAvariableArray::new(argument(0, "", "")), &expected);
    check(
        vec![
            Argument { argument_type: HLAinteger32BE(3), name: "a".into(), value: "b".into() },
            Argument { argument_type: HLAinteger32BE(4), name: "cd".into(), value: String::new() },
        ],
        &expected,
    );
}

#[test]
fn sync_point_lists() {
    // HLAsyncPointList and HLAmoduleDesignatorList: arrays of HLAunicodeString.
    let labels = [0, 0, 0, 2, 0, 0, 0, 1, 0, 0x61, 0, 0, 0, 0, 0, 2, 0, 0x62, 0, 0x63];
    let list = HLAvariableArray::of([HLAunicodeString::new("a"), HLAunicodeString::new("bc")]);
    check_dynamic(&list, HLAvariableArray::new(HLAunicodeString::default()), &labels);
    check(vec![String::from("a"), String::from("bc")], &labels);

    // HLAsyncPointFederateList: federate reference (a federate handle) and synchronization status.
    let expected = [0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, 2];
    let entry = |federate: &[u8], status: SyncPointStatus| {
        HLAfixedRecord::new().with(HLAfederateHandle::new(federate)).with(status)
    };
    let list = HLAvariableArray::from_elements(
        entry(&[], SyncPointStatus::NoActivity),
        [entry(&[0, 0, 0, 5], SyncPointStatus::MovingToSyncPoint)],
    )
    .unwrap();
    check_dynamic(&list, HLAvariableArray::new(entry(&[], SyncPointStatus::NoActivity)), &expected);
    check(
        vec![SyncPointFederate {
            federate: HLAfederateHandle::new([0u8, 0, 0, 5]),
            status: SyncPointStatus::MovingToSyncPoint,
        }],
        &expected,
    );
    assert_eq!(SyncPointStatus::ALL.len(), 4);
}

#[test]
fn times_tokens_and_scalars() {
    // HLAlogicalTime and HLAtimeInterval attributes of HLAfederate.
    let time = HLAlogicalTime::from_time(LogicalTime::Float64(2.0));
    let lookahead = HLAlogicalTimeInterval::from_interval(LogicalTimeInterval::Float64(0.5));
    let record = HLAfixedRecord::new().with(time.clone()).with(lookahead.clone());
    let mut expected = vec![0, 0, 0, 8, 0x40, 0, 0, 0, 0, 0, 0, 0];
    expected.extend([0, 0, 0, 8, 0x3f, 0xe0, 0, 0, 0, 0, 0, 0]);
    let blank = HLAfixedRecord::new().with(HLAlogicalTime::default()).with(HLAlogicalTimeInterval::default());
    check_dynamic(&record, blank.clone(), &expected);

    let mut decoded = blank;
    decoded.decode_slice_strict(&expected).unwrap();
    let decoded_time = decoded.get_as::<HLAlogicalTime>(0).unwrap();
    assert_eq!(decoded_time.time(TimeKind::Float64), Ok(LogicalTime::Float64(2.0)));
    let decoded_lookahead = decoded.get_as::<HLAlogicalTimeInterval>(1).unwrap();
    assert_eq!(decoded_lookahead.interval(TimeKind::Float64), Ok(LogicalTimeInterval::Float64(0.5)));

    // HLAtoken: a fixed array of zero bytes.
    check_dynamic(&HLAfixedArray::new(HLAbyte(0), 0), HLAfixedArray::new(HLAbyte(0), 0), &[]);

    // Scalar MOM datatypes: HLAcount, HLAmsec, HLAswitch-like enumerations, names.
    check(HLAcount::new(42), &[0, 0, 0, 42]);
    check(HLAmsec::new(250), &[0, 0, 0, 250]);
    check(SyncPointStatus::WaitingForRestOfFederation, &[0, 0, 0, 3]);
    check(HLAupdateRateName::new("Hi"), &[0, 0, 0, 2, 0, 0x48, 0, 0x69]);
    check(HLAnormalizedObjectInstanceHandle::new(7), &[0, 0, 0, 0, 0, 0, 0, 7]);
}
