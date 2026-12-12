//! Time management together with data distribution management (clauses 8 and 9) through the public API:
//! messages sent with regions in timestamp order, their validation and retraction, the filter applied
//! when a queued message is delivered (8.1.8), the regions it conveys (9.1.7), and federation save and
//! restore with such messages in the queues.
//!
//! Callbacks are compared as short lines, as in `tests/time.rs`: `receive <tag> @5 TSO>TSO`,
//! `reflect <tag> <values> @5 TSO>TSO`, `remove <tag> @5 TSO>TSO`, `grant @5`... A callback that conveys
//! regions ends with ` in {X 5..6, Y 0..100} {...}`, one group per region, or ` in default` for the
//! default region.

use crate::common;

use std::cell::RefCell;

use common::ExceptionKind::*;
use common::*;

const KIND: TimeKind = TimeKind::Integer64;
const TSO: i32 = proto::OrderType::Timestamp as i32;
const RO: i32 = proto::OrderType::Receive as i32;
const DIMENSIONS: [&str; 4] = ["X", "Y", "Level", "Tag"];

thread_local! {
    /// The dimension handles of the federation execution of the running test, for [`events`].
    static NAMES: RefCell<BTreeMap<DimensionHandle, &'static str>> = const { RefCell::new(BTreeMap::new()) };
}

// ---------------------------------------------------------------------------------------------------
// helpers

/// Federates "A", "B", "C"... joined to a federation execution with `HLAinteger64Time` and the FOM of
/// the DDM tests, every attribute and interaction class preferring timestamp order: object class
/// `Track` (dimensions X and Y; Position, Speed, Label), interaction classes `Event` (X) and
/// `Event.Alarm` (adds Y). X and Y are [0, 100) and whole when unspecified.
fn federation<const N: usize>() -> [TestFederate; N] {
    federation_with_delay(None)
}

fn federation_with_delay<const N: usize>(delay: Option<bool>) -> [TestFederate; N] {
    let mut fom =
        include_str!("data/DdmFOM.xml").replace("<order>Receive</order>", "<order>TimeStamp</order>");
    if let Some(enabled) = delay {
        fom = fom.replace(
            "</objectModel>",
            &format!(
                "<switches><delaySubscriptionEvaluation isEnabled=\"{enabled}\"/></switches></objectModel>"
            ),
        );
    }
    assert!(fom.contains("<order>TimeStamp</order>"));
    let rti = TestRti::new();
    rti.connect().call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
        federation_name: "F".to_owned(),
        fom_modules: Some(module_set([file_module("DdmFOM.xml", fom)])),
        logical_time_implementation_name: KIND.name().to_owned(),
    });
    let federates: [TestFederate; N] = std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("few federates"));
        rti.join("F", &letter.to_string())
    });
    let names = DIMENSIONS.iter().map(|name| (dim(&federates[0], name), *name)).collect();
    NAMES.with(|cell| *cell.borrow_mut() = names);
    federates
}

fn dim(f: &TestFederate, name: &str) -> DimensionHandle {
    handle_of(f.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.to_owned() }).result.as_ref())
}

/// Set Range Bounds (10.28): pending until the commit.
#[track_caller]
fn set_bounds(f: &TestFederate, region: RegionHandle, dimension: &str, lower: u32, upper: u32) {
    f.call_ok(proto::SetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
        range_bounds: Some(range(lower, upper)),
    });
}

/// Get Range Bounds (10.27): the committed bounds.
#[track_caller]
fn bounds(f: &TestFederate, region: RegionHandle, dimension: &str) -> (u32, u32) {
    let request = proto::GetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
    };
    let result = f.call_ok(request).result.expect("range bounds");
    (result.lower, result.upper)
}

fn region_set(regions: &[RegionHandle]) -> Option<proto::RegionHandleSet> {
    Some(convert::encode_handle_set(regions.iter().copied()))
}

/// Commit Region Modifications (9.3).
#[track_caller]
fn commit(f: &TestFederate, regions: &[RegionHandle]) {
    f.call_ok(proto::CommitRegionModificationsRequest { regions: region_set(regions) });
}

/// Set Range Bounds and Commit Region Modifications: the region is used with these bounds from now on.
#[track_caller]
fn move_to(f: &TestFederate, region: RegionHandle, dimension: &str, lower: u32, upper: u32) {
    set_bounds(f, region, dimension, lower, upper);
    commit(f, &[region]);
}

/// A region specification with one range: Create Region, Set Range Bounds, Commit Region Modifications.
#[track_caller]
fn spec(f: &TestFederate, dimension: &str, lower: u32, upper: u32) -> RegionHandle {
    let dimensions = convert::encode_handle_set([dim(f, dimension)]);
    let created = f.call_ok(proto::CreateRegionRequest { dimensions: Some(dimensions) });
    let region = handle_of(created.result.as_ref());
    move_to(f, region, dimension, lower, upper);
    region
}

fn delete_region(region: RegionHandle) -> proto::DeleteRegionRequest {
    proto::DeleteRegionRequest { region: Some(region.to_proto()) }
}

/// Subscribe Interaction Class With Regions (9.10), actively.
#[track_caller]
fn subscribe_interaction(f: &TestFederate, class: InteractionClassHandle, regions: &[RegionHandle]) {
    f.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        active: true,
        regions: region_set(regions),
    });
}

/// Unsubscribe Interaction Class With Regions (9.11).
#[track_caller]
fn unsubscribe_interaction(f: &TestFederate, class: InteractionClassHandle, regions: &[RegionHandle]) {
    f.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        regions: region_set(regions),
    });
}

fn pairs(
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> Option<proto::AttributeSetRegionSetPairList> {
    let pair = (attributes.iter().copied().collect(), regions.iter().copied().collect());
    Some(convert::encode_attribute_region_pairs([pair]))
}

/// Subscribe Object Class Attributes With Regions (9.8), actively.
#[track_caller]
fn subscribe_attributes(
    f: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    f.call_ok(proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(attributes, regions),
        active: true,
    });
}

/// Unsubscribe Object Class Attributes With Regions (9.9).
#[track_caller]
fn unsubscribe_attributes(
    f: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    f.call_ok(proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(attributes, regions),
    });
}

/// Register Object Instance With Regions (9.5).
#[track_caller]
fn register_with(
    f: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> ObjectInstanceHandle {
    let request = proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(attributes, regions),
    };
    instance_of(&f.call_ok(request).result)
}

/// Set Convey Region Designator Sets Switch (10.43).
#[track_caller]
fn convey(f: &TestFederate, value: bool) {
    f.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value });
}

/// Enable Time Regulation (8.2) at the initial time.
#[track_caller]
fn regulate(f: &TestFederate, lookahead: i64) {
    f.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(lookahead)) });
    assert_eq!(events(f), ["regulating @0"]);
}

/// Enable Time Constrained (8.5) at the initial time.
#[track_caller]
fn constrain(f: &TestFederate) {
    f.call_ok(proto::EnableTimeConstrainedRequest {});
    assert_eq!(events(f), ["constrained @0"]);
}

/// Time Advance Request (8.8).
#[track_caller]
fn tar(f: &TestFederate, time: i64) {
    f.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(time)) });
}

/// Time Advance Request of a federate that is granted at once and receives nothing.
#[track_caller]
fn advance(f: &TestFederate, time: i64) {
    tar(f, time);
    assert_eq!(events(f), [format!("grant @{time}")]);
}

fn retraction_of(result: Option<proto::MessageRetractionReturn>) -> Option<MessageRetractionHandle> {
    let result = result.expect("a message retraction return");
    let handle = MessageRetractionHandle::from_proto(result.message_retraction_handle.as_ref());
    assert_eq!(result.retraction_handle_is_valid, handle.is_some());
    handle
}

fn retract(handle: MessageRetractionHandle) -> proto::RetractRequest {
    proto::RetractRequest { retraction: Some(handle.to_proto()) }
}

fn send_request(
    class: InteractionClassHandle,
    regions: &[RegionHandle],
    tag: &str,
    time: i64,
) -> proto::SendInteractionWithRegionsAndTimeRequest {
    proto::SendInteractionWithRegionsAndTimeRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        regions: region_set(regions),
        user_supplied_tag: bytes(tag),
        time: Some(time_i64(time)),
    }
}

/// Send Interaction With Regions (9.12) with timestamp; returns the retraction handle, if any.
#[track_caller]
fn send_at(
    f: &TestFederate,
    class: InteractionClassHandle,
    regions: &[RegionHandle],
    tag: &str,
    time: i64,
) -> Option<MessageRetractionHandle> {
    retraction_of(f.call_ok(send_request(class, regions, tag, time)).result)
}

fn update_request(
    instance: ObjectInstanceHandle,
    values: &[(AttributeHandle, &str)],
    tag: &str,
    time: i64,
) -> proto::UpdateAttributeValuesWithTimeRequest {
    proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
        user_supplied_tag: bytes(tag),
        time: Some(time_i64(time)),
    }
}

/// Update Attribute Values (6.10) with timestamp; returns the retraction handle, if any.
#[track_caller]
fn update_at(
    f: &TestFederate,
    instance: ObjectInstanceHandle,
    values: &[(AttributeHandle, &str)],
    tag: &str,
    time: i64,
) -> Option<MessageRetractionHandle> {
    retraction_of(f.call_ok(update_request(instance, values, tag, time)).result)
}

/// Delete Object Instance (6.16) with timestamp; returns the retraction handle, if any.
#[track_caller]
fn delete_at(
    f: &TestFederate,
    instance: ObjectInstanceHandle,
    tag: &str,
    time: i64,
) -> Option<MessageRetractionHandle> {
    let request = proto::DeleteObjectInstanceWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        user_supplied_tag: bytes(tag),
        time: Some(time_i64(time)),
    };
    retraction_of(f.call_ok(request).result)
}

/// Federate Save Begun (4.21) and Federate Save Complete (4.22), successfully.
#[track_caller]
fn save_own_state(f: &TestFederate) {
    f.call_ok(proto::FederateSaveBegunRequest {});
    f.call_ok(proto::FederateSaveCompleteRequest {});
}

/// A federation restore of two federates up to the moment Federation Restored † is due.
#[track_caller]
fn restore(requester: &TestFederate, other: &TestFederate, label: &str) {
    requester.call_ok(proto::RequestFederationRestoreRequest { label: label.to_owned() });
    assert_eq!(events(requester), ["restore accepted", "restore begun", "initiate restore"]);
    assert_eq!(events(other), ["restore begun", "initiate restore"]);
    requester.call_ok(proto::FederateRestoreCompleteRequest {});
    other.call_ok(proto::FederateRestoreCompleteRequest {});
}

fn order(value: i32) -> &'static str {
    match value {
        TSO => "TSO",
        RO => "RO",
        _ => "?",
    }
}

fn tag(value: &Bytes) -> String {
    String::from_utf8_lossy(value).into_owned()
}

/// The conveyed regions of a callback: nothing when the argument is absent.
fn regions_text(set: &Option<proto::ConveyedRegionSet>) -> String {
    let Some(set) = set else { return String::new() };
    let extents = convert::decode_conveyed_region_set(set).expect("well formed conveyed regions");
    if extents.is_empty() {
        return " in default".to_owned();
    }
    let extent = |extent: &convert::Extent| {
        let ranges: Vec<String> = extent
            .iter()
            .map(|(dimension, range)| {
                let name = NAMES.with(|names| names.borrow().get(dimension).copied().unwrap_or("?"));
                format!("{name} {}..{}", range.lower(), range.upper())
            })
            .collect();
        format!(" {{{}}}", ranges.join(", "))
    };
    format!(" in{}", extents.iter().map(extent).collect::<String>())
}

/// The time arguments of a callback (12.10): a retraction handle exactly when sent in timestamp order.
fn timed(
    time: &Option<proto::LogicalTime>,
    sent: i32,
    received: i32,
    retraction: &Option<proto::MessageRetractionHandle>,
) -> String {
    assert_eq!(retraction.is_some(), sent == TSO, "retraction handle");
    format!("@{} {}>{}", time_of(KIND, time.as_ref()), order(sent), order(received))
}

fn show(callback: &Callback) -> String {
    let at = |time: &Option<proto::LogicalTime>| time_of(KIND, time.as_ref()).to_string();
    let values = |map: &Option<proto::AttributeHandleValueMap>| {
        values_of(map).into_values().collect::<Vec<String>>().join("+")
    };
    match callback {
        Callback::ReflectAttributeValues(m) => format!(
            "reflect {} {}{}",
            tag(&m.user_supplied_tag),
            values(&m.attribute_values),
            regions_text(&m.optional_sent_regions)
        ),
        Callback::ReflectAttributeValuesWithTime(m) => format!(
            "reflect {} {} {}{}",
            tag(&m.user_supplied_tag),
            values(&m.attribute_values),
            timed(&m.time, m.sent_order_type, m.received_order_type, &m.optional_retraction),
            regions_text(&m.optional_sent_regions)
        ),
        Callback::ReceiveInteraction(m) => {
            format!("receive {}{}", tag(&m.user_supplied_tag), regions_text(&m.optional_sent_regions))
        }
        Callback::ReceiveInteractionWithTime(m) => format!(
            "receive {} {}{}",
            tag(&m.user_supplied_tag),
            timed(&m.time, m.sent_order_type, m.received_order_type, &m.optional_retraction),
            regions_text(&m.optional_sent_regions)
        ),
        Callback::RemoveObjectInstance(m) => format!("remove {}", tag(&m.user_supplied_tag)),
        Callback::RemoveObjectInstanceWithTime(m) => format!(
            "remove {} {}",
            tag(&m.user_supplied_tag),
            timed(&m.time, m.sent_order_type, m.received_order_type, &m.optional_retraction)
        ),
        Callback::DiscoverObjectInstance(_) => "discover".to_owned(),
        Callback::TimeRegulationEnabled(m) => format!("regulating @{}", at(&m.time)),
        Callback::TimeConstrainedEnabled(m) => format!("constrained @{}", at(&m.time)),
        Callback::TimeAdvanceGrant(m) => format!("grant @{}", at(&m.time)),
        Callback::FlushQueueGrant(m) => {
            format!("flush @{} optimistic @{}", at(&m.time), at(&m.optimistic_time))
        }
        Callback::RequestRetraction(_) => "retract".to_owned(),
        Callback::InitiateFederateSave(m) => format!("initiate save {}", m.label),
        Callback::InitiateFederateSaveWithTime(m) => format!("initiate save {} @{}", m.label, at(&m.time)),
        Callback::FederationSaved(_) => "saved".to_owned(),
        Callback::RequestFederationRestoreSucceeded(_) => "restore accepted".to_owned(),
        Callback::FederationRestoreBegun(_) => "restore begun".to_owned(),
        Callback::InitiateFederateRestore(_) => "initiate restore".to_owned(),
        Callback::FederationRestored(_) => "restored".to_owned(),
        other => format!("{other:?}"),
    }
}

/// Drains the callbacks of the federate as lines.
#[track_caller]
fn events(f: &TestFederate) -> Vec<String> {
    f.callbacks().iter().map(show).collect()
}

// ---------------------------------------------------------------------------------------------------
// 9.12 with timestamp: timestamp order, validation, retraction

#[test]
fn interactions_sent_with_regions_arrive_in_timestamp_order_at_the_overlapping_subscribers() {
    let [a, b, c, d] = federation();
    let event = a.publish_interaction("Event");
    let low = spec(&b, "X", 0, 10);
    subscribe_interaction(&b, event, &[low]);
    let high = spec(&c, "X", 50, 60);
    subscribe_interaction(&c, event, &[high]);
    let whole = spec(&d, "X", 0, 100);
    subscribe_interaction(&d, event, &[whole]);
    regulate(&a, 1);
    constrain(&b);
    constrain(&c);
    let (near, far, between) = (spec(&a, "X", 5, 6), spec(&a, "X", 55, 56), spec(&a, "X", 30, 31));

    // Sent out of order. Every message sent in timestamp order has a retraction handle, whoever
    // receives it; with an empty region set nothing is sent (9.12).
    assert!(send_at(&a, event, &[near], "near7", 7).is_some());
    assert!(send_at(&a, event, &[far], "far5", 5).is_some());
    assert!(send_at(&a, event, &[near, far], "both3", 3).is_some());
    assert!(send_at(&a, event, &[between], "between4", 4).is_some());
    assert!(send_at(&a, event, &[near], "near2", 2).is_some());
    assert_eq!(send_at(&a, event, &[], "empty6", 6), None);
    // d is not time-constrained: it receives at once, in receive order.
    assert_eq!(
        events(&d),
        [
            "receive near7 @7 TSO>RO",
            "receive far5 @5 TSO>RO",
            "receive both3 @3 TSO>RO",
            "receive between4 @4 TSO>RO",
            "receive near2 @2 TSO>RO"
        ]
    );
    b.expect_no_callbacks();
    c.expect_no_callbacks();

    advance(&a, 10);
    tar(&b, 9);
    tar(&c, 4);
    assert_eq!(
        events(&b),
        ["receive near2 @2 TSO>TSO", "receive both3 @3 TSO>TSO", "receive near7 @7 TSO>TSO", "grant @9"]
    );
    assert_eq!(events(&c), ["receive both3 @3 TSO>TSO", "grant @4"]);
    tar(&c, 9);
    assert_eq!(events(&c), ["receive far5 @5 TSO>TSO", "grant @9"]);
    d.expect_no_callbacks();
}

#[test]
fn an_invalid_timestamp_is_refused_without_effect() {
    // The same federation execution with and without the refused invocations: nothing differs, down to
    // the retraction handle of the next message.
    let scenario = |refused_sends: bool| {
        let [a, b] = federation();
        let event = a.publish_interaction("Event");
        let low = spec(&b, "X", 0, 10);
        subscribe_interaction(&b, event, &[low]);
        regulate(&a, 5);
        constrain(&b);
        let near = spec(&a, "X", 5, 6);
        if refused_sends {
            // Below logical time plus lookahead (8.1.5), also when nothing would be sent.
            a.expect_exception(send_request(event, &[near], "early", 4), InvalidLogicalTime);
            a.expect_exception(send_request(event, &[], "early", 4), InvalidLogicalTime);
            // Not a timestamp: malformed, then missing.
            let mut request = send_request(event, &[near], "malformed", 9);
            request.time = Some(proto::LogicalTime { data: bytes([1, 2, 3]) });
            a.expect_exception(request.clone(), InvalidLogicalTime);
            request.time = None;
            a.expect_exception(request, InvalidLogicalTime);
            // The regions rank above the timestamp (9.12).
            a.expect_exception(send_request(event, &[low], "early", 4), RegionNotCreatedByThisFederate);
            b.expect_no_callbacks();
        }
        let handle = send_at(&a, event, &[near], "ok5", 5).expect("sent in timestamp order");
        advance(&a, 10);
        tar(&b, 9);
        let received = events(&b);

        // In receive order (8.26) the timestamp is not constrained: 11 is below 10 plus the lookahead.
        let receive_order = proto::ChangeInteractionOrderTypeRequest {
            interaction_class: Some(event.to_proto()),
            order_type: RO,
        };
        a.call_ok(receive_order);
        assert_eq!(send_at(&a, event, &[near], "ro11", 11), None);
        tar(&b, 10);
        assert_eq!(events(&b), ["receive ro11 @11 RO>RO", "grant @10"]);
        (handle, received)
    };
    let (handle, received) = scenario(false);
    assert_eq!(received, ["receive ok5 @5 TSO>TSO", "grant @9"]);
    assert_eq!(scenario(true), (handle, received));
}

#[test]
fn retraction_of_interactions_sent_with_regions() {
    let [a, b, c] = federation();
    let event = a.publish_interaction("Event");
    let (low, wide) = (spec(&b, "X", 0, 10), spec(&c, "X", 0, 50));
    subscribe_interaction(&b, event, &[low]);
    subscribe_interaction(&c, event, &[wide]);
    regulate(&a, 2);
    constrain(&b);
    let (near, far) = (spec(&a, "X", 5, 6), spec(&a, "X", 40, 41));

    let first = send_at(&a, event, &[near], "m5", 5).expect("a retraction handle");
    let second = send_at(&a, event, &[far], "m6", 6).expect("a retraction handle");
    assert_ne!(first, second);
    // c is not time-constrained and has both; b waits for m5 and is no receiver of m6.
    assert_eq!(events(&c), ["receive m5 @5 TSO>RO", "receive m6 @6 TSO>RO"]);
    b.expect_no_callbacks();

    // Retract (8.22) before the delivery: b never gets m5; c, which has it, is asked to retract.
    a.call_ok(retract(first));
    assert_eq!(events(&c), ["retract"]);
    a.expect_exception(retract(first), MessageCanNoLongerBeRetracted);
    a.call_ok(retract(second));
    assert_eq!(events(&c), ["retract"]);
    b.expect_no_callbacks();

    let third = send_at(&a, event, &[near], "m7", 7).expect("a retraction handle");
    assert_eq!(events(&c), ["receive m7 @7 TSO>RO"]);
    advance(&a, 8);
    tar(&b, 7);
    assert_eq!(events(&b), ["receive m7 @7 TSO>TSO", "grant @7"]);
    // 7 is not beyond the logical time of a plus its lookahead any more.
    a.expect_exception(retract(third), MessageCanNoLongerBeRetracted);
    b.expect_no_callbacks();
    c.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 8.1.8: the subscriptions and regions of the receiver when a queued message is delivered

#[test]
fn delayed_interactions_use_the_current_candidate_class_and_regions() {
    for enabled in [false, true] {
        let [a, b, c, d, e, f] = federation_with_delay(Some(enabled));
        a.publish_interaction("Event");
        let alarm = a.publish_interaction("Event.Alarm");
        let severity = a.parameter(alarm, "Severity");
        c.subscribe_interaction("Event");
        e.subscribe_interaction("Event");
        let near = spec(&a, "X", 5, 10);
        let low = spec(&b, "X", 0, 10);
        let high = spec(&e, "X", 50, 60);
        let moving = spec(&f, "X", 50, 60);
        subscribe_interaction(&f, alarm, &[moving]);
        regulate(&a, 1);
        for receiver in [&b, &c, &e, &f] {
            constrain(receiver);
        }

        let mut request = send_request(alarm, &[near], "queued", 5);
        request.parameter_values = Some(parameter_values([(severity.0, "severe")]));
        assert!(retraction_of(a.call_ok(request).result).is_some());
        for receiver in [&b, &c, &d, &e, &f] {
            receiver.expect_no_callbacks();
        }
        // d is not constrained: its chance to receive has already passed. e has subscribed to a
        // closer class, but that subscription does not overlap; the RTI must not fall back to Event.
        // f's overlapping bounds are first committed after the send.
        // Without delay, b and f were not eligible at generation and never are (8.1.8); c and e were,
        // and receive what their subscriptions give at the moment of receipt: the candidate received
        // class is found from the sent class then (6.1.7, 5.1.3), Alarm for both.
        subscribe_interaction(&b, alarm, &[low]);
        c.subscribe_interaction("Event.Alarm");
        d.subscribe_interaction("Event.Alarm");
        subscribe_interaction(&e, alarm, &[high]);
        move_to(&f, moving, "X", 0, 10);
        move_to(&a, near, "X", 70, 80);
        a.call_ok(delete_region(near));
        advance(&a, 9);

        for (receiver, disabled, delayed) in [
            (&b, None, Some(alarm)),
            (&c, Some(alarm), Some(alarm)),
            (&e, None, None),
            (&f, None, Some(alarm)),
        ] {
            let expected = if enabled { delayed } else { disabled };
            tar(receiver, 8);
            let callbacks = receiver.callbacks();
            if let Some(expected) = expected {
                let [Callback::ReceiveInteractionWithTime(message), grant] = callbacks.as_slice() else {
                    panic!("delay={enabled}: {:?}", callbacks.iter().map(show).collect::<Vec<_>>());
                };
                assert_eq!(show(&callbacks[0]), "receive queued @5 TSO>TSO");
                assert_eq!(handle_of::<InteractionClassHandle>(message.interaction_class.as_ref()), expected);
                let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
                assert_eq!(values.get(&severity), (expected == alarm).then_some(&bytes("severe")));
                assert_eq!(show(grant), "grant @8");
            } else {
                assert_eq!(callbacks.iter().map(show).collect::<Vec<_>>(), ["grant @8"]);
            }
        }
        d.expect_no_callbacks();
    }
}

#[test]
fn delayed_reflections_use_the_current_known_class_and_attributes() {
    for enabled in [false, true] {
        let [a, b, c, d] = federation_with_delay(Some(enabled));
        let air_track = a.publish("Track.AirTrack", &["Position", "Speed", "Altitude"]);
        let (position, speed, altitude) = (
            a.attribute(air_track, "Position"),
            a.attribute(air_track, "Speed"),
            a.attribute(air_track, "Altitude"),
        );
        let track = b.subscribe("Track", &["Position"]);
        let low_b = spec(&b, "X", 5, 15);
        let low_c = spec(&c, "X", 5, 15);
        let high_d = spec(&d, "X", 60, 70);
        let region = spec(&a, "X", 0, 10);
        let instance = register_with(&a, air_track, &[position, speed, altitude], &[region]);
        assert_eq!(events(&b), ["discover"]);
        regulate(&a, 1);
        for receiver in [&b, &c, &d] {
            constrain(receiver);
        }
        assert!(
            update_at(&a, instance, &[(position, "p"), (speed, "s"), (altitude, "a")], "queued", 5).is_some()
        );

        // b already knows the instance as Track; a subclass subscription does not change that.
        b.subscribe("Track.AirTrack", &["Altitude"]);
        subscribe_attributes(&b, track, &[speed], &[low_b]);
        subscribe_attributes(&c, air_track, &[speed, altitude], &[low_c]);
        subscribe_attributes(&d, air_track, &[speed, altitude], &[high_d]);
        b.expect_no_callbacks();
        assert_eq!(events(&c), ["discover"]);
        d.expect_no_callbacks();
        move_to(&a, region, "X", 60, 70);
        assert_eq!(events(&d), ["discover"]);
        advance(&a, 9);
        for receiver in [&b, &c, &d] {
            tar(receiver, 8);
        }
        assert_eq!(
            events(&b),
            [
                if enabled { "reflect queued p+s @5 TSO>TSO" } else { "reflect queued p @5 TSO>TSO" },
                "grant @8"
            ]
        );
        if enabled {
            assert_eq!(events(&c), ["reflect queued s+a @5 TSO>TSO", "grant @8"]);
        } else {
            assert_eq!(events(&c), ["grant @8"]);
        }
        assert_eq!(events(&d), ["grant @8"]);
    }
}

#[test]
fn delayed_receive_order_data_expires_at_its_first_delivery_opportunity() {
    for enabled in [false, true] {
        let [a, b, c] = federation_with_delay(Some(enabled));
        let event = a.publish_interaction("Event");
        constrain(&b);
        c.subscribe_interaction("Event");
        a.send(event, &[], "queued");
        b.expect_no_callbacks();
        assert_eq!(events(&c), ["receive queued"]);
        c.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(event.to_proto()) });
        b.subscribe_interaction("Event");
        c.subscribe_interaction("Event");
        b.call_ok(proto::EnableAsynchronousDeliveryRequest {});
        if enabled {
            assert_eq!(events(&b), ["receive queued"]);
        } else {
            b.expect_no_callbacks();
        }
        c.expect_no_callbacks();
        a.expect_no_callbacks();
    }
}

#[test]
fn delayed_candidates_that_are_filtered_out_do_not_end_next_message_requests() {
    let [a, b, c] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let near = spec(&a, "X", 5, 10);
    let far = spec(&a, "X", 50, 60);
    let window = spec(&b, "X", 0, 10);
    regulate(&a, 1);
    constrain(&b);
    constrain(&c);
    assert!(send_at(&a, event, &[near], "match", 6).is_some());
    assert!(send_at(&a, event, &[far], "miss", 5).is_some());
    subscribe_interaction(&b, event, &[window]);
    for receiver in [&b, &c] {
        receiver.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(8)) });
        receiver.expect_no_callbacks();
    }
    advance(&a, 9);
    assert_eq!(events(&b), ["receive match @6 TSO>TSO", "grant @6"]);
    assert_eq!(events(&c), ["grant @8"]);
}

#[test]
fn next_message_requests_filter_only_timestamps_eligible_for_delivery() {
    for enabled in [false, true] {
        for available in [false, true] {
            let [a, b, c] = federation_with_delay(Some(enabled));
            let event = a.publish_interaction("Event");
            let (near, far) = (spec(&a, "X", 5, 10), spec(&a, "X", 50, 60));
            let (window, all_miss) = (spec(&b, "X", 0, 100), spec(&c, "X", 0, 100));
            subscribe_interaction(&b, event, &[window]);
            subscribe_interaction(&c, event, &[all_miss]);
            regulate(&a, 1);
            constrain(&b);
            constrain(&c);
            for (tag, region, time) in [("first", near, 6), ("miss", far, 5), ("second", near, 6)] {
                assert!(send_at(&a, event, &[region], tag, time).is_some());
            }
            move_to(&b, window, "X", 80, 90);
            move_to(&c, all_miss, "X", 80, 90);
            for receiver in [&b, &c] {
                let time = Some(time_i64(8));
                if available {
                    receiver.call_ok(proto::NextMessageRequestAvailableRequest { time });
                } else {
                    receiver.call_ok(proto::NextMessageRequestRequest { time });
                }
                receiver.expect_no_callbacks();
            }
            // @5 is eligible and misses; @6 cannot yet be evaluated, even though it also misses now.
            advance(&a, if available { 4 } else { 5 });
            b.expect_no_callbacks();
            c.expect_no_callbacks();
            move_to(&b, window, "X", 0, 100);
            advance(&a, 9);
            assert_eq!(events(&b), ["receive first @6 TSO>TSO", "receive second @6 TSO>TSO", "grant @6"]);
            assert_eq!(events(&c), ["grant @8"]);
        }
    }
}

#[test]
fn flush_grant_uses_only_delivered_timestamps_and_retract_removes_queued_copies() {
    for enabled in [false, true] {
        let [a, b, c, d] = federation_with_delay(Some(enabled));
        let event = a.publish_interaction("Event");
        let (near, far) = (spec(&a, "X", 5, 10), spec(&a, "X", 50, 60));
        let (window, all_miss) = (spec(&b, "X", 0, 100), spec(&c, "X", 0, 100));
        subscribe_interaction(&b, event, &[window]);
        subscribe_interaction(&c, event, &[all_miss]);
        d.subscribe_interaction("Event");
        regulate(&a, 1);
        for receiver in [&b, &c, &d] {
            constrain(receiver);
        }
        let first = send_at(&a, event, &[near], "first", 6).unwrap();
        let miss = send_at(&a, event, &[far], "miss", 5).unwrap();
        let second = send_at(&a, event, &[near], "second", 6).unwrap();
        move_to(&b, window, "X", 0, 10);
        move_to(&c, all_miss, "X", 80, 90);
        for receiver in [&b, &c] {
            receiver.call_ok(proto::FlushQueueRequestRequest { time: Some(time_i64(8)) });
        }
        assert_eq!(
            events(&b),
            ["receive first @6 TSO>TSO", "receive second @6 TSO>TSO", "flush @1 optimistic @6"]
        );
        assert_eq!(events(&c), ["flush @1 optimistic @8"]);

        a.call_ok(retract(miss));
        // Precision policy: 8.23 permits spurious notices, but we do not notify either filtered receiver.
        b.expect_no_callbacks();
        c.expect_no_callbacks();
        d.expect_no_callbacks();
        a.call_ok(retract(first));
        assert_eq!(events(&b), ["retract"]);
        c.expect_no_callbacks();
        d.expect_no_callbacks();
        a.call_ok(retract(second));
        assert_eq!(events(&b), ["retract"]);
        c.expect_no_callbacks();
        d.expect_no_callbacks();
        // 8.23 requires that no copy arrive after Retract, even if the receiver now matches.
        move_to(&b, window, "X", 0, 100);
        move_to(&c, all_miss, "X", 0, 100);
        advance(&a, 9);
        for receiver in [&b, &c, &d] {
            tar(receiver, 8);
            assert_eq!(events(receiver), ["grant @8"]);
        }
    }
}

#[test]
fn a_rejected_next_message_raises_the_regulators_promise_while_its_request_waits() {
    let [a, b, c] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let (near, far) = (spec(&a, "X", 5, 10), spec(&a, "X", 50, 60));
    let window = spec(&b, "X", 0, 10);
    subscribe_interaction(&b, event, &[window]);
    regulate(&a, 1);
    regulate(&b, 0);
    constrain(&b);
    constrain(&c);
    assert!(send_at(&a, event, &[far], "miss", 5).is_some());
    assert!(send_at(&a, event, &[near], "hit", 8).is_some());
    b.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(9)) });
    tar(&c, 6);
    c.expect_no_callbacks();

    // A can now send from 7. B rejects @5, cannot yet receive @8, but can no longer grant
    // at @5 and therefore no longer holds C's @6 grant back.
    advance(&a, 6);
    b.expect_no_callbacks();
    assert_eq!(events(&c), ["grant @6"]);
    advance(&a, 9);
    assert_eq!(events(&b), ["receive hit @8 TSO>TSO", "grant @8"]);
}

#[test]
fn a_filtered_delivery_does_not_raise_the_receivers_floor() {
    let [a, b, c] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let far = spec(&a, "X", 50, 60);
    regulate(&a, 1);
    constrain(&b);
    assert!(send_at(&a, event, &[far], "miss", 5).is_some());
    advance(&a, 9);
    tar(&b, 20);
    b.expect_no_callbacks();

    // B is still at 0 and has received nothing. A new regulator need not start at @5 to
    // protect a timestamp-order guarantee B never made (8.2).
    regulate(&c, 0);
}

#[test]
fn a_filtered_flush_candidate_at_the_save_barrier_does_not_grant_the_flush_early() {
    let [a, b] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let (near, far) = (spec(&a, "X", 5, 10), spec(&a, "X", 50, 60));
    let window = spec(&b, "X", 0, 10);
    subscribe_interaction(&b, event, &[window]);
    regulate(&a, 1);
    constrain(&b);
    assert!(send_at(&a, event, &[far], "miss", 5).is_some());
    assert!(send_at(&a, event, &[near], "hit", 6).is_some());
    a.call_ok(proto::RequestFederationSaveWithTimeRequest { label: "S".into(), time: Some(time_i64(5)) });
    advance(&a, 9);
    b.call_ok(proto::FlushQueueRequestRequest { time: Some(time_i64(8)) });
    assert_eq!(events(&a), ["initiate save S @5"]);
    assert_eq!(events(&b), ["initiate save S @5"]);
    save_own_state(&a);
    save_own_state(&b);
    assert_eq!(events(&a), ["saved"]);
    assert_eq!(events(&b), ["saved", "receive hit @6 TSO>TSO", "flush @6 optimistic @6"]);
}

#[test]
fn filtered_delayed_candidates_do_not_receive_retraction_requests() {
    let [a, b, c] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let region = spec(&a, "X", 5, 10);
    c.subscribe_interaction("Event");
    regulate(&a, 1);
    let handle = send_at(&a, event, &[region], "m", 5).unwrap();
    b.expect_no_callbacks();
    assert_eq!(events(&c), ["receive m @5 TSO>RO"]);
    a.call_ok(retract(handle));
    b.expect_no_callbacks();
    assert_eq!(events(&c), ["retract"]);
}

#[test]
fn a_subscriber_that_moved_away_or_unsubscribed_does_not_receive_what_was_queued() {
    let [a, b, c] = federation();
    let event = a.publish_interaction("Event");
    let (low, wide) = (spec(&b, "X", 0, 10), spec(&c, "X", 0, 50));
    subscribe_interaction(&b, event, &[low]);
    subscribe_interaction(&c, event, &[wide]);
    regulate(&a, 1);
    constrain(&b);
    constrain(&c);
    let near = spec(&a, "X", 5, 6);
    for (tag, time) in [("m3", 3), ("m6", 6), ("m12", 12)] {
        assert!(send_at(&a, event, &[near], tag, time).is_some());
    }
    advance(&a, 20);

    // Range bounds that are only pending change nothing (9.3).
    set_bounds(&b, low, "X", 50, 60);
    tar(&b, 4);
    tar(&c, 4);
    assert_eq!(events(&b), ["receive m3 @3 TSO>TSO", "grant @4"]);
    assert_eq!(events(&c), ["receive m3 @3 TSO>TSO", "grant @4"]);

    // b commits them: its region no longer overlaps the one m6 was sent with. c stops using its region.
    commit(&b, &[low]);
    unsubscribe_interaction(&c, event, &[wide]);
    tar(&b, 8);
    tar(&c, 8);
    assert_eq!(events(&b), ["grant @8"]);
    assert_eq!(events(&c), ["grant @8"]);

    // What the receiver subscribes when the message is delivered decides: b is back in the region, c
    // subscribes without regions, which covers every region (9.1.5).
    move_to(&b, low, "X", 0, 6);
    c.subscribe_interaction("Event");
    tar(&b, 15);
    tar(&c, 15);
    assert_eq!(events(&b), ["receive m12 @12 TSO>TSO", "grant @15"]);
    assert_eq!(events(&c), ["receive m12 @12 TSO>TSO", "grant @15"]);
}

#[test]
fn the_regions_of_the_sender_count_as_they_were_when_it_sent() {
    let [a, b] = federation();
    let event = a.publish_interaction("Event");
    let low = spec(&b, "X", 0, 10);
    subscribe_interaction(&b, event, &[low]);
    convey(&b, true);
    regulate(&a, 1);
    constrain(&b);

    let region = spec(&a, "X", 5, 6);
    assert!(send_at(&a, event, &[region], "in3", 3).is_some());
    // Moved out of the subscription of b: what is sent now is not for b, wherever the region goes later.
    move_to(&a, region, "X", 70, 80);
    assert!(send_at(&a, event, &[region], "out4", 4).is_some());
    move_to(&a, region, "X", 8, 9);
    assert!(send_at(&a, event, &[region], "in5", 5).is_some());
    // Nothing keeps the region of a sent interaction in use (9.12): it can be moved again and deleted.
    move_to(&a, region, "X", 90, 95);
    a.call_ok(delete_region(region));

    advance(&a, 10);
    tar(&b, 9);
    assert_eq!(
        events(&b),
        ["receive in3 @3 TSO>TSO in {X 5..6}", "receive in5 @5 TSO>TSO in {X 8..9}", "grant @9"]
    );
}

#[test]
fn a_queued_reflection_is_narrowed_to_the_subscription_regions_of_the_delivery() {
    let [a, b] = federation();
    let track = a.publish("Track", &["Position", "Speed"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let (for_position, for_speed) = (spec(&b, "X", 5, 15), spec(&b, "X", 5, 15));
    subscribe_attributes(&b, track, &[position], &[for_position]);
    subscribe_attributes(&b, track, &[speed], &[for_speed]);
    let region = spec(&a, "X", 0, 10);
    let instance = register_with(&a, track, &[position, speed], &[region]);
    assert_eq!(events(&b), ["discover"]);
    regulate(&a, 1);
    constrain(&b);
    for (tag, time) in [("u3", 3), ("u6", 6), ("u9", 9)] {
        assert!(update_at(&a, instance, &[(position, "p"), (speed, "s")], tag, time).is_some());
    }
    advance(&a, 20);

    tar(&b, 4);
    assert_eq!(events(&b), ["reflect u3 p+s @3 TSO>TSO", "grant @4"]);
    // The region of the Speed subscription moves away: Position alone is left of u6.
    move_to(&b, for_speed, "X", 60, 70);
    tar(&b, 7);
    assert_eq!(events(&b), ["reflect u6 p @6 TSO>TSO", "grant @7"]);
    // Position is not subscribed any more: nothing is left of u9.
    unsubscribe_attributes(&b, track, &[position], &[for_position]);
    tar(&b, 10);
    assert_eq!(events(&b), ["grant @10"]);
}

#[test]
fn best_effort_rate_reduction_uses_delivery_order_and_the_sent_regions() {
    let [a, b] = federation();
    let track = a.publish("Track", &["Position"]);
    let position = a.attribute(track, "Position");
    let best_effort = a.call_ok(proto::GetTransportationTypeHandleRequest {
        transportation_type_name: "HLAbestEffort".into(),
    });
    a.call_ok(proto::ChangeDefaultAttributeTransportationTypeRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(convert::encode_handle_set([position])),
        transportation_type: best_effort.result,
    });
    let subscribed = spec(&b, "X", 5, 15);
    b.call_ok(proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[position], &[subscribed]),
        active: true,
        update_rate_designator: "Slow".into(),
    });
    let region = spec(&a, "X", 0, 10);
    let instance = register_with(&a, track, &[position], &[region]);
    assert_eq!(events(&b), ["discover"]);
    regulate(&a, 1);
    constrain(&b);
    for (tag, time) in [("late", 6), ("early", 5)] {
        assert!(update_at(&a, instance, &[(position, "p")], tag, time).is_some());
    }
    // The original update region still overlaps even though the sender has moved in the meantime.
    move_to(&a, region, "X", 50, 60);
    advance(&a, 10);
    tar(&b, 9);
    assert_eq!(events(&b), ["reflect early p @5 TSO>TSO", "grant @9"]);
}

/// A federate that is covered when the interaction is sent changes its subscription before the
/// delivery. The queued interaction must then be delivered exactly when routing would send the same
/// interaction to that subscription now: the two decisions are one.
#[test]
fn a_queued_interaction_is_delivered_exactly_when_routing_would_send_it_now() {
    let [a, b] = federation();
    let event = a.publish_interaction("Event");
    let alarm = a.publish_interaction("Event.Alarm");
    regulate(&a, 1);
    constrain(&b);
    b.call_ok(proto::EnableAsynchronousDeliveryRequest {});

    // What a sends: the class, and the regions (`None`: Send Interaction, the default region).
    let (x_low, x_mid, y_low) = (spec(&a, "X", 0, 10), spec(&a, "X", 20, 30), spec(&a, "Y", 0, 10));
    let sent: [(&str, InteractionClassHandle, Option<Vec<RegionHandle>>); 7] = [
        ("Event, default region", event, None),
        ("Event, X 0..10", event, Some(vec![x_low])),
        ("Event, X 20..30", event, Some(vec![x_mid])),
        ("Event, X 0..10 and X 20..30", event, Some(vec![x_low, x_mid])),
        ("Alarm, default region", alarm, None),
        ("Alarm, Y 0..10", alarm, Some(vec![y_low])),
        ("Alarm, X 20..30", alarm, Some(vec![x_mid])),
    ];
    // How b subscribes Event when the message is delivered: without regions or not, and with regions.
    let (near, away, tiny) = (spec(&b, "X", 5, 25), spec(&b, "X", 40, 50), spec(&b, "X", 9, 10));
    let subscriptions: [(&str, bool, Vec<RegionHandle>); 6] = [
        ("unsubscribed", false, vec![]),
        ("without regions", true, vec![]),
        ("X 5..25", false, vec![near]),
        ("X 40..50", false, vec![away]),
        ("X 9..10 and X 40..50", false, vec![tiny, away]),
        ("without regions and X 40..50", true, vec![away]),
    ];

    let (mut delivered, mut dropped, mut time) = (0, 0, 0);
    for (sent_name, class, regions) in &sent {
        for (subscription_name, plain, subscribed) in &subscriptions {
            let case = format!("{sent_name} to {subscription_name}");
            // When the message is sent b subscribes without regions and is covered whatever is sent.
            b.subscribe_interaction("Event");
            unsubscribe_interaction(&b, event, &[near, away, tiny]);
            let timestamp = time + 5;
            let handle = match regions {
                Some(regions) => send_at(&a, *class, regions, "queued", timestamp),
                None => retraction_of(
                    a.call_ok(proto::SendInteractionWithTimeRequest {
                        interaction_class: Some(class.to_proto()),
                        parameter_values: Some(parameter_values::<&str>([])),
                        user_supplied_tag: bytes("queued"),
                        time: Some(time_i64(timestamp)),
                    })
                    .result,
                ),
            };
            assert!(handle.is_some(), "{case}");
            b.expect_no_callbacks();

            // The subscription of the delivery.
            if !plain {
                b.call_ok(proto::UnsubscribeInteractionClassRequest {
                    interaction_class: Some(event.to_proto()),
                });
            }
            subscribe_interaction(&b, event, subscribed);
            // What routing decides for it: the same interaction without timestamp arrives at once.
            match regions {
                Some(regions) => {
                    a.call_ok(proto::SendInteractionWithRegionsRequest {
                        interaction_class: Some(class.to_proto()),
                        parameter_values: Some(parameter_values::<&str>([])),
                        regions: region_set(regions),
                        user_supplied_tag: bytes("probe"),
                    });
                }
                None => a.send(*class, &[], "probe"),
            }
            let probe = events(&b);
            let routed = !probe.is_empty();
            assert!(
                probe.len() <= 1 && probe.iter().all(|line| line == "receive probe"),
                "{case}: {probe:?}"
            );

            time += 10;
            advance(&a, time);
            tar(&b, time);
            let grant = format!("grant @{time}");
            let expected = if routed {
                delivered += 1;
                vec![format!("receive queued @{timestamp} TSO>TSO"), grant]
            } else {
                dropped += 1;
                vec![grant]
            };
            assert_eq!(events(&b), expected, "{case}");
        }
    }
    assert!(delivered >= 12 && dropped >= 12, "{delivered} delivered, {dropped} dropped");
}

// ---------------------------------------------------------------------------------------------------
// 9.1.7: conveyed regions; updates and deletions of instances with update regions

#[test]
fn a_reflection_in_timestamp_order_conveys_the_update_regions_of_the_send() {
    let [a, b] = federation();
    let track = a.publish("Track", &["Position", "Speed"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let window = spec(&b, "X", 5, 15);
    subscribe_attributes(&b, track, &[position, speed], &[window]);
    let region = spec(&a, "X", 0, 10);
    let instance = register_with(&a, track, &[position], &[region]);
    assert_eq!(events(&b), ["discover"]);
    regulate(&a, 1);
    constrain(&b);

    // Position uses the region and Speed the default region: two passels (6.1.12), one message each.
    assert!(update_at(&a, instance, &[(position, "p"), (speed, "s")], "u3", 3).is_some());
    // Afterwards the owner moves the region out of the subscription of b, and b turns its switch on:
    // the switch of the delivery decides, and the regions are the ones of the send.
    move_to(&a, region, "X", 90, 100);
    convey(&b, true);
    advance(&a, 5);
    tar(&b, 4);
    assert_eq!(
        events(&b),
        ["reflect u3 s @3 TSO>TSO in default", "reflect u3 p @3 TSO>TSO in {X 0..10, Y 0..100}", "grant @4"]
    );

    // Sent while the switch is enabled, delivered when it is disabled: no regions.
    assert!(update_at(&a, instance, &[(speed, "t")], "u7", 7).is_some());
    convey(&b, false);
    advance(&a, 10);
    tar(&b, 8);
    assert_eq!(events(&b), ["reflect u7 t @7 TSO>TSO", "grant @8"]);
}

#[test]
fn a_deletion_in_timestamp_order_of_an_instance_registered_with_regions() {
    let [a, b] = federation();
    let track = a.publish("Track", &["Position"]);
    let position = a.attribute(track, "Position");
    let window = spec(&b, "X", 5, 15);
    subscribe_attributes(&b, track, &[position], &[window]);
    let region = spec(&a, "X", 0, 10);
    let instance = register_with(&a, track, &[position], &[region]);
    assert_eq!(events(&b), ["discover"]);
    regulate(&a, 1);
    constrain(&b);

    // A scheduled deletion (6.16.4 c) leaves the instance and its update regions in place, and its
    // retraction (8.22) leaves everything as it was.
    let deletion = delete_at(&a, instance, "bye", 6).expect("sent in timestamp order");
    a.expect_exception(delete_region(region), RegionInUseForUpdateOrSubscription);
    a.call_ok(retract(deletion));
    assert!(update_at(&a, instance, &[(position, "p")], "u4", 4).is_some());
    a.expect_exception(delete_region(region), RegionInUseForUpdateOrSubscription);

    // Deleted at 8. When a gets there it stops knowing the instance and using the region; the update
    // it sent with that region before still reaches b, and so does the removal.
    assert!(update_at(&a, instance, &[(position, "q")], "u7", 7).is_some());
    assert!(delete_at(&a, instance, "gone", 8).is_some());
    a.expect_exception(update_request(instance, &[(position, "r")], "late", 9), InvalidLogicalTime);
    advance(&a, 10);
    a.expect_exception(update_request(instance, &[(position, "r")], "late", 12), ObjectInstanceNotKnown);
    a.call_ok(delete_region(region));
    tar(&b, 9);
    assert_eq!(
        events(&b),
        ["reflect u4 p @4 TSO>TSO", "reflect u7 q @7 TSO>TSO", "remove gone @8 TSO>TSO", "grant @9"]
    );
}

// ---------------------------------------------------------------------------------------------------
// federation save and restore (4.16 to 4.35)

#[test]
fn restored_candidate_reaches_a_federate_that_subscribes_only_after_restore() {
    let [a, b] = federation_with_delay(Some(true));
    let event = a.publish_interaction("Event");
    let near = spec(&a, "X", 5, 6);
    let window = spec(&b, "X", 0, 10);
    regulate(&a, 1);
    constrain(&b);
    assert!(send_at(&a, event, &[near], "late", 8).is_some());
    advance(&a, 10);

    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    assert_eq!(events(&a), ["initiate save S"]);
    tar(&b, 5);
    assert_eq!(events(&b), ["initiate save S"]);
    save_own_state(&a);
    save_own_state(&b);
    assert_eq!(events(&a), ["saved"]);
    assert_eq!(events(&b), ["saved", "grant @5"]);

    tar(&b, 9);
    assert_eq!(events(&b), ["grant @9"]);
    restore(&a, &b, "S");
    assert_eq!(events(&a), ["restored"]);
    assert_eq!(events(&b), ["restored", "grant @5"]);
    subscribe_interaction(&b, event, &[window]);
    b.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(9)) });
    assert_eq!(events(&b), ["receive late @8 TSO>TSO", "grant @8"]);
}

#[test]
fn queued_messages_keep_their_regions_through_a_save_and_a_restore() {
    let [a, b] = federation();
    let event = a.publish_interaction("Event");
    let low = spec(&b, "X", 0, 10);
    subscribe_interaction(&b, event, &[low]);
    convey(&b, true);
    regulate(&a, 1);
    constrain(&b);
    let near = spec(&a, "X", 5, 6);
    assert!(send_at(&a, event, &[near], "m4", 4).is_some());
    assert!(send_at(&a, event, &[near], "m6", 6).is_some());
    advance(&a, 8);

    // b is instructed to save when it requests its advance (4.20). m4 and the grant leave the time
    // manager behind the save and wait in the hold layer; m6 stays in the timestamp-order queue. The
    // snapshot has both.
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".to_owned() });
    assert_eq!(events(&a), ["initiate save S"]);
    tar(&b, 5);
    assert_eq!(events(&b), ["initiate save S"]);
    save_own_state(&a);
    save_own_state(&b);
    assert_eq!(events(&a), ["saved"]);
    assert_eq!(events(&b), ["saved", "receive m4 @4 TSO>TSO in {X 5..6}", "grant @5"]);

    // The federation execution goes on: the region of the sender moves, b receives m6.
    move_to(&a, near, "X", 80, 90);
    tar(&b, 7);
    assert_eq!(events(&b), ["receive m6 @6 TSO>TSO in {X 5..6}", "grant @7"]);

    // Restored: what waited in the hold layer is delivered again, the regions are those of the save.
    restore(&a, &b, "S");
    assert_eq!(events(&a), ["restored"]);
    assert_eq!(events(&b), ["restored", "receive m4 @4 TSO>TSO in {X 5..6}", "grant @5"]);
    assert_eq!((bounds(&a, near, "X"), bounds(&b, low, "X")), ((5, 6), (0, 10)));
    // m6 is queued again with the regions it was sent with: this time b moves out of them.
    move_to(&b, low, "X", 50, 60);
    tar(&b, 7);
    assert_eq!(events(&b), ["grant @7"]);

    // Restored once more: now the sender moves its region, which changes nothing for m6.
    restore(&b, &a, "S");
    assert_eq!(events(&a), ["restored"]);
    assert_eq!(events(&b), ["restored", "receive m4 @4 TSO>TSO in {X 5..6}", "grant @5"]);
    move_to(&a, near, "X", 80, 90);
    tar(&b, 7);
    assert_eq!(events(&b), ["receive m6 @6 TSO>TSO in {X 5..6}", "grant @7"]);
}
