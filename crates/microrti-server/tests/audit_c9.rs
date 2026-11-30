//! End-to-end for clause 9 (data distribution management) and clause 10 (support services): real
//! federates (`RtiAmbassador`) against a real server over the Federate Protocol. One scenario per
//! family of services; the exceptions and the corner cases are tested against the engine.

mod common;

use std::time::Duration;

use common::{Connect, Federate, TestRti};
use microrti_client::{
    AttributeSetRegionSetPair, Callback, CallbackModel, DimensionHandle, ExceptionKind, FomModule,
    LogicalTime, OrderType, RangeBounds, RegionHandle, ResignAction, RtiAmbassador, ServiceGroup,
};
use microrti_server::TransportKind;

/// Object class `Track` (dimensions X, Y), interaction class `Event` (X); X is [0, 100).
const DDM_FOM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../microrti-engine/tests/data/DdmFOM.xml");

/// Two federates joined to a new federation execution with the DDM test FOM, over two transports.
fn federation(server: &TestRti, name: &str) -> (Federate, Federate) {
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    a.rti.create_federation_execution(name, &FomModule::file(DDM_FOM)).unwrap();
    a.rti.join_federation_execution_with_name("A", "test", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "test", name).unwrap();
    (a, b)
}

fn leave(server: TestRti, name: &str, a: Federate, b: Federate) {
    a.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    a.disconnect();
    b.disconnect();
    server.shutdown();
}

/// A region specification with one range on X: Create Region (9.2), Set Range Bounds (10.28), Commit
/// Region Modifications (9.3).
fn region_on(rti: &RtiAmbassador, x: &DimensionHandle, lower: u32, upper: u32) -> RegionHandle {
    let region = rti.create_region(&[x.clone()].into_iter().collect()).unwrap();
    rti.set_range_bounds(&region, x, RangeBounds { lower, upper }).unwrap();
    rti.commit_region_modifications(&[region.clone()].into_iter().collect()).unwrap();
    region
}

fn tag_is(callback: &Callback, expected: &[u8]) -> bool {
    match callback {
        Callback::ReceiveInteraction { user_supplied_tag, .. }
        | Callback::ReflectAttributeValues { user_supplied_tag, .. } => {
            user_supplied_tag.as_ref() == expected
        }
        _ => false,
    }
}

#[test]
fn regions_route_interactions_and_updates_through_the_server() {
    let server = TestRti::start();
    let name = "AuditDdm";
    let (a, b) = federation(&server, name);
    let x = a.rti.get_dimension_handle("X").unwrap();

    // 9.2, 10.26 to 10.28, 9.3, 9.4: the life of a region.
    let template = a.rti.create_region(&[x.clone()].into_iter().collect()).unwrap();
    assert_eq!(a.rti.get_dimension_handle_set(&template).unwrap(), [x.clone()].into_iter().collect());
    let not_committed = a.rti.get_range_bounds(&template, &x).unwrap_err();
    assert_eq!(not_committed.kind, ExceptionKind::InvalidRegion, "{not_committed}");
    a.rti.set_range_bounds(&template, &x, RangeBounds { lower: 1, upper: 2 }).unwrap();
    a.rti.commit_region_modifications(&[template.clone()].into_iter().collect()).unwrap();
    assert_eq!(a.rti.get_range_bounds(&template, &x).unwrap(), RangeBounds { lower: 1, upper: 2 });
    let foreign = b.rti.delete_region(&template).unwrap_err();
    assert_eq!(foreign.kind, ExceptionKind::RegionNotCreatedByThisFederate, "{foreign}");
    a.rti.delete_region(&template).unwrap();
    assert_eq!(a.rti.delete_region(&template).unwrap_err().kind, ExceptionKind::InvalidRegion);

    // 9.10, 9.12, 9.11: interactions.
    let event = a.rti.get_interaction_class_handle("Event").unwrap();
    let text = a.rti.get_parameter_handle(&event, "Text").unwrap();
    a.rti.publish_interaction_class(&event).unwrap();
    let wanted = region_on(&b.rti, &x, 10, 20);
    let wanted_set = [wanted.clone()].into_iter().collect();
    b.rti.set_convey_region_designator_sets_switch(true).unwrap();
    b.rti.subscribe_interaction_class_with_regions(&event, true, &wanted_set).unwrap();
    let (far, near) = (region_on(&a.rti, &x, 50, 60), region_on(&a.rti, &x, 15, 16));
    let values = [(text.clone(), "hello".into())].into_iter().collect();
    a.rti
        .send_interaction_with_regions(&event, &values, &[far.clone()].into_iter().collect(), b"far")
        .unwrap();
    a.rti
        .send_interaction_with_regions(&event, &values, &[near.clone()].into_iter().collect(), b"near")
        .unwrap();
    let received = b.wait_for("the interaction sent with an overlapping region", |c| tag_is(c, b"near"));
    assert!(!b.saw(|callback| tag_is(callback, b"far")), "the regions do not overlap");
    let Callback::ReceiveInteraction { parameter_values, sent_regions, .. } = received else {
        unreachable!()
    };
    assert_eq!(parameter_values, values);
    // 9.1.7: the sent regions are conveyed by value.
    let conveyed = [(x.clone(), RangeBounds { lower: 15, upper: 16 })].into_iter().collect();
    assert_eq!(sent_regions, Some([conveyed].into_iter().collect()));
    let time = LogicalTime::Float64(1.0);
    let timed = a
        .rti
        .send_interaction_with_regions_and_time(
            &event,
            &values,
            &[near.clone()].into_iter().collect(),
            b"timed",
            time,
        )
        .unwrap();
    assert!(timed.handle.is_none(), "the sender is not time-regulating");
    b.wait_for("the interaction with a timestamp", |callback| {
        matches!(callback, Callback::ReceiveInteractionWithTime { user_supplied_tag, .. } if user_supplied_tag.as_ref() == b"timed")
    });
    b.rti.unsubscribe_interaction_class_with_regions(&event, &wanted_set).unwrap();

    // 9.8, 9.5, 9.6, 9.7, 9.13, 9.9: object instances.
    let track = a.rti.get_object_class_handle("Track").unwrap();
    let position = a.rti.get_attribute_handle(&track, "Position").unwrap();
    let attributes = [position.clone()].into_iter().collect();
    a.rti.publish_object_class_attributes(&track, &attributes).unwrap();
    let subscription =
        [AttributeSetRegionSetPair::new([position.clone()].into_iter().collect(), wanted_set.clone())];
    b.rti.subscribe_object_class_attributes_with_regions(&track, &subscription, true).unwrap();
    let with = |region: &RegionHandle| {
        [AttributeSetRegionSetPair::new(
            [position.clone()].into_iter().collect(),
            [region.clone()].into_iter().collect(),
        )]
    };
    let instance = a.rti.register_object_instance_with_regions(&track, &with(&near)).unwrap();
    b.wait_for("the discovery", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance)
    });
    let update = |tag: &[u8]| {
        let values = [(position.clone(), "p".into())].into_iter().collect();
        a.rti.update_attribute_values(&instance, &values, tag).unwrap();
    };
    update(b"first");
    let reflected = b.wait_for("the reflection", |callback| tag_is(callback, b"first"));
    let Callback::ReflectAttributeValues { sent_regions, .. } = reflected else { unreachable!() };
    // The copy of the region realization: Y, which the region leaves out, has its default range.
    let y = a.rti.get_dimension_handle("Y").unwrap();
    let conveyed =
        [(x.clone(), RangeBounds { lower: 15, upper: 16 }), (y, RangeBounds { lower: 0, upper: 100 })];
    assert_eq!(sent_regions, Some([conveyed.into_iter().collect()].into_iter().collect()));
    // The update region set becomes { far }: no overlap any more.
    a.rti.associate_regions_for_updates(&instance, &with(&far)).unwrap();
    a.rti.unassociate_regions_for_updates(&instance, &with(&near)).unwrap();
    update(b"second");
    // A request with a region that overlaps the update region reaches the owner, another one does not.
    b.rti.request_attribute_value_update_with_regions(&track, &subscription, b"no overlap").unwrap();
    let elsewhere = region_on(&b.rti, &x, 55, 56);
    b.rti.request_attribute_value_update_with_regions(&track, &with(&elsewhere), b"overlap").unwrap();
    let provide = |expected: &'static [u8]| move |callback: &Callback| matches!(callback, Callback::ProvideAttributeValueUpdate { user_supplied_tag, .. } if user_supplied_tag.as_ref() == expected);
    a.wait_for("the request for an update", provide(b"overlap"));
    assert!(!a.saw(provide(b"no overlap")));
    // Back to the default region, which overlaps every region of the class.
    a.rti.unassociate_regions_for_updates(&instance, &with(&far)).unwrap();
    update(b"default");
    b.wait_for("the reflection with the default region", |callback| tag_is(callback, b"default"));
    assert!(!b.saw(|callback| tag_is(callback, b"second")), "the regions did not overlap");
    b.rti.unsubscribe_object_class_attributes_with_regions(&track, &subscription).unwrap();

    // The alternatives of 9.5 with a reserved name and of 9.8 with an update rate designator.
    b.rti
        .subscribe_object_class_attributes_with_regions_and_rate(&track, &with(&elsewhere), true, "Slow")
        .unwrap();
    a.rti.reserve_object_instance_name("named").unwrap();
    a.wait_for("the reservation", |callback| {
        matches!(callback, Callback::ObjectInstanceNameReservationSucceeded { object_instance_name } if object_instance_name == "named")
    });
    let named = a.rti.register_object_instance_with_name_and_regions(&track, &with(&far), "named").unwrap();
    b.wait_for("the discovery of the named object instance", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &named)
    });
    assert_eq!(b.rti.get_object_instance_name(&named).unwrap(), "named");
    assert_eq!(b.rti.get_update_rate_value_for_attribute(&named, &position).unwrap(), 0.5);
    b.rti.unsubscribe_object_class_attributes_with_regions(&track, &with(&elsewhere)).unwrap();
    b.rti.delete_region(&wanted).unwrap();
    let in_use = a.rti.delete_region(&near).err();
    assert!(in_use.is_none(), "the region is not associated any more: {in_use:?}");

    leave(server, name, a, b);
}

#[test]
fn support_services_answer_through_the_server() {
    let server = TestRti::start();
    let name = "AuditSupport";
    let (a, b) = federation(&server, name);
    let rti = &a.rti;

    // 10.2 to 10.10: federates, object classes, object instances, attributes.
    let a_handle = rti.get_federate_handle("A").unwrap();
    let b_handle = rti.get_federate_handle("B").unwrap();
    assert_ne!(a_handle, b_handle);
    assert_eq!(rti.get_federate_name(&b_handle).unwrap(), "B");
    assert_eq!(rti.get_federate_handle("Nobody").unwrap_err().kind, ExceptionKind::NameNotFound);
    let track = rti.get_object_class_handle("HLAobjectRoot.Track").unwrap();
    assert_eq!(rti.get_object_class_handle("Track").unwrap(), track, "the root class is optional (10.1.1)");
    assert_eq!(rti.get_object_class_name(&track).unwrap(), "HLAobjectRoot.Track");
    let position = rti.get_attribute_handle(&track, "Position").unwrap();
    assert_eq!(rti.get_attribute_name(&track, &position).unwrap(), "Position");
    rti.publish_object_class_attributes(&track, &[position.clone()].into_iter().collect()).unwrap();
    let instance = rti.register_object_instance(&track).unwrap();
    let instance_name = rti.get_object_instance_name(&instance).unwrap();
    assert_eq!(rti.get_object_instance_handle(&instance_name).unwrap(), instance);
    assert_eq!(rti.get_known_object_class_handle(&instance).unwrap(), track);
    let unknown = b.rti.get_object_instance_name(&instance).unwrap_err();
    assert_eq!(unknown.kind, ExceptionKind::ObjectInstanceNotKnown, "{unknown}");

    // 10.11, 10.12: update rates.
    assert_eq!(rti.get_update_rate_value("Slow").unwrap(), 0.5);
    assert_eq!(rti.get_update_rate_value_for_attribute(&instance, &position).unwrap(), 0.0);

    // 10.13 to 10.20: interaction classes, parameters, order and transportation types.
    let event = rti.get_interaction_class_handle("Event").unwrap();
    assert_eq!(rti.get_interaction_class_name(&event).unwrap(), "HLAinteractionRoot.Event");
    let text = rti.get_parameter_handle(&event, "Text").unwrap();
    assert_eq!(rti.get_parameter_name(&event, &text).unwrap(), "Text");
    assert_eq!(rti.get_order_type("TimeStamp").unwrap(), OrderType::Timestamp);
    assert_eq!(rti.get_order_name(OrderType::Receive).unwrap(), "Receive");
    assert_eq!(rti.get_order_type("timestamp").unwrap_err().kind, ExceptionKind::InvalidOrderName);
    let reliable = rti.get_transportation_type_handle("HLAreliable").unwrap();
    assert_eq!(rti.get_transportation_type_name(&reliable).unwrap(), "HLAreliable");

    // 10.21 to 10.25: dimensions.
    let (x, y) = (rti.get_dimension_handle("X").unwrap(), rti.get_dimension_handle("Y").unwrap());
    assert_eq!(rti.get_dimension_name(&x).unwrap(), "X");
    assert_eq!(rti.get_dimension_upper_bound(&x).unwrap(), 100);
    let of_track = rti.get_available_dimensions_for_object_class(&track).unwrap();
    assert_eq!(of_track, [x.clone(), y].into_iter().collect());
    let of_event = rti.get_available_dimensions_for_interaction_class(&event).unwrap();
    assert_eq!(of_event, [x.clone()].into_iter().collect());

    // 10.29 to 10.33: normalized values are stable (10.1.3).
    assert_eq!(rti.normalize_service_group(ServiceGroup::SupportServices).unwrap(), 6);
    assert_eq!(
        rti.normalize_federate_handle(&b_handle).unwrap(),
        b.rti.normalize_federate_handle(&b_handle).unwrap()
    );
    assert_eq!(
        rti.normalize_object_class_handle(&track).unwrap(),
        b.rti.normalize_object_class_handle(&track).unwrap()
    );
    let normalized = rti.normalize_interaction_class_handle(&event).unwrap();
    assert_eq!(normalized, b.rti.normalize_interaction_class_handle(&event).unwrap());
    let normalized = rti.normalize_object_instance_handle(&instance).unwrap();
    assert_eq!(normalized, b.rti.normalize_object_instance_handle(&instance).unwrap());

    // 10.34 to 10.51: the switches of a federate are its own.
    type Get = fn(&RtiAmbassador) -> bool;
    type Set = fn(&RtiAmbassador, bool);
    let switches: [(&str, Get, Set); 8] = [
        (
            "object class relevance",
            |rti| rti.get_object_class_relevance_advisory_switch().unwrap(),
            |rti, value| rti.set_object_class_relevance_advisory_switch(value).unwrap(),
        ),
        (
            "attribute relevance",
            |rti| rti.get_attribute_relevance_advisory_switch().unwrap(),
            |rti, value| rti.set_attribute_relevance_advisory_switch(value).unwrap(),
        ),
        (
            "attribute scope",
            |rti| rti.get_attribute_scope_advisory_switch().unwrap(),
            |rti, value| rti.set_attribute_scope_advisory_switch(value).unwrap(),
        ),
        (
            "interaction relevance",
            |rti| rti.get_interaction_relevance_advisory_switch().unwrap(),
            |rti, value| rti.set_interaction_relevance_advisory_switch(value).unwrap(),
        ),
        (
            "convey region designator sets",
            |rti| rti.get_convey_region_designator_sets_switch().unwrap(),
            |rti, value| rti.set_convey_region_designator_sets_switch(value).unwrap(),
        ),
        (
            "service reporting",
            |rti| rti.get_service_reporting_switch().unwrap(),
            |rti, value| rti.set_service_reporting_switch(value).unwrap(),
        ),
        (
            "exception reporting",
            |rti| rti.get_exception_reporting_switch().unwrap(),
            |rti, value| rti.set_exception_reporting_switch(value).unwrap(),
        ),
        (
            "send service reports to file",
            |rti| rti.get_send_service_reports_to_file_switch().unwrap(),
            |rti, value| rti.set_send_service_reports_to_file_switch(value).unwrap(),
        ),
    ];
    for (switch, get, set) in switches {
        let initial = get(rti);
        assert_eq!(get(&b.rti), initial, "{switch}: the initial value comes from the FDD");
        set(rti, !initial);
        assert_eq!(get(rti), !initial, "{switch}");
        assert_eq!(get(&b.rti), initial, "{switch}: the switch of B is not concerned");
        set(rti, initial);
        assert_eq!(get(rti), initial, "{switch}");
    }
    let directive = rti.get_automatic_resign_directive().unwrap();
    rti.set_automatic_resign_directive(ResignAction::DeleteObjects).unwrap();
    assert_eq!(rti.get_automatic_resign_directive().unwrap(), ResignAction::DeleteObjects);
    assert_eq!(b.rti.get_automatic_resign_directive().unwrap(), directive);

    // 10.52 to 10.56: the switches of the federation execution are the same for everybody.
    let of_federation = |rti: &RtiAmbassador| {
        [
            rti.get_auto_provide_switch().unwrap(),
            rti.get_delay_subscription_evaluation_switch().unwrap(),
            rti.get_advisories_use_known_class_switch().unwrap(),
            rti.get_allow_relaxed_ddm_switch().unwrap(),
            rti.get_non_regulated_grant_switch().unwrap(),
        ]
    };
    assert_eq!(of_federation(rti), of_federation(&b.rti));

    leave(server, name, a, b);
}

/// 10.57, 10.59, 10.60 (implemented by the client library, 12.13.3.2): callbacks the RTI sends while
/// they are disabled are held and delivered once they are enabled again.
#[test]
fn callbacks_are_held_while_they_are_disabled() {
    let server = TestRti::start();
    let name = "AuditCallbacks";
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Connect::to(&server.address(TransportKind::Tcp)).model(CallbackModel::Evoked).connect().unwrap();
    a.rti.create_federation_execution(name, &FomModule::file(DDM_FOM)).unwrap();
    a.rti.join_federation_execution_with_name("A", "test", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "test", name).unwrap();
    let event = a.rti.get_interaction_class_handle("Event").unwrap();
    a.rti.publish_interaction_class(&event).unwrap();
    b.rti.subscribe_interaction_class(&event).unwrap();
    let nothing = Default::default();

    b.rti.disable_callbacks().unwrap();
    a.rti.send_interaction(&event, &nothing, b"held").unwrap();
    // A round trip of B after the interaction was sent, then time to deliver it: nothing comes.
    b.rti.get_federate_handle("A").unwrap();
    b.rti.evoke_callback(Duration::from_millis(300)).unwrap();
    assert!(!b.saw(|callback| tag_is(callback, b"held")), "callbacks are disabled");
    b.rti.enable_callbacks().unwrap();
    b.rti.evoke_callback(Duration::from_millis(300)).unwrap();
    b.wait_for("the interaction that was held", |callback| tag_is(callback, b"held"));

    leave(server, name, a, b);
}
