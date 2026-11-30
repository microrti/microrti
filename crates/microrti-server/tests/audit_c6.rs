//! End-to-end for declaration management (clause 5) and object management (clause 6): two federates
//! built on `RtiAmbassador`, one over TCP and one over WebSocket, against a real server. The scenario
//! goes through the families of services that had no end-to-end scenario: object instance names (6.2
//! to 6.8), update and reflect (6.10, 6.11), request and provide (6.21, 6.22), transportation types
//! (6.25 to 6.29), delete and remove (6.16, 6.17), local delete (6.18), and the unsubscribe and
//! unpublish services of clause 5 with their effect.

mod common;

use common::{Federate, TestRti};
use microrti_client::{
    AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, ExceptionKind, FomModule, ResignAction,
};
use microrti_server::TransportKind;

#[test]
fn names_updates_transportation_and_deletion_reach_the_other_federate() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let federation = "AuditC6";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    a.rti.create_federation_execution(federation, &fom).unwrap();
    let a_handle =
        a.rti.join_federation_execution_with_name("A", "Owner", federation).unwrap().federate_handle;
    b.rti.join_federation_execution_with_name("B", "Observer", federation).unwrap();

    let soda = a.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = a.rti.get_attribute_handle(&soda, "NumberCups").unwrap();
    let flavor = a.rti.get_attribute_handle(&soda, "Flavor").unwrap();
    let both: AttributeHandleSet = [cups.clone(), flavor.clone()].into_iter().collect();
    let only_cups: AttributeHandleSet = [cups.clone()].into_iter().collect();
    a.rti.publish_object_class_attributes(&soda, &both).unwrap();
    b.rti.subscribe_object_class_attributes(&soda, &both).unwrap();

    // 6.2 to 6.8: a name is reserved, refused to the other federate, and used for a registration.
    let unreserved = a.rti.register_object_instance_with_name(&soda, "cola").unwrap_err();
    assert_eq!(unreserved.kind, ExceptionKind::ObjectInstanceNameNotReserved, "{unreserved}");
    assert_eq!(a.rti.reserve_object_instance_name("HLAcola").unwrap_err().kind, ExceptionKind::IllegalName);
    a.rti.reserve_object_instance_name("cola").unwrap();
    a.wait_for("the reservation", |callback| {
        matches!(callback,
            Callback::ObjectInstanceNameReservationSucceeded { object_instance_name } if object_instance_name == "cola")
    });
    b.rti.reserve_object_instance_name("cola").unwrap();
    b.wait_for("the refused reservation", |callback| {
        matches!(callback,
            Callback::ObjectInstanceNameReservationFailed { object_instance_name } if object_instance_name == "cola")
    });
    let instance = a.rti.register_object_instance_with_name(&soda, "cola").unwrap();
    b.wait_for("the discovery", |callback| {
        matches!(callback,
            Callback::DiscoverObjectInstance { object_instance, object_class, object_instance_name, producing_federate }
            if object_instance == &instance && object_class == &soda && object_instance_name == "cola"
                && producing_federate == &a_handle)
    });

    // 6.10, 6.11: values, tag, transportation type and producing federate arrive.
    let reliable = a.rti.get_transportation_type_handle("HLAreliable").unwrap();
    let best_effort = a.rti.get_transportation_type_handle("HLAbestEffort").unwrap();
    let values = AttributeHandleValueMap::from([
        (cups.clone(), Bytes::from_static(b"3")),
        (flavor.clone(), Bytes::from_static(b"cola")),
    ]);
    a.rti.update_attribute_values(&instance, &values, b"first").unwrap();
    b.wait_for("the reflection", |callback| {
        matches!(callback,
            Callback::ReflectAttributeValues { object_instance, attribute_values, user_supplied_tag, transportation_type, producing_federate, .. }
            if object_instance == &instance && attribute_values == &values && user_supplied_tag.as_ref() == b"first"
                && transportation_type == &reliable && producing_federate == &a_handle)
    });
    let not_owned = b.rti.update_attribute_values(&instance, &values, b"not mine").unwrap_err();
    assert_eq!(not_owned.kind, ExceptionKind::AttributeNotOwned, "{not_owned}");

    // 6.21, 6.22: the owner is asked for the values with the tag of the request.
    b.rti.request_instance_attribute_value_update(&instance, &only_cups, b"please").unwrap();
    a.wait_for("the solicitation", |callback| {
        matches!(callback,
            Callback::ProvideAttributeValueUpdate { object_instance, attributes, user_supplied_tag }
            if object_instance == &instance && attributes == &only_cups && user_supplied_tag.as_ref() == b"please")
    });

    // 6.25 to 6.29: the changed type is confirmed to the owner, reported to anybody who knows the
    // instance, and splits the next update into two passels (6.1.12).
    a.rti.request_attribute_transportation_type_change(&instance, &only_cups, &best_effort).unwrap();
    a.wait_for("the confirmation", |callback| {
        matches!(callback,
            Callback::ConfirmAttributeTransportationTypeChange { object_instance, attributes, transportation_type }
            if object_instance == &instance && attributes == &only_cups && transportation_type == &best_effort)
    });
    b.rti.query_attribute_transportation_type(&instance, &cups).unwrap();
    b.wait_for("the report", |callback| {
        matches!(callback,
            Callback::ReportAttributeTransportationType { object_instance, attribute, transportation_type }
            if object_instance == &instance && attribute == &cups && transportation_type == &best_effort)
    });
    a.rti.update_attribute_values(&instance, &values, b"second").unwrap();
    for (attribute, transportation) in [(&cups, &best_effort), (&flavor, &reliable)] {
        b.wait_for("one passel of the second update", |callback| {
            matches!(callback,
                Callback::ReflectAttributeValues { attribute_values, user_supplied_tag, transportation_type, .. }
                if user_supplied_tag.as_ref() == b"second" && transportation_type == transportation
                    && attribute_values.keys().collect::<Vec<_>>() == [attribute])
        });
    }

    // 5.9: an unsubscribed attribute is not reflected any more, the other one is.
    b.rti.unsubscribe_object_class_attributes(&soda, &only_cups).unwrap();
    a.rti.update_attribute_values(&instance, &values, b"third").unwrap();
    let third = b.wait_for("the third update", |callback| {
        matches!(callback,
            Callback::ReflectAttributeValues { user_supplied_tag, .. } if user_supplied_tag.as_ref() == b"third")
    });
    let Callback::ReflectAttributeValues { attribute_values, .. } = third else { unreachable!() };
    assert_eq!(attribute_values.keys().collect::<Vec<_>>(), [&flavor]);

    // 6.18: the federate forgets the instance and, still subscribed, discovers it again.
    b.rti.local_delete_object_instance(&instance).unwrap();
    common::wait_until("the second discovery", || {
        let discoveries = b.callbacks();
        discoveries.iter().filter(|c| matches!(c, Callback::DiscoverObjectInstance { .. })).count() == 2
    });

    // 5.3: unpublishing ends the ownership, here of one attribute.
    a.rti.unpublish_object_class_attributes(&soda, &[flavor.clone()].into_iter().collect()).unwrap();
    assert!(!a.rti.is_attribute_owned_by_federate(&instance, &flavor).unwrap());
    assert!(a.rti.is_attribute_owned_by_federate(&instance, &cups).unwrap());

    // 6.16, 6.17: the deletion removes the instance at the other federate, with the tag.
    assert_eq!(
        b.rti.delete_object_instance(&instance, b"not mine").unwrap_err().kind,
        ExceptionKind::DeletePrivilegeNotHeld
    );
    a.rti.delete_object_instance(&instance, b"bye").unwrap();
    b.wait_for("the removal", |callback| {
        matches!(callback,
            Callback::RemoveObjectInstance { object_instance, user_supplied_tag, producing_federate }
            if object_instance == &instance && user_supplied_tag.as_ref() == b"bye" && producing_federate == &a_handle)
    });
    assert_eq!(
        a.rti.update_attribute_values(&instance, &values, b"gone").unwrap_err().kind,
        ExceptionKind::ObjectInstanceNotKnown
    );
    // The reservation outlives the instance (6.3): the name is used for a second registration.
    a.rti.register_object_instance_with_name(&soda, "cola").unwrap();
    a.rti.release_object_instance_name("cola").unwrap();
    assert_eq!(
        a.rti.release_object_instance_name("cola").unwrap_err().kind,
        ExceptionKind::ObjectInstanceNameNotReserved
    );

    a.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(federation).unwrap();
    a.disconnect();
    b.disconnect();
    server.shutdown();
}
