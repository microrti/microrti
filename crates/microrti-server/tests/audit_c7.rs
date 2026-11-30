//! End-to-end audit of clause 7 (ownership management): two real federates against a real server, one
//! over TCP and one over WebSocket, through the ownership services and callbacks that the handoff
//! scenario of `federates.rs` does not reach (7.2, 7.4, 7.9, 7.10, 7.12 to 7.18).

mod common;

use common::{Federate, TestRti};
use microrti_client::{AttributeHandleSet, Callback, ExceptionKind, FomModule, ResignAction};
use microrti_server::TransportKind;

#[test]
fn pull_denial_cancellation_and_query_reach_rust_clients_over_tcp_and_websocket() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "OwnershipAudit";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    a.rti.create_federation_execution(name, &fom).unwrap();
    let owner = a.rti.join_federation_execution_with_name("A", "Owner", name).unwrap().federate_handle;
    b.rti.join_federation_execution_with_name("B", "Acquirer", name).unwrap();
    let class = a.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = a.rti.get_attribute_handle(&class, "NumberCups").unwrap();
    let flavor = a.rti.get_attribute_handle(&class, "Flavor").unwrap();
    let both: AttributeHandleSet = [cups.clone(), flavor.clone()].into_iter().collect();
    let only_cups: AttributeHandleSet = [cups.clone()].into_iter().collect();
    let only_flavor: AttributeHandleSet = [flavor.clone()].into_iter().collect();
    let nothing: AttributeHandleSet = AttributeHandleSet::new();
    a.rti.publish_object_class_attributes(&class, &both).unwrap();
    b.rti.publish_object_class_attributes(&class, &both).unwrap();
    b.rti.subscribe_object_class_attributes(&class, &both).unwrap();
    let instance = a.rti.register_object_instance(&class).unwrap();
    b.wait_for("discovery", |callback| {
        matches!(callback,
            Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance
        )
    });

    // 7.9, 7.10: the owner is not divesting, the acquisition if available is refused.
    b.rti.attribute_ownership_acquisition_if_available(&instance, &only_cups, b"if available").unwrap();
    b.wait_for("ownership unavailable", |callback| {
        matches!(callback,
            Callback::AttributeOwnershipUnavailable { object_instance, attributes, .. }
            if object_instance == &instance && attributes == &only_cups
        )
    });

    // 7.8, 7.11, 7.12, 7.10: the owner denies the release, with its tag.
    b.rti.attribute_ownership_acquisition(&instance, &only_cups, b"take").unwrap();
    a.wait_for("ownership release request", |callback| matches!(callback,
        Callback::RequestAttributeOwnershipRelease { object_instance, candidate_attributes, user_supplied_tag }
        if object_instance == &instance && candidate_attributes == &only_cups && user_supplied_tag.as_ref() == b"take"
    ));
    a.rti.attribute_ownership_release_denied(&instance, &only_cups, b"denied").unwrap();
    b.wait_for("ownership unavailable with the tag of the denial", |callback| matches!(callback,
        Callback::AttributeOwnershipUnavailable { object_instance, attributes, user_supplied_tag }
        if object_instance == &instance && attributes == &only_cups && user_supplied_tag.as_ref() == b"denied"
    ));

    // 7.8, 7.15, 7.16: the acquirer cancels; 7.13 then finds nobody.
    b.rti.attribute_ownership_acquisition(&instance, &both, b"both").unwrap();
    a.wait_for("ownership release request for both", |callback| {
        matches!(callback,
            Callback::RequestAttributeOwnershipRelease { candidate_attributes, user_supplied_tag, .. }
            if candidate_attributes == &both && user_supplied_tag.as_ref() == b"both"
        )
    });
    b.rti.cancel_attribute_ownership_acquisition(&instance, &only_cups).unwrap();
    b.wait_for("cancellation confirmation", |callback| {
        matches!(callback,
            Callback::ConfirmAttributeOwnershipAcquisitionCancellation { object_instance, attributes }
            if object_instance == &instance && attributes == &only_cups
        )
    });
    let error = b.rti.cancel_attribute_ownership_acquisition(&instance, &only_cups).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AttributeAcquisitionWasNotRequested, "{error}");
    assert_eq!(
        a.rti.attribute_ownership_divestiture_if_wanted(&instance, &only_cups, b"wanted").unwrap(),
        nothing
    );

    // 7.13, 7.7: Flavor is still wanted and changes hands, with the tag of the owner.
    assert_eq!(
        a.rti.attribute_ownership_divestiture_if_wanted(&instance, &both, b"wanted").unwrap(),
        only_flavor
    );
    b.wait_for("ownership acquisition of Flavor", |callback| matches!(callback,
        Callback::AttributeOwnershipAcquisitionNotification { object_instance, secured_attributes, user_supplied_tag }
        if object_instance == &instance && secured_attributes == &only_flavor && user_supplied_tag.as_ref() == b"wanted"
    ));
    assert!(b.rti.is_attribute_owned_by_federate(&instance, &flavor).unwrap());

    // 7.3, 7.4, 7.14: a negotiated divestiture is offered, then cancelled.
    a.rti.negotiated_attribute_ownership_divestiture(&instance, &only_cups, b"offer").unwrap();
    b.wait_for("ownership assumption request", |callback| matches!(callback,
        Callback::RequestAttributeOwnershipAssumption { object_instance, offered_attributes, user_supplied_tag }
        if object_instance == &instance && offered_attributes == &only_cups && user_supplied_tag.as_ref() == b"offer"
    ));
    let error =
        a.rti.negotiated_attribute_ownership_divestiture(&instance, &only_cups, b"again").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AttributeAlreadyBeingDivested, "{error}");
    a.rti.cancel_negotiated_attribute_ownership_divestiture(&instance, &only_cups).unwrap();
    let error = a.rti.cancel_negotiated_attribute_ownership_divestiture(&instance, &only_cups).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AttributeDivestitureWasNotRequested, "{error}");
    let error = a.rti.confirm_divestiture(&instance, &only_cups, b"late").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AttributeDivestitureWasNotRequested, "{error}");

    // 7.2, 7.4, 7.17, 7.18: an unconditional divestiture leaves NumberCups unowned and on offer.
    a.rti.unconditional_attribute_ownership_divestiture(&instance, &only_cups, b"left").unwrap();
    b.wait_for("ownership assumption request after the unconditional divestiture", |callback| {
        matches!(callback,
            Callback::RequestAttributeOwnershipAssumption { offered_attributes, user_supplied_tag, .. }
            if offered_attributes == &only_cups && user_supplied_tag.as_ref() == b"left"
        )
    });
    let error =
        a.rti.unconditional_attribute_ownership_divestiture(&instance, &only_cups, b"twice").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AttributeNotOwned, "{error}");
    let privilege = a.rti.get_attribute_handle(&class, "HLAprivilegeToDeleteObject").unwrap();
    let only_privilege: AttributeHandleSet = [privilege.clone()].into_iter().collect();
    let queried: AttributeHandleSet = [cups.clone(), privilege].into_iter().collect();
    b.rti.query_attribute_ownership(&instance, &queried).unwrap();
    b.wait_for("the owner of the privilege to delete", |callback| {
        matches!(callback,
            Callback::InformAttributeOwnership { object_instance, attributes, federate }
            if object_instance == &instance && attributes == &only_privilege && federate == &owner
        )
    });
    b.wait_for("the unowned attribute", |callback| {
        matches!(callback,
            Callback::AttributeIsNotOwned { object_instance, attributes }
            if object_instance == &instance && attributes == &only_cups
        )
    });

    // 7.9, 7.7: the offer is accepted; the unowned attribute is granted at once.
    b.rti.attribute_ownership_acquisition_if_available(&instance, &only_cups, b"accept").unwrap();
    b.wait_for("ownership acquisition of NumberCups", |callback| {
        matches!(callback,
            Callback::AttributeOwnershipAcquisitionNotification { secured_attributes, .. }
            if secured_attributes == &only_cups
        )
    });
    assert!(b.rti.is_attribute_owned_by_federate(&instance, &cups).unwrap());
    assert!(!a.rti.is_attribute_owned_by_federate(&instance, &cups).unwrap());

    a.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    a.disconnect();
    b.disconnect();
    server.shutdown();
}
