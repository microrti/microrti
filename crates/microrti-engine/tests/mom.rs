//! Clause 11 through the same HLA services used by a federation manager.

use crate::common;
use common::*;

const REQUEST_POINTS: &str = "HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPoints";
const REPORT_POINTS: &str = "HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPoints";
const REQUEST_STATUS: &str = "HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPointStatus";
const REPORT_STATUS: &str = "HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPointStatus";

#[test]
fn synchronization_points_report_tracks_the_live_federation() {
    let rti = TestRti::new();
    let [manager, observer, other] = rti.restaurant("MOM");
    let request = manager.publish_interaction(REQUEST_POINTS);
    let report = manager.subscribe_interaction(REPORT_POINTS);
    observer.subscribe_interaction(REPORT_POINTS);
    let labels = manager.parameter(report, "HLAsyncPoints");

    let query = |expected: &[u8]| {
        manager.send(request, &[], "not echoed");
        for receiver in [&manager, &observer] {
            let message: proto::ReceiveInteraction = receiver.expect();
            assert_eq!(message.interaction_class, Some(report.to_proto()));
            assert!(message.user_supplied_tag.is_empty());
            assert!(message.optional_sent_regions.is_none());
            let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
            assert_eq!(values, BTreeMap::from([(labels, Bytes::copy_from_slice(expected))]));
        }
        other.expect_no_callbacks();
    };
    query(&[0, 0, 0, 0]);

    manager.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "水".into(),
        user_supplied_tag: Bytes::new(),
    });
    for federate in [&manager, &observer, &other] {
        federate.callbacks();
    }
    // HLAsyncPointList is a count followed by HLAunicodeString elements (UTF-16BE).
    query(&[0, 0, 0, 1, 0, 0, 0, 1, 0x6c, 0x34]);

    for federate in [&manager, &observer, &other] {
        federate.call_ok(proto::SynchronizationPointAchievedRequest {
            synchronization_point_label: "水".into(),
            successfully: true,
        });
    }
    for federate in [&manager, &observer, &other] {
        federate.callbacks();
    }
    query(&[0, 0, 0, 0]);
}

#[test]
fn synchronization_point_status_lists_each_member_and_returns_empty_for_unknown_labels() {
    let rti = TestRti::new();
    let [manager, member] = rti.restaurant("MOM");
    let request = manager.publish_interaction(REQUEST_STATUS);
    let input = manager.parameter(request, "HLAsyncPointName");
    let report = manager.subscribe_interaction(REPORT_STATUS);
    let label = manager.parameter(report, "HLAsyncPointName");
    let members = manager.parameter(report, "HLAsyncPointFederates");

    manager.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "A".into(),
        user_supplied_tag: Bytes::new(),
    });
    manager.call_ok(proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: "A".into(),
        successfully: true,
    });
    manager.callbacks();

    let query = |name: &[u8], expected: &[u8]| {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(request.to_proto()),
            parameter_values: Some(parameter_values([(input.0, name)])),
            user_supplied_tag: Bytes::new(),
        });
        let message: proto::ReceiveInteraction = manager.expect();
        assert_eq!(message.interaction_class, Some(report.to_proto()));
        let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
        assert_eq!(
            values,
            BTreeMap::from([
                (label, Bytes::copy_from_slice(name)),
                (members, Bytes::copy_from_slice(expected)),
            ])
        );
    };
    let mut expected = Vec::from(2_u32.to_be_bytes());
    for (handle, status) in [(manager.handle, 3_u32), (member.handle, 2)] {
        // Each record contains a variable array of handle octets, then a 32-bit enumerator.
        expected.extend(4_u32.to_be_bytes());
        expected.extend_from_slice(&handle.encode());
        expected.extend(status.to_be_bytes());
    }
    query(&[0, 0, 0, 1, 0, b'A'], &expected);
    query(&[0, 0, 0, 1, 0, b'Z'], &[0, 0, 0, 0]);
}

#[test]
fn mim_report_returns_the_document_used_by_each_federation() {
    let rti = TestRti::new();
    let standard = std::str::from_utf8(microrti_fom::STANDARD_MIM_XML).unwrap();
    // Preserve a distinct document in a non-UTF-8 input encoding, with the same MOM classes.
    let custom = format!("{}\n<!-- MIM personnalisé -->\n", standard.replacen("UTF-8", "UTF-16", 1));
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(custom.encode_utf16().flat_map(u16::to_le_bytes));
    rti.create_federation("standard", [restaurant_module()]);
    rti.connect().call_ok(proto::CreateFederationExecutionWithMimRequest {
        federation_name: "custom".into(),
        fom_modules: Some(module_set([restaurant_module()])),
        mim_module: Some(file_module("CustomMim.xml", utf16)),
    });

    for (federation, expected) in [("standard", standard), ("custom", custom.as_str())] {
        let manager = rti.join(federation, "Manager");
        // Annex G's MIM spells `data` with a lowercase `d` on these designators.
        let request = manager.publish_interaction("HLAmanager.HLAfederation.HLArequest.HLArequestMIMdata");
        let report = manager.subscribe_interaction("HLAmanager.HLAfederation.HLAreport.HLAreportMIMdata");
        let param = manager.parameter(report, "HLAMIMdata");
        manager.send(request, &[], "");
        let message: proto::ReceiveInteraction = manager.expect();
        assert_eq!(message.interaction_class, Some(report.to_proto()));
        let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
        assert!(decode_unicode(&values[&param]) == expected, "wrong MIM text for {federation}");
    }
}

fn decode_unicode(value: &[u8]) -> String {
    let (length, utf16) = value.split_at(4);
    let (units, remainder) = utf16.as_chunks::<2>();
    assert!(remainder.is_empty());
    assert_eq!(u32::from_be_bytes(length.try_into().unwrap()) as usize, units.len());
    let units: Vec<_> = units.iter().copied().map(u16::from_be_bytes).collect();
    String::from_utf16(&units).unwrap()
}

#[test]
fn fom_module_report_uses_contributing_module_order() {
    const RESTAURANT: &str = include_str!("../../../fom/RestaurantFOMmodule-2025.xml");
    const VEHICLE: &str = include_str!("data/VehicleFOM.xml");
    let rti = TestRti::new();
    rti.create_federation(
        "MOM",
        [restaurant_module(), file_module("Copy.xml", RESTAURANT), file_module("Vehicle.xml", VEHICLE)],
    );
    let manager = rti.join("MOM", "Manager");
    let request = manager.publish_interaction("HLAmanager.HLAfederation.HLArequest.HLArequestFOMmoduleData");
    let input = manager.parameter(request, "HLAFOMmoduleIndicator");
    let report = manager.subscribe_interaction("HLAmanager.HLAfederation.HLAreport.HLAreportFOMmoduleData");
    let indicator = manager.parameter(report, "HLAFOMmoduleIndicator");
    let data = manager.parameter(report, "HLAFOMmoduleData");

    // Zero-based, like the value of the attribute HLAFOMmoduleDesignatorList (Table 18, Table 20).
    for (number, expected) in [(0_i32, RESTAURANT), (1, VEHICLE)] {
        let number = number.to_be_bytes();
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(request.to_proto()),
            parameter_values: Some(parameter_values([(input.0, number)])),
            user_supplied_tag: Bytes::new(),
        });
        let message: proto::ReceiveInteraction = manager.expect();
        assert_eq!(message.interaction_class, Some(report.to_proto()));
        let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
        assert_eq!(values.len(), 2);
        assert_eq!(values[&indicator].as_ref(), &number);
        assert!(decode_unicode(&values[&data]) == expected, "wrong module document for {number:?}");
    }
}
