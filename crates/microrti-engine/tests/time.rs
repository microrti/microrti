//! Time management (clause 8) through the public API: every service with its exceptions, and the
//! classic scenarios end to end with attribute updates, interactions and deletions.
//!
//! Callbacks are compared as short lines: `reflect <tag> @5 TSO>RO` (timestamp, sent order > received
//! order; without the time arguments of 12.10 just `reflect <tag>`), `receive <tag> ...`,
//! `directed <tag> ...`, `remove <tag> ...`, `discover`, `regulating @0`, `constrained @0`, `grant @5`,
//! `flush @1 olt 3`, `retract`; of a federation save and restore `initiate save <label>` (`@5` with a
//! timestamp), `saved`, `not saved`, `restore accepted`, `restore begun`, `initiate restore`, `restored`.

use crate::common;

use common::ExceptionKind::*;
use common::*;

const TIME_FOM: &str = include_str!("data/TimeFOM.xml");
const TSO: i32 = proto::OrderType::Timestamp as i32;
const RO: i32 = proto::OrderType::Receive as i32;

/// An RTI with one federation execution `F` that uses the time FOM.
struct World {
    rti: TestRti,
    kind: TimeKind,
}

impl World {
    fn new(kind: TimeKind, non_regulated_grant: bool) -> Self {
        let rti = TestRti::new();
        let switch = format!(r#"nonRegulatedGrant isEnabled="{non_regulated_grant}""#);
        let fom = TIME_FOM.replace(r#"nonRegulatedGrant isEnabled="false""#, &switch);
        assert!(fom.contains(&switch));
        rti.connect().call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
            federation_name: "F".to_owned(),
            fom_modules: Some(module_set([file_module("TimeFOM.xml", fom)])),
            logical_time_implementation_name: kind.name().to_owned(),
        });
        Self { rti, kind }
    }

    fn join(&self, name: &str) -> Fed {
        Fed { federate: self.rti.join("F", name), kind: self.kind }
    }
}

/// A federation execution with `N` joined federates named `A`, `B`, `C`...
fn world<const N: usize>(kind: TimeKind, non_regulated_grant: bool) -> (World, [Fed; N]) {
    let world = World::new(kind, non_regulated_grant);
    let federates = std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("at most 26 federates"));
        world.join(&letter.to_string())
    });
    (world, federates)
}

/// `HLAinteger64Time`, Non-Regulated Grant switch disabled (the default of 8.1.6).
fn integer<const N: usize>() -> [Fed; N] {
    world(TimeKind::Integer64, false).1
}

fn t(value: i64) -> LogicalTime {
    LogicalTime::Integer64(value)
}

fn i(value: i64) -> LogicalTimeInterval {
    LogicalTimeInterval::Integer64(value)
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

fn retraction_of(result: Option<proto::MessageRetractionReturn>) -> Option<MessageRetractionHandle> {
    let result = result.expect("a message retraction return");
    let handle = MessageRetractionHandle::from_proto(result.message_retraction_handle.as_ref());
    assert_eq!(result.retraction_handle_is_valid, handle.is_some());
    handle
}

fn retract(handle: MessageRetractionHandle) -> proto::RetractRequest {
    proto::RetractRequest { retraction: Some(handle.to_proto()) }
}

/// A joined federate with shortcuts for the services of clause 8. Times and intervals are given as
/// numbers and encoded in the time representation of the federation execution.
#[derive(Clone)]
struct Fed {
    federate: TestFederate,
    kind: TimeKind,
}

impl std::ops::Deref for Fed {
    type Target = TestFederate;

    fn deref(&self) -> &TestFederate {
        &self.federate
    }
}

impl Fed {
    fn time(&self, value: impl Into<f64>) -> proto::LogicalTime {
        let value = value.into();
        match self.kind {
            TimeKind::Integer64 => time_i64(value as i64),
            TimeKind::Float64 => time_f64(value),
        }
    }

    fn interval(&self, value: impl Into<f64>) -> proto::LogicalTimeInterval {
        let value = value.into();
        match self.kind {
            TimeKind::Integer64 => interval_i64(value as i64),
            TimeKind::Float64 => interval_f64(value),
        }
    }

    #[track_caller]
    fn regulate(&self, lookahead: impl Into<f64>) {
        self.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(self.interval(lookahead)) });
    }

    #[track_caller]
    fn constrain(&self) {
        self.call_ok(proto::EnableTimeConstrainedRequest {});
    }

    #[track_caller]
    fn modify_lookahead(&self, lookahead: impl Into<f64>) {
        self.call_ok(proto::ModifyLookaheadRequest { lookahead: Some(self.interval(lookahead)) });
    }

    #[track_caller]
    fn tar(&self, time: impl Into<f64>) {
        self.call_ok(proto::TimeAdvanceRequestRequest { time: Some(self.time(time)) });
    }

    #[track_caller]
    fn tara(&self, time: impl Into<f64>) {
        self.call_ok(proto::TimeAdvanceRequestAvailableRequest { time: Some(self.time(time)) });
    }

    #[track_caller]
    fn nmr(&self, time: impl Into<f64>) {
        self.call_ok(proto::NextMessageRequestRequest { time: Some(self.time(time)) });
    }

    #[track_caller]
    fn nmra(&self, time: impl Into<f64>) {
        self.call_ok(proto::NextMessageRequestAvailableRequest { time: Some(self.time(time)) });
    }

    #[track_caller]
    fn fqr(&self, time: impl Into<f64>) {
        self.call_ok(proto::FlushQueueRequestRequest { time: Some(self.time(time)) });
    }

    #[track_caller]
    fn now(&self) -> LogicalTime {
        time_of(self.kind, self.call_ok(proto::QueryLogicalTimeRequest {}).result.as_ref())
    }

    fn query(&self, result: Option<proto::TimeQueryReturn>) -> Option<LogicalTime> {
        let result = result.expect("a time query return");
        assert_eq!(result.logical_time_is_valid, result.logical_time.is_some());
        result.logical_time.map(|time| time_of(self.kind, Some(&time)))
    }

    #[track_caller]
    fn galt(&self) -> Option<LogicalTime> {
        self.query(self.call_ok(proto::QueryGaltRequest {}).result)
    }

    #[track_caller]
    fn lits(&self) -> Option<LogicalTime> {
        self.query(self.call_ok(proto::QueryLitsRequest {}).result)
    }

    #[track_caller]
    fn lookahead(&self) -> LogicalTimeInterval {
        let result = self.call_ok(proto::QueryLookaheadRequest {}).result;
        convert::decode_interval(self.kind, result.as_ref()).expect("a lookahead")
    }

    fn update_request(
        &self,
        instance: ObjectInstanceHandle,
        values: &[(AttributeHandle, &str)],
        tag: &str,
        time: impl Into<f64>,
    ) -> proto::UpdateAttributeValuesWithTimeRequest {
        proto::UpdateAttributeValuesWithTimeRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
            user_supplied_tag: bytes(tag),
            time: Some(self.time(time)),
        }
    }

    /// Update Attribute Values (6.10) with timestamp; returns the retraction handle, if any.
    #[track_caller]
    fn update_at(
        &self,
        instance: ObjectInstanceHandle,
        values: &[(AttributeHandle, &str)],
        tag: &str,
        time: impl Into<f64>,
    ) -> Option<MessageRetractionHandle> {
        retraction_of(self.call_ok(self.update_request(instance, values, tag, time)).result)
    }

    fn send_request(
        &self,
        class: InteractionClassHandle,
        tag: &str,
        time: impl Into<f64>,
    ) -> proto::SendInteractionWithTimeRequest {
        proto::SendInteractionWithTimeRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values::<&str>([])),
            user_supplied_tag: bytes(tag),
            time: Some(self.time(time)),
        }
    }

    /// Send Interaction (6.12) with timestamp and without parameters; returns the retraction handle.
    #[track_caller]
    fn send_at(
        &self,
        class: InteractionClassHandle,
        tag: &str,
        time: impl Into<f64>,
    ) -> Option<MessageRetractionHandle> {
        retraction_of(self.call_ok(self.send_request(class, tag, time)).result)
    }

    fn delete_request(
        &self,
        instance: ObjectInstanceHandle,
        tag: &str,
        time: impl Into<f64>,
    ) -> proto::DeleteObjectInstanceWithTimeRequest {
        proto::DeleteObjectInstanceWithTimeRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes(tag),
            time: Some(self.time(time)),
        }
    }

    /// Delete Object Instance (6.16) with timestamp; returns the retraction handle, if any.
    #[track_caller]
    fn delete_at(
        &self,
        instance: ObjectInstanceHandle,
        tag: &str,
        time: impl Into<f64>,
    ) -> Option<MessageRetractionHandle> {
        retraction_of(self.call_ok(self.delete_request(instance, tag, time)).result)
    }

    /// Federate Save Begun (4.21) and Federate Save Complete (4.22), successfully.
    #[track_caller]
    fn save_own_state(&self) {
        self.call_ok(proto::FederateSaveBegunRequest {});
        self.call_ok(proto::FederateSaveCompleteRequest {});
    }

    /// One callback as a line (see the head of the file). Every callback with time arguments is checked
    /// against 12.10: it has a retraction handle if and only if it was sent in timestamp order.
    #[track_caller]
    fn show(&self, callback: &Callback) -> String {
        let at = |time: &Option<proto::LogicalTime>| time_of(self.kind, time.as_ref()).to_string();
        let timed = |what: &str,
                     text: &Bytes,
                     time: &Option<proto::LogicalTime>,
                     sent: i32,
                     received: i32,
                     retraction: &Option<proto::MessageRetractionHandle>| {
            assert_eq!(retraction.is_some(), sent == TSO, "{what} {}: retraction handle", tag(text));
            assert!(received == RO || sent == TSO, "{what} {}: received in timestamp order", tag(text));
            format!("{what} {} @{} {}>{}", tag(text), at(time), order(sent), order(received))
        };
        match callback {
            Callback::ReflectAttributeValues(m) => format!("reflect {}", tag(&m.user_supplied_tag)),
            Callback::ReflectAttributeValuesWithTime(m) => timed(
                "reflect",
                &m.user_supplied_tag,
                &m.time,
                m.sent_order_type,
                m.received_order_type,
                &m.optional_retraction,
            ),
            Callback::ReceiveInteraction(m) => format!("receive {}", tag(&m.user_supplied_tag)),
            Callback::ReceiveInteractionWithTime(m) => timed(
                "receive",
                &m.user_supplied_tag,
                &m.time,
                m.sent_order_type,
                m.received_order_type,
                &m.optional_retraction,
            ),
            Callback::ReceiveDirectedInteraction(m) => format!("directed {}", tag(&m.user_supplied_tag)),
            Callback::ReceiveDirectedInteractionWithTime(m) => timed(
                "directed",
                &m.user_supplied_tag,
                &m.time,
                m.sent_order_type,
                m.received_order_type,
                &m.optional_retraction,
            ),
            Callback::RemoveObjectInstance(m) => format!("remove {}", tag(&m.user_supplied_tag)),
            Callback::RemoveObjectInstanceWithTime(m) => timed(
                "remove",
                &m.user_supplied_tag,
                &m.time,
                m.sent_order_type,
                m.received_order_type,
                &m.optional_retraction,
            ),
            Callback::DiscoverObjectInstance(_) => "discover".to_owned(),
            Callback::TimeRegulationEnabled(m) => format!("regulating @{}", at(&m.time)),
            Callback::TimeConstrainedEnabled(m) => format!("constrained @{}", at(&m.time)),
            Callback::TimeAdvanceGrant(m) => format!("grant @{}", at(&m.time)),
            Callback::FlushQueueGrant(m) => format!("flush @{} olt {}", at(&m.time), at(&m.optimistic_time)),
            Callback::RequestRetraction(_) => "retract".to_owned(),
            Callback::InitiateFederateSave(m) => format!("initiate save {}", m.label),
            Callback::InitiateFederateSaveWithTime(m) => {
                format!("initiate save {} @{}", m.label, at(&m.time))
            }
            Callback::FederationSaved(_) => "saved".to_owned(),
            Callback::FederationNotSaved(_) => "not saved".to_owned(),
            Callback::RequestFederationRestoreSucceeded(_) => "restore accepted".to_owned(),
            Callback::FederationRestoreBegun(_) => "restore begun".to_owned(),
            Callback::InitiateFederateRestore(_) => "initiate restore".to_owned(),
            Callback::FederationRestored(_) => "restored".to_owned(),
            other => format!("{other:?}"),
        }
    }

    /// Drains the callbacks of the federate as lines.
    #[track_caller]
    fn events(&self) -> Vec<String> {
        self.callbacks().iter().map(|callback| self.show(callback)).collect()
    }
}

/// Calls the five services that request an advance of logical time (8.8 to 8.12) with this argument
/// and expects the same exception from each.
#[track_caller]
fn expect_advance_exception(federate: &Fed, time: Option<proto::LogicalTime>, kind: ExceptionKind) {
    federate.expect_exception(proto::TimeAdvanceRequestRequest { time: time.clone() }, kind);
    federate.expect_exception(proto::TimeAdvanceRequestAvailableRequest { time: time.clone() }, kind);
    federate.expect_exception(proto::NextMessageRequestRequest { time: time.clone() }, kind);
    federate.expect_exception(proto::NextMessageRequestAvailableRequest { time: time.clone() }, kind);
    federate.expect_exception(proto::FlushQueueRequestRequest { time }, kind);
}

/// `owner` publishes Track with both attributes and registers an instance; the others subscribe both
/// attributes and discover it. Returns the instance and the handles of Position (timestamp order in the
/// FOM) and Label (receive order).
#[track_caller]
fn track(owner: &Fed, others: &[&Fed]) -> (ObjectInstanceHandle, AttributeHandle, AttributeHandle) {
    let class = owner.publish("Track", &["Position", "Label"]);
    for other in others {
        other.subscribe("Track", &["Position", "Label"]);
    }
    let instance = owner.register("Track");
    for other in others {
        assert_eq!(other.events(), ["discover"]);
    }
    (instance, owner.attribute(class, "Position"), owner.attribute(class, "Label"))
}

/// The senders publish the interaction class, the receivers subscribe it.
#[track_caller]
fn interaction(name: &str, senders: &[&Fed], receivers: &[&Fed]) -> InteractionClassHandle {
    for sender in senders {
        sender.publish_interaction(name);
    }
    for receiver in receivers {
        receiver.subscribe_interaction(name);
    }
    senders[0].interaction_class(name)
}

/// Makes every federate time-regulating with this lookahead and time-constrained.
#[track_caller]
fn peers(federates: &[&Fed], lookahead: i32) {
    for federate in federates {
        federate.regulate(lookahead);
        federate.constrain();
    }
    for federate in federates {
        assert_eq!(federate.events(), ["regulating @0", "constrained @0"]);
    }
}

// ---------------------------------------------------------------------------------------------------
// 8.2 to 8.7: time regulation, time constrained

#[test]
fn enable_time_regulation() {
    let [a, b] = integer();
    a.regulate(5);
    assert_eq!(a.events(), ["regulating @0"]);
    assert_eq!(a.lookahead(), i(5));
    // It constrains the other federate, not itself.
    assert_eq!((a.galt(), b.galt()), (None, Some(t(5))));

    let enable =
        |lookahead: Option<proto::LogicalTimeInterval>| proto::EnableTimeRegulationRequest { lookahead };
    let malformed = proto::LogicalTimeInterval { data: bytes([1, 2, 3]) };
    a.expect_exception(enable(Some(interval_i64(5))), TimeRegulationAlreadyEnabled);
    a.expect_exception(enable(None), TimeRegulationAlreadyEnabled);
    b.expect_exception(enable(Some(interval_i64(-1))), InvalidLookahead);
    b.expect_exception(enable(None), InvalidLookahead);
    b.expect_exception(enable(Some(malformed.clone())), InvalidLookahead);
    b.expect_no_callbacks();
    b.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);

    // In the Time Advancing state: b waits behind a.
    b.constrain();
    b.tar(7);
    assert_eq!(b.events(), ["constrained @0"]);
    b.expect_exception(enable(Some(interval_i64(1))), InTimeAdvancingState);
    b.expect_exception(enable(Some(malformed)), InTimeAdvancingState);
    a.tar(7);
    assert_eq!(b.events(), ["grant @7"]);
    // A zero lookahead is a lookahead; the federate joins behind nobody, at its own time.
    b.regulate(0);
    assert_eq!(b.events(), ["regulating @7"]);
    assert_eq!(b.lookahead(), i(0));
}

#[test]
fn a_request_for_time_regulation_stays_pending_until_the_advance_is_possible() {
    let [r, c, f] = integer();
    let chat = interaction("Chat", &[&r], &[&f]);
    r.regulate(5);
    c.constrain();
    f.constrain();
    c.tar(3);
    assert_eq!(c.events(), ["constrained @0", "grant @3"]);
    r.call_ok(proto::DisableTimeRegulationRequest {});
    r.send(chat, &[], "one");
    assert_eq!(f.events(), ["constrained @0"], "a receive-order message waits: Time Granted");

    // f has to advance beyond what c was granted, but nobody regulates and the Non-Regulated Grant
    // switch is disabled (8.1.6): the request stays pending. It is an implicit Time Advance Request
    // Available (8.2), so receive-order messages are delivered.
    f.regulate(0);
    assert_eq!(f.events(), ["receive one"]);
    let enable =
        |lookahead: Option<proto::LogicalTimeInterval>| proto::EnableTimeRegulationRequest { lookahead };
    f.expect_exception(enable(Some(interval_i64(0))), RequestForTimeRegulationPending);
    f.expect_exception(enable(None), RequestForTimeRegulationPending);
    expect_advance_exception(&f, Some(f.time(1)), RequestForTimeRegulationPending);
    expect_advance_exception(&f, None, RequestForTimeRegulationPending);
    f.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
    f.expect_exception(proto::DisableTimeRegulationRequest {}, TimeRegulationIsNotEnabled);
    r.send(chat, &[], "two");
    assert_eq!(f.events(), ["receive two"]);
    assert_eq!(f.now(), t(0));

    // A regulating federate is back: f advances to 4 and may send from there.
    r.regulate(5);
    assert_eq!(r.events(), ["regulating @0", "regulating @0"]);
    assert_eq!(f.events(), ["regulating @4"]);
    assert_eq!((f.now(), f.lookahead()), (t(4), i(0)));
}

#[test]
fn disable_time_regulation() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.expect_exception(proto::DisableTimeRegulationRequest {}, TimeRegulationIsNotEnabled);
    a.regulate(5);
    b.constrain();
    assert!(a.send_at(fire, "before", 6).is_some());
    a.call_ok(proto::DisableTimeRegulationRequest {});
    a.expect_exception(proto::DisableTimeRegulationRequest {}, TimeRegulationIsNotEnabled);
    a.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
    assert_eq!(b.galt(), None);
    // Subsequent messages are receive-order messages (8.4): no constraint on the timestamp, no
    // retraction handle; b, Time Granted without asynchronous delivery, gets them with its next request.
    assert_eq!(a.send_at(fire, "after", 1), None);
    assert_eq!(b.events(), ["constrained @0"]);
    // The message sent before is still a timestamp-order message in the queue of b.
    assert_eq!(b.lits(), Some(t(6)));
    b.call_ok(proto::DisableTimeConstrainedRequest {});
    assert_eq!(b.events(), ["receive after @1 RO>RO", "receive before @6 TSO>RO"]);
}

#[test]
fn enable_time_constrained() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a], &[&b, &c]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    b.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);

    // c is ahead of its GALT: the request stays pending (8.6).
    c.tar(10);
    assert_eq!(c.events(), ["grant @10"]);
    c.constrain();
    c.expect_no_callbacks();
    c.expect_exception(proto::EnableTimeConstrainedRequest {}, RequestForTimeConstrainedPending);
    c.expect_exception(proto::DisableTimeConstrainedRequest {}, TimeConstrainedIsNotEnabled);
    expect_advance_exception(&c, Some(c.time(11)), RequestForTimeConstrainedPending);
    expect_advance_exception(&c, None, RequestForTimeConstrainedPending);
    // Until then it receives timestamp-order messages in receive order (Figure 17).
    assert!(a.send_at(fire, "early", 4).is_some());
    assert_eq!(c.events(), ["receive early @4 TSO>RO"]);
    b.expect_no_callbacks();
    // With its advance a promises nothing below 10: c is constrained at its unchanged logical time.
    a.tara(9);
    assert_eq!(a.events(), ["regulating @0", "grant @9"]);
    assert_eq!(c.events(), ["constrained @10"]);
    assert_eq!((c.now(), c.galt()), (t(10), Some(t(10))));
}

#[test]
fn disable_time_constrained_delivers_the_queue_in_receive_order() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    let (instance, position, _) = track(&a, &[&b]);
    b.expect_exception(proto::DisableTimeConstrainedRequest {}, TimeConstrainedIsNotEnabled);
    a.regulate(0);
    b.constrain();
    assert!(a.update_at(instance, &[(position, "x")], "u3", 3).is_some());
    assert!(a.send_at(fire, "f1", 1).is_some());
    a.send(chat, &[], "note");
    assert_eq!(b.events(), ["constrained @0"]);

    // All enqueued and subsequent timestamp-order messages are delivered as receive-order messages (8.7).
    b.call_ok(proto::DisableTimeConstrainedRequest {});
    assert_eq!(b.events(), ["receive note", "receive f1 @1 TSO>RO", "reflect u3 @3 TSO>RO"]);
    assert!(a.send_at(fire, "f2", 5).is_some());
    assert_eq!(b.events(), ["receive f2 @5 TSO>RO"]);
    b.expect_exception(proto::DisableTimeConstrainedRequest {}, TimeConstrainedIsNotEnabled);
    // It can become constrained again.
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.8 to 8.14: advancing logical time

#[test]
fn advance_requests_and_their_exceptions() {
    let [a, b] = integer();
    // A federate that is not time-constrained is granted at once, whatever the service (8.1.2).
    a.tar(5);
    a.tara(5);
    a.nmr(8);
    a.nmra(9);
    a.fqr(12);
    assert_eq!(a.events(), ["grant @5", "grant @5", "grant @8", "grant @9", "flush @12 olt 12"]);
    assert_eq!(a.now(), t(12));

    expect_advance_exception(&a, Some(a.time(11)), LogicalTimeAlreadyPassed);
    expect_advance_exception(&a, None, InvalidLogicalTime);
    expect_advance_exception(&a, Some(proto::LogicalTime { data: bytes([1]) }), InvalidLogicalTime);
    a.expect_no_callbacks();
    assert_eq!(a.now(), t(12), "a refused request changes nothing");

    // In the Time Advancing state: b waits behind a.
    a.regulate(1);
    b.constrain();
    b.tar(20);
    assert_eq!(b.events(), ["constrained @0"]);
    expect_advance_exception(&b, Some(b.time(20)), InTimeAdvancingState);
    expect_advance_exception(&b, Some(b.time(-1)), InTimeAdvancingState);
    expect_advance_exception(&b, None, InTimeAdvancingState);
    b.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    a.tar(20);
    assert_eq!(b.events(), ["grant @20"]);
    assert_eq!(a.events(), ["regulating @12", "grant @20"]);
}

#[test]
fn timestamp_order_across_several_senders() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&c]);
    let (instance, position, _) = track(&a, &[&c]);
    a.regulate(1);
    b.regulate(1);
    c.constrain();
    assert_eq!(c.events(), ["constrained @0"]);

    // Sent out of order by two federates.
    assert!(a.send_at(fire, "a3", 3).is_some());
    assert!(b.send_at(fire, "b2", 2).is_some());
    assert!(a.update_at(instance, &[(position, "x")], "a2", 2).is_some());
    assert!(b.send_at(fire, "b5", 5).is_some());
    assert!(a.send_at(fire, "a2bis", 2).is_some());
    c.expect_no_callbacks();
    assert_eq!((c.galt(), c.lits()), (Some(t(1)), Some(t(1))));

    // Next Message Request: granted to the next message once nothing older can arrive (8.10). Equal
    // timestamps keep the order of sending.
    c.nmr(10);
    c.expect_no_callbacks();
    a.tar(4);
    c.expect_no_callbacks();
    b.tar(4);
    assert_eq!(
        c.events(),
        ["receive b2 @2 TSO>TSO", "reflect a2 @2 TSO>TSO", "receive a2bis @2 TSO>TSO", "grant @2"]
    );
    c.nmr(10);
    assert_eq!(c.events(), ["receive a3 @3 TSO>TSO", "grant @3"]);
    c.nmr(10);
    c.expect_no_callbacks();
    assert_eq!((c.galt(), c.lits()), (Some(t(5)), Some(t(5))));
    a.tar(9);
    b.tar(9);
    assert_eq!(c.events(), ["receive b5 @5 TSO>TSO", "grant @5"]);
    // Time Advance Request: granted when the requested time is below GALT (8.8).
    c.tar(9);
    assert_eq!(c.events(), ["grant @9"]);
    // No message: Next Message Request is granted to the requested time when GALT allows it.
    c.nmr(12);
    c.expect_no_callbacks();
    a.tar(20);
    b.tar(20);
    assert_eq!(c.events(), ["grant @12"]);
    assert_eq!(a.events(), ["regulating @0", "grant @4", "grant @9", "grant @20"]);
}

#[test]
fn two_federates_leapfrog_with_positive_lookahead() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&a, &b]);
    peers(&[&a, &b], 1);
    // b could still send a message at 1: a waits.
    a.tar(1);
    a.expect_no_callbacks();
    assert_eq!(a.galt(), Some(t(1)));
    // While it waits for 1 a may send from 2 (Table 1).
    a.expect_exception(a.send_request(fire, "early", 1), InvalidLogicalTime);
    // With its own request b promises nothing below 2: both are granted.
    b.tar(1);
    assert_eq!(a.events(), ["grant @1"]);
    assert_eq!(b.events(), ["grant @1"]);

    assert!(a.send_at(fire, "a2", 2).is_some());
    assert!(b.send_at(fire, "b3", 3).is_some());
    a.tar(2);
    a.expect_no_callbacks();
    b.tar(2);
    assert_eq!(a.events(), ["grant @2"]);
    assert_eq!(b.events(), ["receive a2 @2 TSO>TSO", "grant @2"]);
    // Available: granted at GALT, with the message that is already there (8.9).
    a.tara(3);
    assert_eq!(a.events(), ["receive b3 @3 TSO>TSO", "grant @3"]);
    assert_eq!((a.now(), b.now()), (t(3), t(2)));
    assert_eq!((a.galt(), b.galt()), (Some(t(3)), Some(t(4))));
}

#[test]
fn zero_lookahead_federates_advance_with_the_available_services() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&a, &b]);
    peers(&[&a, &b], 0);
    a.tara(5);
    a.expect_no_callbacks();
    // Waiting for 5 by Time Advance Request Available, a may send at 5 (Table 1).
    assert!(a.send_at(fire, "x5", 5).is_some());
    b.tara(5);
    assert_eq!(a.events(), ["grant @5"]);
    assert_eq!(b.events(), ["receive x5 @5 TSO>TSO", "grant @5"]);

    // Time Advance Request closes time 5: each has to give up sending at 5 first (8.1.5).
    b.tar(5);
    b.expect_no_callbacks();
    b.expect_exception(b.send_request(fire, "no", 5), InvalidLogicalTime);
    a.tar(5);
    assert_eq!(a.events(), ["grant @5"]);
    assert_eq!(b.events(), ["grant @5"]);
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    assert_eq!((a.galt(), b.galt()), (Some(t(6)), Some(t(6))));

    // Next Message Request Available: nobody is deadlocked waiting for the other.
    assert!(a.send_at(fire, "y6", 6).is_some());
    a.nmra(10);
    a.expect_no_callbacks();
    b.nmra(10);
    assert_eq!(b.events(), ["receive y6 @6 TSO>TSO", "grant @6"]);
    a.expect_no_callbacks();
    // b may answer at 6: it does not, and asks again.
    assert!(b.send_at(fire, "z8", 8).is_some());
    b.nmra(10);
    assert_eq!(a.events(), ["receive z8 @8 TSO>TSO", "grant @8"]);
    b.expect_no_callbacks();
    a.nmra(10);
    assert_eq!(a.events(), ["grant @10"]);
    assert_eq!(b.events(), ["grant @10"]);
}

#[test]
fn flush_queue_request_delivers_everything() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    a.regulate(1);
    b.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["regulating @0", "constrained @0"]);
    assert!(a.send_at(fire, "m3", 3).is_some());
    let late = a.send_at(fire, "m8", 8).expect("sent in timestamp order");
    a.send(chat, &[], "note");
    b.expect_no_callbacks();

    // All queued messages; the logical time is capped by GALT (1), the optimistic logical time is the
    // smallest timestamp delivered (8.12, 8.13).
    b.fqr(10);
    assert_eq!(
        b.events(),
        ["receive note", "receive m3 @3 TSO>TSO", "receive m8 @8 TSO>TSO", "flush @1 olt 3"]
    );
    assert_eq!(b.now(), t(1));
    // The next request has to reach the optimistic logical time.
    expect_advance_exception(&b, Some(b.time(2)), InvalidLogicalTime);
    expect_advance_exception(&b, Some(b.time(0)), LogicalTimeAlreadyPassed);
    // b may send from the optimistic logical time plus its lookahead (8.1.5).
    b.expect_exception(b.send_request(fire, "early", 3), InvalidLogicalTime);
    assert!(b.send_at(fire, "ok", 4).is_some());
    // A delivered message can still be retracted by its sender (8.23).
    a.call_ok(retract(late));
    assert_eq!(b.events(), ["retract"]);

    a.tar(20);
    b.fqr(10);
    assert_eq!(b.events(), ["flush @10 olt 10"]);
    // A Time Advance Grant ends the optimistic restriction.
    b.tar(12);
    assert_eq!(b.events(), ["grant @12"]);
    b.expect_exception(b.send_request(fire, "early", 12), InvalidLogicalTime);
    assert!(b.send_at(fire, "ok", 13).is_some());
}

// ---------------------------------------------------------------------------------------------------
// 8.15 to 8.21: asynchronous delivery, queries, lookahead

#[test]
fn asynchronous_delivery_of_receive_order_messages() {
    let [a, b] = integer();
    let chat = interaction("Chat", &[&a], &[&b]);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    // Constrained, Time Granted, asynchronous delivery disabled: receive-order messages wait.
    a.send(chat, &[], "one");
    b.expect_no_callbacks();
    b.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    assert_eq!(b.events(), ["receive one"]);
    b.expect_exception(proto::EnableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyEnabled);
    a.send(chat, &[], "two");
    assert_eq!(b.events(), ["receive two"]);

    b.call_ok(proto::DisableAsynchronousDeliveryRequest {});
    b.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyDisabled);
    a.send(chat, &[], "three");
    b.expect_no_callbacks();
    // They are delivered in the Time Advancing state, before the grant.
    b.tar(0);
    assert_eq!(b.events(), ["receive three", "grant @0"]);

    // A federate that is not constrained receives at once, whatever the switch says.
    let chat = interaction("Chat", &[&b], &[&a]);
    a.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyDisabled);
    b.send(chat, &[], "four");
    assert_eq!(a.events(), ["receive four"]);
}

#[test]
fn queries_and_modify_lookahead() {
    let [a, b] = integer();
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(2);
    b.constrain();
    assert_eq!((a.now(), b.now()), (t(0), t(0)));
    assert_eq!((b.galt(), b.lits()), (Some(t(2)), Some(t(2))));
    // Without another regulating federate GALT and LITS are undefined.
    assert_eq!((a.galt(), a.lits()), (None, None));
    assert!(a.update_at(instance, &[(position, "x")], "u", 5).is_some());
    a.tar(10);
    // GALT follows the regulating federate, LITS stops at the queued message (8.1.6).
    assert_eq!((b.galt(), b.lits()), (Some(t(12)), Some(t(5))));
    assert_eq!(a.now(), t(10));
    assert_eq!(a.lookahead(), i(2));
    b.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);

    // An increase takes effect at once; a reduction as the logical time advances (8.20).
    a.modify_lookahead(4);
    assert_eq!((a.lookahead(), b.galt()), (i(4), Some(t(14))));
    a.modify_lookahead(1);
    assert_eq!((a.lookahead(), b.galt()), (i(4), Some(t(14))));
    a.tar(12);
    assert_eq!((a.lookahead(), b.galt()), (i(2), Some(t(14))));
    a.tar(20);
    assert_eq!((a.lookahead(), b.galt()), (i(1), Some(t(21))));

    let modify = |lookahead: Option<proto::LogicalTimeInterval>| proto::ModifyLookaheadRequest { lookahead };
    b.expect_exception(modify(Some(interval_i64(1))), TimeRegulationIsNotEnabled);
    b.expect_exception(modify(None), TimeRegulationIsNotEnabled);
    a.expect_exception(modify(Some(interval_i64(-1))), InvalidLookahead);
    a.expect_exception(modify(None), InvalidLookahead);
    assert_eq!(a.lookahead(), i(1));

    // In the Time Advancing state: a regulating and constrained federate that waits.
    let [a, b] = integer();
    peers(&[&a, &b], 1);
    a.tar(5);
    a.expect_no_callbacks();
    a.expect_exception(modify(Some(interval_i64(3))), InTimeAdvancingState);
    a.expect_exception(modify(None), InTimeAdvancingState);
    assert_eq!(a.lookahead(), i(1));
}

// ---------------------------------------------------------------------------------------------------
// 8.22, 8.23: retraction

#[test]
fn retract_before_and_after_delivery() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a, &c], &[&b, &c]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    // b queues the message; c, not constrained, receives it at once with its retraction handle.
    let handle = a.send_at(fire, "shot", 5).expect("sent in timestamp order");
    let received: proto::ReceiveInteractionWithTime = c.expect();
    assert_eq!(received.optional_retraction, Some(handle.to_proto()));
    assert_eq!((received.sent_order_type, received.received_order_type), (TSO, RO));
    b.expect_no_callbacks();

    b.expect_exception(retract(handle), TimeRegulationIsNotEnabled);
    b.expect_exception(proto::RetractRequest { retraction: None }, TimeRegulationIsNotEnabled);
    a.expect_exception(retract(MessageRetractionHandle(77)), InvalidMessageRetractionHandle);
    a.expect_exception(proto::RetractRequest { retraction: None }, InvalidMessageRetractionHandle);
    let malformed = proto::MessageRetractionHandle { data: bytes([1]) };
    a.expect_exception(proto::RetractRequest { retraction: Some(malformed) }, InvalidMessageRetractionHandle);
    c.expect_no_callbacks();

    a.call_ok(retract(handle));
    let request: proto::RequestRetraction = c.expect();
    assert_eq!(request.retraction, Some(handle.to_proto()));
    a.expect_exception(retract(handle), MessageCanNoLongerBeRetracted);
    // The copy that was queued for b is never delivered.
    a.tar(10);
    b.tar(9);
    assert_eq!(b.events(), ["grant @9"]);

    // A message can be retracted only while its timestamp is beyond logical time plus lookahead.
    let late = a.send_at(fire, "late", 11).expect("sent in timestamp order");
    a.expect_exception(retract(late), MessageCanNoLongerBeRetracted);
    assert_eq!(c.events(), ["receive late @11 TSO>RO"]);
    // The handle of a message another federate sent is not a handle of a.
    c.regulate(1);
    let other = c.send_at(fire, "other", 15).expect("sent in timestamp order");
    a.expect_exception(retract(other), InvalidMessageRetractionHandle);
    c.call_ok(retract(other));
}

// ---------------------------------------------------------------------------------------------------
// 8.24 to 8.26: order types

#[test]
fn change_attribute_order_type() {
    let [a, b] = integer();
    let (instance, position, label) = track(&a, &[&b]);
    a.regulate(1);
    let change = |instance: ObjectInstanceHandle, attributes: &[AttributeHandle], order: i32| {
        proto::ChangeAttributeOrderTypeRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(convert::encode_handle_set(attributes.iter().copied())),
            order_type: order,
        }
    };
    // Label prefers receive order in the FOM.
    assert_eq!(a.update_at(instance, &[(label, "x")], "l1", 5), None);
    assert_eq!(b.events(), ["reflect l1 @5 RO>RO"]);
    a.call_ok(change(instance, &[label], TSO));
    assert!(a.update_at(instance, &[(label, "y")], "l2", 5).is_some());
    assert_eq!(b.events(), ["reflect l2 @5 TSO>RO"]);
    a.expect_exception(a.update_request(instance, &[(label, "y")], "early", 0), InvalidLogicalTime);
    // Both in receive order: one passel, and no constraint on the timestamp.
    a.call_ok(change(instance, &[position, label], RO));
    assert_eq!(a.update_at(instance, &[(position, "p"), (label, "z")], "l3", 0), None);
    assert_eq!(b.events(), ["reflect l3 @0 RO>RO"]);

    let unknown = AttributeHandle(9999);
    a.expect_exception(change(ObjectInstanceHandle(99), &[unknown], RO), ObjectInstanceNotKnown);
    a.expect_exception(change(instance, &[position, unknown], RO), AttributeNotDefined);
    b.expect_exception(change(instance, &[position], RO), AttributeNotOwned);
    b.expect_exception(change(instance, &[unknown], 7), AttributeNotDefined);
    // No exception is listed for a value that is not an order type.
    assert_eq!(a.call_err(change(instance, &[position], 7)).kind, RTIinternalError);
}

#[test]
fn change_default_attribute_order_type() {
    let [a, b] = integer();
    let (first, position, _) = track(&a, &[&b]);
    b.publish("Track", &["Position"]);
    a.regulate(1);
    b.regulate(1);
    let class = a.object_class("Track");
    let change = |class: ObjectClassHandle, attributes: &[AttributeHandle], order: i32| {
        proto::ChangeDefaultAttributeOrderTypeRequest {
            the_object_class: Some(class.to_proto()),
            attributes: Some(convert::encode_handle_set(attributes.iter().copied())),
            order_type: order,
        }
    };
    a.call_ok(change(class, &[position], RO));
    // The instance attributes a owns already keep their order type.
    assert!(a.update_at(first, &[(position, "p")], "old", 5).is_some());
    // The ones it comes to own from now on get the new default.
    let second = a.register("Track");
    assert_eq!(a.update_at(second, &[(position, "p")], "new", 5), None);
    // The defaults of the other federates are their own.
    let third = b.register("Track");
    assert!(b.update_at(third, &[(position, "p")], "other", 5).is_some());

    let unknown = AttributeHandle(9999);
    a.expect_exception(change(ObjectClassHandle(9999), &[unknown], RO), ObjectClassNotDefined);
    a.expect_exception(change(class, &[position, unknown], RO), AttributeNotDefined);
    assert_eq!(a.call_err(change(class, &[position], 7)).kind, RTIinternalError);
}

#[test]
fn change_interaction_order_type() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[]);
    let chat = interaction("Chat", &[&a], &[]);
    a.regulate(1);
    b.regulate(1);
    let change = |class: InteractionClassHandle, order: i32| proto::ChangeInteractionOrderTypeRequest {
        interaction_class: Some(class.to_proto()),
        order_type: order,
    };
    // Chat prefers receive order in the FOM, Fire timestamp order.
    assert_eq!(a.send_at(chat, "c1", 0), None);
    a.call_ok(change(chat, TSO));
    assert!(a.send_at(chat, "c2", 5).is_some());
    a.expect_exception(a.send_request(chat, "c3", 0), InvalidLogicalTime);
    a.call_ok(change(fire, RO));
    assert_eq!(a.send_at(fire, "f1", 0), None);
    // For the invoking federate only.
    assert!(b.send_at(fire, "f2", 5).is_some());

    a.expect_exception(change(InteractionClassHandle(9999), RO), InteractionClassNotDefined);
    b.expect_exception(change(chat, RO), InteractionClassNotPublished);
    b.expect_exception(change(chat, 7), InteractionClassNotPublished);
    assert_eq!(a.call_err(change(chat, 7)).kind, RTIinternalError);
}

// ---------------------------------------------------------------------------------------------------
// messages: order types, passels, timestamps (8.1.3 to 8.1.5, 6.10, 6.12, 12.10)

#[test]
fn an_update_is_one_message_per_passel() {
    let [a, b, c] = integer();
    let (instance, position, label) = track(&a, &[&b, &c]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);

    // Position goes in timestamp order, Label in receive order: two messages (6.10, 8.1.3). The
    // retraction handle of the service is the one of the timestamp-order message (8.1.10 c).
    let handle =
        a.update_at(instance, &[(position, "p"), (label, "l")], "both", 5).expect("one passel in TSO");
    let reflects: Vec<proto::ReflectAttributeValuesWithTime> = c.take();
    assert_eq!(reflects.len(), 2);
    let passel = |sent: i32| reflects.iter().find(|r| r.sent_order_type == sent).expect("a passel");
    assert_eq!(values_of(&passel(RO).attribute_values), BTreeMap::from([(label, "l".to_owned())]));
    assert_eq!(values_of(&passel(TSO).attribute_values), BTreeMap::from([(position, "p".to_owned())]));
    assert_eq!(passel(RO).optional_retraction, None);
    assert_eq!(passel(TSO).optional_retraction, Some(handle.to_proto()));
    assert_eq!((passel(RO).received_order_type, passel(TSO).received_order_type), (RO, RO));

    // b is constrained: the receive-order message with its next request, the timestamp-order message
    // when its logical time gets there.
    b.expect_no_callbacks();
    b.tar(0);
    assert_eq!(b.events(), ["reflect both @5 RO>RO", "grant @0"]);
    a.tar(9);
    b.tar(6);
    let callbacks = b.callbacks();
    let lines: Vec<String> = callbacks.iter().map(|callback| b.show(callback)).collect();
    assert_eq!(lines, ["reflect both @5 TSO>TSO", "grant @6"]);
    let Callback::ReflectAttributeValuesWithTime(reflect) = &callbacks[0] else { unreachable!() };
    assert_eq!(values_of(&reflect.attribute_values), BTreeMap::from([(position, "p".to_owned())]));
    assert_eq!(reflect.optional_retraction, Some(handle.to_proto()));

    // Without a timestamp everything is sent in receive order: one message, without time arguments.
    a.update(instance, &[(position, "p2"), (label, "l2")], "plain");
    let plain: proto::ReflectAttributeValues = c.expect();
    assert_eq!(values_of(&plain.attribute_values).len(), 2);
}

#[test]
fn callbacks_have_time_arguments_only_for_messages_with_a_timestamp() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);

    // Without a timestamp: receive order and the callbacks without time arguments (12.10), also
    // between a regulating and a constrained federate. They wait for the Time Advancing state.
    a.update(instance, &[(position, "p")], "plain");
    a.send(fire, &[], "shot");
    b.expect_no_callbacks();
    b.tara(0);
    assert_eq!(b.events(), ["reflect plain", "receive shot", "grant @0"]);

    // With a timestamp, in receive order: time arguments, no retraction handle, and the timestamp has
    // no bearing on the delivery.
    assert_eq!(a.send_at(chat, "chat", 0), None);
    b.tara(0);
    assert_eq!(b.events(), ["receive chat @0 RO>RO", "grant @0"]);

    // A deletion without timestamp takes effect at once; the constrained receiver is told when it is
    // eligible for receive-order messages.
    a.delete(instance, "gone");
    a.expect_exception(a.update_request(instance, &[(position, "p")], "late", 5), ObjectInstanceNotKnown);
    b.expect_no_callbacks();
    b.tara(0);
    assert_eq!(b.events(), ["remove gone", "grant @0"]);
}

#[test]
fn timestamps_of_sent_messages_are_validated() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    let (instance, position, label) = track(&a, &[&b]);
    // Not time-regulating: any timestamp, in receive order.
    assert_eq!(a.update_at(instance, &[(position, "p")], "free", -5), None);
    assert_eq!(b.events(), ["reflect free @-5 RO>RO"]);

    a.regulate(2);
    // A timestamp-order message cannot be below logical time plus lookahead (8.1.5).
    a.expect_exception(a.update_request(instance, &[(position, "p")], "bad", 1), InvalidLogicalTime);
    a.expect_exception(
        a.update_request(instance, &[(position, "p"), (label, "l")], "bad", 1),
        InvalidLogicalTime,
    );
    a.expect_exception(a.send_request(fire, "bad", 1), InvalidLogicalTime);
    a.expect_exception(a.delete_request(instance, "bad", 1), InvalidLogicalTime);
    let mut malformed = a.send_request(fire, "bad", 5);
    malformed.time = None;
    a.expect_exception(malformed, InvalidLogicalTime);
    b.expect_no_callbacks();
    // Data that prefers receive order is not constrained.
    assert_eq!(a.update_at(instance, &[(label, "l")], "label", 1), None);
    assert_eq!(a.send_at(chat, "chat", 1), None);
    assert_eq!(b.events(), ["reflect label @1 RO>RO", "receive chat @1 RO>RO"]);
    // The other exceptions have precedence.
    a.expect_exception(
        a.update_request(instance, &[(AttributeHandle(9999), "x")], "bad", 1),
        AttributeNotDefined,
    );
    b.expect_exception(b.update_request(instance, &[(position, "x")], "bad", 1), AttributeNotOwned);
    b.expect_exception(b.send_request(fire, "bad", 1), InteractionClassNotPublished);
    b.expect_exception(b.delete_request(instance, "bad", 1), DeletePrivilegeNotHeld);
    // At the bound it is valid, and nothing was left behind by the refused services.
    assert!(a.update_at(instance, &[(position, "p")], "ok", 2).is_some());
    assert!(a.send_at(fire, "ok", 2).is_some());
    assert_eq!(b.events(), ["reflect ok @2 TSO>RO", "receive ok @2 TSO>RO"]);
}

#[test]
fn queued_messages_are_filtered_with_the_subscriptions_at_delivery() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let salvo = interaction("Fire.Salvo", &[&a], &[&b]);
    let (instance, position, _) = track(&a, &[&b]);
    let (target, rounds) = (a.parameter(fire, "Target"), a.parameter(salvo, "Rounds"));
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);

    a.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(salvo.to_proto()),
        parameter_values: Some(parameter_values([(target.0, "hill"), (rounds.0, "3")])),
        user_supplied_tag: bytes("salvo"),
        time: Some(a.time(3)),
    });
    assert!(a.send_at(fire, "fire", 3).is_some());
    assert!(a.update_at(instance, &[(position, "p")], "moved", 4).is_some());
    // While they wait b changes its subscriptions (8.1.8).
    b.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(salvo.to_proto()) });
    b.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(b.object_class("Track").to_proto()),
        attributes: Some(convert::encode_handle_set([position])),
    });
    a.tar(9);
    b.tar(8);
    let callbacks = b.callbacks();
    let lines: Vec<String> = callbacks.iter().map(|callback| b.show(callback)).collect();
    // The salvo is received as a Fire with the parameters of Fire; the update of Position is dropped.
    assert_eq!(lines, ["receive salvo @3 TSO>TSO", "receive fire @3 TSO>TSO", "grant @8"]);
    let Callback::ReceiveInteractionWithTime(promoted) = &callbacks[0] else { unreachable!() };
    assert_eq!(interaction_of(&promoted.interaction_class), fire);
    assert_eq!(parameters_of(&promoted.parameter_values), BTreeMap::from([(target, "hill".to_owned())]));

    // Not subscribed at all any more: the queued interaction is dropped.
    assert!(a.send_at(fire, "later", 12).is_some());
    b.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(fire.to_proto()) });
    a.tar(20);
    b.tar(15);
    assert_eq!(b.events(), ["grant @15"]);
}

// ---------------------------------------------------------------------------------------------------
// deletions in timestamp order (6.16, 6.17, 8.22)

#[test]
fn a_deletion_in_timestamp_order_takes_effect_at_its_timestamp() {
    let [a, b, c] = integer();
    let class = a.publish("Track", &["Position", "Label"]);
    b.subscribe("Track", &["Position", "Label"]);
    c.subscribe("Track", &["Position", "Label"]);
    let instance = a.register_named("Track", "t1");
    let position = a.attribute(class, "Position");
    assert_eq!((b.events(), c.events()), (vec!["discover".to_owned()], vec!["discover".to_owned()]));
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);

    let handle = a.delete_at(instance, "bye", 5).expect("sent in timestamp order");
    // c is not constrained: it receives the removal at once, in receive order, and the instance is
    // gone for it. b will receive it at 5.
    let removal: proto::RemoveObjectInstanceWithTime = c.expect();
    assert_eq!(removal.optional_retraction, Some(handle.to_proto()));
    assert_eq!((removal.sent_order_type, removal.received_order_type), (TSO, RO));
    assert_eq!(federate_of(&removal.producing_federate), a.handle);
    b.expect_no_callbacks();

    // The deleter knows the instance until it reaches 5 and may update it up to 5 (6.16.4 c, 6.10.3 i).
    assert!(a.update_at(instance, &[(position, "p4")], "p4", 4).is_some());
    a.expect_exception(a.update_request(instance, &[(position, "p6")], "p6", 6), InvalidLogicalTime);
    a.expect_exception(a.delete_request(instance, "again", 7), InvalidLogicalTime);
    c.expect_no_callbacks();
    // Nobody discovers it any more, and its name is still in use.
    c.call_ok(proto::UnsubscribeObjectClassRequest { object_class: Some(class.to_proto()) });
    c.subscribe("Track", &["Position"]);
    c.expect_no_callbacks();
    let again = proto::RegisterObjectInstanceWithNameRequest {
        object_class: Some(class.to_proto()),
        object_instance_name: "t1".to_owned(),
    };
    a.expect_exception(again.clone(), ObjectInstanceNameInUse);

    a.tar(9);
    assert_eq!(a.events(), ["regulating @0", "grant @9"]);
    a.expect_exception(a.update_request(instance, &[(position, "p")], "late", 10), ObjectInstanceNotKnown);
    b.tar(9);
    assert_eq!(b.events(), ["reflect p4 @4 TSO>TSO", "remove bye @5 TSO>TSO", "grant @9"]);
    // Nobody knows the instance any more: it has left the federation execution.
    a.call_ok(again);
    assert_eq!(c.events(), ["discover"]);
}

#[test]
fn retracting_a_deletion_reconstitutes_the_object_instance() {
    let [a, b, c] = integer();
    let (instance, position, _) = track(&a, &[&b, &c]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    let handle = a.delete_at(instance, "bye", 5).expect("sent in timestamp order");
    assert_eq!(c.events(), ["remove bye @5 TSO>RO"]);

    a.call_ok(retract(handle));
    // c received the removal: it is asked to retract it, and knows the instance again. The copy queued
    // for b is gone: b never hears of the deletion.
    assert_eq!(c.events(), ["retract"]);
    assert!(a.update_at(instance, &[(position, "p")], "p2", 2).is_some());
    assert_eq!(c.events(), ["reflect p2 @2 TSO>RO"]);
    a.tar(9);
    b.tar(8);
    assert_eq!(b.events(), ["reflect p2 @2 TSO>TSO", "grant @8"]);
    // a knows and owns it beyond 5.
    assert!(a.update_at(instance, &[(position, "p")], "p10", 10).is_some());
    a.expect_exception(retract(handle), MessageCanNoLongerBeRetracted);
    // It can be deleted again.
    assert!(a.delete_at(instance, "really", 12).is_some());
    assert_eq!(c.events(), ["reflect p10 @10 TSO>RO", "remove really @12 TSO>RO"]);
}

#[test]
fn a_scheduled_deletion_and_disabling_time_management() {
    let [a, b] = integer();
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    assert!(a.delete_at(instance, "bye", 5).is_some());
    // Disable Time Regulation: the instance is unknown to the deleter at once (6.16.4 c 2).
    a.call_ok(proto::DisableTimeRegulationRequest {});
    a.expect_exception(a.update_request(instance, &[(position, "p")], "late", 3), ObjectInstanceNotKnown);
    b.expect_no_callbacks();
    // Disable Time Constrained: the queued removal arrives in receive order (8.7).
    b.call_ok(proto::DisableTimeConstrainedRequest {});
    assert_eq!(b.events(), ["remove bye @5 TSO>RO"]);
}

#[test]
fn a_removal_delivered_by_a_flush_takes_effect_at_its_timestamp() {
    let [a, b] = integer();
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    assert!(a.delete_at(instance, "bye", 5).is_some());
    b.fqr(9);
    assert_eq!(b.events(), ["remove bye @5 TSO>TSO", "flush @1 olt 5"]);
    // b has not reached 5: it still knows the instance (6.17.4 c). The probe is a service that tells
    // a known instance from an unknown one.
    let probe = proto::ChangeAttributeOrderTypeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(convert::encode_handle_set([position])),
        order_type: RO,
    };
    b.expect_exception(probe.clone(), AttributeNotOwned);
    a.tar(9);
    b.tar(5);
    assert_eq!(b.events(), ["grant @5"]);
    b.expect_exception(probe, ObjectInstanceNotKnown);
}

// ---------------------------------------------------------------------------------------------------
// federates that come and go, switches, time representations

#[test]
fn a_late_joiner_becomes_regulating_behind_the_constrained_federates() {
    let (world, [a, b]) = world(TimeKind::Integer64, false);
    let fire = interaction("Fire", &[&a], &[&b]);
    peers(&[&a, &b], 1);
    a.tar(10);
    b.tar(10);
    assert_eq!((a.events(), b.events()), (vec!["grant @10".to_owned()], vec!["grant @10".to_owned()]));
    assert!(a.send_at(fire, "a15", 15).is_some());

    // Both were promised nothing up to and including 10: time plus lookahead has to reach 11 (8.2).
    let c = world.join("C");
    assert_eq!(c.now(), t(0));
    c.regulate(2);
    assert_eq!(c.events(), ["regulating @9"]);
    assert_eq!(c.now(), t(9));
    c.publish_interaction("Fire");
    c.expect_exception(c.send_request(fire, "early", 10), InvalidLogicalTime);
    assert!(c.send_at(fire, "c11", 11).is_some());
    // Constrained at its own time: the others are ahead of it (8.6).
    c.constrain();
    assert_eq!(c.events(), ["constrained @9"]);
    assert_eq!((c.galt(), a.galt()), (Some(t(11)), Some(t(11))));
    // It did not get what was sent before it subscribed.
    c.subscribe_interaction("Fire");
    c.tar(10);
    assert_eq!(c.events(), ["grant @10"]);
    // The message of the late joiner arrives in order with the older one.
    a.tara(12);
    c.tara(12);
    b.tar(15);
    assert_eq!(b.events(), ["receive c11 @11 TSO>TSO"]);
    a.tar(15);
    c.tar(15);
    assert_eq!(b.events(), ["receive a15 @15 TSO>TSO", "grant @15"]);

    // A zero lookahead late joiner starts where nothing has been promised away.
    let d = world.join("D");
    d.regulate(0);
    assert_eq!(d.events(), ["regulating @16"]);
}

#[test]
fn a_resigning_regulating_federate_unblocks_the_others() {
    let (_, [a, b, c]) = world(TimeKind::Integer64, true);
    let fire = interaction("Fire", &[&a], &[&b, &c]);
    a.regulate(1);
    b.constrain();
    c.constrain();
    assert!(a.send_at(fire, "m4", 4).is_some());
    b.tar(10);
    c.nmr(20);
    assert_eq!(
        (b.events(), c.events()),
        (vec!["constrained @0".to_owned()], vec!["constrained @0".to_owned()])
    );

    a.resign(proto::ResignAction::NoAction);
    // The messages it sent are still delivered; nobody regulates any more, and the Non-Regulated Grant
    // switch of this federation execution is enabled.
    assert_eq!(b.events(), ["receive m4 @4 TSO>TSO", "grant @10"]);
    assert_eq!(c.events(), ["receive m4 @4 TSO>TSO", "grant @4"]);
    assert_eq!((b.galt(), c.galt()), (None, None));
}

#[test]
fn a_lost_regulating_federate_unblocks_the_others() {
    let [a, b, d] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.regulate(1);
    d.regulate(1);
    d.tar(20);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    assert!(a.send_at(fire, "m4", 4).is_some());
    b.tar(10);
    b.expect_no_callbacks();
    assert_eq!(b.galt(), Some(t(1)));

    a.lose("cable cut");
    assert_eq!(b.events(), ["receive m4 @4 TSO>TSO", "grant @10"]);
    assert_eq!(b.galt(), Some(t(21)));
    // The last regulating federate leaves: with the Non-Regulated Grant switch disabled nobody is
    // granted beyond its logical time any more (8.1.6).
    d.resign(proto::ResignAction::NoAction);
    assert_eq!(b.galt(), None);
    b.tar(18);
    b.expect_no_callbacks();
    b.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(b.time(18)) }, InTimeAdvancingState);
}

#[test]
fn non_regulated_grant_switch() {
    // Disabled, the default: without a regulating federate a constrained federate stays where it is.
    let [a, b] = integer();
    assert!(!a.call_ok(proto::GetNonRegulatedGrantSwitchRequest {}).result);
    a.constrain();
    a.tar(5);
    assert_eq!(a.events(), ["constrained @0"]);
    assert_eq!(a.galt(), None);
    b.regulate(1);
    b.tar(5);
    assert_eq!(a.events(), ["grant @5"]);
    // The degenerate case of 8.1.6: a single regulating and constrained federate.
    let [alone] = integer();
    alone.regulate(1);
    alone.constrain();
    alone.tar(5);
    assert_eq!(alone.events(), ["regulating @0", "constrained @0"]);

    // Enabled: any advance is granted while GALT is undefined.
    let (_, [c]) = world(TimeKind::Integer64, true);
    assert!(c.call_ok(proto::GetNonRegulatedGrantSwitchRequest {}).result);
    c.regulate(1);
    c.constrain();
    c.tar(7);
    c.nmr(9);
    c.fqr(11);
    assert_eq!(c.events(), ["regulating @0", "constrained @0", "grant @7", "grant @9", "flush @11 olt 11"]);
}

#[test]
fn float_time_with_epsilon_at_zero_lookahead() {
    let (_, [a, b]) = world(TimeKind::Float64, false);
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(0.5);
    b.constrain();
    assert_eq!(
        (a.events(), b.events()),
        (vec!["regulating @0".to_owned()], vec!["constrained @0".to_owned()])
    );
    assert_eq!(b.galt(), Some(LogicalTime::Float64(0.5)));

    assert!(a.update_at(instance, &[(position, "p")], "u", 1.25).is_some());
    a.expect_exception(a.update_request(instance, &[(position, "p")], "early", 0.25), InvalidLogicalTime);
    b.tar(1.0);
    b.expect_no_callbacks();
    a.tar(0.75);
    assert_eq!(b.events(), ["grant @1"]);
    b.nmr(2.0);
    b.expect_no_callbacks();
    a.tara(1.0);
    assert_eq!(b.events(), ["reflect u @1.25 TSO>TSO", "grant @1.25"]);

    // With zero lookahead, after Time Advance Request the next timestamp is the next representable
    // value (8.1.5, 12.4).
    a.modify_lookahead(0.0);
    a.tar(2.0);
    assert_eq!(a.lookahead(), LogicalTimeInterval::Float64(0.0));
    a.expect_exception(a.update_request(instance, &[(position, "p")], "at", 2.0), InvalidLogicalTime);
    let next = 2.0f64.next_up();
    assert_eq!(b.galt(), Some(LogicalTime::Float64(next)));
    assert!(a.update_at(instance, &[(position, "p")], "next", next).is_some());
    b.tara(next);
    assert_eq!(b.events(), [format!("reflect next @{next} TSO>TSO"), format!("grant @{next}")]);
    assert_eq!(b.now(), LogicalTime::Float64(next));
}

// ---------------------------------------------------------------------------------------------------
// directed interactions (6.14, 6.15)

#[test]
fn directed_interactions_are_messages_like_the_others() {
    let [a, b, c] = integer();
    let (instance, _, _) = track(&a, &[&b, &c]);
    let (fire, chat) = (b.interaction_class("Fire"), b.interaction_class("Chat"));
    let class = Some(b.object_class("Track").to_proto());
    let both = Some(convert::encode_handle_set([fire, chat]));
    b.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: class.clone(),
        interaction_classes: both.clone(),
    });
    // a owns the attributes of the instance and subscribes by ownership, c universally.
    a.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: class.clone(),
        interaction_classes: both,
    });
    c.call_ok(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
        object_class: class.clone(),
        interaction_classes: Some(convert::encode_handle_set([fire])),
    });
    b.regulate(1);
    a.constrain();
    assert_eq!(
        (a.events(), b.events()),
        (vec!["constrained @0".to_owned()], vec!["regulating @0".to_owned()])
    );
    let send = |class: InteractionClassHandle, tag: &str, time: Option<proto::LogicalTime>| {
        proto::SendDirectedInteractionWithTimeRequest {
            interaction_class: Some(class.to_proto()),
            object_instance: Some(instance.to_proto()),
            parameter_values: Some(parameter_values::<&str>([])),
            user_supplied_tag: bytes(tag),
            time,
        }
    };

    // The timestamp is validated like the one of Send Interaction (6.12), after the other checks.
    b.expect_exception(send(fire, "early", Some(b.time(0))), InvalidLogicalTime);
    b.expect_exception(send(fire, "none", None), InvalidLogicalTime);
    c.expect_exception(send(fire, "early", Some(c.time(0))), InteractionClassNotPublished);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
    // Chat prefers receive order: no constraint on the timestamp, no retraction handle.
    assert_eq!(retraction_of(b.call_ok(send(chat, "c0", Some(b.time(0)))).result), None);
    let first =
        retraction_of(b.call_ok(send(fire, "d5", Some(b.time(5)))).result).expect("in timestamp order");
    let second =
        retraction_of(b.call_ok(send(fire, "d3", Some(b.time(3)))).result).expect("in timestamp order");
    assert_ne!(first, second);
    // c is not constrained: at once, in receive order, with the retraction handles.
    let received: Vec<proto::ReceiveDirectedInteractionWithTime> = c.take();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].optional_retraction, Some(first.to_proto()));
    assert_eq!((received[0].sent_order_type, received[0].received_order_type), (TSO, RO));
    assert_eq!(instance_of(&received[0].object_instance), instance);
    // a is constrained: the receive-order message with its next request, the others in timestamp order.
    a.expect_no_callbacks();
    a.tar(0);
    assert_eq!(a.events(), ["directed c0 @0 RO>RO", "grant @0"]);
    b.tar(4);
    a.tar(4);
    assert_eq!(a.events(), ["directed d3 @3 TSO>TSO", "grant @4"]);

    // A queued directed interaction can be retracted (8.22) like any timestamp-order message.
    let third =
        retraction_of(b.call_ok(send(fire, "d9", Some(b.time(9)))).result).expect("in timestamp order");
    assert_eq!(c.events(), ["directed d9 @9 TSO>RO"]);
    b.call_ok(retract(third));
    assert_eq!(c.events(), ["retract"]);
    b.tar(6);
    a.tar(6);
    assert_eq!(a.events(), ["directed d5 @5 TSO>TSO", "grant @6"]);
    b.expect_exception(send(fire, "early", Some(b.time(6))), InvalidLogicalTime);

    // What waits in a queue is filtered with the subscriptions of the moment of its delivery (8.1.8).
    assert!(retraction_of(b.call_ok(send(fire, "d8", Some(b.time(8)))).result).is_some());
    assert_eq!(c.events(), ["directed d8 @8 TSO>RO"]);
    a.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsRequest { object_class: class });
    b.tar(20);
    a.tar(15);
    assert_eq!(a.events(), ["grant @15"]);
}

/// 8.26 changes the order type of the interactions sent with Send Interaction and Send Interaction With
/// Regions, and names no other service; 6.14 speaks of the preferred order type of the class without
/// saying whether that change reaches it. Here it does not: a directed interaction keeps the order type
/// of the FDD, while a plain interaction of the same class follows the change.
#[test]
fn a_directed_interaction_keeps_the_order_type_of_the_fdd() {
    let [a, b] = integer();
    let (instance, _, _) = track(&a, &[&b]);
    // Fire prefers timestamp order in the FOM, Chat receive order.
    let (fire, chat) = (interaction("Fire", &[&b], &[]), interaction("Chat", &[&b], &[]));
    let class = Some(b.object_class("Track").to_proto());
    let both = Some(convert::encode_handle_set([fire, chat]));
    b.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: class.clone(),
        interaction_classes: both.clone(),
    });
    // a owns the attributes of the instance and is not constrained: it receives at once.
    a.call_ok(proto::SubscribeObjectClassDirectedInteractionsRequest {
        object_class: class,
        interaction_classes: both,
    });
    b.regulate(1);
    assert_eq!(b.events(), ["regulating @0"]);
    for (class, order) in [(fire, RO), (chat, TSO)] {
        b.call_ok(proto::ChangeInteractionOrderTypeRequest {
            interaction_class: Some(class.to_proto()),
            order_type: order,
        });
    }
    // Send Interaction follows the change: no retraction handle in receive order.
    assert_eq!(b.send_at(fire, "plain fire", 5), None);
    assert!(b.send_at(chat, "plain chat", 5).is_some());
    // Send Directed Interaction keeps the order types of the FOM.
    let send = |class: InteractionClassHandle, tag: &str| proto::SendDirectedInteractionWithTimeRequest {
        interaction_class: Some(class.to_proto()),
        object_instance: Some(instance.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        user_supplied_tag: bytes(tag),
        time: Some(b.time(5)),
    };
    assert!(retraction_of(b.call_ok(send(fire, "fire")).result).is_some(), "timestamp order");
    assert_eq!(retraction_of(b.call_ok(send(chat, "chat")).result), None, "receive order");
    assert_eq!(a.events(), ["directed fire @5 TSO>RO", "directed chat @5 RO>RO"]);
}

// ---------------------------------------------------------------------------------------------------
// federation save and restore with time management (4.19, 4.20, 4.1.1)

fn save_at(label: &str, time: Option<proto::LogicalTime>) -> proto::RequestFederationSaveWithTimeRequest {
    proto::RequestFederationSaveWithTimeRequest { label: label.to_owned(), time }
}

#[test]
fn request_federation_save_with_a_timestamp() {
    let [a, b, c] = integer();
    // Nobody is time-regulating: no federate can use a timestamp, whatever it is (4.19).
    a.expect_exception(save_at("S", Some(a.time(5))), FederateUnableToUseTime);
    a.expect_exception(save_at("S", None), FederateUnableToUseTime);
    a.regulate(2);
    b.constrain();
    assert_eq!(
        (a.events(), b.events()),
        (vec!["regulating @0".to_owned()], vec!["constrained @0".to_owned()])
    );
    // A time-regulating federate: a timestamp it may send in timestamp order, from 0 + 2 on.
    a.expect_exception(save_at("S", Some(a.time(1))), LogicalTimeAlreadyPassed);
    a.expect_exception(save_at("S", None), InvalidLogicalTime);
    a.expect_exception(save_at("S", Some(proto::LogicalTime { data: bytes([1]) })), InvalidLogicalTime);
    // The others have a GALT, 2: a timestamp beyond it.
    b.expect_exception(save_at("S", Some(b.time(2))), LogicalTimeAlreadyPassed);
    c.expect_exception(save_at("S", Some(c.time(2))), LogicalTimeAlreadyPassed);
    c.call_ok(save_at("S", Some(c.time(3))));
    // A new request replaces the outstanding one.
    a.call_ok(save_at("T", Some(a.time(2))));
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }

    // b asks for 2: the grant is possible once a promises nothing below 3, and it waits behind the save.
    b.tar(2);
    b.expect_no_callbacks();
    a.tar(1);
    assert_eq!(a.events(), ["grant @1", "initiate save T @2"]);
    assert_eq!(b.events(), ["initiate save T @2"]);
    assert_eq!(c.events(), ["initiate save T @2"]);
    c.expect_exception(save_at("U", Some(c.time(9))), SaveInProgress);
    b.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(b.time(3)) }, SaveInProgress);
    for federate in [&a, &b, &c] {
        federate.save_own_state();
    }
    assert_eq!(a.events(), ["saved"]);
    assert_eq!(b.events(), ["saved", "grant @2"]);
    assert_eq!(c.events(), ["saved"]);
    assert_eq!(b.now(), t(2));
}

#[test]
fn a_timed_save_must_be_after_every_constrained_federates_time_position() {
    let [a, b] = integer();
    a.regulate(1);
    b.constrain();
    a.tar(4);
    b.tara(5);
    assert_eq!(a.events(), ["regulating @0", "grant @4"]);
    assert_eq!(b.events(), ["constrained @0", "grant @5"]);

    a.call_ok(save_at("future", Some(a.time(6))));
    // @5 is still a valid TSO send timestamp for A, but no longer a valid save time.
    a.expect_exception(save_at("atB", Some(a.time(5))), LogicalTimeAlreadyPassed);
    a.tar(6);
    assert_eq!(a.events(), ["grant @6"]);
    b.tar(6);
    assert_eq!(a.events(), ["initiate save future @6"]);
    assert_eq!(b.events(), ["initiate save future @6"]);
}

#[test]
fn a_save_with_timestamp_is_initiated_when_the_federates_reach_it() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    peers(&[&a, &b], 1);
    for (name, time) in [("m3", 3), ("m5", 5), ("m7", 7)] {
        assert!(a.send_at(fire, name, time).is_some());
    }
    a.call_ok(save_at("S", Some(a.time(5))));
    // Nobody is instructed: a and b are not in the Time Advancing state, and c waits for them (4.19).
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
    // An advance that stays before the save is granted as ever.
    a.tar(2);
    b.tar(2);
    assert_eq!((a.events(), b.events()), (vec!["grant @2".to_owned()], vec!["grant @2".to_owned()]));
    // a waits for 10, beyond the save, but b could still send it a message up to 5.
    a.tar(10);
    b.nmr(10);
    assert_eq!(b.events(), ["receive m3 @3 TSO>TSO", "grant @3"]);
    a.expect_no_callbacks();
    c.expect_no_callbacks();

    // b receives the message at 5 and waits for the grant to 5: it has everything up to the save and
    // its next grant is not before it. So has a, with b promising nothing below 6; c follows the two.
    b.nmr(10);
    assert_eq!(b.events(), ["receive m5 @5 TSO>TSO", "initiate save S @5"]);
    assert_eq!(a.events(), ["initiate save S @5"]);
    assert_eq!(c.events(), ["initiate save S @5"]);
    a.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(a.time(11)) }, SaveInProgress);
    a.expect_exception(a.send_request(fire, "late", 12), SaveInProgress);
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
        federate.save_own_state();
    }
    // The grants the save held back follow Federation Saved † (4.1.1).
    assert_eq!(a.events(), ["saved"]);
    assert_eq!(b.events(), ["saved", "grant @5"]);
    assert_eq!(c.events(), ["saved"]);
    assert_eq!((a.now(), b.now()), (t(2), t(5)));
    b.tar(10);
    assert_eq!(a.events(), ["grant @10"]);
    assert_eq!(b.events(), ["receive m7 @7 TSO>TSO", "grant @10"]);
}

#[test]
fn a_flush_at_or_before_the_save_time_drains_its_whole_queue() {
    for first in [4, 5] {
        let [a, b] = integer();
        let fire = interaction("Fire", &[&a], &[&b]);
        a.regulate(1);
        b.constrain();
        a.events();
        b.events();
        assert!(a.send_at(fire, "first", first).is_some());
        assert!(a.send_at(fire, "later", 6).is_some());
        a.call_ok(save_at("S", Some(a.time(5))));
        a.tar(9);
        assert_eq!(a.events(), ["grant @9"]);

        // FQR drains the entire queue (8.12); its grant is no later than the save.
        // Clause 4.19 requires a strictly later FQR grant to interrupt the advance for the save.
        b.fqr(8);
        assert_eq!(
            b.events(),
            [
                format!("receive first @{first} TSO>TSO"),
                "receive later @6 TSO>TSO".into(),
                format!("flush @{first} olt {first}")
            ]
        );
        a.expect_no_callbacks();

        b.fqr(8);
        assert_eq!(a.events(), ["initiate save S @5"]);
        assert_eq!(b.events(), ["initiate save S @5"]);
        a.save_own_state();
        b.save_own_state();
        assert_eq!(a.events(), ["saved"]);
        assert_eq!(b.events(), ["saved", "flush @8 olt 8"]);
    }
}

#[test]
fn a_save_without_timestamp_and_its_restore() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a], &[&b, &c]);
    a.regulate(2);
    b.constrain();
    c.constrain();
    a.tar(4);
    assert!(a.send_at(fire, "m9", 9).is_some());
    b.tar(3);
    c.tar(8);
    assert_eq!(a.events(), ["regulating @0", "grant @4"]);
    assert_eq!(b.events(), ["constrained @0", "grant @3"]);
    assert_eq!(c.events(), ["constrained @0"]);

    // a is not constrained and c is in the Time Advancing state: instructed at once. b, constrained
    // and Time Granted, is instructed when it requests an advance (4.20), before the grant.
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".to_owned() });
    assert_eq!(a.events(), ["initiate save S"]);
    assert_eq!(c.events(), ["initiate save S"]);
    b.expect_no_callbacks();
    assert_eq!((b.now(), b.galt()), (t(3), Some(t(6))));
    b.tar(5);
    assert_eq!(b.events(), ["initiate save S"]);
    b.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(b.time(5)) }, SaveInProgress);
    for federate in [&a, &b, &c] {
        federate.save_own_state();
    }
    assert_eq!(a.events(), ["saved"]);
    assert_eq!(b.events(), ["saved", "grant @5"]);
    assert_eq!(c.events(), ["saved"]);

    // The federation execution goes on and changes everything the save has.
    a.modify_lookahead(5);
    a.tar(20);
    b.tar(15);
    c.call_ok(proto::DisableTimeConstrainedRequest {});
    b.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    assert_eq!(a.events(), ["grant @20"]);
    assert_eq!(b.events(), ["receive m9 @9 TSO>TSO", "grant @15"]);
    assert_eq!(c.events(), ["grant @8", "receive m9 @9 TSO>RO"]);
    assert_eq!((a.now(), b.now(), c.now(), a.lookahead()), (t(20), t(15), t(8), i(5)));

    b.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
    assert_eq!(b.events(), ["restore accepted", "restore begun", "initiate restore"]);
    assert_eq!(a.events(), ["restore begun", "initiate restore"]);
    assert_eq!(c.events(), ["restore begun", "initiate restore"]);
    a.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(a.time(30)) }, RestoreInProgress);
    for federate in [&a, &b, &c] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    // b gets the grant again that waited behind its save.
    assert_eq!(a.events(), ["restored"]);
    assert_eq!(b.events(), ["restored", "grant @5"]);
    assert_eq!(c.events(), ["restored"]);

    // The temporal state of the save is back: logical times, lookahead, the switches, the pending
    // request of c and the message queued for b and c.
    assert_eq!((a.now(), b.now(), c.now(), a.lookahead()), (t(4), t(5), t(0), i(2)));
    assert_eq!((b.galt(), b.lits(), c.lits()), (Some(t(6)), Some(t(6)), Some(t(6))));
    a.expect_exception(a.send_request(fire, "early", 5), InvalidLogicalTime);
    b.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    b.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyDisabled);
    c.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(c.time(9)) }, InTimeAdvancingState);
    c.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    // And time advances from there.
    a.tar(20);
    assert_eq!(a.events(), ["grant @20"]);
    assert_eq!(c.events(), ["grant @8"]);
    b.tar(15);
    c.tar(15);
    assert_eq!(b.events(), ["receive m9 @9 TSO>TSO", "grant @15"]);
    assert_eq!(c.events(), ["receive m9 @9 TSO>TSO", "grant @15"]);
}
