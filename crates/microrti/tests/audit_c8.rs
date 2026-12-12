//! End-to-end scenarios for the time management services (clause 8) that had none: real federates
//! (`RtiAmbassador`) against a real server over TCP and WebSocket. One scenario per family: the
//! queries and the lookahead, asynchronous delivery, the advance requests answered by Time Advance
//! Grant † and Flush Queue Grant †, retraction, disabling, and the order type services.

use crate::common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use common::{Connect, Federate, TcpProxy, TestRti};
use microrti::TransportKind;
use microrti_client::{
    Callback, ExceptionKind, FomModule, LogicalTime, LogicalTimeInterval, OrderType, ResignAction,
};

const FOM: &str = r#"
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Track</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Position</name><dataType>HLAfloat64BE</dataType>
        <transportation>HLAreliable</transportation><order>TimeStamp</order></attribute>
    </objectClass>
  </objectClass></objects>
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>Fire</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>TimeStamp</order>
    </interactionClass>
    <interactionClass><name>Chat</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>Receive</order>
    </interactionClass>
  </interactionClass></interactions>
</objectModel>"#;

fn t(value: i64) -> LogicalTime {
    LogicalTime::Integer64(value)
}

/// A server and three federates joined to a federation execution with `HLAinteger64Time`: `a` and `c`
/// over TCP, `b` over WebSocket.
fn federation(name: &str) -> (TestRti, [Federate; 3]) {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let c = Federate::connect(&server.address(TransportKind::Tcp));
    let fom = FomModule::content("AuditC8.xml", FOM);
    a.rti.create_federation_execution_with_time(name, &fom, "HLAinteger64Time").unwrap();
    for (federate, federate_name) in [(&a, "A"), (&b, "B"), (&c, "C")] {
        federate.rti.join_federation_execution_with_name(federate_name, "Audit", name).unwrap();
    }
    (server, [a, b, c])
}

fn leave(server: TestRti, name: &str, federates: [Federate; 3]) {
    for federate in &federates {
        federate.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest).unwrap();
    }
    federates[0].rti.destroy_federation_execution(name).unwrap();
    for federate in federates {
        federate.disconnect();
    }
    server.shutdown();
}

fn tagged(callback: &Callback, tag: &[u8]) -> bool {
    match callback {
        Callback::ReceiveInteraction { user_supplied_tag, .. }
        | Callback::ReceiveInteractionWithTime { user_supplied_tag, .. }
        | Callback::ReflectAttributeValuesWithTime { user_supplied_tag, .. } => {
            user_supplied_tag.as_ref() == tag
        }
        _ => false,
    }
}

/// 8.4, 8.7, 8.9, 8.11 to 8.13, 8.15 to 8.23 through the Federate Protocol.
#[test]
fn queries_asynchronous_delivery_flush_and_retraction_work_end_to_end() {
    let name = "AuditC8Advance";
    let (server, [a, b, c]) = federation(name);
    let fire = a.rti.get_interaction_class_handle("Fire").unwrap();
    let chat = a.rti.get_interaction_class_handle("Chat").unwrap();
    let none = BTreeMap::new();
    for class in [&fire, &chat] {
        a.rti.publish_interaction_class(class).unwrap();
        b.rti.subscribe_interaction_class(class).unwrap();
        c.rti.subscribe_interaction_class(class).unwrap();
    }
    a.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
    a.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
    b.rti.enable_time_constrained().unwrap();
    b.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));

    // The queries (8.17 to 8.19, 8.21) and Modify Lookahead (8.20).
    assert_eq!(b.rti.query_galt().unwrap().time, Some(t(1)));
    assert!(!a.rti.query_galt().unwrap().time_is_valid());
    assert_eq!(b.rti.query_lits().unwrap().time, Some(t(1)));
    assert_eq!(b.rti.query_logical_time().unwrap(), t(0));
    assert_eq!(a.rti.query_lookahead().unwrap(), LogicalTimeInterval::Integer64(1));
    a.rti.modify_lookahead(LogicalTimeInterval::Integer64(2)).unwrap();
    assert_eq!(a.rti.query_lookahead().unwrap(), LogicalTimeInterval::Integer64(2));
    assert_eq!(b.rti.query_galt().unwrap().time, Some(t(2)));
    let refused = b.rti.query_lookahead().unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::TimeRegulationIsNotEnabled);

    // Asynchronous delivery (8.15, 8.16): a receive-order message reaches b in the Time Granted state.
    a.rti.send_interaction(&chat, &none, b"note").unwrap();
    b.rti.enable_asynchronous_delivery().unwrap();
    b.wait_for("the receive-order message", |c| tagged(c, b"note"));
    b.rti.disable_asynchronous_delivery().unwrap();
    let refused = b.rti.disable_asynchronous_delivery().unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::AsynchronousDeliveryAlreadyDisabled);

    // Next Message Request Available (8.11) is answered by a Time Advance Grant at the message.
    assert!(
        a.rti.send_interaction_with_time(&fire, &none, b"m5", t(5)).unwrap().retraction_handle_is_valid()
    );
    assert!(
        a.rti.send_interaction_with_time(&fire, &none, b"m8", t(8)).unwrap().retraction_handle_is_valid()
    );
    b.rti.next_message_request_available(t(10)).unwrap();
    a.rti.time_advance_request_available(t(5)).unwrap();
    a.wait_for("grant of a at 5", |c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(5)));
    b.wait_for("grant of b at 5", |c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(5)));
    assert!(b.saw(|c| tagged(c, b"m5")) && !b.saw(|c| tagged(c, b"m8")));
    assert_eq!(b.rti.query_logical_time().unwrap(), t(5));

    // Flush Queue Request (8.12) is answered by a Flush Queue Grant (8.13): everything queued, the
    // logical time capped by GALT (5 + 2), the optimistic logical time at the message delivered.
    b.rti.flush_queue_request(t(20)).unwrap();
    let grant = b.wait_for("flush queue grant", |c| matches!(c, Callback::FlushQueueGrant { .. }));
    assert!(
        matches!(grant, Callback::FlushQueueGrant { time, optimistic_time }
            if time == t(7) && optimistic_time == t(8)),
        "{grant:?}"
    );
    assert!(b.saw(|c| tagged(c, b"m8")));

    // Retract (8.22): c received the message and is asked to retract it (8.23).
    let sent = a.rti.send_interaction_with_time(&fire, &none, b"m12", t(12)).unwrap();
    let handle = sent.handle.expect("sent in timestamp order");
    c.wait_for("the message at c", |c| tagged(c, b"m12"));
    a.rti.retract(&handle).unwrap();
    let request = c.wait_for("request retraction", |c| matches!(c, Callback::RequestRetraction { .. }));
    assert!(matches!(request, Callback::RequestRetraction { retraction } if retraction == handle));
    assert_eq!(a.rti.retract(&handle).unwrap_err().kind, ExceptionKind::MessageCanNoLongerBeRetracted);

    // Disable Time Constrained (8.7) and Disable Time Regulation (8.4).
    b.rti.disable_time_constrained().unwrap();
    a.rti.disable_time_regulation().unwrap();
    assert_eq!(a.rti.query_lookahead().unwrap_err().kind, ExceptionKind::TimeRegulationIsNotEnabled);
    assert!(!b.rti.query_galt().unwrap().time_is_valid());
    assert!(
        !a.rti.send_interaction_with_time(&fire, &none, b"ro", t(0)).unwrap().retraction_handle_is_valid()
    );
    b.wait_for("a receive-order message at once", |c| tagged(c, b"ro"));
    leave(server, name, [a, b, c]);
}

/// 8.24 to 8.26 through the Federate Protocol: the order type a message is sent with follows the
/// changes of the sender.
#[test]
fn order_type_services_work_end_to_end() {
    let name = "AuditC8Order";
    let (server, [a, b, c]) = federation(name);
    let chat = a.rti.get_interaction_class_handle("Chat").unwrap();
    let track = a.rti.get_object_class_handle("Track").unwrap();
    let position = a.rti.get_attribute_handle(&track, "Position").unwrap();
    let attributes = BTreeSet::from([position.clone()]);
    let none = BTreeMap::new();
    a.rti.publish_interaction_class(&chat).unwrap();
    a.rti.publish_object_class_attributes(&track, &attributes).unwrap();
    c.rti.subscribe_interaction_class(&chat).unwrap();
    c.rti.subscribe_object_class_attributes(&track, &attributes).unwrap();
    a.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
    a.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));

    // Change Interaction Order Type (8.26): Chat prefers receive order in the FOM.
    assert!(
        !a.rti.send_interaction_with_time(&chat, &none, b"c1", t(5)).unwrap().retraction_handle_is_valid()
    );
    a.rti.change_interaction_order_type(&chat, OrderType::Timestamp).unwrap();
    assert!(
        a.rti.send_interaction_with_time(&chat, &none, b"c2", t(5)).unwrap().retraction_handle_is_valid()
    );
    let received = c.wait_for("the interaction in timestamp order", |c| tagged(c, b"c2"));
    assert!(
        matches!(
            received,
            Callback::ReceiveInteractionWithTime {
                sent_order_type: OrderType::Timestamp,
                received_order_type: OrderType::Receive,
                ..
            }
        ),
        "{received:?}"
    );
    let refused = b.rti.change_interaction_order_type(&chat, OrderType::Receive).unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::InteractionClassNotPublished);

    // Change Default Attribute Order Type (8.25), then Change Attribute Order Type (8.24).
    a.rti.change_default_attribute_order_type(&track, &attributes, OrderType::Receive).unwrap();
    let instance = a.rti.register_object_instance(&track).unwrap();
    let values = BTreeMap::from([(position, b"p".as_slice().into())]);
    let update = |tag: &[u8], time: i64| {
        a.rti.update_attribute_values_with_time(&instance, &values, tag, t(time)).unwrap()
    };
    assert!(!update(b"u1", 5).retraction_handle_is_valid());
    a.rti.change_attribute_order_type(&instance, &attributes, OrderType::Timestamp).unwrap();
    assert!(update(b"u2", 6).retraction_handle_is_valid());
    let reflected = c.wait_for("the update in timestamp order", |c| tagged(c, b"u2"));
    assert!(
        matches!(
            reflected,
            Callback::ReflectAttributeValuesWithTime { sent_order_type: OrderType::Timestamp, .. }
        ),
        "{reflected:?}"
    );
    let refused = c.rti.change_attribute_order_type(&instance, &attributes, OrderType::Receive).unwrap_err();
    assert_eq!(refused.kind, ExceptionKind::AttributeNotOwned);
    leave(server, name, [a, b, c]);
}

/// 8.8 and Table 1 with 8.1.6, through the Federate Protocol: `b` asks to advance to 5 while `a`, the
/// only time-regulating federate, at 4 with lookahead 1, can still send at 5, so the update `a` sent at
/// 5 waits. Then `a` resigns, or its session is lost and the RTI resigns it (4.1.6), deleting its
/// instance: nothing can come below the update any more. `b` reflects it, then removes the instance.
/// The Non-Regulated Grant switch is disabled, so `b` gets no grant (8.1.6).
#[test]
fn the_update_due_is_reflected_before_the_removal_when_the_regulating_federate_leaves() {
    for lost in [false, true] {
        let name = if lost { "AuditC8Lost" } else { "AuditC8Resign" };
        let server = TestRti::with(|settings| settings.rti_timeout_purge = Duration::from_millis(300));
        let proxy = TcpProxy::start(server.socket_addr(TransportKind::Tcp));
        let a = Connect::to(&proxy.address())
            .setting("FED_INT_RECONNECT", 0.02)
            .setting("FED_TIMEOUT_RECONNECT", 120)
            .connect()
            .unwrap();
        let b = Federate::connect(&server.address(TransportKind::Tcp));
        let fom = FomModule::content("AuditC8.xml", FOM);
        a.rti.create_federation_execution_with_time(name, &fom, "HLAinteger64Time").unwrap();
        a.rti.join_federation_execution_with_name("A", "Audit", name).unwrap();
        b.rti.join_federation_execution_with_name("B", "Audit", name).unwrap();
        let track = a.rti.get_object_class_handle("Track").unwrap();
        let position = a.rti.get_attribute_handle(&track, "Position").unwrap();
        let attributes = BTreeSet::from([position.clone()]);
        a.rti.publish_object_class_attributes(&track, &attributes).unwrap();
        b.rti.subscribe_object_class_attributes(&track, &attributes).unwrap();
        a.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
        a.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
        b.rti.enable_time_constrained().unwrap();
        b.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));
        a.rti.set_automatic_resign_directive(ResignAction::DeleteObjectsThenDivest).unwrap();
        let instance = a.rti.register_object_instance(&track).unwrap();
        b.wait_for("the discovery", |c| matches!(c, Callback::DiscoverObjectInstance { .. }));
        a.rti.time_advance_request(t(4)).unwrap();
        a.wait_for("grant of a at 4", |c| matches!(c, Callback::TimeAdvanceGrant { time } if *time == t(4)));
        let values = BTreeMap::from([(position, b"p".as_slice().into())]);
        a.rti.update_attribute_values_with_time(&instance, &values, b"due", t(5)).unwrap();
        b.rti.time_advance_request(t(5)).unwrap();

        if lost {
            proxy.block();
            server.wait_until("the session of a is purged", |status| status.sessions == 1);
        } else {
            a.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest).unwrap();
        }
        b.wait_for("the removal", |c| matches!(c, Callback::RemoveObjectInstance { .. }));
        let callbacks = b.callbacks();
        let reflection = callbacks.iter().position(|c| tagged(c, b"due"));
        let removal = callbacks.iter().position(|c| matches!(c, Callback::RemoveObjectInstance { .. }));
        assert!(reflection.is_some() && reflection < removal, "lost {lost}: {callbacks:?}");
        assert!(
            matches!(
                &callbacks[reflection.unwrap_or_default()],
                Callback::ReflectAttributeValuesWithTime { time, received_order_type: OrderType::Timestamp, .. }
                    if *time == t(5)
            ),
            "lost {lost}: {callbacks:?}"
        );
        assert!(!b.saw(|c| matches!(c, Callback::TimeAdvanceGrant { .. })), "lost {lost}: {callbacks:?}");

        b.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest).unwrap();
        b.rti.destroy_federation_execution(name).unwrap();
        b.disconnect();
        if lost {
            proxy.unblock();
            a.wait_for("Connection Lost", |c| matches!(c, Callback::ConnectionLost { .. }));
        } else {
            a.disconnect();
        }
        server.shutdown();
    }
}
