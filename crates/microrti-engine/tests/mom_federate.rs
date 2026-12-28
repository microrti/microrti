//! The HLAfederate MOM object and the requests about one joined federate (clause 11, Tables 8, 18, 20),
//! through the services a managing federate uses. Every expected value is spelled out in octets.
//!
//! The federation execution has the Restaurant FOM (update rates High 30 Hz, Medium 5 Hz, Low 0.2 Hz),
//! the directed FOM (`Unit` with the directed interaction `Order`, `Unit.Tank` adding `Order.Fire`,
//! `Depot`; `Order` is reliable, `Order.Fire` best effort, `Chat` reliable) and the DDM FOM (`Track`
//! with dimensions X and Y, `Event` with X, `Notice` without, update rate Slow 0.5 Hz).

use crate::common;
use crate::om;
use common::*;

const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");
const REQUEST: &str = "HLAmanager.HLAfederate.HLArequest.";
const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.";

/// The federation execution `M` and `N` federates `A`, `B`, `C`...
fn federation<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    rti.create_federation(
        "M",
        [
            restaurant_module(),
            file_module("DirectedFOM.xml", DIRECTED_FOM),
            file_module("DdmFOM.xml", om::DDM_FOM),
        ],
    );
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("a few federates"));
        rti.join("M", &letter.to_string())
    })
}

// ---------------------------------------------------------------------------------------------------
// the encodings of the MIM data types (IEEE 1516.2 encoding rules), written out by hand

/// HLAinteger32BE: HLAcount, HLAindex, HLAmsec and every MIM enumeration used here.
fn int(value: i32) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

/// An HLAvariableArray: the number of elements, then the elements. Every element used here is a
/// multiple of four octets long, so there is no padding between them.
fn array(elements: &[Vec<u8>]) -> Vec<u8> {
    let mut octets = int(i32::try_from(elements.len()).unwrap());
    octets.extend(elements.iter().flatten());
    octets
}

/// A handle: an HLAvariableArray of HLAbyte with the octets of the encoded handle.
fn handle(encoded: impl AsRef<[u8]>) -> Vec<u8> {
    let encoded = encoded.as_ref();
    let mut octets = int(i32::try_from(encoded.len()).unwrap());
    octets.extend_from_slice(encoded);
    octets
}

/// HLAunicodeString: the number of UTF-16 code units, then the units, big endian.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut octets = int(i32::try_from(units.len()).unwrap());
    octets.extend(units.into_iter().flat_map(u16::to_be_bytes));
    octets
}

/// A fixed record of a class handle and a count (HLAobjectClassBasedCount, HLAinteractionCount) or a
/// boolean (HLAinteractionSubscription).
fn pair(class: impl AsRef<[u8]>, number: i32) -> Vec<u8> {
    let mut octets = handle(class);
    octets.extend(int(number));
    octets
}

// ---------------------------------------------------------------------------------------------------
// asking and reading

/// The federate publishes a request class and subscribes report classes, by leaf names.
fn manage(manager: &TestFederate, requests: &[&str], reports: &[&str]) {
    for request in requests {
        manager.publish_interaction(&format!("{REQUEST}{request}"));
    }
    for report in reports {
        manager.subscribe_interaction(&format!("{REPORT}{report}"));
    }
}

/// Sends a request about `subject` with more parameters by name.
#[track_caller]
fn ask_with(manager: &TestFederate, request: &str, subject: &TestFederate, more: &[(&str, Vec<u8>)]) {
    let class = manager.interaction_class(&format!("{REQUEST}{request}"));
    let mut values = vec![(manager.parameter(class, "HLAfederate").0, handle(subject.handle.encode()))];
    values.extend(more.iter().map(|(name, value)| (manager.parameter(class, name).0, value.clone())));
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values(values)),
        user_supplied_tag: bytes("the tag of the request"),
    });
}

#[track_caller]
fn ask(manager: &TestFederate, request: &str, subject: &TestFederate) {
    ask_with(manager, request, subject, &[]);
}

/// A report as a test writes it: leaf class name and the parameters by name, HLAfederate left out.
type Expected<'a> = (&'a str, Vec<(&'a str, Vec<u8>)>);

/// Asserts that the federate received exactly these reports about `subject`, in this order, each
/// from the RTI, in receive order, without tag.
#[track_caller]
fn expect_reports(manager: &TestFederate, subject: &TestFederate, expected: &[Expected<'_>]) {
    let received: Vec<proto::ReceiveInteraction> = manager.take();
    let received: Vec<_> = received
        .into_iter()
        .map(|message| {
            assert!(message.user_supplied_tag.is_empty(), "the RTI never supplies a tag (11.4.1 g)");
            assert_eq!(federate_of(&message.producing_federate), FederateHandle(0), "sent by the RTI");
            let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
            (interaction_of(&message.interaction_class), values)
        })
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|(report, values)| {
            let class = manager.interaction_class(&format!("{REPORT}{report}"));
            let mut named = BTreeMap::from([(
                manager.parameter(class, "HLAfederate"),
                Bytes::from(handle(subject.handle.encode())),
            )]);
            named.extend(
                values
                    .iter()
                    .map(|(name, value)| (manager.parameter(class, name), Bytes::from(value.clone()))),
            );
            (class, named)
        })
        .collect();
    assert_eq!(received, expected);
}

fn interaction_set(federate: &TestFederate, names: &[&str]) -> proto::InteractionClassHandleSet {
    convert::encode_handle_set(names.iter().map(|name| federate.interaction_class(name)))
}

/// The encoded handles of interaction classes by name, as a list in ascending handle order.
fn interaction_list(federate: &TestFederate, names: &[&str]) -> Vec<u8> {
    let classes: BTreeSet<_> = names.iter().map(|name| federate.interaction_class(name)).collect();
    array(&classes.into_iter().map(|class| handle(class.encode())).collect::<Vec<_>>())
}

/// The encoded handles of attributes of a class by name, as a list in ascending handle order.
fn attribute_list(federate: &TestFederate, class: &str, names: &[&str]) -> Vec<u8> {
    let class = federate.object_class(class);
    let attributes: BTreeSet<_> = names.iter().map(|name| federate.attribute(class, name)).collect();
    array(&attributes.into_iter().map(|attribute| handle(attribute.encode())).collect::<Vec<_>>())
}

fn class_handle(federate: &TestFederate, class: &str) -> Vec<u8> {
    handle(federate.object_class(class).encode())
}

/// Counts by object class name as HLAobjectClassBasedCounts, in ascending handle order.
fn class_counts(federate: &TestFederate, counts: &[(&str, i32)]) -> Vec<u8> {
    let counts: BTreeMap<_, _> = counts.iter().map(|(name, n)| (federate.object_class(name), *n)).collect();
    array(&counts.into_iter().map(|(class, n)| pair(class.encode(), n)).collect::<Vec<_>>())
}

/// Counts by interaction class name as HLAinteractionCounts, in ascending handle order.
fn interaction_counts(federate: &TestFederate, counts: &[(&str, i32)]) -> Vec<u8> {
    let counts: BTreeMap<_, _> =
        counts.iter().map(|(name, n)| (federate.interaction_class(name), *n)).collect();
    array(&counts.into_iter().map(|(class, n)| pair(class.encode(), n)).collect::<Vec<_>>())
}

// ---------------------------------------------------------------------------------------------------
// HLArequestPublications

const PUBLICATION_REPORTS: [&str; 3] = [
    "HLAreportObjectClassPublication",
    "HLAreportInteractionPublication",
    "HLAreportDirectedInteractionPublication",
];

#[test]
fn publications_of_a_federate_that_publishes_nothing_are_three_null_responses() {
    let rti = TestRti::new();
    let [manager, quiet] = federation(&rti);
    manage(&manager, &["HLArequestPublications"], &PUBLICATION_REPORTS);
    ask(&manager, "HLArequestPublications", &quiet);
    expect_reports(
        &manager,
        &quiet,
        &[
            // HLAobjectClass and HLAattributeList are omitted in a NULL response (Table 20).
            ("HLAreportObjectClassPublication", vec![("HLAnumberOfClasses", int(0))]),
            ("HLAreportInteractionPublication", vec![("HLAinteractionClassList", array(&[]))]),
            (
                "HLAreportDirectedInteractionPublication",
                vec![("HLAnumberOfClasses", int(0)), ("HLAinteractionClassList", array(&[]))],
            ),
        ],
    );
    quiet.expect_no_callbacks();
}

#[test]
fn publications_report_object_classes_interactions_and_directed_interactions() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    manage(&manager, &["HLArequestPublications"], &PUBLICATION_REPORTS);
    worker.publish("Unit.Tank", &["Position", "Ammunition"]);
    worker.publish("Depot", &["Stock"]);
    worker.publish_interaction("Chat");
    worker.publish_interaction("Order");
    worker.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(worker.object_class("Unit.Tank").to_proto()),
        interaction_classes: Some(interaction_set(&worker, &["Order", "Order.Fire"])),
    });

    ask(&manager, "HLArequestPublications", &worker);
    // Publishing a class implicitly publishes its HLAprivilegeToDeleteObject (5.1.2 f). The classes
    // come in ascending handle order: Unit.Tank is defined before Depot.
    let privilege = "HLAprivilegeToDeleteObject";
    expect_reports(
        &manager,
        &worker,
        &[
            (
                "HLAreportObjectClassPublication",
                vec![
                    ("HLAnumberOfClasses", int(2)),
                    ("HLAobjectClass", class_handle(&manager, "Unit.Tank")),
                    (
                        "HLAattributeList",
                        attribute_list(&manager, "Unit.Tank", &[privilege, "Position", "Ammunition"]),
                    ),
                ],
            ),
            (
                "HLAreportObjectClassPublication",
                vec![
                    ("HLAnumberOfClasses", int(2)),
                    ("HLAobjectClass", class_handle(&manager, "Depot")),
                    ("HLAattributeList", attribute_list(&manager, "Depot", &[privilege, "Stock"])),
                ],
            ),
            (
                "HLAreportInteractionPublication",
                vec![("HLAinteractionClassList", interaction_list(&manager, &["Chat", "Order"]))],
            ),
            (
                "HLAreportDirectedInteractionPublication",
                vec![
                    ("HLAnumberOfClasses", int(1)),
                    ("HLAobjectClass", class_handle(&manager, "Unit.Tank")),
                    ("HLAinteractionClassList", interaction_list(&manager, &["Order", "Order.Fire"])),
                ],
            ),
        ],
    );

    // The manager itself publishes the request class and nothing else.
    ask(&manager, "HLArequestPublications", &manager);
    let request = format!("{REQUEST}HLArequestPublications");
    expect_reports(
        &manager,
        &manager,
        &[
            ("HLAreportObjectClassPublication", vec![("HLAnumberOfClasses", int(0))]),
            (
                "HLAreportInteractionPublication",
                vec![("HLAinteractionClassList", interaction_list(&manager, &[&request]))],
            ),
            (
                "HLAreportDirectedInteractionPublication",
                vec![("HLAnumberOfClasses", int(0)), ("HLAinteractionClassList", array(&[]))],
            ),
        ],
    );
}

// ---------------------------------------------------------------------------------------------------
// HLArequestSubscriptions

const SUBSCRIPTION_REPORTS: [&str; 3] = [
    "HLAreportObjectClassSubscription",
    "HLAreportInteractionSubscription",
    "HLAreportDirectedInteractionSubscription",
];

#[test]
fn subscriptions_of_a_federate_that_subscribes_nothing_are_three_null_responses() {
    let rti = TestRti::new();
    let [manager, quiet] = federation(&rti);
    manage(&manager, &["HLArequestSubscriptions"], &SUBSCRIPTION_REPORTS);
    ask(&manager, "HLArequestSubscriptions", &quiet);
    expect_reports(
        &manager,
        &quiet,
        &[
            ("HLAreportObjectClassSubscription", vec![("HLAnumberOfClasses", int(0))]),
            ("HLAreportInteractionSubscription", vec![("HLAinteractionClassList", array(&[]))]),
            (
                "HLAreportDirectedInteractionSubscription",
                vec![("HLAnumberOfClasses", int(0)), ("HLAinteractionClassList", array(&[]))],
            ),
        ],
    );
}

#[test]
fn subscriptions_report_each_class_and_nature_with_regions_and_update_rates() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    manage(&manager, &["HLArequestSubscriptions"], &SUBSCRIPTION_REPORTS);

    // Unit: active, default update rate. Depot: passive at the rate Low.
    worker.subscribe("Unit", &["Position"]);
    om::subscribe_with(&worker, "Depot", &["Stock"], false, Some("Low"));
    // Track: Position with a region, actively, at the rate Slow; Speed and Label without regions,
    // passively, at the rates High (30 Hz) and Medium (5 Hz).
    let track = worker.object_class("Track");
    let region = om::new_region(&worker, &[("X", 10, 20)]);
    let position = worker.attribute(track, "Position");
    om::subscribe_regions(&worker, track, &[position], &[region], true, Some("Slow"));
    om::subscribe_with(&worker, "Track", &["Speed"], false, Some("High"));
    om::subscribe_with(&worker, "Track", &["Label"], false, Some("Medium"));
    // Chat actively, Notice passively, Event with a passive region.
    worker.subscribe_interaction("Chat");
    worker.call_ok(proto::SubscribeInteractionClassPassivelyRequest {
        interaction_class: Some(worker.interaction_class("Notice").to_proto()),
    });
    worker.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(worker.interaction_class("Event").to_proto()),
        active: false,
        regions: Some(convert::encode_handle_set([region])),
    });
    worker.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(worker.object_class("Unit").to_proto()),
        interaction_classes: Some(interaction_set(&worker, &["Order"])),
    });
    worker.callbacks();

    ask(&manager, "HLArequestSubscriptions", &worker);
    let subscription = |class: &str, active: i32, rate: &str, attributes: &[&str]| {
        (
            "HLAreportObjectClassSubscription",
            vec![
                ("HLAnumberOfClasses", int(4)),
                ("HLAobjectClass", class_handle(&manager, class)),
                ("HLAactive", int(active)),
                ("HLAmaxUpdateRate", unicode(rate)),
                ("HLAattributeList", attribute_list(&manager, class, attributes)),
            ],
        )
    };
    let subscribed: BTreeMap<_, _> = [("Chat", 1), ("Notice", 0), ("Event", 0)]
        .into_iter()
        .map(|(name, active)| (manager.interaction_class(name), active))
        .collect();
    let pairs: Vec<_> = subscribed.into_iter().map(|(class, active)| pair(class.encode(), active)).collect();
    // Classes in handle order (Restaurant, then Unit and Depot, then Track), active before passive.
    expect_reports(
        &manager,
        &worker,
        &[
            subscription("Unit", 1, "", &["Position"]),
            subscription("Depot", 0, "Low", &["Stock"]),
            subscription("Track", 1, "Slow", &["Position"]),
            subscription("Track", 0, "High", &["Speed", "Label"]),
            ("HLAreportInteractionSubscription", vec![("HLAinteractionClassList", array(&pairs))]),
            (
                "HLAreportDirectedInteractionSubscription",
                vec![
                    ("HLAnumberOfClasses", int(1)),
                    ("HLAobjectClass", class_handle(&manager, "Unit")),
                    ("HLAinteractionClassList", interaction_list(&manager, &["Order"])),
                ],
            ),
        ],
    );
}

// ---------------------------------------------------------------------------------------------------
// counters and their reports

/// What the counter tests share: the manager `A` and the federates `B` and `C` after
///
/// * B registered two tanks and a depot, updated the first tank twice, the second and the depot once;
/// * C, subscribed to `Unit` and `Depot`, discovered the three and reflected the four updates;
/// * B sent `Chat` (reliable) twice and `Order.Fire` (best effort) once, C received the three;
/// * C sent the directed interaction `Order` (reliable) twice to the first tank, B, its owner,
///   received both;
/// * B deleted the depot, C got the removal.
struct Scene {
    manager: TestFederate,
    b: TestFederate,
    c: TestFederate,
    tank: ObjectInstanceHandle,
}

fn scene(rti: &TestRti) -> Scene {
    let [manager, b, c] = federation(rti);
    let tank_class = b.publish("Unit.Tank", &["Position", "Ammunition"]);
    b.publish("Depot", &["Stock"]);
    c.subscribe("Unit", &["Position"]);
    c.subscribe("Depot", &["Stock"]);
    let (tank, other, depot) = (b.register("Unit.Tank"), b.register("Unit.Tank"), b.register("Depot"));
    let position = b.attribute(tank_class, "Position");
    let stock = b.attribute(b.object_class("Depot"), "Stock");
    b.update(tank, &[(position, "p1")], "");
    b.update(tank, &[(position, "p2")], "");
    b.update(other, &[(position, "p3")], "");
    b.update(depot, &[(stock, "s1")], "");

    let chat = b.publish_interaction("Chat");
    c.subscribe_interaction("Chat");
    b.send(chat, &[], "");
    b.send(chat, &[], "");
    let fire = b.publish_interaction("Order.Fire");
    c.subscribe_interaction("Order.Fire");
    b.send(fire, &[], "");

    b.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: Some(tank_class.to_proto()),
        interaction_classes: Some(interaction_set(&b, &["Order"])),
    });
    c.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(c.object_class("Unit").to_proto()),
        interaction_classes: Some(interaction_set(&c, &["Order"])),
    });
    for _ in 0..2 {
        c.call_ok(proto::SendDirectedInteractionRequest {
            interaction_class: Some(c.interaction_class("Order").to_proto()),
            object_instance: Some(tank.to_proto()),
            parameter_values: Some(parameter_values::<&str>([])),
            user_supplied_tag: Bytes::new(),
        });
    }
    b.delete(depot, "");
    let received = b.callbacks();
    assert_eq!(received.len(), 2, "the two directed interactions: {received:?}");
    let received = c.callbacks();
    assert_eq!(received.len(), 11, "3 discoveries, 4 reflections, 3 interactions, 1 removal: {received:?}");
    Scene { manager, b, c, tank }
}

/// One report per transportation type of the FDD, in handle order: HLAreliable and HLAbestEffort of
/// the MIM, then PriorityBestEffort of the Restaurant FOM, which nothing here uses.
fn per_transportation<'a>(
    manager: &TestFederate,
    report: &'a str,
    parameter: &'a str,
    reliable: Vec<u8>,
    best_effort: Vec<u8>,
) -> [Expected<'a>; 3] {
    let lists =
        [("HLAreliable", reliable), ("HLAbestEffort", best_effort), ("PriorityBestEffort", array(&[]))];
    lists.map(|(name, list)| {
        let transportation = om::transportation(manager, name);
        (report, vec![("HLAtransportation", handle(transportation.encode())), (parameter, list)])
    })
}

#[test]
fn updates_and_reflections_are_counted_by_registered_class_and_transportation_type() {
    let rti = TestRti::new();
    let Scene { manager, b, c, .. } = scene(&rti);
    manage(
        &manager,
        &["HLArequestUpdatesSent", "HLArequestReflectionsReceived"],
        &["HLAreportUpdatesSent", "HLAreportReflectionsReceived"],
    );
    let counted = class_counts(&manager, &[("Unit.Tank", 3), ("Depot", 1)]);

    ask(&manager, "HLArequestUpdatesSent", &b);
    let sent =
        per_transportation(&manager, "HLAreportUpdatesSent", "HLAupdateCounts", counted.clone(), array(&[]));
    expect_reports(&manager, &b, &sent);
    // C reflected them at its known class Unit; the counts are by registered class all the same.
    ask(&manager, "HLArequestReflectionsReceived", &c);
    let reflected =
        per_transportation(&manager, "HLAreportReflectionsReceived", "HLAreflectCounts", counted, array(&[]));
    expect_reports(&manager, &c, &reflected);

    // Nothing in the other direction: an empty list for each transportation type.
    ask(&manager, "HLArequestUpdatesSent", &c);
    let none =
        per_transportation(&manager, "HLAreportUpdatesSent", "HLAupdateCounts", array(&[]), array(&[]));
    expect_reports(&manager, &c, &none);
    ask(&manager, "HLArequestReflectionsReceived", &b);
    let none = per_transportation(
        &manager,
        "HLAreportReflectionsReceived",
        "HLAreflectCounts",
        array(&[]),
        array(&[]),
    );
    expect_reports(&manager, &b, &none);
}

#[test]
fn object_instances_updated_reflected_and_deletable_are_counted_by_registered_class() {
    let rti = TestRti::new();
    let Scene { manager, b, c, .. } = scene(&rti);
    manage(
        &manager,
        &[
            "HLArequestObjectInstancesUpdated",
            "HLArequestObjectInstancesReflected",
            "HLArequestObjectInstancesThatCanBeDeleted",
        ],
        &[
            "HLAreportObjectInstancesUpdated",
            "HLAreportObjectInstancesReflected",
            "HLAreportObjectInstancesThatCanBeDeleted",
        ],
    );
    let report = |name, counts: &[(&str, i32)]| -> Expected<'static> {
        (name, vec![("HLAobjectInstanceCounts", class_counts(&manager, counts))])
    };
    // The depot was updated and reflected before it was deleted: it still counts for both.
    let all = [("Unit.Tank", 2), ("Depot", 1)];
    ask(&manager, "HLArequestObjectInstancesUpdated", &b);
    expect_reports(&manager, &b, &[report("HLAreportObjectInstancesUpdated", &all)]);
    ask(&manager, "HLArequestObjectInstancesReflected", &c);
    expect_reports(&manager, &c, &[report("HLAreportObjectInstancesReflected", &all)]);
    // B holds the privilege to delete of the two tanks that are left.
    ask(&manager, "HLArequestObjectInstancesThatCanBeDeleted", &b);
    expect_reports(&manager, &b, &[report("HLAreportObjectInstancesThatCanBeDeleted", &[("Unit.Tank", 2)])]);

    // NULL responses: empty lists.
    ask(&manager, "HLArequestObjectInstancesUpdated", &c);
    expect_reports(&manager, &c, &[report("HLAreportObjectInstancesUpdated", &[])]);
    ask(&manager, "HLArequestObjectInstancesReflected", &b);
    expect_reports(&manager, &b, &[report("HLAreportObjectInstancesReflected", &[])]);
    ask(&manager, "HLArequestObjectInstancesThatCanBeDeleted", &c);
    expect_reports(&manager, &c, &[report("HLAreportObjectInstancesThatCanBeDeleted", &[])]);
}

/// What reaches a saving federate waits for the end of the save (4.1.1), and the object instance may be
/// deleted meanwhile by a federate that is not instructed to save yet (4.20: `c`, time-constrained, is only
/// in the Time Advancing state). The reflection leaves afterwards: it counts, for the class of its
/// instance, and the instance counts once; the same when a restore brings the waiting callbacks back.
#[test]
fn a_reflection_that_waited_for_a_save_counts_although_its_instance_was_deleted_meanwhile() {
    let rti = TestRti::new();
    let [manager, b, c] = federation(&rti);
    manage(
        &manager,
        &["HLArequestObjectInstancesUpdated", "HLArequestObjectInstancesReflected", "HLArequestUpdatesSent"],
        &["HLAreportObjectInstancesUpdated", "HLAreportObjectInstancesReflected"],
    );
    manage(&manager, &["HLArequestReflectionsReceived"], &["HLAreportReflectionsReceived"]);
    let depot = c.publish("Depot", &["Stock"]);
    b.subscribe("Depot", &["Stock"]);
    let stock = c.attribute(depot, "Stock");
    let (deleted, kept) = (c.register("Depot"), c.register("Depot"));
    c.update(deleted, &[(stock, "1")], "");
    c.update(kept, &[(stock, "1")], "");
    c.call_ok(proto::EnableTimeConstrainedRequest {});
    for federate in [&b, &c] {
        federate.callbacks();
    }

    let check = |reflections: i32| {
        ask(&manager, "HLArequestObjectInstancesUpdated", &c);
        let depots = |n| class_counts(&manager, &[("Depot", n)]);
        let updated = ("HLAreportObjectInstancesUpdated", vec![("HLAobjectInstanceCounts", depots(2))]);
        expect_reports(&manager, &c, &[updated]);
        ask(&manager, "HLArequestObjectInstancesReflected", &b);
        let reflected = ("HLAreportObjectInstancesReflected", vec![("HLAobjectInstanceCounts", depots(2))]);
        expect_reports(&manager, &b, &[reflected]);
        ask(&manager, "HLArequestReflectionsReceived", &b);
        let expected = per_transportation(
            &manager,
            "HLAreportReflectionsReceived",
            "HLAreflectCounts",
            depots(reflections),
            array(&[]),
        );
        expect_reports(&manager, &b, &expected);
    };
    check(2);

    manager.call_ok(proto::RequestFederationSaveRequest { label: "s".to_owned() });
    b.expect::<proto::InitiateFederateSave>();
    c.expect_no_callbacks();
    c.update(deleted, &[(stock, "2")], "");
    c.delete(deleted, "");
    c.update(kept, &[(stock, "2")], "");
    b.expect_no_callbacks();
    c.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(1.0)) });
    let everybody = [&manager, &b, &c];
    for federate in everybody {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    // What waited leaves behind the callback that ends the state.
    let expect_what_waited = |leading: usize| {
        let callbacks = b.callbacks();
        let of = |instance: &Option<proto::ObjectInstanceHandle>| instance_of(instance) == deleted;
        let waited: Vec<_> = callbacks[leading..]
            .iter()
            .map(|callback| match callback {
                Callback::ReflectAttributeValues(message) => ("reflect", of(&message.object_instance)),
                Callback::RemoveObjectInstance(message) => ("remove", of(&message.object_instance)),
                other => panic!("unexpected callback: {other:#?}"),
            })
            .collect();
        assert_eq!(waited, [("reflect", true), ("remove", true), ("reflect", false)]);
        for federate in [&manager, &c] {
            federate.callbacks();
        }
    };
    expect_what_waited(1);
    check(4);

    // The save was taken with the two reflections waiting.
    manager.call_ok(proto::RequestFederationRestoreRequest { label: "s".to_owned() });
    for federate in everybody {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    expect_what_waited(3);
    check(4);
}

#[test]
fn interactions_and_directed_interactions_are_counted_by_class_and_transportation_type() {
    let rti = TestRti::new();
    let Scene { manager, b, c, .. } = scene(&rti);
    // The four request classes and the report class that answers each.
    let requests = [
        "HLArequestInteractionsSent",
        "HLArequestInteractionsReceived",
        "HLArequestDirectedInteractionsSent",
        "HLArequestDirectedInteractionsReceived",
    ];
    let reports = [
        "HLAreportInteractionsSent",
        "HLAreportInteractionsReceived",
        "HLAreportDirectedInteractionsSent",
        "HLAreportDirectedInteractionsReceived",
    ];
    manage(&manager, &requests, &reports);
    let check =
        |kind: usize, subject: &TestFederate, reliable: &[(&str, i32)], best_effort: &[(&str, i32)]| {
            ask(&manager, requests[kind], subject);
            let expected = per_transportation(
                &manager,
                reports[kind],
                "HLAinteractionCounts",
                interaction_counts(&manager, reliable),
                interaction_counts(&manager, best_effort),
            );
            expect_reports(&manager, subject, &expected);
        };
    check(0, &b, &[("Chat", 2)], &[("Order.Fire", 1)]);
    check(1, &c, &[("Chat", 2)], &[("Order.Fire", 1)]);
    check(2, &c, &[("Order", 2)], &[]);
    check(3, &b, &[("Order", 2)], &[]);
    // NULL responses in the other direction.
    check(0, &c, &[], &[]);
    check(1, &b, &[], &[]);
    check(2, &b, &[], &[]);
    check(3, &c, &[], &[]);

    // The manager is counted like anybody else: each request class was sent twice. The request that
    // is being answered is not a completed invocation yet.
    ask(&manager, requests[0], &manager);
    let sent: Vec<_> = requests.iter().map(|request| (format!("{REQUEST}{request}"), 2)).collect();
    let sent: Vec<_> = sent.iter().map(|(name, count)| (name.as_str(), *count)).collect();
    let expected = per_transportation(
        &manager,
        reports[0],
        "HLAinteractionCounts",
        interaction_counts(&manager, &sent),
        array(&[]),
    );
    expect_reports(&manager, &manager, &expected);
}

// ---------------------------------------------------------------------------------------------------
// HLArequestObjectInstanceInformation, HLArequestFOMmoduleData, requests the RTI cannot answer

#[test]
fn object_instance_information_gives_owned_attributes_registered_and_known_class() {
    let rti = TestRti::new();
    let Scene { manager, b, c, tank } = scene(&rti);
    manage(&manager, &["HLArequestObjectInstanceInformation"], &["HLAreportObjectInstanceInformation"]);
    let instance = ("HLAobjectInstance", handle(tank.encode()));
    let information = |owned: &[&str], known: &str| -> Vec<Expected<'static>> {
        vec![(
            "HLAreportObjectInstanceInformation",
            vec![
                instance.clone(),
                ("HLAownedInstanceAttributeList", attribute_list(&manager, "Unit.Tank", owned)),
                ("HLAregisteredClass", class_handle(&manager, "Unit.Tank")),
                ("HLAknownClass", class_handle(&manager, known)),
            ],
        )]
    };
    ask_with(&manager, "HLArequestObjectInstanceInformation", &b, std::slice::from_ref(&instance));
    let owned = ["HLAprivilegeToDeleteObject", "Position", "Ammunition"];
    expect_reports(&manager, &b, &information(&owned, "Unit.Tank"));
    // C discovered the tank as a Unit and owns nothing of it.
    ask_with(&manager, "HLArequestObjectInstanceInformation", &c, std::slice::from_ref(&instance));
    expect_reports(&manager, &c, &information(&[], "Unit"));
    // The manager does not know the object instance: the NULL response has the two parameters left.
    ask_with(&manager, "HLArequestObjectInstanceInformation", &manager, std::slice::from_ref(&instance));
    let null =
        ("HLAreportObjectInstanceInformation", vec![instance, ("HLAownedInstanceAttributeList", array(&[]))]);
    expect_reports(&manager, &manager, &[null]);
}

#[test]
fn fom_module_data_follows_the_designator_list_of_the_federate() {
    let rti = TestRti::new();
    let [manager] = federation(&rti);
    // The manager supplied no FOM module when it joined; a second federate supplies two.
    let first = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"/>"#;
    let second =
        "<?xml version=\"1.0\"?>\n<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"/>\n";
    let contributor = rti.connect();
    let joined = contributor.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "Late".into(),
        federate_type: "test".into(),
        federation_name: "M".into(),
        additional_fom_modules: Some(module_set([
            file_module("First.xml", first),
            file_module("Second.xml", second),
        ])),
    });
    let late: FederateHandle = handle_of(joined.result.as_ref().unwrap().federate_handle.as_ref());
    manage(&manager, &["HLArequestFOMmoduleData"], &["HLAreportFOMmoduleData"]);

    let class = manager.interaction_class(&format!("{REQUEST}HLArequestFOMmoduleData"));
    let report = manager.interaction_class(&format!("{REPORT}HLAreportFOMmoduleData"));
    let query = |subject: FederateHandle, number: i32| -> Vec<BTreeMap<ParameterHandle, Bytes>> {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values([
                (manager.parameter(class, "HLAfederate").0, handle(subject.encode())),
                (manager.parameter(class, "HLAFOMmoduleIndicator").0, int(number)),
            ])),
            user_supplied_tag: Bytes::new(),
        });
        let received: Vec<proto::ReceiveInteraction> = manager.take();
        received
            .iter()
            .map(|message| parameter_values_of(message.parameter_values.as_ref().unwrap()))
            .collect()
    };
    let expected = |number: i32, text: &str| {
        vec![BTreeMap::from([
            (manager.parameter(report, "HLAfederate"), Bytes::from(handle(late.encode()))),
            (manager.parameter(report, "HLAFOMmoduleIndicator"), Bytes::from(int(number))),
            (manager.parameter(report, "HLAFOMmoduleData"), Bytes::from(unicode(text))),
        ])]
    };
    // The order number is the zero-based position in the HLAFOMmoduleDesignatorList of the federate.
    assert_eq!(query(late, 0), expected(0, first));
    assert_eq!(query(late, 1), expected(1, second));
    // No such order number: no report (the problem goes to the MOM exception report).
    assert!(query(late, 2).is_empty());
    assert!(query(late, 3).is_empty());
    assert!(query(late, -1).is_empty());
    assert!(query(manager.handle, 0).is_empty());
}

#[test]
fn a_request_the_rti_cannot_answer_is_reported_as_a_mom_exception() {
    let rti = TestRti::new();
    let [manager, other] = federation(&rti);
    manage(
        &manager,
        &["HLArequestPublications", "HLArequestObjectInstanceInformation", "HLArequestFOMmoduleData"],
        &[
            "HLAreportObjectClassPublication",
            "HLAreportInteractionPublication",
            "HLAreportDirectedInteractionPublication",
            "HLAreportObjectInstanceInformation",
            "HLAreportFOMmoduleData",
            "HLAreportMOMexception",
        ],
    );
    let publications = manager.interaction_class(&format!("{REQUEST}HLArequestPublications"));
    let federate = manager.parameter(publications, "HLAfederate");
    // The only answer is one HLAreportMOMexception about the sender, naming the fully qualified class.
    let refused = |class: InteractionClassHandle,
                   leaf: &str,
                   values: Vec<(u32, Vec<u8>)>,
                   text: &str,
                   parameter_error: i32| {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values(values)),
            user_supplied_tag: Bytes::new(),
        });
        let service = format!("HLAinteractionRoot.{REQUEST}{leaf}");
        expect_reports(
            &manager,
            &manager,
            &[(
                "HLAreportMOMexception",
                vec![
                    ("HLAservice", unicode(&service)),
                    ("HLAexception", unicode(text)),
                    ("HLAparameterError", int(parameter_error)),
                ],
            )],
        );
    };
    let leaf = "HLArequestPublications";
    refused(publications, leaf, vec![], "parameter HLAfederate is missing", 1);
    // Nine octets announced and one supplied: the text ends with what the decoder found.
    let truncated = "parameter HLAfederate is not an encoded HLAopaqueData: cannot decode HLAopaqueData at \
                     offset 0: element count 9 exceeds the 1 remaining octet(s)";
    refused(publications, leaf, vec![(federate.0, vec![0, 0, 0, 9, 1])], truncated, 1);
    refused(
        publications,
        leaf,
        vec![(federate.0, handle([1, 2, 3]))],
        "parameter HLAfederate has 3 octets",
        1,
    );
    // A well-formed handle that designates no joined federate is not a parameter error.
    let never = "FederateNotExecutionMember: federate 77 is not joined";
    refused(publications, leaf, vec![(federate.0, handle(FederateHandle(77).encode()))], never, 0);
    other.resign(proto::ResignAction::NoAction);
    let resigned = "FederateNotExecutionMember: federate 2 is not joined";
    refused(publications, leaf, vec![(federate.0, handle(other.handle.encode()))], resigned, 0);

    let subject = (federate.0, handle(manager.handle.encode()));
    let information = manager.interaction_class(&format!("{REQUEST}HLArequestObjectInstanceInformation"));
    let leaf = "HLArequestObjectInstanceInformation";
    refused(information, leaf, vec![subject.clone()], "parameter HLAobjectInstance is missing", 1);
    let instance = manager.parameter(information, "HLAobjectInstance").0;
    let text = "parameter HLAobjectInstance has 1 octets";
    refused(information, leaf, vec![subject.clone(), (instance, handle([1]))], text, 1);
    let module = manager.interaction_class(&format!("{REQUEST}HLArequestFOMmoduleData"));
    let leaf = "HLArequestFOMmoduleData";
    refused(module, leaf, vec![subject.clone()], "parameter HLAFOMmoduleIndicator is missing", 1);
    let indicator = manager.parameter(module, "HLAFOMmoduleIndicator").0;
    let text = "parameter HLAFOMmoduleIndicator is not an encoded HLAindex: cannot decode HLAindex at offset \
                0: truncated input: 4 octet(s) needed at offset 0, 2 remaining";
    refused(module, leaf, vec![subject.clone(), (indicator, vec![0, 1])], text, 1);
    let text = "there is no FOM module with order number 1";
    refused(module, leaf, vec![subject, (indicator, int(1))], text, 0);
}

// ---------------------------------------------------------------------------------------------------
// the HLAfederate object (Table 8)

const FEDERATE: &str = "HLAmanager.HLAfederate";
const STATIC: [&str; 6] = [
    "HLAfederateHandle",
    "HLAfederateName",
    "HLAfederateType",
    "HLAfederateHost",
    "HLARTIversion",
    "HLAFOMmoduleDesignatorList",
];
const CONDITIONAL: [&str; 15] = [
    "HLAtimeConstrained",
    "HLAtimeRegulating",
    "HLAasynchronousDelivery",
    "HLAfederateState",
    "HLAtimeManagerState",
    "HLAobjectClassRelevanceAdvisory",
    "HLAattributeRelevanceAdvisory",
    "HLAattributeScopeAdvisory",
    "HLAinteractionRelevanceAdvisory",
    "HLAconveyRegionDesignatorSets",
    "HLAautomaticResignAction",
    "HLAserviceReporting",
    "HLAexceptionReporting",
    "HLAsendServiceReportsToFile",
    "HLAreportServiceFile",
];
const PERIODIC: [&str; 21] = [
    "HLAlogicalTime",
    "HLAlookahead",
    "HLAGALT",
    "HLALITS",
    "HLAROlength",
    "HLATSOlength",
    "HLAreflectionsReceived",
    "HLAupdatesSent",
    "HLAinteractionsReceived",
    "HLAinteractionsSent",
    "HLAdirectedInteractionsReceived",
    "HLAdirectedInteractionsSent",
    "HLAobjectInstancesThatCanBeDeleted",
    "HLAobjectInstancesUpdated",
    "HLAobjectInstancesReflected",
    "HLAobjectInstancesDeleted",
    "HLAobjectInstancesRemoved",
    "HLAobjectInstancesRegistered",
    "HLAobjectInstancesDiscovered",
    "HLAtimeGrantedTime",
    "HLAtimeAdvancingTime",
];

/// The HLAfederate object instance of a federate, by the name the RTI gives it.
fn federate_object(asker: &TestFederate, subject: &TestFederate) -> ObjectInstanceHandle {
    let name = format!("HLAmanager-federate-{}", subject.handle);
    instance_of(&asker.call_ok(proto::GetObjectInstanceHandleRequest { object_instance_name: name }).result)
}

/// The reflections a federate got, as (object instance, values by attribute name), in order.
fn reflections(
    observer: &TestFederate,
    names: &[&str],
) -> Vec<(ObjectInstanceHandle, BTreeMap<String, Vec<u8>>)> {
    let class = observer.object_class(FEDERATE);
    let by_handle: BTreeMap<_, _> =
        names.iter().map(|name| (observer.attribute(class, name), *name)).collect();
    let received: Vec<proto::ReflectAttributeValues> = observer.take();
    received
        .into_iter()
        .map(|update| {
            assert!(update.user_supplied_tag.is_empty());
            assert_eq!(federate_of(&update.producing_federate), FederateHandle(0));
            let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
            let named =
                values.into_iter().map(|(handle, value)| (by_handle[&handle].to_owned(), value.to_vec()));
            (instance_of(&update.object_instance), named.collect())
        })
        .collect()
}

fn named(values: &[(&str, Vec<u8>)]) -> BTreeMap<String, Vec<u8>> {
    values.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect()
}

#[test]
fn every_attribute_of_the_federate_object_is_supplied_on_request_with_its_real_value() {
    let rti = TestRti::new();
    let Scene { manager, b, c, .. } = scene(&rti);
    let all: Vec<&str> = STATIC.into_iter().chain(CONDITIONAL).chain(PERIODIC).collect();
    assert_eq!(all.len(), 42);
    let class = manager.subscribe(FEDERATE, &all);
    assert_eq!(manager.take::<proto::DiscoverObjectInstance>().len(), 3);
    let request = |subject: &TestFederate| {
        let object = federate_object(&manager, subject);
        manager.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(object.to_proto()),
            attributes: Some(manager.attribute_set(class, &all)),
            user_supplied_tag: bytes("not echoed"),
        });
        let mut updates = reflections(&manager, &all);
        assert_eq!(updates.len(), 1, "one passel: every MOM attribute is reliable");
        let (instance, values) = updates.remove(0);
        assert_eq!(instance, object);
        values
    };
    // An undefined time value is a zero-length array (11.4.1 d 1); HLAfloat64Time 0 is eight octets.
    let empty = array(&[]);
    let mut time_zero = int(8);
    time_zero.extend(0f64.to_be_bytes());
    let expected_b = named(&[
        ("HLAfederateHandle", handle(b.handle.encode())),
        ("HLAfederateName", unicode("B")),
        ("HLAfederateType", unicode("test")),
        ("HLAfederateHost", unicode("")),
        ("HLARTIversion", unicode(env!("CARGO_PKG_VERSION"))),
        ("HLAFOMmoduleDesignatorList", empty.clone()),
        ("HLAtimeConstrained", int(0)),
        ("HLAtimeRegulating", int(0)),
        ("HLAasynchronousDelivery", int(0)),
        ("HLAfederateState", int(1)),
        ("HLAtimeManagerState", int(0)),
        // The switches table of the Restaurant FOM enables three advisory switches.
        ("HLAobjectClassRelevanceAdvisory", int(1)),
        ("HLAattributeRelevanceAdvisory", int(1)),
        ("HLAattributeScopeAdvisory", int(0)),
        ("HLAinteractionRelevanceAdvisory", int(1)),
        ("HLAconveyRegionDesignatorSets", int(0)),
        // Unspecified by the Restaurant FOM: CancelThenDeleteThenDivest (1516.2 4.13.3), enumerator 4.
        ("HLAautomaticResignAction", int(4)),
        ("HLAserviceReporting", int(0)),
        ("HLAexceptionReporting", int(0)),
        ("HLAsendServiceReportsToFile", int(0)),
        ("HLAreportServiceFile", unicode("")),
        ("HLAlogicalTime", time_zero),
        ("HLAlookahead", empty.clone()),
        ("HLAGALT", empty.clone()),
        ("HLALITS", empty),
        ("HLAROlength", int(0)),
        ("HLATSOlength", int(0)),
        ("HLAreflectionsReceived", int(0)),
        ("HLAupdatesSent", int(4)),
        ("HLAinteractionsReceived", int(0)),
        ("HLAinteractionsSent", int(3)),
        ("HLAdirectedInteractionsReceived", int(2)),
        ("HLAdirectedInteractionsSent", int(0)),
        ("HLAobjectInstancesThatCanBeDeleted", int(2)),
        ("HLAobjectInstancesUpdated", int(3)),
        ("HLAobjectInstancesReflected", int(0)),
        ("HLAobjectInstancesDeleted", int(1)),
        ("HLAobjectInstancesRemoved", int(0)),
        ("HLAobjectInstancesRegistered", int(3)),
        ("HLAobjectInstancesDiscovered", int(0)),
        ("HLAtimeGrantedTime", int(0)),
        ("HLAtimeAdvancingTime", int(0)),
    ]);
    assert_eq!(request(&b), expected_b);

    // The receiving side, at C.
    let values = request(&c);
    for (name, count) in [
        ("HLAreflectionsReceived", 4),
        ("HLAinteractionsReceived", 3),
        ("HLAdirectedInteractionsSent", 2),
        ("HLAobjectInstancesReflected", 3),
        ("HLAobjectInstancesRemoved", 1),
        ("HLAobjectInstancesDiscovered", 3),
        ("HLAupdatesSent", 0),
        ("HLAobjectInstancesThatCanBeDeleted", 0),
    ] {
        assert_eq!(values[name], int(count), "{name} of C");
    }
    assert_eq!(values["HLAfederateName"], unicode("C"));
    // The manager itself: three discoveries of HLAfederate objects and the reflections it just got.
    let values = request(&manager);
    assert_eq!(values["HLAobjectInstancesDiscovered"], int(3));
    assert_eq!(values["HLAreflectionsReceived"], int(2));
    assert_eq!(values["HLAobjectInstancesReflected"], int(2));
}

#[test]
fn time_values_and_module_designators_of_the_federate_object() {
    let rti = TestRti::new();
    rti.create_federation("T", [restaurant_module()]);
    let observer = rti.join("T", "Observer");
    let conn = rti.connect();
    let empty_module = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"/>"#;
    conn.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "Timed".into(),
        federate_type: "probe".into(),
        federation_name: "T".into(),
        additional_fom_modules: Some(module_set([
            file_module("One.xml", empty_module),
            file_module("Two.xml", format!("{empty_module}\n")),
        ])),
    });
    let names =
        ["HLAfederateType", "HLAFOMmoduleDesignatorList", "HLAlogicalTime", "HLAlookahead", "HLAGALT"];
    let class = observer.subscribe(FEDERATE, &names);
    observer.callbacks();
    conn.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(0.5)) });
    conn.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(3.0)) });
    conn.callbacks();
    let object = instance_of(
        &observer
            .call_ok(proto::GetObjectInstanceHandleRequest {
                object_instance_name: "HLAmanager-federate-2".into(),
            })
            .result,
    );
    observer.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
        object_instance: Some(object.to_proto()),
        attributes: Some(observer.attribute_set(class, &names)),
        user_supplied_tag: Bytes::new(),
    });
    let time = |value: f64| {
        let mut octets = int(8);
        octets.extend(value.to_be_bytes());
        octets
    };
    let updates = reflections(&observer, &names);
    assert_eq!(
        updates,
        [(
            object,
            named(&[
                ("HLAfederateType", unicode("probe")),
                // Each element starts at a multiple of four octets: two octets of padding after the first.
                (
                    "HLAFOMmoduleDesignatorList",
                    array(&[[unicode("One.xml"), vec![0, 0]].concat(), unicode("Two.xml")])
                ),
                ("HLAlogicalTime", time(3.0)),
                ("HLAlookahead", time(0.5)),
                // The only regulating federate is the federate itself: its GALT is undefined.
                ("HLAGALT", array(&[])),
            ])
        )]
    );
}

#[test]
fn conditional_attributes_are_updated_when_their_value_changes() {
    let rti = TestRti::new();
    let [observer, worker, pacer] = federation(&rti);
    observer.subscribe(FEDERATE, &CONDITIONAL);
    assert_eq!(observer.take::<proto::DiscoverObjectInstance>().len(), 3);
    let worker_object = federate_object(&observer, &worker);
    let pacer_object = federate_object(&observer, &pacer);
    let expect = |object: ObjectInstanceHandle, name: &str, value: i32| {
        assert_eq!(reflections(&observer, &CONDITIONAL), [(object, named(&[(name, int(value))]))], "{name}");
    };

    worker.call_ok(proto::EnableTimeConstrainedRequest {});
    expect(worker_object, "HLAtimeConstrained", 1);
    // A service that fails changes nothing and updates nothing.
    worker.expect_exception(
        proto::EnableTimeConstrainedRequest {},
        ExceptionKind::TimeConstrainedAlreadyEnabled,
    );
    observer.expect_no_callbacks();
    pacer.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    expect(pacer_object, "HLAtimeRegulating", 1);

    // The worker waits for the pacer: Time Advancing. The grant comes with a service of the pacer.
    worker.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(5.0)) });
    expect(worker_object, "HLAtimeManagerState", 1);
    pacer.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(10.0)) });
    expect(worker_object, "HLAtimeManagerState", 0);

    worker.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    expect(worker_object, "HLAasynchronousDelivery", 1);
    worker.call_ok(proto::DisableAsynchronousDeliveryRequest {});
    expect(worker_object, "HLAasynchronousDelivery", 0);
    worker.call_ok(proto::DisableTimeConstrainedRequest {});
    expect(worker_object, "HLAtimeConstrained", 0);
    pacer.call_ok(proto::DisableTimeRegulationRequest {});
    expect(pacer_object, "HLAtimeRegulating", 0);

    // Every switch of a federate (10.35 to 10.51).
    worker.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value: false });
    expect(worker_object, "HLAobjectClassRelevanceAdvisory", 0);
    worker.call_ok(proto::SetAttributeRelevanceAdvisorySwitchRequest { value: false });
    expect(worker_object, "HLAattributeRelevanceAdvisory", 0);
    worker.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    expect(worker_object, "HLAattributeScopeAdvisory", 1);
    worker.call_ok(proto::SetInteractionRelevanceAdvisorySwitchRequest { value: false });
    expect(worker_object, "HLAinteractionRelevanceAdvisory", 0);
    worker.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });
    expect(worker_object, "HLAconveyRegionDesignatorSets", 1);
    worker.call_ok(proto::SetAutomaticResignDirectiveRequest {
        value: proto::ResignAction::DeleteObjectsThenDivest as i32,
    });
    expect(worker_object, "HLAautomaticResignAction", 3);
    worker.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    expect(worker_object, "HLAserviceReporting", 1);
    worker.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
    expect(worker_object, "HLAexceptionReporting", 1);
    // Both reporting switches are enabled for the first time: the service report log of the federate
    // is opened and HLAreportServiceFile gets its designator (its update condition in the MIM, 11.5.2).
    worker.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    assert_eq!(
        reflections(&observer, &CONDITIONAL),
        [
            (worker_object, named(&[("HLAreportServiceFile", unicode("memory:M/B-2"))])),
            (worker_object, named(&[("HLAsendServiceReportsToFile", int(1))])),
        ]
    );
    // Setting a switch to the value it has updates nothing.
    worker.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    observer.expect_no_callbacks();

    // Join Federation Execution: the state of the new federate follows its discovery.
    let late = rti.join("M", "Late");
    let discovery: proto::DiscoverObjectInstance = {
        let mut callbacks = observer.callbacks();
        assert_eq!(callbacks.len(), 2, "{callbacks:?}");
        let Callback::ReflectAttributeValues(update) = callbacks.remove(1) else { panic!("a reflection") };
        let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
        let state = observer.attribute(observer.object_class(FEDERATE), "HLAfederateState");
        assert_eq!(values, BTreeMap::from([(state, Bytes::from(int(1)))]));
        let Callback::DiscoverObjectInstance(discovery) = callbacks.remove(0) else { panic!("a discovery") };
        assert_eq!(update.object_instance, discovery.object_instance);
        discovery
    };
    assert_eq!(instance_of(&discovery.object_instance), federate_object(&observer, &late));
}

#[test]
fn the_federate_state_follows_a_federation_save() {
    let rti = TestRti::new();
    let [observer, worker] = federation(&rti);
    observer.subscribe(FEDERATE, &["HLAfederateState"]);
    observer.callbacks();
    let objects = [federate_object(&observer, &observer), federate_object(&observer, &worker)];
    worker.call_ok(proto::RequestFederationSaveRequest { label: "state".into() });
    for federate in [&observer, &worker] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
    }
    // The observer is saving: nothing but the save itself reaches it (Table 8, HLAfederateState).
    let during: Vec<_> = observer.callbacks();
    assert!(during.iter().all(|c| matches!(c, Callback::InitiateFederateSave(_))), "{during:?}");
    for federate in [&observer, &worker] {
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    let after = observer.callbacks();
    assert!(matches!(after.first(), Some(Callback::FederationSaved(_))), "{after:?}");
    let state = observer.attribute(observer.object_class(FEDERATE), "HLAfederateState");
    let mut states: BTreeMap<ObjectInstanceHandle, Vec<Vec<u8>>> = BTreeMap::new();
    for callback in &after[1..] {
        let Callback::ReflectAttributeValues(update) = callback else { panic!("a reflection: {callback:?}") };
        let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
        states.entry(instance_of(&update.object_instance)).or_default().push(values[&state].to_vec());
    }
    // Federate Save In Progress (3), then Active Federate (1), for both federates.
    let expected: BTreeMap<_, _> = objects.into_iter().map(|object| (object, vec![int(3), int(1)])).collect();
    assert_eq!(states, expected);
}

// ---------------------------------------------------------------------------------------------------
// regions of the reports (11.4.1 j), save and restore

#[test]
fn a_report_is_sent_with_the_point_region_of_its_federate() {
    let rti = TestRti::new();
    let Scene { manager, b, c, .. } = scene(&rti);
    manager.publish_interaction(&format!("{REQUEST}HLArequestObjectInstancesUpdated"));
    let report = manager.interaction_class(&format!("{REPORT}HLAreportObjectInstancesUpdated"));
    // The manager only listens to the reports about B; C listens to all of them and wants the regions.
    let dimension: DimensionHandle = handle_of(
        manager
            .call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAfederate".into() })
            .result
            .as_ref(),
    );
    let point =
        manager.call_ok(proto::NormalizeFederateHandleRequest { federate: Some(b.handle.to_proto()) }).result;
    let region = om::new_region(&manager, &[("HLAfederate", point, point + 1)]);
    manager.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(report.to_proto()),
        active: true,
        regions: Some(convert::encode_handle_set([region])),
    });
    c.subscribe_interaction(&format!("{REPORT}HLAreportObjectInstancesUpdated"));
    c.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });

    ask(&manager, "HLArequestObjectInstancesUpdated", &b);
    let to_manager: proto::ReceiveInteraction = manager.expect();
    assert!(to_manager.optional_sent_regions.is_none(), "the switch of the manager is disabled");
    let to_c: proto::ReceiveInteraction = c.expect();
    let extent = BTreeMap::from([(dimension, convert::Range::new(point, point + 1).unwrap())]);
    let conveyed = convert::decode_conveyed_region_set(&to_c.optional_sent_regions.unwrap());
    assert_eq!(conveyed, Some(BTreeSet::from([extent])));

    // A report about C is outside the region of the manager.
    ask(&manager, "HLArequestObjectInstancesUpdated", &c);
    manager.expect_no_callbacks();
    let _: proto::ReceiveInteraction = c.expect();
}

#[test]
fn the_counters_are_part_of_a_federation_save() {
    let rti = TestRti::new();
    let Scene { manager, b, c, tank } = scene(&rti);
    manage(
        &manager,
        &["HLArequestUpdatesSent", "HLArequestInteractionsReceived"],
        &["HLAreportUpdatesSent", "HLAreportInteractionsReceived"],
    );
    let check = |tank_updates: i32, chats: i32| {
        ask(&manager, "HLArequestUpdatesSent", &b);
        let counts = class_counts(&manager, &[("Unit.Tank", tank_updates), ("Depot", 1)]);
        let sent =
            per_transportation(&manager, "HLAreportUpdatesSent", "HLAupdateCounts", counts, array(&[]));
        expect_reports(&manager, &b, &sent);
        ask(&manager, "HLArequestInteractionsReceived", &c);
        let received = per_transportation(
            &manager,
            "HLAreportInteractionsReceived",
            "HLAinteractionCounts",
            interaction_counts(&manager, &[("Chat", chats)]),
            interaction_counts(&manager, &[("Order.Fire", 1)]),
        );
        expect_reports(&manager, &c, &received);
    };
    check(3, 2);
    om::save_federation(&[&manager, &b, &c], "counters");

    let position = b.attribute(b.object_class("Unit.Tank"), "Position");
    b.update(tank, &[(position, "later")], "");
    b.send(b.interaction_class("Chat"), &[], "");
    c.callbacks();
    check(4, 3);

    om::restore_federation(&[&manager, &b, &c], "counters");
    check(3, 2);
}

// ---------------------------------------------------------------------------------------------------
// tour 2: one periodic mechanism, one way to send a federate report, counts by sent class

#[test]
fn set_timing_drives_the_periodic_updates_of_the_federate_object() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    let names = ["HLAfederateName", "HLAupdatesSent", "HLAtimeGrantedTime", "HLAtimeAdvancingTime"];
    manager.subscribe(FEDERATE, &names);
    manager.callbacks();
    let object = federate_object(&manager, &worker);
    let timing = manager.publish_interaction("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming");
    let set_period = |seconds: i32| {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(timing.to_proto()),
            parameter_values: Some(parameter_values([
                (manager.parameter(timing, "HLAfederate").0, handle(worker.handle.encode())),
                (manager.parameter(timing, "HLAreportPeriod").0, int(seconds)),
            ])),
            user_supplied_tag: Bytes::new(),
        });
    };
    let clock = om::Clock::start(&rti);
    // Without HLAsetTiming there is no periodic update, however long it takes.
    clock.at(&rti, 60_000);
    manager.expect_no_callbacks();

    set_period(2);
    clock.at(&rti, 61_999);
    manager.expect_no_callbacks();
    let tank = worker.publish("Unit.Tank", &["Position"]);
    let instance = worker.register("Unit.Tank");
    worker.update(instance, &[(worker.attribute(tank, "Position"), "p")], "");
    clock.at(&rti, 62_000);
    // The periodic attributes only: the static name is not updated. The first update of the two
    // durations has the time since the clock started (Table 19); the worker never advanced.
    let update = |updates: i32, granted: i32| {
        let values = [
            ("HLAupdatesSent", int(updates)),
            ("HLAtimeGrantedTime", int(granted)),
            ("HLAtimeAdvancingTime", int(0)),
        ];
        vec![(object, named(&values))]
    };
    assert_eq!(reflections(&manager, &names), update(1, 62_000));
    clock.at(&rti, 63_500);
    manager.expect_no_callbacks();
    clock.at(&rti, 64_250);
    assert_eq!(reflections(&manager, &names), update(1, 2_250));

    // A new period restarts the wait; zero ends the updates.
    set_period(1);
    clock.at(&rti, 65_000);
    manager.expect_no_callbacks();
    clock.at(&rti, 65_250);
    assert_eq!(reflections(&manager, &names), update(1, 1_000));
    set_period(0);
    clock.at(&rti, 500_000);
    manager.expect_no_callbacks();
    worker.expect_no_callbacks();
}

#[test]
fn the_unsolicited_federate_reports_use_the_point_region_too() {
    let rti = TestRti::new();
    let [watcher, first, second] = federation(&rti);
    // The watcher listens to the MOM exception reports about `first` only (11.4.1 j).
    let report = watcher.interaction_class(&format!("{REPORT}HLAreportMOMexception"));
    let point = watcher
        .call_ok(proto::NormalizeFederateHandleRequest { federate: Some(first.handle.to_proto()) })
        .result;
    let region = om::new_region(&watcher, &[("HLAfederate", point, point + 1)]);
    watcher.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(report.to_proto()),
        active: true,
        regions: Some(convert::encode_handle_set([region])),
    });
    watcher.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });
    for sender in [&second, &first] {
        // A request without its HLAfederate parameter: the report is about the sender.
        let request = sender.publish_interaction(&format!("{REQUEST}HLArequestPublications"));
        sender.send(request, &[], "");
    }
    let received: proto::ReceiveInteraction = watcher.expect();
    let values = parameter_values_of(received.parameter_values.as_ref().unwrap());
    assert_eq!(values[&watcher.parameter(report, "HLAfederate")], Bytes::from(handle(first.handle.encode())));
    let dimension: DimensionHandle = handle_of(
        watcher
            .call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAfederate".into() })
            .result
            .as_ref(),
    );
    let extent = BTreeMap::from([(dimension, convert::Range::new(point, point + 1).unwrap())]);
    let conveyed = convert::decode_conveyed_region_set(&received.optional_sent_regions.unwrap());
    assert_eq!(conveyed, Some(BTreeSet::from([extent])));
}

#[test]
fn the_service_report_is_sent_at_the_point_of_its_federate_and_service_group() {
    let rti = TestRti::new();
    let [watcher, worker] = federation(&rti);
    let report = watcher.interaction_class(&format!("{REPORT}HLAreportServiceInvocation"));
    let point = watcher
        .call_ok(proto::NormalizeFederateHandleRequest { federate: Some(worker.handle.to_proto()) })
        .result;
    // Only the time management services (group 4) of the worker (11.4.1 i).
    let region = om::new_region(&watcher, &[("HLAfederate", point, point + 1), ("HLAserviceGroup", 4, 5)]);
    watcher.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(report.to_proto()),
        active: true,
        regions: Some(convert::encode_handle_set([region])),
    });
    worker.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    worker.publish_interaction("Chat");
    watcher.expect_no_callbacks();
    worker.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    let received: proto::ReceiveInteraction = watcher.expect();
    let values = parameter_values_of(received.parameter_values.as_ref().unwrap());
    assert_eq!(
        values[&watcher.parameter(report, "HLAservice")],
        Bytes::from(unicode("EnableAsynchronousDelivery"))
    );
    assert_eq!(
        values[&watcher.parameter(report, "HLAfederate")],
        Bytes::from(handle(worker.handle.encode()))
    );
}

#[test]
fn a_promoted_interaction_is_counted_by_its_sent_class() {
    let rti = TestRti::new();
    let [manager, sender, receiver] = federation(&rti);
    manage(&manager, &["HLArequestInteractionsReceived"], &["HLAreportInteractionsReceived"]);
    let fire = sender.publish_interaction("Order.Fire");
    let order = receiver.subscribe_interaction("Order");
    sender.send(fire, &[], "");
    let received: proto::ReceiveInteraction = receiver.expect();
    assert_eq!(interaction_of(&received.interaction_class), order, "received as the subscribed superclass");
    ask(&manager, "HLArequestInteractionsReceived", &receiver);
    let expected = per_transportation(
        &manager,
        "HLAreportInteractionsReceived",
        "HLAinteractionCounts",
        array(&[]),
        interaction_counts(&manager, &[("Order.Fire", 1)]),
    );
    expect_reports(&manager, &receiver, &expected);
}

// ---------------------------------------------------------------------------------------------------
// the constats of the independent review (M1, M2)

/// The report period survives a federation restore into an execution whose wall clock is not the one
/// of the save (11.2 a): the saved state is restored into a new, younger execution of the same name.
#[test]
fn periodic_updates_resume_after_a_restore_into_a_recreated_federation() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    let names = ["HLAupdatesSent"];
    manager.subscribe(FEDERATE, &names);
    manager.callbacks();
    let clock = om::Clock::start(&rti);
    clock.at(&rti, 3_600_000);
    let timing = manager.publish_interaction("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming");
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(timing.to_proto()),
        parameter_values: Some(parameter_values([
            (manager.parameter(timing, "HLAfederate").0, handle(worker.handle.encode())),
            (manager.parameter(timing, "HLAreportPeriod").0, int(2)),
        ])),
        user_supplied_tag: Bytes::new(),
    });
    // Sanity: the period works before the save.
    clock.at(&rti, 3_602_000);
    assert_eq!(reflections(&manager, &names).len(), 1, "periodic update before the save");
    om::save_federation(&[&manager, &worker], "s");
    manager.resign(proto::ResignAction::NoAction);
    worker.resign(proto::ResignAction::NoAction);
    manager.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "M".into() });

    // A new federation execution of the same name: its wall clock starts at zero.
    let [manager, worker] = federation(&rti);
    clock.at(&rti, 3_612_000); // the new execution is 10 s old at most
    om::restore_federation(&[&manager, &worker], "s");
    manager.callbacks();
    worker.callbacks();
    let mut first = None;
    for step in 1..=3700_u64 {
        clock.at(&rti, 3_612_000 + step * 1_000);
        if !reflections(&manager, &names).is_empty() {
            first = Some(step);
            break;
        }
    }
    // The update was due 2 s after the save: it is due 2 s after the restore.
    assert_eq!(first, Some(2), "seconds from the restore to the first periodic update (period 2 s)");
    clock.at(&rti, 3_615_000);
    manager.expect_no_callbacks();
    clock.at(&rti, 3_616_000);
    assert_eq!(reflections(&manager, &names).len(), 1, "then every period");
}

const FEDERATION_REQUEST: &str = "HLAmanager.HLAfederation.HLArequest.";

/// A manager that publishes a federation-level request class and listens to its report and to the MOM
/// exception reports; the handle of the request class.
fn federation_manager(manager: &TestFederate, request: &str, report: &str) -> InteractionClassHandle {
    manager.subscribe_interaction(&format!("{REPORT}HLAreportMOMexception"));
    manager.subscribe_interaction(&format!("HLAmanager.HLAfederation.HLAreport.{report}"));
    let class = manager.publish_interaction(&format!("{FEDERATION_REQUEST}{request}"));
    manager.callbacks();
    class
}

/// Sends a federation-level request with these parameter values and expects the one answer to be an
/// `HLAreportMOMexception` about the sender that names the class of the request: its text and its
/// `HLAparameterError`.
#[track_caller]
fn federation_request_refused(
    manager: &TestFederate,
    class: InteractionClassHandle,
    request: &str,
    values: Vec<(u32, Vec<u8>)>,
) -> (String, i32) {
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values(values)),
        user_supplied_tag: Bytes::new(),
    });
    let report = manager.interaction_class(&format!("{REPORT}HLAreportMOMexception"));
    let received: Vec<proto::ReceiveInteraction> = manager.take();
    let [message] = received.as_slice() else { panic!("one MOM exception report, got {received:?}") };
    assert_eq!(interaction_of(&message.interaction_class), report);
    assert_eq!(federate_of(&message.producing_federate), FederateHandle(0), "sent by the RTI");
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    assert_eq!(values.len(), 4, "all the parameters of the report (11.4.1 e)");
    let value = |name: &str| values[&manager.parameter(report, name)].to_vec();
    assert_eq!(value("HLAfederate"), handle(manager.handle.encode()), "about the sender");
    assert_eq!(value("HLAservice"), unicode(&format!("HLAinteractionRoot.{FEDERATION_REQUEST}{request}")));
    let text = value("HLAexception");
    let units: Vec<u16> =
        text[4..].chunks(2).map(|unit| u16::from_be_bytes(unit.try_into().unwrap())).collect();
    let error = i32::from_be_bytes(value("HLAparameterError").try_into().unwrap());
    (String::from_utf16(&units).unwrap(), error)
}

const MODULE_DATA: &str = "HLArequestFOMmoduleData";

#[test]
fn a_federation_module_request_without_its_indicator_is_a_parameter_error() {
    let rti = TestRti::new();
    let [manager, _other] = federation(&rti);
    let class = federation_manager(&manager, MODULE_DATA, "HLAreportFOMmoduleData");
    assert_eq!(
        federation_request_refused(&manager, class, MODULE_DATA, vec![]),
        ("parameter HLAFOMmoduleIndicator is missing".to_owned(), 1)
    );
}

#[test]
fn a_federation_module_request_with_an_indicator_that_is_not_an_index_is_a_parameter_error() {
    let rti = TestRti::new();
    let [manager, _other] = federation(&rti);
    let class = federation_manager(&manager, MODULE_DATA, "HLAreportFOMmoduleData");
    let indicator = manager.parameter(class, "HLAFOMmoduleIndicator").0;
    for malformed in [vec![1], vec![], vec![0, 0, 1]] {
        let (text, error) =
            federation_request_refused(&manager, class, MODULE_DATA, vec![(indicator, malformed)]);
        let expected = "parameter HLAFOMmoduleIndicator is not an encoded HLAindex: ";
        assert!(text.starts_with(expected), "{text}");
        assert_eq!(error, 1);
    }
}

#[test]
fn a_federation_module_request_for_a_module_that_does_not_exist_is_a_mom_exception() {
    let rti = TestRti::new();
    let [manager, _other] = federation(&rti);
    let class = federation_manager(&manager, MODULE_DATA, "HLAreportFOMmoduleData");
    let indicator = manager.parameter(class, "HLAFOMmoduleIndicator").0;
    // The federation execution has three FOM modules: 0 to 2 are answered, nothing else is, and a
    // well-formed number is not a parameter error (Table 20).
    for number in [99, 4, 3, -1] {
        assert_eq!(
            federation_request_refused(&manager, class, MODULE_DATA, vec![(indicator, int(number))]),
            (format!("there is no FOM module with order number {number}"), 0)
        );
    }
    for number in 0..3 {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values([(indicator, int(number))])),
            user_supplied_tag: Bytes::new(),
        });
        let report = manager.interaction_class("HLAmanager.HLAfederation.HLAreport.HLAreportFOMmoduleData");
        let answer: proto::ReceiveInteraction = manager.expect();
        assert_eq!(interaction_of(&answer.interaction_class), report);
        let values = parameter_values_of(answer.parameter_values.as_ref().unwrap());
        assert_eq!(values[&manager.parameter(report, "HLAFOMmoduleIndicator")], Bytes::from(int(number)));
    }
}

#[test]
fn a_synchronization_point_status_request_without_its_name_is_a_parameter_error() {
    const STATUS: &str = "HLArequestSynchronizationPointStatus";
    let rti = TestRti::new();
    let [manager, _other] = federation(&rti);
    let class = federation_manager(&manager, STATUS, "HLAreportSynchronizationPointStatus");
    assert_eq!(
        federation_request_refused(&manager, class, STATUS, vec![]),
        ("parameter HLAsyncPointName is missing".to_owned(), 1)
    );
    let name = manager.parameter(class, "HLAsyncPointName").0;
    // Three UTF-16 code units announced, one octet supplied.
    let (text, error) =
        federation_request_refused(&manager, class, STATUS, vec![(name, vec![0, 0, 0, 3, 0])]);
    assert!(text.starts_with("parameter HLAsyncPointName is not an encoded HLAunicodeString: "), "{text}");
    assert_eq!(error, 1);
    // A well-formed name is answered, also when no such synchronization point is registered.
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values([(name, unicode("Nowhere"))])),
        user_supplied_tag: Bytes::new(),
    });
    let report =
        manager.interaction_class("HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPointStatus");
    let answer: proto::ReceiveInteraction = manager.expect();
    assert_eq!(interaction_of(&answer.interaction_class), report);
}

/// HLAtimeGrantedTime and HLAtimeAdvancingTime count from the last update of their own attribute
/// (Table 19), and a value supplied for Request Attribute Value Update is an update like the periodic
/// one (11.2.1).
#[test]
fn the_two_durations_start_again_when_their_value_is_supplied_on_request() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    let names = ["HLAtimeGrantedTime", "HLAtimeAdvancingTime"];
    let class = manager.subscribe(FEDERATE, &names);
    manager.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    worker.call_ok(proto::EnableTimeConstrainedRequest {});
    manager.callbacks();
    worker.callbacks();
    let object = federate_object(&manager, &worker);
    let request = |wanted: &[&str]| {
        manager.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(object.to_proto()),
            attributes: Some(manager.attribute_set(class, wanted)),
            user_supplied_tag: Bytes::new(),
        });
        let mut updates = reflections(&manager, &names);
        assert_eq!(updates.len(), 1);
        updates.remove(0).1
    };
    let clock = om::Clock::start(&rti);
    clock.at(&rti, 5_000);
    // The worker waits for the manager from now on: Time Advancing.
    worker.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(10.0)) });
    clock.at(&rti, 7_000);
    // One attribute is supplied: the other one goes on counting.
    assert_eq!(request(&["HLAtimeAdvancingTime"]), named(&[("HLAtimeAdvancingTime", int(2_000))]));
    clock.at(&rti, 8_000);
    let both = |granted: i32, advancing: i32| {
        named(&[("HLAtimeGrantedTime", int(granted)), ("HLAtimeAdvancingTime", int(advancing))])
    };
    assert_eq!(request(&names), both(5_000, 1_000));
    assert_eq!(request(&names), both(0, 0), "nothing since the update just supplied");
    clock.at(&rti, 9_500);
    assert_eq!(request(&["HLAtimeGrantedTime"]), named(&[("HLAtimeGrantedTime", int(0))]));
    assert_eq!(request(&names), both(0, 1_500));
}

/// The callbacks of Resign Federation Execution change the state of the federates that stay: their
/// conditional attributes are updated with that service, not with the next one or the next tick.
#[test]
fn the_federates_a_resignation_grants_are_updated_with_the_resignation() {
    let rti = TestRti::new();
    let [observer, regulating, ahead, constrained] = federation(&rti);
    let names = ["HLAtimeManagerState"];
    let class = observer.subscribe(FEDERATE, &names);
    let state = observer.attribute(class, "HLAtimeManagerState");
    let object = federate_object(&observer, &constrained);
    // Two regulating federates, one of them far ahead: the other one holds the constrained federate.
    for federate in [&regulating, &ahead] {
        federate.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    }
    ahead.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(20.0)) });
    constrained.call_ok(proto::EnableTimeConstrainedRequest {});
    constrained.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(10.0)) });
    regulating.callbacks();
    ahead.callbacks();
    constrained.callbacks();
    // HLAtimeState: Time Granted is 0, Time Advancing is 1.
    let states = |callbacks: Vec<Callback>| -> Vec<(ObjectInstanceHandle, Vec<u8>)> {
        callbacks
            .into_iter()
            .filter_map(|callback| match callback {
                Callback::ReflectAttributeValues(update) => {
                    let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
                    Some((instance_of(&update.object_instance), values.get(&state)?.to_vec()))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(states(observer.callbacks()), [(object, int(1))], "advancing, held back by the other");

    // Nothing holds the advance once that regulating federate is gone: the grant comes with its
    // resignation, and so does the update. No service and no tick in between.
    regulating.call_ok(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    });
    assert_eq!(states(observer.callbacks()), [(object, int(0))]);
    let _: proto::TimeAdvanceGrant = constrained.expect();
}

/// HLAfederateHost is what the host of the engine said about the connection of the federate: empty for
/// a connection it said nothing about. It belongs to the connection and follows it through a restore.
#[test]
fn the_federate_host_is_the_one_its_connection_was_opened_from() {
    let rti = TestRti::new();
    let [observer, local] = federation(&rti);
    let remote = rti.open_from("falcon.example");
    remote.call_ok(proto::ConnectRequest {});
    let remote = rti.join_connected(remote, "M", "Remote");
    let names = ["HLAfederateHost"];
    let class = observer.subscribe(FEDERATE, &names);
    observer.callbacks();
    let hosts = || -> Vec<(ObjectInstanceHandle, BTreeMap<String, Vec<u8>>)> {
        observer.call_ok(proto::RequestClassAttributeValueUpdateRequest {
            object_class: Some(class.to_proto()),
            attributes: Some(observer.attribute_set(class, &names)),
            user_supplied_tag: Bytes::new(),
        });
        reflections(&observer, &names)
    };
    let host = |federate: &TestFederate, name: &str| {
        (federate_object(&observer, federate), named(&[("HLAfederateHost", unicode(name))]))
    };
    let expected = [host(&observer, ""), host(&local, ""), host(&remote, "falcon.example")];
    assert_eq!(hosts(), expected);
    om::save_federation(&[&observer, &local, &remote], "hosts");
    om::restore_federation(&[&observer, &local, &remote], "hosts");
    assert_eq!(hosts(), expected);
}

// ---------------------------------------------------------------------------------------------------
// T1: regions of the unsolicited reports, defined time values, MOM while a federate saves

/// A watcher that subscribes a report class of HLAmanager.HLAfederate with a region at the point of
/// one federate (11.4.1 j) and has the sent regions conveyed; the class and the extent of the region.
fn watch_at_the_point_of(
    watcher: &TestFederate,
    report: &str,
    subject: &TestFederate,
) -> (InteractionClassHandle, BTreeMap<DimensionHandle, convert::Range>) {
    let class = watcher.interaction_class(&format!("{REPORT}{report}"));
    let point = watcher
        .call_ok(proto::NormalizeFederateHandleRequest { federate: Some(subject.handle.to_proto()) })
        .result;
    let region = om::new_region(watcher, &[("HLAfederate", point, point + 1)]);
    watcher.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        active: true,
        regions: Some(convert::encode_handle_set([region])),
    });
    watcher.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });
    let dimension: DimensionHandle = handle_of(
        watcher
            .call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAfederate".into() })
            .result
            .as_ref(),
    );
    (class, BTreeMap::from([(dimension, convert::Range::new(point, point + 1).unwrap())]))
}

/// The one report the watcher received: it is about `subject` and was sent with the point region.
#[track_caller]
fn expect_report_at_the_point(
    watcher: &TestFederate,
    class: InteractionClassHandle,
    subject: &TestFederate,
    extent: &BTreeMap<DimensionHandle, convert::Range>,
) -> BTreeMap<ParameterHandle, Bytes> {
    let received: Vec<proto::ReceiveInteraction> = watcher.take();
    let [message] = received.as_slice() else { panic!("one report, got {received:?}") };
    assert_eq!(interaction_of(&message.interaction_class), class);
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    assert_eq!(
        values[&watcher.parameter(class, "HLAfederate")],
        Bytes::from(handle(subject.handle.encode()))
    );
    let conveyed = convert::decode_conveyed_region_set(message.optional_sent_regions.as_ref().unwrap());
    assert_eq!(conveyed, Some(BTreeSet::from([extent.clone()])));
    values
}

#[test]
fn the_exception_report_is_sent_at_the_point_of_its_federate() {
    let rti = TestRti::new();
    let [watcher, first, second] = federation(&rti);
    let (class, extent) = watch_at_the_point_of(&watcher, "HLAreportException", &first);
    for federate in [&second, &first] {
        federate.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
        federate.call_err(proto::PublishInteractionClassRequest {
            interaction_class: Some(interaction_class(9999)),
        });
    }
    let values = expect_report_at_the_point(&watcher, class, &first, &extent);
    assert_eq!(
        values[&watcher.parameter(class, "HLAservice")],
        Bytes::from(unicode("PublishInteractionClass"))
    );
}

#[test]
fn the_federate_lost_report_is_sent_at_the_point_of_its_federate() {
    let rti = TestRti::new();
    let [watcher, first, second] = federation(&rti);
    let (class, extent) = watch_at_the_point_of(&watcher, "HLAreportFederateLost", &first);
    second.lose("first fault");
    watcher.expect_no_callbacks();
    first.lose("second fault");
    let values = expect_report_at_the_point(&watcher, class, &first, &extent);
    assert_eq!(values[&watcher.parameter(class, "HLAfederateName")], Bytes::from(unicode("B")));
    assert_eq!(
        values[&watcher.parameter(class, "HLAfaultDescription")],
        Bytes::from(unicode("second fault"))
    );
}

/// HLAGALT and HLALITS when they are defined, HLAROlength and HLATSOlength when messages wait
/// (Table 19): a constrained federate behind a regulating one, with one message in each queue.
#[test]
fn galt_lits_and_the_queue_lengths_of_a_constrained_federate() {
    let rti = TestRti::new();
    let [observer, regulating, constrained] = federation(&rti);
    let names = ["HLAGALT", "HLALITS", "HLAROlength", "HLATSOlength"];
    let class = observer.subscribe(FEDERATE, &names);
    observer.callbacks();
    regulating.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    constrained.call_ok(proto::EnableTimeConstrainedRequest {});
    let order = regulating.publish_interaction("Order");
    let chat = regulating.publish_interaction("Chat");
    constrained.subscribe_interaction("Order");
    constrained.subscribe_interaction("Chat");
    regulating.callbacks();
    constrained.callbacks();
    let values = |subject: &TestFederate| {
        observer.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(federate_object(&observer, subject).to_proto()),
            attributes: Some(observer.attribute_set(class, &names)),
            user_supplied_tag: Bytes::new(),
        });
        let mut updates = reflections(&observer, &names);
        assert_eq!(updates.len(), 1);
        updates.remove(0).1
    };
    let time = |value: f64| {
        let mut octets = int(8);
        octets.extend(value.to_be_bytes());
        octets
    };
    let expected = |galt: Vec<u8>, lits: Vec<u8>, receive_order: i32, timestamp_order: i32| {
        named(&[
            ("HLAGALT", galt),
            ("HLALITS", lits),
            ("HLAROlength", int(receive_order)),
            ("HLATSOlength", int(timestamp_order)),
        ])
    };
    // Nothing queued: GALT is the time of the regulating federate plus its lookahead, and so is LITS.
    assert_eq!(values(&constrained), expected(time(1.0), time(1.0), 0, 0));

    // One timestamp-order message at 1.5 and one receive-order message: a constrained federate that
    // is not advancing gets neither yet (8.1.6). Then the regulating federate advances to 3.
    regulating.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(order.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        user_supplied_tag: Bytes::new(),
        time: Some(time_f64(1.5)),
    });
    regulating.send(chat, &[], "");
    regulating.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(3.0)) });
    constrained.expect_no_callbacks();
    assert_eq!(values(&constrained), expected(time(4.0), time(1.5), 1, 1));
    // The regulating federate itself is not constrained: nothing bounds it and nothing waits for it.
    assert_eq!(values(&regulating), expected(array(&[]), array(&[]), 0, 0));

    // The constrained federate advances: both messages are delivered and the queues are empty.
    constrained.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(2.0)) });
    assert_eq!(constrained.callbacks().len(), 3, "two interactions and the grant");
    assert_eq!(values(&constrained), expected(time(4.0), time(4.0), 0, 0));
}

/// What MOM sends to a federate that is saving waits like every other callback (4.1.1): the updates
/// of the HLAfederate objects and the reports come after Federation Saved, in the order they were made.
#[test]
fn mom_updates_and_reports_for_a_saving_federate_wait_for_the_end_of_the_save() {
    let rti = TestRti::new();
    let [manager, worker] = federation(&rti);
    let names = ["HLAfederateState", "HLAupdatesSent"];
    manager.subscribe(FEDERATE, &names);
    manager.subscribe_interaction(&format!("{REPORT}HLAreportException"));
    let timing = manager.publish_interaction("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming");
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(timing.to_proto()),
        parameter_values: Some(parameter_values([
            (manager.parameter(timing, "HLAfederate").0, handle(worker.handle.encode())),
            (manager.parameter(timing, "HLAreportPeriod").0, int(1)),
        ])),
        user_supplied_tag: Bytes::new(),
    });
    worker.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
    manager.callbacks();
    let clock = om::Clock::start(&rti);

    manager.call_ok(proto::RequestFederationSaveRequest { label: "held".into() });
    let initiated = manager.callbacks();
    assert!(matches!(initiated.as_slice(), [Callback::InitiateFederateSave(_)]), "{initiated:?}");
    // While the manager saves: a periodic update of the worker, an exception report about it, and the
    // states of both federates change. Nothing of it reaches the manager.
    clock.at(&rti, 1_000);
    worker
        .call_err(proto::PublishInteractionClassRequest { interaction_class: Some(interaction_class(9999)) });
    worker.call_ok(proto::FederateSaveBegunRequest {});
    worker.call_ok(proto::FederateSaveCompleteRequest {});
    manager.expect_no_callbacks();
    manager.call_ok(proto::FederateSaveBegunRequest {});
    manager.call_ok(proto::FederateSaveCompleteRequest {});

    // Federation Saved first, then what waited, oldest first.
    let class = manager.object_class(FEDERATE);
    let (state, updates) =
        (manager.attribute(class, "HLAfederateState"), manager.attribute(class, "HLAupdatesSent"));
    let (own, other) = (federate_object(&manager, &manager), federate_object(&manager, &worker));
    let exception = manager.interaction_class(&format!("{REPORT}HLAreportException"));
    let service = manager.parameter(exception, "HLAservice");
    let told: Vec<String> = manager
        .callbacks()
        .into_iter()
        .map(|callback| match callback {
            Callback::FederationSaved(_) => "saved".to_owned(),
            Callback::ReflectAttributeValues(update) => {
                let object = instance_of(&update.object_instance);
                let who = if object == own {
                    "manager"
                } else if object == other {
                    "worker"
                } else {
                    "?"
                };
                let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
                let values: Vec<String> = values
                    .iter()
                    .map(|(attribute, value)| {
                        let name = if *attribute == state {
                            "state"
                        } else if *attribute == updates {
                            "updates"
                        } else {
                            "?"
                        };
                        format!("{name}={}", i32::from_be_bytes(value.as_ref().try_into().unwrap()))
                    })
                    .collect();
                format!("{who} {}", values.join(" "))
            }
            Callback::ReceiveInteraction(report) => {
                assert_eq!(interaction_of(&report.interaction_class), exception);
                let values = parameter_values_of(report.parameter_values.as_ref().unwrap());
                assert_eq!(values[&service], Bytes::from(unicode("PublishInteractionClass")));
                "exception report".to_owned()
            }
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    // HLAfederateState: Federate Save In Progress is 3, Active Federate is 1.
    assert_eq!(
        told,
        [
            "saved",
            "manager state=3",
            "worker state=3",
            "worker updates=0",
            "exception report",
            "manager state=1",
            "worker state=1",
        ]
    );
}
