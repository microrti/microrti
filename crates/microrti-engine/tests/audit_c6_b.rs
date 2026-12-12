//! Audit of the second half of object management (6.21 to 6.33) against the service clauses: every
//! exception of Request Attribute Value Update and of the transportation type services, with the
//! request message named next to it, and the rules of 6.21, 6.25, 6.29 and 6.33 that had no test of
//! their own. The first half of the audit is in `audit_c6.rs`.

use crate::common;
use crate::om;

use common::ExceptionKind::*;
use common::*;
use om::*;

/// `A` owns `NumberCups` (and the privilege to delete) of one Soda instance, `B` owns its `Flavor` and
/// reflects `NumberCups`, `C` is joined and knows nothing.
struct Shared {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    soda: ObjectClassHandle,
    instance: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
    reliable: TransportationTypeHandle,
    best_effort: TransportationTypeHandle,
}

fn acquire_if_available(federate: &TestFederate, instance: ObjectInstanceHandle, attribute: AttributeHandle) {
    federate.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(handles([attribute])),
        user_supplied_tag: Bytes::new(),
    });
    let acquired = federate
        .callbacks()
        .into_iter()
        .any(|callback| matches!(callback, Callback::AttributeOwnershipAcquisitionNotification(_)));
    assert!(acquired, "federate {} acquired the unowned attribute", federate.name);
}

fn shared(rti: &TestRti) -> Shared {
    let [a, b, c] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups"]);
    let (cups, flavor) = (a.attribute(soda, "NumberCups"), a.attribute(soda, "Flavor"));
    b.subscribe(SODA, &["NumberCups"]);
    b.publish(SODA, &["Flavor"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = one(&b);
    acquire_if_available(&b, instance, flavor);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    for federate in [&a, &b, &c] {
        federate.callbacks();
    }
    Shared { a, b, c, soda, instance, cups, flavor, reliable, best_effort }
}

/// Query Attribute Transportation Type (6.28) and the type of its report (6.29).
#[track_caller]
fn in_use(
    federate: &TestFederate,
    instance: ObjectInstanceHandle,
    attribute: AttributeHandle,
) -> TransportationTypeHandle {
    federate.call_ok(proto::QueryAttributeTransportationTypeRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    });
    let report: proto::ReportAttributeTransportationType = one(federate);
    assert_eq!(instance_of(&report.object_instance), instance);
    assert_eq!(handle_of::<AttributeHandle>(report.attribute.as_ref()), attribute);
    transportation_of(&report.transportation_type)
}

// ---------------------------------------------------------------------------------------------------
// Request Attribute Value Update (6.21), Provide Attribute Value Update † (6.22)

/// 6.21.5 a to c for both alternatives, and their precedence.
#[test]
fn request_attribute_value_update_exceptions() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Shared { a, b, c, soda, instance, cups, flavor, .. } = shared(&rti);
    let drink = a.object_class(DRINK);
    let by_instance = |instance: ObjectInstanceHandle, attribute: AttributeHandle| {
        proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(handles([attribute])),
            user_supplied_tag: bytes("refused"),
        }
    };
    let by_class = |class: ObjectClassHandle, attribute: AttributeHandle| {
        proto::RequestClassAttributeValueUpdateRequest {
            object_class: Some(class.to_proto()),
            attributes: Some(handles([attribute])),
            user_supplied_tag: bytes("refused"),
        }
    };
    let (unknown, no_class, no_attribute) =
        (ObjectInstanceHandle(99), ObjectClassHandle(9999), AttributeHandle(9999));

    a.expect_exception(by_instance(unknown, cups), ObjectInstanceNotKnown);
    c.expect_exception(by_instance(instance, cups), ObjectInstanceNotKnown);
    a.expect_exception(by_instance(instance, no_attribute), AttributeNotDefined);
    a.expect_exception(by_instance(unknown, no_attribute), ObjectInstanceNotKnown);

    a.expect_exception(by_class(no_class, cups), ObjectClassNotDefined);
    a.expect_exception(by_class(soda, no_attribute), AttributeNotDefined);
    // Flavor is declared by Soda: it is not an available attribute of the superclass (6.21.3 h).
    a.expect_exception(by_class(drink, flavor), AttributeNotDefined);
    a.expect_exception(by_class(no_class, no_attribute), ObjectClassNotDefined);
    // A refused request solicits nobody.
    for federate in [&a, &b, &c] {
        nothing(federate);
    }
}

/// 6.21: the owners are solicited with the tag, each for what it owns; the requester is not solicited
/// for what it owns itself, and nobody for an unowned instance attribute. With an object class the
/// instances registered at the class and at its subclasses are concerned, known to the requester or
/// not (6.21.3 has no such precondition for that alternative).
#[test]
fn a_request_solicits_every_owner_but_the_requester() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Shared { a, b, c, instance, cups, flavor, .. } = shared(&rti);
    let both = || Some(handles([cups, flavor]));

    a.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
        object_instance: Some(instance.to_proto()),
        attributes: both(),
        user_supplied_tag: bytes("from a"),
    });
    nothing(&a);
    assert_eq!(told(&b), [Told::Provide(instance, set([flavor]), "from a".to_owned())]);

    // c knows no instance; it asks through the superclass of the registered class.
    let drink = c.object_class(DRINK);
    c.call_ok(proto::RequestClassAttributeValueUpdateRequest {
        object_class: Some(drink.to_proto()),
        attributes: Some(handles([cups])),
        user_supplied_tag: bytes("from c"),
    });
    assert_eq!(told(&a), [Told::Provide(instance, set([cups]), "from c".to_owned())]);
    nothing(&b);
    nothing(&c);

    // Flavor becomes unowned: it is solicited from nobody, NumberCups still from its owner.
    unpublish(&b, SODA, &["Flavor"]);
    for federate in [&a, &b, &c] {
        federate.callbacks();
    }
    let soda = c.object_class(SODA);
    c.call_ok(proto::RequestClassAttributeValueUpdateRequest {
        object_class: Some(soda.to_proto()),
        attributes: both(),
        user_supplied_tag: bytes("again"),
    });
    assert_eq!(told(&a), [Told::Provide(instance, set([cups]), "again".to_owned())]);
    nothing(&b);
}

// ---------------------------------------------------------------------------------------------------
// transportation types of attributes (6.25 to 6.29)

/// 6.25.5 b to e and their precedence. Exception a is in the next test.
#[test]
fn request_attribute_transportation_type_change_exceptions() {
    let rti = TestRti::new();
    let Shared { a, b, c, instance, cups, flavor, reliable, best_effort, .. } = shared(&rti);
    let change = |instance: ObjectInstanceHandle, attribute: AttributeHandle, transportation| {
        proto::RequestAttributeTransportationTypeChangeRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(handles([attribute])),
            transportation_type: transportation,
        }
    };
    let good = || Some(best_effort.to_proto());
    let bad = || Some(TransportationTypeHandle(99).to_proto());
    let (unknown, no_attribute) = (ObjectInstanceHandle(99), AttributeHandle(9999));

    a.expect_exception(change(instance, cups, bad()), InvalidTransportationTypeHandle);
    a.expect_exception(change(instance, cups, None), InvalidTransportationTypeHandle);
    a.expect_exception(change(unknown, cups, good()), ObjectInstanceNotKnown);
    c.expect_exception(change(instance, cups, good()), ObjectInstanceNotKnown);
    a.expect_exception(change(instance, no_attribute, good()), AttributeNotDefined);
    a.expect_exception(change(instance, flavor, good()), AttributeNotOwned);
    b.expect_exception(change(instance, cups, good()), AttributeNotOwned);
    // Precedence (1.5): the later an exception is listed in 6.25.5, the earlier it is found.
    b.expect_exception(change(unknown, no_attribute, bad()), InvalidTransportationTypeHandle);
    b.expect_exception(change(unknown, no_attribute, good()), ObjectInstanceNotKnown);
    let mixed = proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([cups, no_attribute])),
        transportation_type: good(),
    };
    b.expect_exception(mixed, AttributeNotDefined);
    // Nothing was changed and nothing confirmed.
    nothing(&a);
    nothing(&b);
    assert_eq!(in_use(&b, instance, cups), reliable);
}

/// 6.25.5 a, 6.30.5 a: this RTI completes a change of transportation type within the service
/// invocation that requests it (the confirmation is queued by the same invocation), so an instance
/// attribute or an interaction class is never found in the process of changing: a request that
/// follows another one at once, with the confirmation of the first not even taken, is accepted.
/// `AttributeAlreadyBeingChanged` and `InteractionClassAlreadyBeingChanged` are never raised.
#[test]
fn a_transportation_type_is_never_found_in_the_process_of_changing() {
    let rti = TestRti::new();
    let Shared { a, instance, cups, reliable, best_effort, .. } = shared(&rti);
    let change =
        |transportation: TransportationTypeHandle| proto::RequestAttributeTransportationTypeChangeRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(handles([cups])),
            transportation_type: Some(transportation.to_proto()),
        };
    let first = a.call(change(best_effort));
    let second = a.call(change(reliable));
    for result in [first, second] {
        assert!(!matches!(&result, Err(e) if e.kind == AttributeAlreadyBeingChanged), "{result:?}");
        assert!(result.is_ok(), "{result:?}");
    }
    let confirmed: Vec<_> = a
        .take::<proto::ConfirmAttributeTransportationTypeChange>()
        .iter()
        .map(|confirmation| transportation_of(&confirmation.transportation_type))
        .collect();
    assert_eq!(confirmed, [best_effort, reliable], "one confirmation per request, in order (6.26)");
    assert_eq!(in_use(&a, instance, cups), reliable);

    let seated = a.publish_interaction(SEATED);
    let change =
        |transportation: TransportationTypeHandle| proto::RequestInteractionTransportationTypeChangeRequest {
            interaction_class: Some(seated.to_proto()),
            transportation_type: Some(transportation.to_proto()),
        };
    let first = a.call(change(best_effort));
    let second = a.call(change(reliable));
    for result in [first, second] {
        assert!(!matches!(&result, Err(e) if e.kind == InteractionClassAlreadyBeingChanged), "{result:?}");
        assert!(result.is_ok(), "{result:?}");
    }
    let confirmed: Vec<_> = a
        .take::<proto::ConfirmInteractionTransportationTypeChange>()
        .iter()
        .map(|confirmation| transportation_of(&confirmation.transportation_type))
        .collect();
    assert_eq!(confirmed, [best_effort, reliable], "one confirmation per request, in order (6.31)");
}

/// 6.25, last rule, with 6.27 and 6.29: a changed transportation type lasts as long as the ownership.
/// While the attribute is unowned the type of the FDD is reported; a federate that becomes the owner
/// again starts with its default for the class attribute, not with what it had chosen before.
#[test]
fn a_changed_transportation_type_ends_with_the_ownership() {
    let rti = TestRti::new();
    let Shared { a, b, soda, instance, cups, reliable, best_effort, .. } = shared(&rti);
    let change = proto::RequestAttributeTransportationTypeChangeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(handles([cups])),
        transportation_type: Some(best_effort.to_proto()),
    };
    a.call_ok(change.clone());
    let _: proto::ConfirmAttributeTransportationTypeChange = one(&a);
    assert_eq!(in_use(&b, instance, cups), best_effort, "any federate that knows the instance may ask");

    unpublish(&a, SODA, &["NumberCups"]);
    a.callbacks();
    b.callbacks();
    assert_eq!(in_use(&b, instance, cups), reliable, "unowned: the type of the FDD (6.29)");
    a.expect_exception(change, AttributeNotOwned);

    a.publish(SODA, &["NumberCups"]);
    acquire_if_available(&a, instance, cups);
    assert_eq!(in_use(&a, instance, cups), reliable, "the default of the new owner, here the FDD");

    // With a changed default the next ownership starts with it; the current one is not touched.
    a.call_ok(proto::ChangeDefaultAttributeTransportationTypeRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(handles([cups])),
        transportation_type: Some(best_effort.to_proto()),
    });
    nothing(&a);
    assert_eq!(in_use(&a, instance, cups), reliable);
    unpublish(&a, SODA, &["NumberCups"]);
    a.publish(SODA, &["NumberCups"]);
    acquire_if_available(&a, instance, cups);
    assert_eq!(in_use(&a, instance, cups), best_effort);
}

/// 6.27.5 a to c and their precedence.
#[test]
fn change_default_attribute_transportation_type_exceptions() {
    let rti = TestRti::new();
    let Shared { a, c, soda, cups, flavor, reliable, best_effort, .. } = shared(&rti);
    let drink = a.object_class(DRINK);
    let change = |class: ObjectClassHandle, attribute: AttributeHandle, transportation| {
        proto::ChangeDefaultAttributeTransportationTypeRequest {
            object_class: Some(class.to_proto()),
            attributes: Some(handles([attribute])),
            transportation_type: transportation,
        }
    };
    let good = || Some(best_effort.to_proto());
    let bad = || Some(TransportationTypeHandle(99).to_proto());
    let (no_class, no_attribute) = (ObjectClassHandle(9999), AttributeHandle(9999));

    a.expect_exception(change(soda, cups, bad()), InvalidTransportationTypeHandle);
    a.expect_exception(change(soda, cups, None), InvalidTransportationTypeHandle);
    a.expect_exception(change(no_class, cups, good()), ObjectClassNotDefined);
    a.expect_exception(change(soda, no_attribute, good()), AttributeNotDefined);
    a.expect_exception(change(drink, flavor, good()), AttributeNotDefined);
    a.expect_exception(change(no_class, no_attribute, bad()), InvalidTransportationTypeHandle);
    a.expect_exception(change(no_class, no_attribute, good()), ObjectClassNotDefined);
    // The service needs neither a publication nor an object instance (6.27.3), and it has its effect
    // all the same (6.27.4): what C comes to own later starts with the type it chose. Witness: A, whose
    // invocations were all refused, still starts with the type of the FDD.
    c.call_ok(change(drink, cups, good()));
    nothing(&c);
    c.publish(DRINK, &["NumberCups"]);
    let of_c = c.register(DRINK);
    assert_eq!(in_use(&c, of_c, cups), best_effort);
    let of_a = a.register(SODA);
    assert_eq!(in_use(&a, of_a, cups), reliable, "a refused invocation changes no default");
}

/// 6.28.5 for both exceptions and their precedence.
#[test]
fn query_attribute_transportation_type_exceptions() {
    let rti = TestRti::new();
    let Shared { a, b, c, instance, cups, .. } = shared(&rti);
    let query = |instance: ObjectInstanceHandle, attribute: Option<proto::AttributeHandle>| {
        proto::QueryAttributeTransportationTypeRequest {
            object_instance: Some(instance.to_proto()),
            attribute,
        }
    };
    let good = || Some(cups.to_proto());
    let bad = || Some(AttributeHandle(9999).to_proto());
    let unknown = ObjectInstanceHandle(99);

    a.expect_exception(query(unknown, good()), ObjectInstanceNotKnown);
    c.expect_exception(query(instance, good()), ObjectInstanceNotKnown);
    a.expect_exception(query(instance, bad()), AttributeNotDefined);
    a.expect_exception(query(instance, None), AttributeNotDefined);
    a.expect_exception(query(unknown, bad()), ObjectInstanceNotKnown);
    // No report for a refused query.
    for federate in [&a, &b, &c] {
        nothing(federate);
    }
}

// ---------------------------------------------------------------------------------------------------
// transportation types of interactions (6.30 to 6.33)

/// 6.30.5 b to d and their precedence. Exception a is in
/// `a_transportation_type_is_never_found_in_the_process_of_changing`.
#[test]
fn request_interaction_transportation_type_change_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let seated = a.publish_interaction(SEATED);
    let (_, best_effort) = reliable_and_best_effort(&a);
    let change = |class: InteractionClassHandle, transportation| {
        proto::RequestInteractionTransportationTypeChangeRequest {
            interaction_class: Some(class.to_proto()),
            transportation_type: transportation,
        }
    };
    let good = || Some(best_effort.to_proto());
    let bad = || Some(TransportationTypeHandle(99).to_proto());
    let no_class = InteractionClassHandle(9999);

    a.expect_exception(change(seated, bad()), InvalidTransportationTypeHandle);
    a.expect_exception(change(seated, None), InvalidTransportationTypeHandle);
    a.expect_exception(change(no_class, good()), InteractionClassNotDefined);
    b.expect_exception(change(seated, good()), InteractionClassNotPublished);
    b.expect_exception(change(no_class, bad()), InvalidTransportationTypeHandle);
    b.expect_exception(change(seated, bad()), InvalidTransportationTypeHandle);
    // A subscription is no publication, and a publication that ended is none either (6.30.3 f).
    b.subscribe_interaction(SEATED);
    b.expect_exception(change(seated, good()), InteractionClassNotPublished);
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(seated.to_proto()) });
    a.expect_exception(change(seated, good()), InteractionClassNotPublished);
    nothing(&a);
    nothing(&b);
}

/// 6.32.5 a, and 6.33: the report names the federate and the class that were asked for; for a federate
/// that does not publish the class it has the transportation type of the FDD.
#[test]
fn query_interaction_transportation_type_exceptions() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let seated = a.publish_interaction(SEATED);
    let (reliable, best_effort) = reliable_and_best_effort(&a);
    let query = |federate: &TestFederate, class: InteractionClassHandle| {
        proto::QueryInteractionTransportationTypeRequest {
            federate: Some(federate.handle.to_proto()),
            interaction_class: Some(class.to_proto()),
        }
    };
    b.expect_exception(query(&a, InteractionClassHandle(9999)), InteractionClassNotDefined);
    let mut missing = query(&a, seated);
    missing.interaction_class = None;
    b.expect_exception(missing, InteractionClassNotDefined);
    nothing(&b);

    #[track_caller]
    fn reported(
        asking: &TestFederate,
        request: proto::QueryInteractionTransportationTypeRequest,
    ) -> TransportationTypeHandle {
        let (federate, class) = (request.federate.clone(), request.interaction_class.clone());
        asking.call_ok(request);
        let report: proto::ReportInteractionTransportationType = one(asking);
        assert_eq!((report.federate, report.interaction_class), (federate, class));
        transportation_of(&report.transportation_type)
    }
    a.call_ok(proto::RequestInteractionTransportationTypeChangeRequest {
        interaction_class: Some(seated.to_proto()),
        transportation_type: Some(best_effort.to_proto()),
    });
    let _: proto::ConfirmInteractionTransportationTypeChange = one(&a);
    assert_eq!(reported(&b, query(&a, seated)), best_effort);
    assert_eq!(reported(&a, query(&a, seated)), best_effort, "a federate may ask about itself");
    assert_eq!(reported(&a, query(&b, seated)), reliable, "b does not publish the class: the FDD");
    // The publication of a ends: the FDD again, as for any federate that does not publish (6.33).
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(seated.to_proto()) });
    assert_eq!(reported(&b, query(&a, seated)), reliable);
}

// ---------------------------------------------------------------------------------------------------
// 6.1.1, 6.1.2 with 11.4.1 b: the privilege to delete of a MOM object instance

/// 11.4.1 b: the RTI publishes the attributes of the MOM tables and no more, so the
/// `HLAprivilegeToDeleteObject` of a MOM object instance is not an attribute a subscriber can get
/// anything of. Discovery (6.1.1) and scope (6.1.2) agree: subscribing to it alone discovers nothing,
/// and next to a published attribute it does not come into scope.
#[test]
fn the_privilege_to_delete_of_a_mom_object_is_neither_discovered_nor_in_scope() {
    const FEDERATION: &str = "HLAmanager.HLAfederation";
    let _instances = show_object_advisories();
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    scope_advisory(&a, true);
    let class = a.subscribe(FEDERATION, &["HLAprivilegeToDeleteObject"]);
    nothing(&a);
    a.subscribe(FEDERATION, &["HLAfederationName", "HLAprivilegeToDeleteObject"]);
    let name = a.attribute(class, "HLAfederationName");
    let told = told(&a);
    let [Told::Discover(instance, discovered), Told::InScope(same, in_scope)] = told.as_slice() else {
        panic!("expected the discovery and one advisory: {told:?}");
    };
    assert_eq!((discovered, same), (&class, instance));
    assert_eq!(in_scope, &set([name]));
    // Witness: the privilege to delete of an object instance a federate registered is an instance
    // attribute like the others (7.1.3) and comes into scope.
    let soda = b.publish(SODA, &["NumberCups"]);
    a.subscribe(SODA, &["NumberCups", "HLAprivilegeToDeleteObject"]);
    let (cups, privilege) =
        (a.attribute(soda, "NumberCups"), a.attribute(soda, "HLAprivilegeToDeleteObject"));
    let registered = b.register(SODA);
    let told = om::told(&a);
    assert_eq!(
        told[..2],
        [Told::Discover(registered, soda), Told::InScope(registered, set([cups, privilege]))]
    );
}
