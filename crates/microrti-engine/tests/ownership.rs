//! Ownership management through the public RTI API (clause 7).

use crate::common;
use crate::om;

use common::*;

fn transfer_fixture() -> ([TestFederate; 2], ObjectClassHandle, ObjectInstanceHandle, [AttributeHandle; 2]) {
    let [a, b] = TestRti::new().restaurant("F");
    let class = a.publish("Food.Drink.Soda", &["NumberCups"]);
    b.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    b.subscribe("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let attrs = [a.attribute(class, "NumberCups"), a.attribute(class, "Flavor")];
    let instance = a.register("Food.Drink.Soda");
    let _: proto::DiscoverObjectInstance = b.expect();
    ([a, b], class, instance, attrs)
}

fn owns(f: &TestFederate, instance: ObjectInstanceHandle, attribute: AttributeHandle) -> bool {
    f.call_ok(proto::IsAttributeOwnedByFederateRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    })
    .result
}

#[test]
fn negotiated_push_transfers_ownership_only_after_confirmation() {
    let ([a, b], _, instance, [cups, _]) = transfer_fixture();
    let attributes = || Some(convert::encode_handle_set([cups]));
    let object_instance = || Some(instance.to_proto());
    a.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(),
        user_supplied_tag: bytes("offer"),
    });
    let offer: proto::RequestAttributeOwnershipAssumption = b.expect();
    assert_eq!(offer.offered_attributes, attributes());
    assert_eq!(offer.user_supplied_tag, bytes("offer"));
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("accept"),
    });
    let request: proto::RequestDivestitureConfirmation = a.expect();
    assert_eq!(request.released_attributes, attributes());
    assert_eq!(request.user_supplied_tag, bytes("accept"));
    assert!(owns(&a, instance, cups));
    assert!(!owns(&b, instance, cups));
    a.call_ok(proto::ConfirmDivestitureRequest {
        object_instance: object_instance(),
        confirmed_attributes: attributes(),
        user_supplied_tag: bytes("confirm"),
    });
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, attributes());
    assert_eq!(acquired.user_supplied_tag, bytes("confirm"));
    assert!(!owns(&a, instance, cups));
    assert!(owns(&b, instance, cups));
}

#[test]
fn divestiture_confirmation_keeps_same_tag_acquisition_requests_separate() {
    let [owner, buyer] = TestRti::new().restaurant("F");
    let class_name = "Food.Drink.Soda";
    let class = owner.publish(class_name, &["NumberCups", "Flavor"]);
    buyer.publish(class_name, &["NumberCups", "Flavor"]);
    buyer.subscribe(class_name, &["NumberCups", "Flavor"]);
    let attrs = [owner.attribute(class, "NumberCups"), owner.attribute(class, "Flavor")];
    let instance = owner.register(class_name);
    let _: proto::DiscoverObjectInstance = buyer.expect();
    let object_instance = Some(instance.to_proto());
    let tag = bytes("same tag for both requests");

    for attr in attrs {
        let attributes = Some(convert::encode_handle_set([attr]));
        buyer.call_ok(proto::AttributeOwnershipAcquisitionRequest {
            object_instance: object_instance.clone(),
            desired_attributes: attributes.clone(),
            user_supplied_tag: tag.clone(),
        });
        let release: proto::RequestAttributeOwnershipRelease = owner.expect();
        assert_eq!(release.candidate_attributes, attributes);
        assert_eq!(release.user_supplied_tag, tag);
    }

    let attributes = Some(convert::encode_handle_set(attrs));
    owner.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance.clone(),
        attributes: attributes.clone(),
        user_supplied_tag: bytes("divest"),
    });
    let callbacks = owner.callbacks();
    assert_eq!(callbacks.len(), 2, "7.1.5: one confirmation per acquisition: {callbacks:?}");
    let mut confirmed = Vec::new();
    for callback in callbacks {
        let Callback::RequestDivestitureConfirmation(message) = callback else {
            panic!("expected a divestiture confirmation, got {callback:?}");
        };
        assert_eq!(message.object_instance, object_instance);
        assert_eq!(message.user_supplied_tag, tag);
        let attr = attrs
            .into_iter()
            .find(|attr| message.released_attributes == Some(convert::encode_handle_set([*attr])));
        confirmed.push(attr.expect("each confirmation covers exactly one request"));
    }
    confirmed.sort_unstable();
    let mut expected = attrs;
    expected.sort_unstable();
    assert_eq!(confirmed, expected);
    buyer.expect_no_callbacks();
    for attr in attrs {
        assert!(owns(&owner, instance, attr));
        assert!(!owns(&buyer, instance, attr));
    }
    owner.call_ok(proto::ConfirmDivestitureRequest {
        object_instance,
        confirmed_attributes: attributes.clone(),
        user_supplied_tag: bytes("confirmed together"),
    });
    let notification: proto::AttributeOwnershipAcquisitionNotification = buyer.expect();
    assert_eq!(notification.secured_attributes, attributes);
    assert_eq!(notification.user_supplied_tag, bytes("confirmed together"));
}

#[test]
fn a_new_owner_is_not_asked_to_release_attributes_before_its_acquisition_notice() {
    let [owner, first, second] = TestRti::new().restaurant("F");
    let class_name = "Food.Drink.Soda";
    let names = ["NumberCups", "Flavor"];
    let class = owner.publish(class_name, &names);
    for buyer in [&first, &second] {
        buyer.publish(class_name, &names);
        buyer.subscribe(class_name, &names);
    }
    let attrs = names.map(|name| owner.attribute(class, name));
    let instance = owner.register(class_name);
    for buyer in [&first, &second] {
        let _: proto::DiscoverObjectInstance = buyer.expect();
    }
    let object_instance = Some(instance.to_proto());
    let acquire = |buyer: &TestFederate, attrs: &[AttributeHandle], tag: &str| {
        buyer.call_ok(proto::AttributeOwnershipAcquisitionRequest {
            object_instance: object_instance.clone(),
            desired_attributes: Some(convert::encode_handle_set(attrs.iter().copied())),
            user_supplied_tag: bytes(tag),
        });
        let _: proto::RequestAttributeOwnershipRelease = owner.expect();
    };
    for attr in attrs {
        acquire(&first, &[attr], "first buyer");
    }
    acquire(&second, &attrs, "second buyer");
    let attributes = Some(convert::encode_handle_set(attrs));
    let released = owner.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
        object_instance: object_instance.clone(),
        attributes: attributes.clone(),
        user_supplied_tag: bytes("handoff"),
    });
    assert_eq!(released.result, attributes);
    let callbacks = first.callbacks();
    assert_eq!(callbacks.len(), 2, "unexpected handoff callbacks: {callbacks:?}");
    let [
        Callback::AttributeOwnershipAcquisitionNotification(grant),
        Callback::RequestAttributeOwnershipRelease(request),
    ] = callbacks.as_slice()
    else {
        panic!("expected the grant before the dependent release request: {callbacks:?}");
    };
    assert_eq!(grant.secured_attributes, attributes);
    assert_eq!(grant.user_supplied_tag, bytes("handoff"));
    assert_eq!(request.candidate_attributes, attributes);
    assert_eq!(request.user_supplied_tag, bytes("second buyer"));
    second.expect_no_callbacks();
}

#[test]
fn late_publication_keeps_same_tag_negotiated_divestitures_separate() {
    let [owner, candidate] = TestRti::new().restaurant("F");
    let class_name = "Food.Drink.Soda";
    let names = ["NumberCups", "Flavor"];
    let class = owner.publish(class_name, &names);
    candidate.subscribe(class_name, &names);
    let attrs = names.map(|name| owner.attribute(class, name));
    let instance = owner.register(class_name);
    let _: proto::DiscoverObjectInstance = candidate.expect();
    for attr in attrs {
        owner.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(convert::encode_handle_set([attr])),
            user_supplied_tag: bytes("same tag"),
        });
    }
    candidate.expect_no_callbacks();
    candidate.publish(class_name, &names);
    let offers = candidate.take::<proto::RequestAttributeOwnershipAssumption>();
    assert_eq!(offers.len(), 2, "distinct divestiture requests: {offers:?}");
    for attr in attrs {
        assert!(offers.iter().any(|offer| {
            offer.offered_attributes == Some(convert::encode_handle_set([attr]))
                && offer.user_supplied_tag == bytes("same tag")
        }));
    }
}

#[test]
fn pull_denial_and_divest_if_wanted_preserve_the_existing_owner_until_release() {
    let ([a, b], _, instance, [cups, _]) = transfer_fixture();
    let attributes = || Some(convert::encode_handle_set([cups]));
    let object_instance = || Some(instance.to_proto());
    let acquire = || proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("pull"),
    };
    b.call_ok(acquire());
    let released: proto::RequestAttributeOwnershipRelease = a.expect();
    assert_eq!(released.candidate_attributes, attributes());
    a.call_ok(proto::AttributeOwnershipReleaseDeniedRequest {
        object_instance: object_instance(),
        attributes: attributes(),
        user_supplied_tag: bytes("denied"),
    });
    let denied: proto::AttributeOwnershipUnavailable = b.expect();
    assert_eq!(denied.user_supplied_tag, bytes("denied"));
    assert!(owns(&a, instance, cups));
    b.call_ok(acquire());
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    let response = a.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
        object_instance: object_instance(),
        attributes: attributes(),
        user_supplied_tag: bytes("release"),
    });
    assert_eq!(response.result, attributes());
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.user_supplied_tag, bytes("release"));
    assert!(owns(&b, instance, cups));
}

#[test]
fn availability_and_both_cancellations_leave_no_stale_transfer() {
    let ([a, b], _, instance, [cups, flavor]) = transfer_fixture();
    let attributes = |attr| Some(convert::encode_handle_set([attr]));
    let object_instance = || Some(instance.to_proto());
    let acquire_if_available = |attr| proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(attr),
        user_supplied_tag: bytes("try"),
    };
    b.call_ok(acquire_if_available(cups));
    let unavailable: proto::AttributeOwnershipUnavailable = b.expect();
    assert_eq!(unavailable.attributes, attributes(cups));
    b.call_ok(acquire_if_available(flavor));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, attributes(flavor));
    a.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(cups),
        user_supplied_tag: bytes("offer"),
    });
    let _: proto::RequestAttributeOwnershipAssumption = b.expect();
    a.call_ok(proto::CancelNegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(cups),
    });
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(cups),
        user_supplied_tag: bytes("pull"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    b.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        attributes: attributes(cups),
    });
    let canceled: proto::ConfirmAttributeOwnershipAcquisitionCancellation = b.expect();
    assert_eq!(canceled.attributes, attributes(cups));
    a.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(cups),
        user_supplied_tag: bytes("offer again"),
    });
    let offer: proto::RequestAttributeOwnershipAssumption = b.expect();
    assert_eq!(offer.user_supplied_tag, bytes("offer again"));
    assert!(!owns(&b, instance, cups));
    b.call_ok(acquire_if_available(cups));
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, attributes(cups));
    assert!(owns(&b, instance, cups));
}

#[test]
fn acquisition_exceptions_precede_mutation_of_any_attribute() {
    let ([owner, buyer], class, instance, [cups, flavor]) = transfer_fixture();
    buyer.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(convert::encode_handle_set([flavor])),
    });
    let acquire = |attrs: &[AttributeHandle]| proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(convert::encode_handle_set(attrs.iter().copied())),
        user_supplied_tag: bytes("try"),
    };
    let invalid = AttributeHandle(u32::MAX);
    owner.expect_exception(acquire(&[cups, invalid]), ExceptionKind::AttributeNotDefined);
    owner.expect_exception(acquire(&[cups, flavor]), ExceptionKind::FederateOwnsAttributes);
    buyer.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([cups])),
        user_supplied_tag: bytes("pull"),
    });
    let _: proto::RequestAttributeOwnershipRelease = owner.expect();
    buyer.expect_exception(acquire(&[cups, flavor]), ExceptionKind::AttributeNotPublished);
    buyer.publish("Food.Drink.Soda", &["Flavor"]);
    buyer.expect_exception(acquire(&[cups, flavor]), ExceptionKind::AttributeAlreadyBeingAcquired);
    assert!(!owns(&buyer, instance, cups));
    assert!(!owns(&buyer, instance, flavor));
    buyer.expect_no_callbacks();
    owner.expect_no_callbacks();

    buyer.call_ok(acquire(&[flavor]));
    let gained: proto::AttributeOwnershipAcquisitionNotification = buyer.expect();
    assert_eq!(gained.secured_attributes, Some(convert::encode_handle_set([flavor])));
    assert!(owns(&buyer, instance, flavor));
    assert!(owns(&owner, instance, cups));
}

#[test]
fn failed_cancellations_leave_the_transfer_pending() {
    let ([owner, buyer], _, instance, [cups, flavor]) = transfer_fixture();
    let invalid = AttributeHandle(u32::MAX);
    let attributes = |attrs: &[AttributeHandle]| Some(convert::encode_handle_set(attrs.iter().copied()));
    let object_instance = || Some(instance.to_proto());
    owner.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(&[cups]),
        user_supplied_tag: bytes("offer"),
    });
    let _: proto::RequestAttributeOwnershipAssumption = buyer.expect();
    buyer.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(&[cups, flavor]),
        user_supplied_tag: bytes("pull"),
    });
    let queued: proto::AttributeOwnershipAcquisitionNotification = buyer.expect();
    assert_eq!(queued.secured_attributes, attributes(&[flavor]));
    let _: proto::RequestDivestitureConfirmation = owner.expect();

    let cancel_divestiture =
        |attrs: &[AttributeHandle]| proto::CancelNegotiatedAttributeOwnershipDivestitureRequest {
            object_instance: object_instance(),
            attributes: attributes(attrs),
        };
    owner.expect_exception(cancel_divestiture(&[cups, flavor, invalid]), ExceptionKind::AttributeNotDefined);
    owner.expect_exception(cancel_divestiture(&[cups, flavor]), ExceptionKind::AttributeNotOwned);

    let cancel_acquisition = |attrs: &[AttributeHandle]| proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        attributes: attributes(attrs),
    };
    buyer.expect_exception(cancel_acquisition(&[cups, flavor, invalid]), ExceptionKind::AttributeNotDefined);
    buyer.expect_exception(cancel_acquisition(&[cups, flavor]), ExceptionKind::AttributeAlreadyOwned);
    buyer.expect_no_callbacks();
    owner.expect_no_callbacks();

    owner.call_ok(proto::ConfirmDivestitureRequest {
        object_instance: object_instance(),
        confirmed_attributes: attributes(&[cups]),
        user_supplied_tag: bytes("confirm"),
    });
    let gained: proto::AttributeOwnershipAcquisitionNotification = buyer.expect();
    assert_eq!(gained.secured_attributes, attributes(&[cups]));
    assert!(owns(&buyer, instance, cups));
    assert!(owns(&buyer, instance, flavor));
}

#[test]
fn pending_acquisition_blocks_local_delete_unpublish_and_resign_until_canceled() {
    let ([a, b], class, instance, [cups, _]) = transfer_fixture();
    let attributes = || Some(convert::encode_handle_set([cups]));
    let object_instance = || Some(instance.to_proto());
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("pull"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    let local_delete = || proto::LocalDeleteObjectInstanceRequest { object_instance: object_instance() };
    let unpublish = || proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(class.to_proto()),
        attributes: attributes(),
    };
    b.expect_exception(local_delete(), ExceptionKind::OwnershipAcquisitionPending);
    b.expect_exception(unpublish(), ExceptionKind::OwnershipAcquisitionPending);
    b.expect_exception(
        proto::ResignFederationExecutionRequest { resign_action: proto::ResignAction::NoAction as i32 },
        ExceptionKind::OwnershipAcquisitionPending,
    );
    b.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        attributes: attributes(),
    });
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = b.expect();
    b.call_ok(unpublish());
    b.call_ok(local_delete());
}

#[test]
fn only_direct_divestiture_preserves_scope_during_the_transfer() {
    for continuous in [false, true] {
        let _advisories = show_object_advisories();
        let [a, b, c] = TestRti::new().restaurant("F");
        let class_name = "Food.Drink.Soda";
        let class = a.publish(class_name, &["NumberCups"]);
        let cups = a.attribute(class, "NumberCups");
        b.publish(class_name, &["NumberCups"]);
        b.subscribe(class_name, &["NumberCups"]);
        c.subscribe(class_name, &["NumberCups"]);
        om::scope_advisory(&c, true);
        let instance = a.register(class_name);
        for f in [&a, &b, &c] {
            f.callbacks();
        }
        let attributes = || Some(convert::encode_handle_set([cups]));
        let object_instance = || Some(instance.to_proto());
        b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
            object_instance: object_instance(),
            desired_attributes: attributes(),
            user_supplied_tag: bytes("take"),
        });
        if continuous {
            a.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
                object_instance: object_instance(),
                attributes: attributes(),
                user_supplied_tag: bytes("handoff"),
            });
            assert_eq!(om::told(&c), []);
        } else {
            a.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
                object_instance: object_instance(),
                attributes: attributes(),
                user_supplied_tag: bytes("handoff"),
            });
            let expected = [
                om::Told::OutOfScope(instance, om::set([cups])),
                om::Told::InScope(instance, om::set([cups])),
            ];
            assert_eq!(om::told(&c), expected);
        }
        assert!(owns(&b, instance, cups));
    }
}

#[test]
fn transfer_uses_the_new_owners_default_order_and_region_associations() {
    let rti = TestRti::new();
    let [a, b, c] = om::ddm_federation(&rti, &[]);
    let class = a.publish("Track", &["Position"]);
    b.publish("Track", &["Position"]);
    b.subscribe("Track", &["Position"]);
    let position = a.attribute(class, "Position");
    let attributes = || Some(convert::encode_handle_set([position]));
    let old_region = om::new_region(&a, &[("X", 0, 10)]);
    let new_region = om::new_region(&b, &[("X", 50, 60)]);
    let subscribed_region = om::new_region(&c, &[("X", 4, 8)]);
    om::subscribe_regions(&c, class, &[position], &[subscribed_region], true, None);
    let instance = om::register_regions(&a, class, &[position], &[old_region]);
    let _: proto::DiscoverObjectInstance = b.expect();
    let _: proto::DiscoverObjectInstance = c.expect();
    om::associate(&b, instance, &[position], &[new_region]);
    b.call_ok(proto::ChangeDefaultAttributeOrderTypeRequest {
        the_object_class: Some(class.to_proto()),
        attributes: attributes(),
        order_type: proto::OrderType::Timestamp as i32,
    });
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("take"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
        object_instance: Some(instance.to_proto()),
        attributes: attributes(),
        user_supplied_tag: bytes("handoff"),
    });
    let _: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    a.call_ok(proto::DeleteRegionRequest { region: Some(old_region.to_proto()) });
    b.update(instance, &[(position, "outside")], "");
    c.expect_no_callbacks();
    om::move_region(&b, new_region, &[("X", 0, 10)]);
    b.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    let _: proto::TimeRegulationEnabled = b.expect();
    let update = || proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(position.0, "inside")])),
        user_supplied_tag: bytes("new owner"),
        time: Some(time_f64(2.0)),
    };
    a.expect_exception(update(), ExceptionKind::AttributeNotOwned);
    let sent = b.call_ok(update()).result.unwrap();
    assert!(sent.retraction_handle_is_valid);
    let reflected: proto::ReflectAttributeValuesWithTime = c.expect();
    assert_eq!(reflected.producing_federate, Some(b.handle.to_proto()));
    assert_eq!(reflected.sent_order_type, proto::OrderType::Timestamp as i32);
}

#[test]
fn failed_confirmation_resumes_offers_without_divesting() {
    let [a, b, c] = TestRti::new().restaurant("F");
    let class_name = "Food.Drink.Soda";
    let class = a.publish(class_name, &["NumberCups", "Flavor"]);
    let cups = a.attribute(class, "NumberCups");
    let flavor = a.attribute(class, "Flavor");
    for f in [&b, &c] {
        f.publish(class_name, &["NumberCups"]);
        f.subscribe(class_name, &["NumberCups"]);
    }
    let instance = a.register(class_name);
    for f in [&b, &c] {
        let _: proto::DiscoverObjectInstance = f.expect();
    }
    let object_instance = || Some(instance.to_proto());
    let attributes = || Some(convert::encode_handle_set([cups]));
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("pull"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: object_instance(),
        attributes: attributes(),
        user_supplied_tag: bytes("offer"),
    });
    let _: proto::RequestDivestitureConfirmation = a.expect();
    c.expect_no_callbacks();
    b.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        attributes: attributes(),
    });
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = b.expect();
    a.expect_exception(
        proto::ConfirmDivestitureRequest {
            object_instance: object_instance(),
            confirmed_attributes: Some(convert::encode_handle_set([cups, flavor])),
            user_supplied_tag: bytes("confirm both"),
        },
        ExceptionKind::AttributeDivestitureWasNotRequested,
    );
    b.expect_no_callbacks();
    c.expect_no_callbacks();
    assert!(owns(&a, instance, cups));
    assert!(owns(&a, instance, flavor));
    a.expect_exception(
        proto::ConfirmDivestitureRequest {
            object_instance: object_instance(),
            confirmed_attributes: attributes(),
            user_supplied_tag: bytes("confirm"),
        },
        ExceptionKind::NoAcquisitionPending,
    );
    let offer: proto::RequestAttributeOwnershipAssumption = c.expect();
    assert_eq!(offer.offered_attributes, attributes());
    assert!(owns(&a, instance, cups));
}

#[test]
fn resign_divest_grants_a_pending_acquisition_without_deleting_the_instance() {
    let ([a, b], _, instance, [cups, _]) = transfer_fixture();
    let attributes = Some(convert::encode_handle_set([cups]));
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: attributes.clone(),
        user_supplied_tag: bytes("take"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    a.call_ok(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::UnconditionallyDivestAttributes as i32,
    });
    assert!(b.callbacks().into_iter().any(|callback| matches!(callback,
        Callback::AttributeOwnershipAcquisitionNotification(message) if message.secured_attributes == attributes
    )));
    assert!(owns(&b, instance, cups));
}

#[test]
fn restore_recovers_a_pending_ownership_negotiation() {
    let ([a, b], _, instance, [cups, _]) = transfer_fixture();
    let attributes = || Some(convert::encode_handle_set([cups]));
    let object_instance = || Some(instance.to_proto());
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        desired_attributes: attributes(),
        user_supplied_tag: bytes("before save"),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
    om::save_federation(&[&a, &b], "pending owner");
    b.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: object_instance(),
        attributes: attributes(),
    });
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = b.expect();
    om::restore_federation(&[&a, &b], "pending owner");
    a.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
        object_instance: object_instance(),
        attributes: attributes(),
        user_supplied_tag: bytes("after restore"),
    });
    let acquired: proto::AttributeOwnershipAcquisitionNotification = b.expect();
    assert_eq!(acquired.secured_attributes, attributes());
    assert!(owns(&b, instance, cups));
}

#[test]
fn ownership_queries_distinguish_self_other_and_unowned_attributes() {
    let rti = TestRti::new();
    let [owner, reader, outsider] = rti.restaurant("F");
    let soda = owner.publish("Food.Drink.Soda", &["NumberCups"]);
    let cups = owner.attribute(soda, "NumberCups");
    let flavor = owner.attribute(soda, "Flavor");
    reader.subscribe("Food.Drink.Soda", &["NumberCups"]);
    let instance = owner.register("Food.Drink.Soda");
    let _: proto::DiscoverObjectInstance = reader.expect();

    let is_owned = |attribute: AttributeHandle| proto::IsAttributeOwnedByFederateRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    };
    assert!(owner.call_ok(is_owned(cups)).result);
    assert!(!reader.call_ok(is_owned(cups)).result);
    assert!(!reader.call_ok(is_owned(flavor)).result);
    outsider.expect_exception(is_owned(cups), ExceptionKind::ObjectInstanceNotKnown);
    reader.expect_exception(is_owned(AttributeHandle(u32::MAX)), ExceptionKind::AttributeNotDefined);

    let query = |attributes| proto::QueryAttributeOwnershipRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(convert::encode_handle_set(attributes)),
    };
    reader.call_ok(query([cups, flavor]));
    let callbacks = reader.callbacks();
    let [Callback::InformAttributeOwnership(owned), Callback::AttributeIsNotOwned(unowned)] =
        callbacks.as_slice()
    else {
        panic!("expected one report per owner, got {callbacks:?}");
    };
    assert_eq!(owned.object_instance, Some(instance.to_proto()));
    assert_eq!(owned.federate, Some(owner.handle.to_proto()));
    assert_eq!(owned.attributes, Some(convert::encode_handle_set([cups])));
    assert_eq!(unowned.object_instance, Some(instance.to_proto()));
    assert_eq!(unowned.attributes, Some(convert::encode_handle_set([flavor])));
    reader.expect_no_callbacks();

    reader.expect_exception(query([cups, AttributeHandle(u32::MAX)]), ExceptionKind::AttributeNotDefined);
    reader.expect_no_callbacks();
}
