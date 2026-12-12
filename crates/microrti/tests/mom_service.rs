//! End-to-end: a MOM service interaction (`HLAmanager.HLAfederate.HLAservice`) and an update of the
//! HLAfederation object travel between federates on TCP and on WebSocket (clause 11).

use crate::common;

use std::collections::BTreeMap;

use common::{Federate, TestRti, wait_until};
use microrti::TransportKind;
use microrti_client::{
    AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, ExceptionKind, FomModule, ResignAction,
};

/// `HLAvariableArray` of `HLAbyte`: the handles and times of the MIM.
fn octets(value: &[u8]) -> Bytes {
    let mut encoded = u32::try_from(value.len()).unwrap().to_be_bytes().to_vec();
    encoded.extend_from_slice(value);
    Bytes::from(encoded)
}

fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut encoded = u32::try_from(units.len()).unwrap().to_be_bytes().to_vec();
    encoded.extend(units.into_iter().flat_map(u16::to_be_bytes));
    encoded
}

/// The manager on `manager_transport` enables time regulation for the member on `member_transport`,
/// is reported the exception of a second attempt, and follows the members of the federation.
fn manage(manager_transport: TransportKind, member_transport: TransportKind) {
    const ENABLE: &str = "HLAmanager.HLAfederate.HLAservice.HLAenableTimeRegulation";
    const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception";
    let server = TestRti::start();
    let manager = Federate::connect(&server.address(manager_transport));
    let member = Federate::connect(&server.address(member_transport));
    let name = "MomService";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    manager.rti.create_federation_execution(name, &fom).unwrap();
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", name).unwrap();

    // The HLAfederation object tells its subscriber who is joined.
    let federation = manager.rti.get_object_class_handle("HLAmanager.HLAfederation").unwrap();
    let members = manager.rti.get_attribute_handle(&federation, "HLAfederatesInFederation").unwrap();
    manager.rti.subscribe_object_class_attributes(&federation, &[members.clone()].into()).unwrap();
    member.rti.join_federation_execution_with_name("Member", "Worker", name).unwrap();
    let manager_handle = manager.rti.get_federate_handle("Manager").unwrap();
    let member_handle = manager.rti.get_federate_handle("Member").unwrap();
    let mut joined = 2_u32.to_be_bytes().to_vec();
    joined.extend(octets(manager_handle.as_bytes()));
    joined.extend(octets(member_handle.as_bytes()));
    let reflected = |expected: &[u8]| {
        let expected = expected.to_vec();
        let members = members.clone();
        manager.wait_for("the members of the federation", move |callback| {
            matches!(callback, Callback::ReflectAttributeValues { attribute_values, .. }
                if attribute_values.get(&members).is_some_and(|value| value.as_ref() == expected))
        });
    };
    reflected(&joined);

    // The service interaction: the member gets the callback of the service invoked for it.
    let enable = manager.rti.get_interaction_class_handle(ENABLE).unwrap();
    let report = manager.rti.get_interaction_class_handle(REPORT).unwrap();
    manager.rti.publish_interaction_class(&enable).unwrap();
    manager.rti.subscribe_interaction_class(&report).unwrap();
    let parameters: BTreeMap<_, _> = [
        (manager.rti.get_parameter_handle(&enable, "HLAfederate").unwrap(), octets(member_handle.as_bytes())),
        (manager.rti.get_parameter_handle(&enable, "HLAlookahead").unwrap(), octets(&1.5_f64.to_be_bytes())),
    ]
    .into();
    manager.rti.send_interaction(&enable, &parameters, b"").unwrap();
    member.wait_for("Time Regulation Enabled", |callback| {
        matches!(callback, Callback::TimeRegulationEnabled { .. })
    });
    assert_eq!(member.rti.query_lookahead().unwrap().to_string(), "1.5");
    assert!(!manager.saw(|callback| matches!(callback, Callback::ReceiveInteraction { .. })));

    // The precondition of 8.2 fails the second time: the manager is reported the exception.
    manager.rti.send_interaction(&enable, &parameters, b"").unwrap();
    let callback = manager.wait_for("the MOM exception report", |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, .. } if interaction_class == &report)
    });
    let Callback::ReceiveInteraction { parameter_values, producing_federate, .. } = callback else {
        unreachable!("matched a ReceiveInteraction callback");
    };
    let value =
        |name: &str| parameter_values[&manager.rti.get_parameter_handle(&report, name).unwrap()].clone();
    assert_eq!(producing_federate.as_bytes(), &[0; 4]);
    assert_eq!(value("HLAfederate"), octets(manager_handle.as_bytes()));
    assert_eq!(value("HLAservice").as_ref(), unicode(&format!("HLAinteractionRoot.{ENABLE}")));
    let prefix = unicode("TimeRegulationAlreadyEnabled: ");
    assert_eq!(&value("HLAexception")[4..prefix.len()], &prefix[4..]);
    assert_eq!(value("HLAparameterError").as_ref(), &[0, 0, 0, 0]);

    // The member leaves: the list follows.
    member.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    let mut alone = 1_u32.to_be_bytes().to_vec();
    alone.extend(octets(manager_handle.as_bytes()));
    reflected(&alone);
    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    member.disconnect();
    server.shutdown();
}

#[test]
fn a_tcp_manager_invokes_a_service_for_a_websocket_member() {
    manage(TransportKind::Tcp, TransportKind::WebSocket);
}

#[test]
fn a_websocket_manager_invokes_a_service_for_a_tcp_member() {
    manage(TransportKind::WebSocket, TransportKind::Tcp);
}

/// Query Attribute Ownership (7.17) for attributes of the MOM objects, which the RTI owns and never
/// divests (11.2.1): Attribute Is Owned By RTI † (7.18) comes back through the stack.
fn rti_owned(transport: TransportKind) {
    let server = TestRti::start();
    let federate = Federate::connect(&server.address(transport));
    let name = "MomOwnership";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    federate.rti.create_federation_execution(name, &fom).unwrap();
    federate.rti.join_federation_execution_with_name("Asker", "Monitor", name).unwrap();
    for (class, attributes) in [
        ("HLAmanager.HLAfederation", ["HLAfederatesInFederation", "HLAautoProvide"]),
        ("HLAmanager.HLAfederate", ["HLAfederateHandle", "HLAtimeRegulating"]),
    ] {
        let class = federate.rti.get_object_class_handle(class).unwrap();
        let wanted: std::collections::BTreeSet<_> =
            attributes.iter().map(|name| federate.rti.get_attribute_handle(&class, name).unwrap()).collect();
        federate.rti.subscribe_object_class_attributes(&class, &wanted).unwrap();
        let discovery = federate.wait_for("the MOM object", |callback| {
            matches!(callback, Callback::DiscoverObjectInstance { object_class, .. } if object_class == &class)
        });
        let Callback::DiscoverObjectInstance { object_instance, .. } = discovery else {
            unreachable!("matched a DiscoverObjectInstance callback");
        };
        for attribute in &wanted {
            assert!(!federate.rti.is_attribute_owned_by_federate(&object_instance, attribute).unwrap());
        }
        federate.rti.query_attribute_ownership(&object_instance, &wanted).unwrap();
        federate.wait_for("Attribute Is Owned By RTI", |callback| {
            matches!(callback, Callback::AttributeIsOwnedByRti { object_instance: instance, attributes }
                if instance == &object_instance && attributes == &wanted)
        });
    }
    assert!(!federate.saw(|callback| {
        matches!(callback, Callback::InformAttributeOwnership { .. } | Callback::AttributeIsNotOwned { .. })
    }));
    federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    federate.rti.destroy_federation_execution(name).unwrap();
    federate.disconnect();
    server.shutdown();
}

#[test]
fn the_rti_answers_that_it_owns_the_mom_attributes_over_tcp() {
    rti_owned(TransportKind::Tcp);
}

#[test]
fn the_rti_answers_that_it_owns_the_mom_attributes_over_websocket() {
    rti_owned(TransportKind::WebSocket);
}

/// What a federate gets when it acts on the attributes of a MOM object, which the RTI owns, keeps and
/// never divests (11.4.1 k 1), through the stack: it cannot update them (6.10) nor divest them (7.2),
/// cannot delete the object (6.16, the RTI holds the privilege to delete, 7.1.3), and every acquisition,
/// with or without "if available", is answered Attribute Ownership Unavailable † (7.8, 7.9, 7.10). The
/// RTI still owns them afterwards (7.17, 7.18) and the federate is not left acquiring (4.12).
#[test]
fn a_federate_can_neither_update_nor_take_the_mom_attributes_the_rti_owns() {
    let server = TestRti::start();
    let federate = Federate::connect(&server.address(TransportKind::Tcp));
    let name = "MomKeptByRti";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    federate.rti.create_federation_execution(name, &fom).unwrap();
    federate.rti.join_federation_execution_with_name("Taker", "Monitor", name).unwrap();
    let class = federate.rti.get_object_class_handle("HLAmanager.HLAfederation").unwrap();
    let wanted: AttributeHandleSet = ["HLAfederationName", "HLAautoProvide"]
        .iter()
        .map(|name| federate.rti.get_attribute_handle(&class, name).unwrap())
        .collect();
    federate.rti.publish_object_class_attributes(&class, &wanted).unwrap();
    federate.rti.subscribe_object_class_attributes(&class, &wanted).unwrap();
    let discovery = federate.wait_for("the HLAfederation object", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_class, .. } if object_class == &class)
    });
    let Callback::DiscoverObjectInstance { object_instance, .. } = discovery else {
        unreachable!("matched a DiscoverObjectInstance callback");
    };

    let values: AttributeHandleValueMap =
        wanted.iter().map(|attribute| (attribute.clone(), Bytes::from_static(b"\0\0\0\0"))).collect();
    let refused = federate.rti.update_attribute_values(&object_instance, &values, b"mine").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::AttributeNotOwned, "{refused}");
    let refused = federate
        .rti
        .unconditional_attribute_ownership_divestiture(&object_instance, &wanted, b"")
        .unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::AttributeNotOwned, "{refused}");
    let refused = federate.rti.delete_object_instance(&object_instance, b"gone").unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::DeletePrivilegeNotHeld, "{refused}");

    let unavailable = |callback: &Callback| {
        matches!(callback, Callback::AttributeOwnershipUnavailable { object_instance: instance, attributes, .. }
            if instance == &object_instance && attributes == &wanted)
    };
    federate.rti.attribute_ownership_acquisition(&object_instance, &wanted, b"take").unwrap();
    federate.wait_for("the refusal of the acquisition", unavailable);
    federate.rti.attribute_ownership_acquisition_if_available(&object_instance, &wanted, b"if").unwrap();
    wait_until("the refusal of the acquisition if available", || {
        federate.callbacks().iter().filter(|callback| unavailable(callback)).count() == 2
    });
    assert!(
        !federate
            .saw(|callback| matches!(callback, Callback::AttributeOwnershipAcquisitionNotification { .. }))
    );

    for attribute in &wanted {
        assert!(!federate.rti.is_attribute_owned_by_federate(&object_instance, attribute).unwrap());
    }
    federate.rti.query_attribute_ownership(&object_instance, &wanted).unwrap();
    federate.wait_for("Attribute Is Owned By RTI", |callback| {
        matches!(callback, Callback::AttributeIsOwnedByRti { object_instance: instance, attributes }
            if instance == &object_instance && attributes == &wanted)
    });
    // No acquisition is pending: the plainest resignation is accepted (4.12, OwnershipAcquisitionPending).
    federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    federate.rti.destroy_federation_execution(name).unwrap();
    federate.disconnect();
    server.shutdown();
}
