//! Audit of clause 8 (time management, 8.1 to 8.26) against IEEE Std 1516.1-2025, through the public
//! API: for each service the preconditions, the postconditions, every exception of its list and the
//! precedence between them (1.5: of several exceptions that apply, the one listed last is raised).
//! `tests/time.rs` has the scenarios; this file has what the audit added, one section per service.
//!
//! Callbacks are compared as short lines, as in `tests/time.rs`: `reflect <tag> @5 TSO>RO` (timestamp,
//! sent order > received order), `receive <tag>`, `directed <tag>`, `remove <tag>`, `discover`,
//! `regulating @0`, `constrained @0`, `grant @5`, `flush @1 olt 3`, `retract`.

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
        Self::with_delay(kind, non_regulated_grant, None)
    }

    /// `delay` is the Delay Subscription Evaluation switch (8.1.8); `None` leaves it to its default.
    /// Fire.Salvo is made a directed interaction of Track, like its superclass Fire.
    fn with_delay(kind: TimeKind, non_regulated_grant: bool, delay: Option<bool>) -> Self {
        let rti = TestRti::new();
        let mut switch = format!(r#"nonRegulatedGrant isEnabled="{non_regulated_grant}""#);
        if let Some(delay) = delay {
            switch.push_str(&format!(r#"/><delaySubscriptionEvaluation isEnabled="{delay}""#));
        }
        let directed = "<directedInteraction>\n          <name>HLAinteractionRoot.Chat</name>";
        let salvo = "<directedInteraction><name>HLAinteractionRoot.Fire.Salvo</name>\
                     <sharing>PublishSubscribe</sharing></directedInteraction>";
        // Track gets a subclass AirTrack, which inherits both attributes.
        let end_of_track = "      </objectClass>\n    </objectClass>\n  </objects>";
        let air_track = "<objectClass><name>AirTrack</name><sharing>PublishSubscribe</sharing></objectClass>";
        let fom = TIME_FOM
            .replace(r#"nonRegulatedGrant isEnabled="false""#, &switch)
            .replace(directed, &format!("{salvo}{directed}"))
            .replace(end_of_track, &format!("{air_track}{end_of_track}"));
        assert!(fom.contains(&switch) && fom.contains(salvo) && fom.contains(air_track));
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

/// A federation execution with `N` federates and an explicit Delay Subscription Evaluation switch.
fn with_delay<const N: usize>(delay: bool) -> [Fed; N] {
    let world = World::with_delay(TimeKind::Integer64, false, Some(delay));
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("at most 26 federates"));
        world.join(&letter.to_string())
    })
}

/// A Fire.Salvo with both parameters (Target of Fire, Rounds of Salvo) and a timestamp.
fn salvo_at(sender: &Fed, tag: &str, time: i32) -> proto::SendInteractionWithTimeRequest {
    let salvo = sender.interaction_class("Fire.Salvo");
    let (target, rounds) = (sender.parameter(salvo, "Target"), sender.parameter(salvo, "Rounds"));
    proto::SendInteractionWithTimeRequest {
        interaction_class: Some(salvo.to_proto()),
        parameter_values: Some(parameter_values([(target.0, "hill"), (rounds.0, "3")])),
        user_supplied_tag: bytes(tag),
        time: Some(sender.time(time)),
    }
}

/// The interaction callbacks of a federate as `<class name> <parameter count>`, with `directed` in
/// front for a directed interaction; other callbacks as lines.
#[track_caller]
fn received(federate: &Fed) -> Vec<String> {
    let name = |class: &Option<proto::InteractionClassHandle>,
                values: &Option<proto::ParameterHandleValueMap>| {
        let class = interaction_of(class);
        let known = ["Fire.Salvo", "Fire", "Chat"];
        let name = known.iter().find(|name| federate.interaction_class(name) == class).expect("a class");
        format!("{name} {}", parameters_of(values).len())
    };
    federate
        .callbacks()
        .iter()
        .map(|callback| match callback {
            Callback::ReceiveInteractionWithTime(m) => name(&m.interaction_class, &m.parameter_values),
            Callback::ReceiveDirectedInteractionWithTime(m) => {
                format!("directed {}", name(&m.interaction_class, &m.parameter_values))
            }
            other => federate.show(other),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------
// 8.1: overview (Tables 1 to 3, 8.1.5, 8.1.7, 8.1.8)

/// Table 2 of 8.1.4, row by row: timestamp order needs a preferred order type of timestamp, a
/// time-regulating sender and a timestamp; only then is a retraction designator returned.
#[test]
fn table_2_order_type_of_a_sent_message() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    // The four rows of a sender that is not time-regulating.
    a.send(chat, &[], "r1");
    assert_eq!(a.send_at(chat, "r2", 5), None);
    a.send(fire, &[], "r5");
    assert_eq!(a.send_at(fire, "r6", 5), None);
    assert_eq!(b.events(), ["receive r1", "receive r2 @5 RO>RO", "receive r5", "receive r6 @5 RO>RO"]);
    // The four rows of a time-regulating sender.
    a.regulate(1);
    a.send(chat, &[], "r3");
    assert_eq!(a.send_at(chat, "r4", 5), None);
    a.send(fire, &[], "r7");
    let handle = a.send_at(fire, "r8", 5).expect("the only row with a retraction designator");
    let callbacks = b.callbacks();
    let lines: Vec<String> = callbacks.iter().map(|callback| b.show(callback)).collect();
    assert_eq!(lines, ["receive r3", "receive r4 @5 RO>RO", "receive r7", "receive r8 @5 TSO>RO"]);
    let Callback::ReceiveInteractionWithTime(last) = &callbacks[3] else { unreachable!() };
    assert_eq!(last.optional_retraction, Some(handle.to_proto()));
}

/// Table 3 of 8.1.4: a sent timestamp-order message is received in timestamp order by a constrained
/// federate only; the retraction designator is provided to both kinds of receiver.
#[test]
fn table_3_order_type_of_a_received_message() {
    let [a, free, bound] = integer();
    let fire = interaction("Fire", &[&a], &[&free, &bound]);
    let chat = interaction("Chat", &[&a], &[&free, &bound]);
    a.regulate(1);
    bound.constrain();
    assert_eq!(bound.events(), ["constrained @0"]);
    assert_eq!(a.send_at(chat, "ro", 5), None);
    let handle = a.send_at(fire, "tso", 5).expect("sent in timestamp order");
    assert_eq!(free.events(), ["receive ro @5 RO>RO", "receive tso @5 TSO>RO"]);
    a.tar(9);
    bound.tar(8);
    let callbacks = bound.callbacks();
    let lines: Vec<String> = callbacks.iter().map(|callback| bound.show(callback)).collect();
    assert_eq!(lines, ["receive ro @5 RO>RO", "receive tso @5 TSO>TSO", "grant @8"]);
    let Callback::ReceiveInteractionWithTime(tso) = &callbacks[1] else { unreachable!() };
    assert_eq!(tso.optional_retraction, Some(handle.to_proto()));
}

/// The example of 8.1.5: the zero lookahead restriction of a Time Advance Request or Next Message
/// Request stays until an advance moves the logical time forward.
#[test]
fn zero_lookahead_restriction_lasts_until_the_logical_time_moves() {
    let [a] = integer();
    let fire = interaction("Fire", &[&a], &[]);
    a.regulate(0);
    // Zero lookahead federates are not restricted when time regulation is first enabled (8.2).
    assert!(a.send_at(fire, "at 0", 0).is_some());
    a.tar(5);
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    // An advance that does not move the logical time keeps the restriction, whatever the service.
    a.tara(5);
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    a.nmra(5);
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    a.fqr(5);
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    assert!(a.send_at(fire, "next", 6).is_some());
    // One that moves it lifts the restriction and imposes its own.
    a.tara(6);
    assert!(a.send_at(fire, "at 6", 6).is_some());
    a.nmr(7);
    a.expect_exception(a.send_request(fire, "no", 7), InvalidLogicalTime);
    a.nmra(8);
    assert!(a.send_at(fire, "at 8", 8).is_some());
    assert_eq!(
        a.events(),
        [
            "regulating @0",
            "grant @5",
            "grant @5",
            "grant @5",
            "flush @5 olt 5",
            "grant @6",
            "grant @7",
            "grant @8"
        ]
    );
}

/// 8.1.7 and Table 1: in the Time Advancing state the requested time bounds what is sent; a grant
/// below the requested time (Next Message Request) eases the bound.
#[test]
fn the_requested_time_bounds_sends_while_advancing_and_eases_with_an_earlier_grant() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&a]);
    a.regulate(2);
    a.constrain();
    b.regulate(1);
    assert_eq!(a.events(), ["regulating @0", "constrained @0"]);
    a.nmr(20);
    a.expect_no_callbacks();
    a.expect_exception(a.send_request(fire, "no", 21), InvalidLogicalTime);
    assert!(a.send_at(fire, "ok", 22).is_some());
    assert!(b.send_at(fire, "b12", 12).is_some());
    b.tar(15);
    assert_eq!(a.events(), ["receive b12 @12 TSO>TSO", "grant @12"]);
    // Granted to 12: the bound is 12 plus the lookahead.
    a.expect_exception(a.send_request(fire, "no", 13), InvalidLogicalTime);
    assert!(a.send_at(fire, "eased", 14).is_some());
}

/// 6.1.7 and 5.1.3 with 8.1.8: the received class of a queued interaction is its candidate received
/// class at the moment of receipt, found from the sent class with the subscriptions of that moment,
/// also when subscriptions were evaluated at generation (switch disabled). A federate subscribed to
/// the superclass alone receives the interaction promoted to it, with the parameters of that class.
/// The switch decides for a federate that subscribes after the generation only.
#[test]
fn a_queued_interaction_has_the_received_class_of_the_moment_of_receipt() {
    for delay in [false, true] {
        let [a, upper, closer, moved, demoted, late, gone, free] = with_delay(delay);
        let fire = interaction("Fire", &[&a], &[&upper, &closer, &moved, &gone, &free]);
        let salvo = a.publish_interaction("Fire.Salvo");
        demoted.subscribe_interaction("Fire.Salvo");
        a.regulate(1);
        let receivers = [&upper, &closer, &moved, &demoted, &late, &gone];
        for receiver in receivers {
            receiver.constrain();
            assert_eq!(receiver.events(), ["constrained @0"]);
        }
        assert!(retraction_of(a.call_ok(salvo_at(&a, "queued", 5)).result).is_some());
        // Not time-constrained: received at once, in receive order, and promoted all the same.
        assert_eq!(received(&free), ["Fire 1"], "delay {delay}");
        let unsubscribe = |class: InteractionClassHandle| proto::UnsubscribeInteractionClassRequest {
            interaction_class: Some(class.to_proto()),
        };
        // Eligible at generation as a Fire (as a Salvo for `demoted`); before the receipt the
        // subscriptions change, except those of `upper`.
        closer.subscribe_interaction("Fire.Salvo");
        moved.subscribe_interaction("Fire.Salvo");
        moved.call_ok(unsubscribe(fire));
        demoted.subscribe_interaction("Fire");
        demoted.call_ok(unsubscribe(salvo));
        late.subscribe_interaction("Fire");
        gone.call_ok(unsubscribe(fire));
        a.tar(9);
        for receiver in receivers {
            receiver.tar(8);
        }
        assert_eq!(received(&upper), ["Fire 1", "grant @8"], "delay {delay}");
        assert_eq!(received(&closer), ["Fire.Salvo 2", "grant @8"], "delay {delay}");
        assert_eq!(received(&moved), ["Fire.Salvo 2", "grant @8"], "delay {delay}");
        assert_eq!(received(&demoted), ["Fire 1", "grant @8"], "delay {delay}");
        let expected: &[&str] = if delay { &["Fire 1", "grant @8"] } else { &["grant @8"] };
        assert_eq!(received(&late), expected, "delay {delay}");
        assert_eq!(received(&gone), ["grant @8"], "delay {delay}");
    }
}

/// 8.1.8 for directed interactions (6.14, 6.15): with the switch enabled the subscriptions are evaluated
/// when the message is eligible for delivery, so a federate that subscribes after the generation
/// receives it; with the switch disabled such a message is never eligible. In both cases the received
/// class is the one of the moment of receipt (5.1.3): a federate subscribed to the superclass alone
/// receives the directed interaction promoted to it, with the parameters of that class.
#[test]
fn directed_interactions_follow_the_delay_subscription_evaluation_switch() {
    for delay in [false, true] {
        let [owner, sender, late, upper, closer, gone, free] = with_delay(delay);
        let (instance, _, _) = track(&owner, &[&sender, &late, &upper, &closer, &gone, &free]);
        let (fire, salvo) = (sender.interaction_class("Fire"), sender.interaction_class("Fire.Salvo"));
        let class = Some(sender.object_class("Track").to_proto());
        let set =
            |classes: &[InteractionClassHandle]| Some(convert::encode_handle_set(classes.iter().copied()));
        sender.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
            object_class: class.clone(),
            interaction_classes: set(&[fire, salvo]),
        });
        let subscribe = |federate: &Fed, classes: &[InteractionClassHandle]| {
            federate.call_ok(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
                object_class: class.clone(),
                interaction_classes: set(classes),
            });
        };
        subscribe(&upper, &[fire]);
        subscribe(&closer, &[fire]);
        subscribe(&gone, &[fire]);
        subscribe(&free, &[fire]);
        sender.regulate(1);
        let receivers = [&late, &upper, &closer, &gone];
        for receiver in receivers {
            receiver.constrain();
            assert_eq!(receiver.events(), ["constrained @0"]);
        }
        let (target, rounds) = (sender.parameter(salvo, "Target"), sender.parameter(salvo, "Rounds"));
        let sent = sender.call_ok(proto::SendDirectedInteractionWithTimeRequest {
            interaction_class: Some(salvo.to_proto()),
            object_instance: Some(instance.to_proto()),
            parameter_values: Some(parameter_values([(target.0, "hill"), (rounds.0, "3")])),
            user_supplied_tag: bytes("queued"),
            time: Some(sender.time(5)),
        });
        assert!(retraction_of(sent.result).is_some());
        // Not time-constrained: received at once, in receive order, and promoted all the same.
        assert_eq!(received(&free), ["directed Fire 1"], "delay {delay}");
        subscribe(&late, &[salvo]);
        subscribe(&closer, &[salvo]);
        gone.call_ok(proto::UnsubscribeObjectClassDirectedInteractionsRequest {
            object_class: class.clone(),
        });
        sender.tar(9);
        for receiver in receivers {
            receiver.tar(8);
        }
        let expected: &[&str] = if delay { &["directed Fire.Salvo 2", "grant @8"] } else { &["grant @8"] };
        assert_eq!(received(&late), expected, "delay {delay}");
        assert_eq!(received(&upper), ["directed Fire 1", "grant @8"], "delay {delay}");
        assert_eq!(received(&closer), ["directed Fire.Salvo 2", "grant @8"], "delay {delay}");
        assert_eq!(received(&gone), ["grant @8"], "delay {delay}");
    }
}

// ---------------------------------------------------------------------------------------------------
// the exceptions every service of the clause has: save, restore, not a member, not connected

/// Calls the twenty federate-initiated services of 8.2 to 8.26 with arguments that are missing or
/// wrong on purpose and expects this exception from each: it has precedence over the exceptions of
/// the service itself (1.5).
#[track_caller]
fn expect_from_every_service(conn: &TestConn, kind: ExceptionKind) {
    conn.expect_exception(proto::EnableTimeRegulationRequest { lookahead: None }, kind);
    conn.expect_exception(proto::DisableTimeRegulationRequest {}, kind);
    conn.expect_exception(proto::EnableTimeConstrainedRequest {}, kind);
    conn.expect_exception(proto::DisableTimeConstrainedRequest {}, kind);
    conn.expect_exception(proto::TimeAdvanceRequestRequest { time: None }, kind);
    conn.expect_exception(proto::TimeAdvanceRequestAvailableRequest { time: None }, kind);
    conn.expect_exception(proto::NextMessageRequestRequest { time: None }, kind);
    conn.expect_exception(proto::NextMessageRequestAvailableRequest { time: None }, kind);
    conn.expect_exception(proto::FlushQueueRequestRequest { time: None }, kind);
    conn.expect_exception(proto::EnableAsynchronousDeliveryRequest {}, kind);
    conn.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, kind);
    conn.expect_exception(proto::QueryGaltRequest {}, kind);
    conn.expect_exception(proto::QueryLogicalTimeRequest {}, kind);
    conn.expect_exception(proto::QueryLitsRequest {}, kind);
    conn.expect_exception(proto::ModifyLookaheadRequest { lookahead: None }, kind);
    conn.expect_exception(proto::QueryLookaheadRequest {}, kind);
    conn.expect_exception(proto::RetractRequest { retraction: None }, kind);
    conn.expect_exception(
        proto::ChangeAttributeOrderTypeRequest { object_instance: None, attributes: None, order_type: 7 },
        kind,
    );
    conn.expect_exception(
        proto::ChangeDefaultAttributeOrderTypeRequest {
            the_object_class: None,
            attributes: None,
            order_type: 7,
        },
        kind,
    );
    conn.expect_exception(
        proto::ChangeInteractionOrderTypeRequest { interaction_class: None, order_type: 7 },
        kind,
    );
}

#[test]
fn every_service_is_refused_during_a_save_or_a_restore_and_outside_a_federation_execution() {
    let (world, [a, b]) = world::<2>(TimeKind::Integer64, false);
    a.regulate(1);
    assert_eq!(a.events(), ["regulating @0"]);
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".to_owned() });
    assert_eq!(
        (a.events(), b.events()),
        (vec!["initiate save S".to_owned()], vec!["initiate save S".to_owned()])
    );
    expect_from_every_service(&a, SaveInProgress);
    expect_from_every_service(&b, SaveInProgress);
    a.save_own_state();
    b.save_own_state();
    assert_eq!((a.events(), b.events()), (vec!["saved".to_owned()], vec!["saved".to_owned()]));

    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
    assert_eq!(a.events(), ["restore accepted", "restore begun", "initiate restore"]);
    assert_eq!(b.events(), ["restore begun", "initiate restore"]);
    expect_from_every_service(&a, RestoreInProgress);
    expect_from_every_service(&b, RestoreInProgress);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    b.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!((a.events(), b.events()), (vec!["restored".to_owned()], vec!["restored".to_owned()]));
    // Nothing of the refused services is left: a is where the save had it.
    assert_eq!((a.now(), a.lookahead(), b.now()), (t(0), i(1), t(0)));
    b.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);

    expect_from_every_service(&world.rti.connect(), FederateNotExecutionMember);
    expect_from_every_service(&world.rti.open(), NotConnected);
}

// ---------------------------------------------------------------------------------------------------
// 8.2 Enable Time Regulation

/// 8.2.5 with 1.5: of the exceptions that apply, the one listed last is raised.
#[test]
fn enable_time_regulation_exception_precedence() {
    let [a, b, c] = integer();
    let enable =
        |lookahead: Option<proto::LogicalTimeInterval>| proto::EnableTimeRegulationRequest { lookahead };
    peers(&[&a, &b], 1);
    a.tar(5);
    a.expect_no_callbacks();
    // a: invalid lookahead, in the Time Advancing state and already time-regulating.
    a.expect_exception(enable(Some(interval_i64(-1))), TimeRegulationAlreadyEnabled);
    a.expect_exception(enable(Some(interval_i64(1))), TimeRegulationAlreadyEnabled);
    // c: invalid lookahead and in the Time Advancing state.
    c.constrain();
    c.tar(5);
    assert_eq!(c.events(), ["constrained @0"]);
    c.expect_exception(enable(Some(interval_i64(-1))), InTimeAdvancingState);
    c.expect_exception(enable(Some(interval_i64(1))), InTimeAdvancingState);
    // Alone, the lookahead: negative, missing or not eight bytes.
    let [d] = integer();
    d.expect_exception(enable(Some(interval_i64(-1))), InvalidLookahead);
    d.expect_exception(enable(None), InvalidLookahead);
    d.expect_exception(enable(Some(proto::LogicalTimeInterval { data: bytes([0; 9]) })), InvalidLookahead);
    d.expect_no_callbacks();
    // The refused requests changed nothing: a is granted as if they had not been made.
    b.tar(5);
    assert_eq!((a.events(), a.lookahead()), (vec!["grant @5".to_owned()], i(1)));
    assert_eq!(c.events(), ["grant @5"]);
    c.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
}

/// 8.2: the logical time assigned is the smallest from which the new regulator cannot send into what
/// a constrained federate was promised: one step further behind a Time Advance Request than behind a
/// Time Advance Request Available.
#[test]
fn enable_time_regulation_assigns_the_smallest_possible_logical_time() {
    for (strict, with_lookahead, with_zero) in [(true, 8i32, 11), (false, 7, 10)] {
        let (world, [r, c]) = world::<2>(TimeKind::Integer64, false);
        r.regulate(1);
        c.constrain();
        r.tar(20);
        if strict {
            c.tar(10)
        } else {
            c.tara(10)
        }
        assert_eq!(c.events(), ["constrained @0", "grant @10"]);
        let late = world.join("L");
        let fire = interaction("Fire", &[&late], &[]);
        late.regulate(3);
        assert_eq!(late.events(), [format!("regulating @{with_lookahead}")]);
        assert_eq!((late.now(), late.lookahead()), (t(i64::from(with_lookahead)), i(3)));
        // It may send from its logical time plus its lookahead (8.2, 8.3.4 a).
        late.expect_exception(late.send_request(fire, "early", with_lookahead + 2), InvalidLogicalTime);
        assert!(late.send_at(fire, "first", with_lookahead + 3).is_some());
        let zero = world.join("Z");
        zero.regulate(0);
        assert_eq!(zero.events(), [format!("regulating @{with_zero}")]);
    }
}

// ---------------------------------------------------------------------------------------------------
// 8.3 Time Regulation Enabled †

/// 8.2 and 8.3.4: for a time-constrained federate the request is an implicit Time Advance Request
/// Available and the callback an implicit grant: the timestamp-order messages up to the assigned time
/// come first, the logical time and the lookahead are the ones announced.
#[test]
fn time_regulation_enabled_is_an_implicit_grant_for_a_constrained_federate() {
    let [r, c, f] = integer();
    let fire = interaction("Fire", &[&r, &f], &[&f]);
    r.regulate(1);
    c.constrain();
    f.constrain();
    assert!(r.send_at(fire, "m3", 3).is_some());
    assert!(r.send_at(fire, "m6", 6).is_some());
    assert!(r.send_at(fire, "m7", 7).is_some());
    r.tar(20);
    c.tar(5);
    assert_eq!(c.events(), ["constrained @0", "grant @5"]);
    // c was promised nothing up to and including 5: f, with zero lookahead, starts at 6.
    f.regulate(0);
    assert_eq!(
        f.events(),
        ["constrained @0", "receive m3 @3 TSO>TSO", "receive m6 @6 TSO>TSO", "regulating @6"]
    );
    let enabled = proto::QueryLogicalTimeRequest {};
    assert_eq!(time_of(f.kind, f.call_ok(enabled).result.as_ref()), t(6));
    assert_eq!(f.lookahead(), i(0));
    // Like after a Time Advance Request Available, it may send at its logical time (8.2).
    assert!(f.send_at(fire, "own", 6).is_some());
    // The request is not pending any more, and the federate is not in the Time Advancing state.
    f.expect_exception(
        proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(0)) },
        TimeRegulationAlreadyEnabled,
    );
    f.modify_lookahead(1);
    f.tar(8);
    assert_eq!(f.events(), ["receive m7 @7 TSO>TSO", "grant @8"]);
}

/// 8.2 with 8.1.2 (Table 1, footnote 17) and 8.9: the implicit Time Advance Request Available of a
/// time-constrained federate goes to a time the RTI chooses when it grants it, the smallest allowed then
/// (8.2). While the federate waits, that time follows the other time-constrained federates and goes down
/// when they stop being time-constrained, and Table 1 lets a Time Advance Request Available deliver only
/// messages up to its time: the timestamp-order messages come with Time Regulation Enabled †, the
/// receive-order ones at once. With an undefined GALT and the Non-Regulated Grant switch disabled
/// (8.1.6), an explicit Time Advance Request Available, whose time is fixed, delivers the messages and
/// holds back the grant; the implicit one holds back both. Two endings: the other constrained federates
/// stop being so and the time goes down to 0, which takes m0 and not m7; or a time-regulating federate
/// arrives, GALT is defined again, and the advance is granted at 10 with m0 and m7.
#[test]
fn the_implicit_advance_of_enable_time_regulation_delivers_timestamp_order_messages_with_its_grant() {
    for regulator_arrives in [false, true] {
        let case = format!("a time-regulating federate arrives: {regulator_arrives}");
        let [r, c, f, g, x] = integer();
        let fire = interaction("Fire", &[&r, &c], &[&f, &g]);
        r.regulate(0);
        c.constrain();
        f.constrain();
        g.constrain();
        assert!(r.send_at(fire, "m0", 0).is_some(), "zero lookahead, first enabled (8.2)");
        assert!(r.send_at(fire, "m7", 7).is_some());
        r.tar(20);
        c.tar(10);
        assert_eq!(c.events(), ["constrained @0", "grant @10"]);
        // The only time-regulating federate leaves: GALT is undefined everywhere.
        r.call_ok(proto::DisableTimeRegulationRequest {});
        assert_eq!(r.events(), ["regulating @0", "grant @20"]);
        g.tara(10);
        let both = ["receive m0 @0 TSO>TSO", "receive m7 @7 TSO>TSO"];
        let explicit: Vec<&str> = ["constrained @0"].into_iter().chain(both).collect();
        assert_eq!(g.events(), explicit, "{case}: the messages, no grant");

        // c was promised nothing up to 10: with lookahead 1, f has to start at 10 and cannot be
        // granted beyond its logical time. A receive-order message reaches it while it waits, the
        // timestamp-order ones do not.
        f.regulate(1);
        assert!(c.send_at(fire, "ro", 3).is_none(), "c is not time-regulating: receive order");
        assert_eq!(f.events(), ["constrained @0", "receive ro @3 RO>RO"], "{case}");
        assert_eq!(g.events(), ["receive ro @3 RO>RO"], "{case}");
        let pending = proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) };
        if regulator_arrives {
            // x starts where it cannot send below what c was promised, 10; GALT of f is 11: the
            // implicit advance is granted at 10, behind the messages up to 10.
            x.regulate(1);
            assert_eq!(x.events(), ["regulating @10"], "{case}");
            let granted: Vec<&str> = both.into_iter().chain(["regulating @10"]).collect();
            assert_eq!(f.events(), granted, "{case}");
            f.expect_exception(pending, TimeRegulationAlreadyEnabled);
            continue;
        }
        // The time of the implicit advance goes down: 6 without c (g received 7), 0 without g. f is
        // granted at 0 with m0 and without m7, which lies beyond.
        c.call_ok(proto::DisableTimeConstrainedRequest {});
        f.expect_exception(pending.clone(), RequestForTimeRegulationPending);
        g.call_ok(proto::DisableTimeConstrainedRequest {});
        assert_eq!(g.events(), ["grant @10"]);
        assert_eq!(f.events(), ["receive m0 @0 TSO>TSO", "regulating @0"]);
        f.expect_exception(pending, TimeRegulationAlreadyEnabled);
        // Its own request delivers m7; the grant waits for a time-regulating federate (8.1.6).
        f.tar(7);
        assert_eq!(f.events(), ["receive m7 @7 TSO>TSO"]);
    }
}

// ---------------------------------------------------------------------------------------------------
// 8.2 and 8.3 with 4.19: a federate that becomes time-regulating while a save with timestamp runs

/// The value of an `HLAinteger64Time` small enough for the shortcuts of [`Fed`].
#[track_caller]
fn value(time: LogicalTime) -> i32 {
    match time {
        LogicalTime::Integer64(value) => i32::try_from(value).expect("a small time"),
        other => panic!("not an HLAinteger64Time: {other:?}"),
    }
}

/// A save at 25: `a`, time-regulating with lookahead 1 and at 20, requests it; `b`, time-constrained
/// at 0, waits in a Time Advance Request to 30; `c`, time-constrained, was granted 10 and is not in
/// the Time Advancing state, so the save waits for it and nobody else is instructed (4.19, 4.20).
#[track_caller]
fn save_requested_at_25(a: &Fed, b: &Fed, c: &Fed) {
    a.regulate(1);
    b.constrain();
    c.constrain();
    a.tar(20);
    c.tar(10);
    b.tar(30);
    assert_eq!(a.events(), ["regulating @0", "grant @20"]);
    assert_eq!(b.events(), ["constrained @0"]);
    assert_eq!(c.events(), ["constrained @0", "grant @10"]);
    a.call_ok(proto::RequestFederationSaveWithTimeRequest { label: "S".to_owned(), time: Some(a.time(25)) });
}

/// The save of [`save_requested_at_25`], which instructs `b` only: `a` stops being time-regulating,
/// GALT of `b` is undefined, `b` has received every timestamp-order message up to 25 and its next grant
/// is beyond 25. With the Non-Regulated Grant switch disabled, nothing is granted beyond the current
/// logical time any more (8.1.6).
#[track_caller]
fn instructed_at_25(a: &Fed, b: &Fed, c: &Fed) {
    save_requested_at_25(a, b, c);
    a.call_ok(proto::DisableTimeRegulationRequest {});
    assert_eq!(b.events(), ["initiate save S @25"]);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
}

/// 4.19 with 8.2: `b` was instructed to save at 25 because it had received every timestamp-order
/// message up to 25 that it would ever receive. `x`, not time-constrained, becomes time-regulating
/// afterwards, while `c` still holds the save back: it starts where it cannot send at 25 or before, so
/// what it sends reaches `b` beyond the time of the save. (Before the correction, `x` started at 10,
/// the floor of `c`, and its message at 11 reached `b` after Federation Saved †.)
#[test]
fn a_federate_that_becomes_time_regulating_after_an_instruction_to_save_sends_beyond_the_save_time() {
    let [a, b, c, x] = integer();
    let fire = interaction("Fire", &[&x], &[&b]);
    instructed_at_25(&a, &b, &c);
    x.regulate(1);
    let enabled = x.events();
    let at_save_time = x.call(x.send_request(fire, "early", 25)).map(|_| ()).map_err(|error| error.kind);
    let start = value(x.now());
    assert!(x.send_at(fire, "late", start + 1).is_some());
    // x moves on, then c asks to advance beyond the save: everybody is instructed.
    x.tar(40);
    c.tar(30);
    for federate in [&a, &b, &c, &x] {
        federate.save_own_state();
    }
    assert_eq!(b.events(), ["saved", "receive late @26 TSO>TSO", "grant @30"]);
    assert_eq!(enabled, ["regulating @25"]);
    assert_eq!(at_save_time, Err(InvalidLogicalTime));
    assert_eq!(x.events(), ["grant @40", "initiate save S @25", "saved"]);
    assert_eq!(c.events(), ["initiate save S @25", "saved", "grant @30"]);
    assert_eq!(a.events(), ["initiate save S @25", "saved"]);
}

/// 4.19 with 8.2 and 8.7: `f`, time-constrained, asks to become time-regulating after `b` was
/// instructed to save at 25. Its implicit Time Advance Request Available (8.2) cannot be granted
/// beyond its logical time 0 with an undefined GALT (8.1.6), and `c`, granted 10, makes it start
/// later than that. `c` then resigns, or stops being time-constrained, and the request is looked at
/// again: `f` still has to start where it cannot send up to 25, and waits until `x` becomes
/// time-regulating and defines its GALT. (Before the correction, `f` started at 0 as soon as `c` left,
/// and its message at 1 reached `b` after Federation Saved †.)
#[test]
fn a_pending_request_honoured_when_a_constrained_federate_leaves_sends_beyond_the_save_time() {
    for resigns in [true, false] {
        let case = if resigns { "c resigns" } else { "c disables time constrained" };
        let [a, b, c, f, x] = integer();
        let fire = interaction("Fire", &[&f], &[&b]);
        f.constrain();
        assert_eq!(f.events(), ["constrained @0"]);
        instructed_at_25(&a, &b, &c);
        f.regulate(1);
        f.expect_no_callbacks();
        if resigns {
            c.resign(proto::ResignAction::NoAction);
        } else {
            c.call_ok(proto::DisableTimeConstrainedRequest {});
        }
        let after_c = f.events();
        x.regulate(1);
        let (x_enabled, f_enabled) = (x.events(), f.events());
        let start = value(f.now());
        assert!(f.send_at(fire, "late", start + 1).is_some(), "{case}");
        x.tar(40);
        f.tar(30);
        let savers: Vec<&Fed> = [&a, &b, &f, &x].into_iter().chain((!resigns).then_some(&c)).collect();
        for federate in savers {
            federate.save_own_state();
        }
        assert_eq!(b.events(), ["saved", "receive late @26 TSO>TSO", "grant @30"], "{case}");
        assert_eq!(after_c, Vec::<String>::new(), "{case}: f waits");
        assert_eq!(x_enabled, ["regulating @25"], "{case}");
        assert_eq!(f_enabled, ["regulating @25"], "{case}");
        assert_eq!(f.events(), ["initiate save S @25", "saved", "grant @30"], "{case}");
    }
}

/// 4.19 with 8.2 in floating-point time: the time after the save is the next representable value, and
/// the federate starts at the smallest time from which it cannot send at 25 or before.
#[test]
fn the_save_time_is_closed_exactly_in_floating_point_time() {
    let (_, [a, b, c, x]) = world::<4>(TimeKind::Float64, false);
    let fire = interaction("Fire", &[&x], &[&b]);
    instructed_at_25(&a, &b, &c);
    x.regulate(1);
    let start = 24f64.next_up();
    assert_eq!(x.events(), [format!("regulating @{start}")]);
    assert_eq!(x.now(), LogicalTime::Float64(start));
    x.expect_exception(x.send_request(fire, "early", 25), InvalidLogicalTime);
    assert!(x.send_at(fire, "late", 25f64.next_up()).is_some());
    x.tar(40);
    c.tar(30);
    for federate in [&a, &b, &c, &x] {
        federate.save_own_state();
    }
    let late = format!("receive late @{} TSO>TSO", 25f64.next_up());
    assert_eq!(b.events(), ["saved", late.as_str(), "grant @30"]);
}

/// 4.19 with 8.2 and 8.1.1 at the final time: a save at the final time cannot be closed beyond it. `x`,
/// with zero lookahead, starts at the final time and may send with it (8.2); `b`, instructed there, was
/// promised that nothing more comes in timestamp order, so it receives the message in receive order
/// after the save (E.8.1.1), as it would after a grant at the final time.
#[test]
fn a_save_at_the_final_time_turns_a_later_message_with_that_time_into_receive_order() {
    let last = i64::MAX;
    let [a, b, c, x] = integer();
    let fire = interaction("Fire", &[&x], &[&b]);
    a.regulate(1);
    b.constrain();
    c.constrain();
    a.tar(20);
    c.tar(10);
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(last)) });
    assert_eq!(a.events(), ["regulating @0", "grant @20"]);
    assert_eq!(b.events(), ["constrained @0"]);
    assert_eq!(c.events(), ["constrained @0", "grant @10"]);
    a.call_ok(proto::RequestFederationSaveWithTimeRequest {
        label: "S".to_owned(),
        time: Some(time_i64(last)),
    });
    a.call_ok(proto::DisableTimeRegulationRequest {});
    assert_eq!(b.events(), [format!("initiate save S @{last}")]);
    x.regulate(0);
    assert_eq!(x.events(), [format!("regulating @{last}")]);
    x.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(fire.to_proto()),
        parameter_values: Some(parameter_values::<&str>([])),
        user_supplied_tag: bytes("last"),
        time: Some(time_i64(last)),
    });
    // x can send nothing more once granted the final time: c has everything and is instructed.
    x.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(last)) });
    c.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(last)) });
    for federate in [&a, &b, &c, &x] {
        federate.save_own_state();
    }
    let received = format!("receive last @{last} TSO>RO");
    assert_eq!(b.events(), ["saved", received.as_str(), &format!("grant @{last}")]);
}

/// 4.19 with 8.2 and the zero lookahead rule of 8.1.5: with zero lookahead the federate starts at 26,
/// beyond the save, and may send at 26 (8.2: no additional restriction when time regulation is first
/// enabled). A time-constrained `f` has to start there too: its implicit Time Advance Request
/// Available (8.2, footnote 17 of 8.1.2) goes beyond the save, so it counts as the Time Advancing
/// state of 4.20 and `f` is instructed with it, once it has received everything up to 25 (4.19). Time
/// Regulation Enabled † follows the save (8.3.3 d), at the time the others were granted meanwhile.
#[test]
fn with_zero_lookahead_a_federate_that_becomes_time_regulating_starts_beyond_the_save_time() {
    let [a, b, c, f, x] = integer();
    let fire = interaction("Fire", &[&x], &[&b]);
    f.constrain();
    assert_eq!(f.events(), ["constrained @0"]);
    instructed_at_25(&a, &b, &c);
    x.regulate(0);
    assert_eq!(x.events(), ["regulating @26"]);
    assert!(x.send_at(fire, "zero", 26).is_some());
    f.regulate(0);
    assert_eq!(f.events(), ["initiate save S @25"]);
    x.tar(40);
    c.tar(30);
    for federate in [&a, &b, &c, &f, &x] {
        federate.save_own_state();
    }
    assert_eq!(b.events(), ["saved", "receive zero @26 TSO>TSO", "grant @30"]);
    assert_eq!(c.events(), ["initiate save S @25", "saved", "grant @30"]);
    assert_eq!(f.events(), ["saved", "regulating @31"]);
}

/// 4.20 with 8.2: in a save without timestamp, a time-constrained federate whose request to enable
/// time regulation waits is in the Time Advancing state of its implicit Time Advance Request
/// Available, so it is instructed. (Before, it was never instructed: it could not ask to advance while
/// the request was pending (8.8.3 g), and the request waited for a GALT that only a time-regulating
/// federate could define: the save waited for ever.)
#[test]
fn a_constrained_federate_whose_request_to_become_time_regulating_waits_is_instructed_to_save() {
    let [r, c, f] = integer();
    r.regulate(1);
    c.constrain();
    f.constrain();
    r.tar(20);
    c.tar(10);
    assert_eq!(c.events(), ["constrained @0", "grant @10"]);
    assert_eq!(f.events(), ["constrained @0"]);
    r.call_ok(proto::DisableTimeRegulationRequest {});
    // f has to start at 10, beyond its logical time: with an undefined GALT it waits (8.1.6).
    f.regulate(1);
    f.expect_no_callbacks();
    r.call_ok(proto::RequestFederationSaveRequest { label: "U".to_owned() });
    assert_eq!(r.events(), ["regulating @0", "grant @20", "initiate save U"]);
    assert_eq!(f.events(), ["initiate save U"]);
    c.expect_no_callbacks();
    c.tar(30);
    assert_eq!(c.events(), ["initiate save U"]);
    for federate in [&r, &c, &f] {
        federate.save_own_state();
    }
    assert_eq!(f.events(), ["saved"]);
    f.expect_exception(
        proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) },
        RequestForTimeRegulationPending,
    );
}

/// How a save at 25 ends once everybody who can be instructed is.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// Everybody saves: Federation Saved †.
    Saved,
    /// `b` invokes Abort Federation Save (4.24).
    Aborted,
    /// `b`, instructed, resigns: the save fails (4.23).
    Resigned,
}

/// 4.19, 4.23, 4.24 with 8.2 and Table 1 (8.1.2): `f`, time-constrained with zero lookahead, asks to
/// become time-regulating after `b` was instructed to save at 25, with a message at 21 queued for it.
/// It has to start beyond 25, which the save holds back. Its implicit Time Advance Request Available
/// (8.2) gets the messages up to the save that are final while it waits, and is never granted below
/// them; with them `f` has received everything up to 25, and its pending request is in the Time
/// Advancing state: it is instructed, and every federate can save. (Before this, it got nothing while
/// it waited and could be neither instructed nor granted: the save waited for ever.) Time Regulation
/// Enabled † comes after the save, beyond 25: at 31 behind the grants of `b` and `c`, at 26 after an
/// abort, at 25 when `b`, which held it there, is gone, and never below what `f` was told at its own
/// instruction.
#[test]
fn a_federate_whose_implicit_advance_waits_for_the_save_receives_the_messages_up_to_it_and_saves() {
    for ending in [Ending::Saved, Ending::Aborted, Ending::Resigned] {
        let case = format!("{ending:?}");
        let [a, b, c, f, x] = integer();
        let fire = interaction("Fire", &[&a], &[&f]);
        let salvo = interaction("Fire.Salvo", &[&f], &[&b]);
        f.constrain();
        assert_eq!(f.events(), ["constrained @0"]);
        save_requested_at_25(&a, &b, &c);
        assert!(a.send_at(fire, "m21", 21).is_some());
        a.call_ok(proto::DisableTimeRegulationRequest {});
        assert_eq!(b.events(), ["initiate save S @25"]);
        f.regulate(0);
        assert_eq!(f.events(), ["receive m21 @21 TSO>TSO", "initiate save S @25"], "{case}");
        x.regulate(1);
        assert_eq!(x.events(), ["regulating @25"], "{case}");
        match ending {
            Ending::Saved => {
                x.tar(40);
                c.tar(30);
                for federate in [&a, &b, &c, &f, &x] {
                    federate.save_own_state();
                }
                assert_eq!(b.events(), ["saved", "grant @30"], "{case}");
                assert_eq!(f.events(), ["saved", "regulating @31"], "{case}");
                // From 31 on, nothing up to the save reaches b in timestamp order.
                f.expect_exception(f.send_request(salvo, "early", 25), InvalidLogicalTime);
                assert!(f.send_at(salvo, "late", 31).is_some());
                x.tar(50);
                f.tar(45);
                assert_eq!(f.events(), ["grant @45"], "{case}");
                b.tar(40);
                assert_eq!(b.events(), ["receive late @31 TSO>TSO", "grant @40"], "{case}");
            }
            Ending::Aborted => {
                b.call_ok(proto::AbortFederationSaveRequest {});
                assert_eq!(b.events(), ["not saved"], "{case}");
                assert_eq!(f.events(), ["not saved", "regulating @26"], "{case}");
            }
            Ending::Resigned => {
                // The save cannot succeed any more; it ends when f, instructed, has reported (4.23).
                b.resign(proto::ResignAction::NoAction);
                f.expect_no_callbacks();
                f.save_own_state();
                assert_eq!(f.events(), ["not saved", "regulating @25"], "{case}");
            }
        }
        let requester = if matches!(ending, Ending::Saved) { "saved" } else { "not saved" };
        let expected: &[&str] =
            if matches!(ending, Ending::Saved) { &["initiate save S @25", requester] } else { &[requester] };
        assert_eq!(a.events(), expected, "{case}");
    }
}

/// The same with the Non-Regulated Grant switch enabled and no other federate becoming time-regulating
/// (8.1.6: with an undefined GALT nothing holds `f` back but the save): `f` receives the message at 21,
/// is instructed, and starts at 31 after the save. (Before this, the save waited for ever.)
#[test]
fn with_an_undefined_galt_the_federate_whose_implicit_advance_waits_for_the_save_saves_too() {
    let (_, [a, b, c, f]) = world::<4>(TimeKind::Integer64, true);
    let fire = interaction("Fire", &[&a], &[&f]);
    let salvo = interaction("Fire.Salvo", &[&f], &[&b]);
    f.constrain();
    assert_eq!(f.events(), ["constrained @0"]);
    save_requested_at_25(&a, &b, &c);
    assert!(a.send_at(fire, "m21", 21).is_some());
    a.call_ok(proto::DisableTimeRegulationRequest {});
    assert_eq!(b.events(), ["initiate save S @25"]);
    f.regulate(0);
    assert_eq!(f.events(), ["receive m21 @21 TSO>TSO", "initiate save S @25"]);
    c.tar(30);
    assert_eq!(c.events(), ["initiate save S @25"]);
    for federate in [&a, &b, &c, &f] {
        federate.save_own_state();
    }
    assert_eq!(a.events(), ["initiate save S @25", "saved"]);
    assert_eq!(b.events(), ["saved", "grant @30"]);
    assert_eq!(c.events(), ["saved", "grant @30"]);
    assert_eq!(f.events(), ["saved", "regulating @31"]);
    f.expect_exception(f.send_request(salvo, "early", 25), InvalidLogicalTime);
}

/// How the federates get out of the degenerate state of
/// [`a_save_that_waits_for_a_federate_held_back_by_8_1_6_ends_by_the_ways_out_of_that_state`].
#[derive(Clone, Copy, Debug)]
enum WayOut {
    /// A federate becomes time-regulating: GALT is defined again.
    Regulator,
    /// `b` invokes Abort Federation Save (4.24).
    Abort,
    /// `f` invokes Disable Time Constrained (8.7).
    DisableTimeConstrained,
    /// `f` resigns (4.12).
    Resign,
}

/// The save status of every joined federate, in handle order (4.25, 4.26).
#[track_caller]
fn save_statuses(federate: &Fed) -> Vec<proto::SaveStatus> {
    federate.call_ok(proto::QueryFederationSaveStatusRequest {});
    let response: proto::FederationSaveStatusResponse = federate.expect();
    let pairs = response.response.expect("the status pairs").federate_handle_save_status_pair;
    pairs.iter().map(|pair| proto::SaveStatus::try_from(pair.save_status).expect("a save status")).collect()
}

/// 4.19, 8.2 and 8.1.6: no federate is time-regulating any more and the Non-Regulated Grant switch is
/// disabled. `f`, time-constrained with lookahead 1, asks to become time-regulating after `b` was
/// instructed to save at 25, and `c`, which held the save back, resigns. `f` has to start at 25 so that
/// it cannot send up to 25 to `b`: an advance beyond its logical time, which 8.1.6 does not grant
/// without a time-regulating federate; and its implicit grant would be at 25, not beyond, so it cannot
/// be instructed either (4.19, Available form). The save waits for it: one of the degenerate states that
/// 8.1.6 leaves to the federates to avoid or to get out of. Each way out ends it cleanly, and `b` never
/// receives a timestamp-order message up to 25. The switch is not a way out here: it comes from the FDD,
/// the standard has only Get Non Regulated Grant Switch (10.56) and a static MOM attribute (11), and
/// this RTI offers no other means to change it. (On 6b7fb81, `f` started at 0 as soon as `c` resigned,
/// free to send to `b` up to 25, and the save went on.)
#[test]
fn a_save_that_waits_for_a_federate_held_back_by_8_1_6_ends_by_the_ways_out_of_that_state() {
    use proto::SaveStatus::{FederateWaitingForFederationToSave, NoSaveInProgress};
    let ways = [WayOut::Regulator, WayOut::Abort, WayOut::DisableTimeConstrained, WayOut::Resign];
    for way in ways {
        let case = format!("{way:?}");
        let [a, b, c, f, x] = integer();
        let salvo = interaction("Fire.Salvo", &[&f], &[&b]);
        f.constrain();
        assert_eq!(f.events(), ["constrained @0"]);
        instructed_at_25(&a, &b, &c);
        b.save_own_state();
        f.regulate(1);
        c.resign(proto::ResignAction::NoAction);
        // The state: f waits for its implicit advance, the save waits for f (and so for a and x).
        for federate in [&a, &b, &f, &x] {
            federate.expect_no_callbacks();
        }
        f.expect_exception(
            proto::TimeAdvanceRequestRequest { time: Some(f.time(30)) },
            RequestForTimeRegulationPending,
        );
        let waiting =
            [NoSaveInProgress, FederateWaitingForFederationToSave, NoSaveInProgress, NoSaveInProgress];
        assert_eq!(save_statuses(&a), waiting, "{case}");
        match way {
            WayOut::Regulator => {
                x.regulate(1);
                assert_eq!(x.events(), ["regulating @25"], "{case}");
                assert_eq!(f.events(), ["regulating @25"], "{case}");
                f.expect_exception(f.send_request(salvo, "early", 25), InvalidLogicalTime);
                assert!(f.send_at(salvo, "late", 26).is_some());
                x.tar(40);
                f.tar(30);
                for federate in [&a, &f, &x] {
                    federate.save_own_state();
                }
                assert_eq!(b.events(), ["saved", "receive late @26 TSO>TSO", "grant @30"], "{case}");
                assert_eq!(f.events(), ["initiate save S @25", "saved", "grant @30"], "{case}");
            }
            WayOut::Abort => {
                b.call_ok(proto::AbortFederationSaveRequest {});
                assert_eq!(
                    (a.events(), b.events()),
                    (vec!["not saved".to_owned()], vec!["not saved".to_owned()])
                );
                // The save is over; the request of f still waits for a time-regulating federate (8.1.6),
                // and then starts where b's instruction left it.
                f.expect_no_callbacks();
                x.regulate(1);
                assert_eq!(x.events(), ["regulating @25"], "{case}");
                assert_eq!(f.events(), ["regulating @25"], "{case}");
            }
            WayOut::DisableTimeConstrained => {
                // Not constrained, f is honoured at once (8.2), still beyond 25 for b, and instructed.
                f.call_ok(proto::DisableTimeConstrainedRequest {});
                assert_eq!(f.events(), ["regulating @25", "initiate save S @25"], "{case}");
                f.save_own_state();
                a.save_own_state();
                x.save_own_state();
                assert_eq!(b.events(), ["saved"], "{case}");
                f.expect_exception(f.send_request(salvo, "early", 25), InvalidLogicalTime);
            }
            WayOut::Resign => {
                f.resign(proto::ResignAction::NoAction);
                a.save_own_state();
                x.save_own_state();
                assert_eq!(b.events(), ["saved"], "{case}");
            }
        }
        if !matches!(way, WayOut::Abort) {
            assert_eq!(a.events(), ["initiate save S @25", "saved"], "{case}");
            let advanced: &[&str] = if matches!(way, WayOut::Regulator) { &["grant @40"] } else { &[] };
            let saved = [advanced, &["initiate save S @25", "saved"]].concat();
            assert_eq!(x.events(), saved, "{case}");
        }
    }
}

/// 4.19 with 8.2 and 4.27 to 4.32: what `b` was told when it was instructed to save at 25 still holds
/// after Federation Saved †, while `b` waits for a grant beyond 25, and after a restore of that save,
/// whose state was captured after the instruction. Once `b` has been granted beyond 25, a federate that
/// becomes time-regulating starts where that grant puts it, as it always did.
#[test]
fn what_an_instruction_to_save_promised_holds_after_the_save_and_its_restore() {
    let [a, b, x, y] = integer();
    let fire = interaction("Fire", &[&x], &[&b]);
    a.regulate(1);
    b.constrain();
    a.tar(20);
    b.tar(30);
    assert_eq!(a.events(), ["regulating @0", "grant @20"]);
    assert_eq!(b.events(), ["constrained @0"]);
    a.call_ok(proto::RequestFederationSaveWithTimeRequest { label: "S".to_owned(), time: Some(a.time(25)) });
    // a moves beyond the save: b has everything up to 25 and is instructed, then the others.
    a.tar(26);
    assert_eq!(a.events(), ["grant @26", "initiate save S @25"]);
    assert_eq!(b.events(), ["initiate save S @25"]);
    for federate in [&a, &b, &x, &y] {
        federate.save_own_state();
    }
    assert_eq!((a.events(), b.events()), (vec!["saved".to_owned()], vec!["saved".to_owned()]));
    assert_eq!(x.events(), ["initiate save S @25", "saved"]);
    assert_eq!(y.events(), ["initiate save S @25", "saved"]);

    // After the save: b still waits for a in its request to 30.
    x.regulate(1);
    assert_eq!(x.events(), ["regulating @25"]);
    x.expect_exception(x.send_request(fire, "early", 25), InvalidLogicalTime);
    assert!(x.send_at(fire, "late", 26).is_some());

    // The restore goes back to before x was time-regulating; the floor of b comes back with it.
    b.call_ok(proto::RequestFederationRestoreRequest { label: "S".to_owned() });
    for federate in [&a, &b, &x, &y] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    assert_eq!(b.events(), ["restore accepted", "restore begun", "initiate restore", "restored"]);
    for federate in [&a, &x, &y] {
        assert_eq!(federate.events(), ["restore begun", "initiate restore", "restored"]);
    }
    x.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
    x.regulate(1);
    assert_eq!(x.events(), ["regulating @25"]);

    // b is granted 30: from then on its grant decides, as before.
    a.tar(40);
    x.tar(40);
    assert_eq!(b.events(), ["grant @30"]);
    y.regulate(1);
    assert_eq!(y.events(), ["regulating @30"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.4 Disable Time Regulation

/// 8.4 has no precondition on the Time Advancing state: the federate stops regulating at once, stays
/// in the Time Advancing state, and the services that need time regulation refuse it.
#[test]
fn disable_time_regulation_in_the_time_advancing_state() {
    // Non-Regulated Grant enabled: b, left without another regulating federate, still advances (8.1.6).
    let (_, [a, b]) = world::<2>(TimeKind::Integer64, true);
    let fire = interaction("Fire", &[&a], &[&b]);
    peers(&[&a, &b], 1);
    let sent = a.send_at(fire, "kept", 9).expect("sent in timestamp order");
    a.tar(5);
    a.expect_no_callbacks();
    assert_eq!(b.galt(), Some(t(6)));
    a.call_ok(proto::DisableTimeRegulationRequest {});
    a.expect_exception(proto::DisableTimeRegulationRequest {}, TimeRegulationIsNotEnabled);
    assert_eq!(b.galt(), None, "a constrains nobody any more");
    a.expect_exception(proto::TimeAdvanceRequestRequest { time: Some(a.time(5)) }, InTimeAdvancingState);
    a.expect_exception(retract(sent), TimeRegulationIsNotEnabled);
    a.expect_exception(
        proto::ModifyLookaheadRequest { lookahead: Some(interval_i64(1)) },
        TimeRegulationIsNotEnabled,
    );
    // Its messages are receive-order messages from now on (8.4): any timestamp, no designator.
    assert_eq!(a.send_at(fire, "plain", 0), None);
    // It is still constrained: the grant waits for b, and the message sent before stays in order.
    a.expect_no_callbacks();
    b.tar(5);
    assert_eq!(a.events(), ["grant @5"]);
    b.tar(10);
    assert_eq!(b.events(), ["receive plain @0 RO>RO", "grant @5", "receive kept @9 TSO>TSO", "grant @10"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.5 Enable Time Constrained

/// 8.5 and 8.6: honoured at once when the logical time does not exceed GALT (equality included),
/// pending otherwise. `InTimeAdvancingState` cannot be observed alone: a federate that is not
/// time-constrained is granted within its request (8.1.2), so it is never found in the Time Advancing
/// state without being constrained; with `TimeConstrainedAlreadyEnabled` the latter has precedence.
#[test]
fn enable_time_constrained_at_or_beyond_galt() {
    let [r, at, ahead, waiting] = integer();
    r.regulate(1);
    at.tar(1);
    ahead.tar(2);
    at.constrain();
    ahead.constrain();
    assert_eq!(at.events(), ["grant @1", "constrained @1"]);
    assert_eq!(ahead.events(), ["grant @2"]);
    at.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    ahead.expect_exception(proto::EnableTimeConstrainedRequest {}, RequestForTimeConstrainedPending);
    // In the Time Advancing state and already constrained: the exception listed last (1.5).
    waiting.constrain();
    waiting.tar(9);
    assert_eq!(waiting.events(), ["constrained @0"]);
    waiting.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    r.tara(1);
    assert_eq!(ahead.events(), ["constrained @2"]);
    assert_eq!((ahead.now(), ahead.galt()), (t(2), Some(t(2))));
}

// ---------------------------------------------------------------------------------------------------
// 8.6 Time Constrained Enabled †

/// 8.6: the argument is the unchanged logical time (also of a time-regulating federate); what was
/// delivered before the callback came in receive order, what is queued afterwards comes in timestamp
/// order, in the Time Advancing state only.
#[test]
fn time_constrained_enabled_starts_timestamp_order_at_the_current_logical_time() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.regulate(1);
    b.tar(4);
    b.regulate(2);
    assert_eq!(b.events(), ["grant @4", "regulating @4"]);
    a.tar(3);
    assert!(a.send_at(fire, "before", 6).is_some());
    assert_eq!(b.events(), ["receive before @6 TSO>RO"]);
    b.constrain();
    assert_eq!(b.events(), ["constrained @4"]);
    assert_eq!(b.now(), t(4));
    assert!(a.send_at(fire, "after", 5).is_some());
    b.expect_no_callbacks();
    b.expect_exception(proto::EnableTimeConstrainedRequest {}, TimeConstrainedAlreadyEnabled);
    b.tara(5);
    b.expect_no_callbacks();
    a.tar(4);
    assert_eq!(b.events(), ["receive after @5 TSO>TSO", "grant @5"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.7 Disable Time Constrained

/// 8.7 has no precondition on the Time Advancing state: the queue is delivered in receive order, and
/// the pending request is granted since nothing can arrive in timestamp order any more (8.1.2).
#[test]
fn disable_time_constrained_in_the_time_advancing_state() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.regulate(1);
    b.constrain();
    assert!(a.send_at(fire, "m7", 7).is_some());
    assert!(a.send_at(fire, "m30", 30).is_some());
    b.tar(20);
    assert_eq!(b.events(), ["constrained @0"]);
    b.call_ok(proto::DisableTimeConstrainedRequest {});
    assert_eq!(b.events(), ["receive m7 @7 TSO>RO", "receive m30 @30 TSO>RO", "grant @20"]);
    assert_eq!(b.now(), t(20));
    b.expect_exception(proto::DisableTimeConstrainedRequest {}, TimeConstrainedIsNotEnabled);
    // Subsequent timestamp-order messages are received in receive order, at once.
    assert!(a.send_at(fire, "m2", 2).is_some());
    assert_eq!(b.events(), ["receive m2 @2 TSO>RO"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.8 to 8.12: the five requests to advance logical time

/// One federate in each state that an exception of 8.8.5 to 8.12.5 is about.
struct AdvanceStates {
    /// Not constrained, Time Granted at logical time 12.
    granted: Fed,
    /// Constrained, last advanced by a Flush Queue Grant: logical time 1, optimistic logical time 3.
    flushed: Fed,
    /// Constrained, in the Time Advancing state (requested 7, nobody regulates).
    advancing: Fed,
    /// Constrained with a request to enable time regulation pending, at logical time 0.
    regulation_pending: Fed,
    /// A request to enable time constrained pending, at logical time 10.
    constrained_pending: Fed,
}

impl AdvanceStates {
    #[track_caller]
    fn new() -> Self {
        // Nobody regulates in the end and the Non-Regulated Grant switch is disabled (8.1.6).
        let [r, c, regulation_pending, advancing] = integer();
        r.regulate(5);
        c.constrain();
        regulation_pending.constrain();
        c.tar(3);
        assert_eq!(c.events(), ["constrained @0", "grant @3"]);
        r.call_ok(proto::DisableTimeRegulationRequest {});
        regulation_pending.regulate(0);
        assert_eq!(regulation_pending.events(), ["constrained @0"]);
        advancing.constrain();
        advancing.tar(7);
        assert_eq!(advancing.events(), ["constrained @0"]);

        let [r, constrained_pending, granted, flushed] = integer();
        let fire = interaction("Fire", &[&r], &[&flushed]);
        r.regulate(1);
        constrained_pending.tar(10);
        constrained_pending.constrain();
        assert_eq!(constrained_pending.events(), ["grant @10"]);
        granted.tar(12);
        assert_eq!(granted.events(), ["grant @12"]);
        flushed.constrain();
        assert!(r.send_at(fire, "m3", 3).is_some());
        flushed.fqr(10);
        assert_eq!(flushed.events(), ["constrained @0", "receive m3 @3 TSO>TSO", "flush @1 olt 3"]);
        Self { granted, flushed, advancing, regulation_pending, constrained_pending }
    }

    /// A refused request has no effect (1.5): nobody got a callback or moved.
    #[track_caller]
    fn unchanged(&self) {
        let all = [
            &self.granted,
            &self.flushed,
            &self.advancing,
            &self.regulation_pending,
            &self.constrained_pending,
        ];
        for federate in all {
            federate.expect_no_callbacks();
        }
        let times = all.map(|federate| federate.now());
        assert_eq!(times, [t(12), t(1), t(0), t(0), t(10)]);
        let again = proto::TimeAdvanceRequestRequest { time: Some(time_i64(7)) };
        self.advancing.expect_exception(again, InTimeAdvancingState);
    }
}

fn at(value: i64) -> Option<proto::LogicalTime> {
    Some(time_i64(value))
}

fn short_time() -> Option<proto::LogicalTime> {
    Some(proto::LogicalTime { data: bytes([0; 7]) })
}

// ---------------------------------------------------------------------------------------------------
// 8.8 Time Advance Request

/// 8.8.5, each exception alone and then with the ones it has precedence over (1.5).
#[test]
fn time_advance_request_exceptions() {
    let s = AdvanceStates::new();
    let request = |time: Option<proto::LogicalTime>| proto::TimeAdvanceRequestRequest { time };
    s.granted.expect_exception(request(at(11)), LogicalTimeAlreadyPassed);
    s.granted.expect_exception(request(None), InvalidLogicalTime);
    s.granted.expect_exception(request(short_time()), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(2)), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(0)), LogicalTimeAlreadyPassed);
    s.advancing.expect_exception(request(at(9)), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(9)), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(11)), RequestForTimeConstrainedPending);
    // With a time that has passed or is invalid: the state has precedence.
    s.advancing.expect_exception(request(at(-1)), InTimeAdvancingState);
    s.advancing.expect_exception(request(None), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(-1)), RequestForTimeRegulationPending);
    s.regulation_pending.expect_exception(request(None), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(9)), RequestForTimeConstrainedPending);
    s.constrained_pending.expect_exception(request(None), RequestForTimeConstrainedPending);
    s.unchanged();
}

/// 8.8.5 b to 8.12.5 b: a time beyond the final time of the representation (Table 21) is no logical
/// time of the federation execution. (Whether a time below the initial time is invalid or has passed is
/// left open by 8.1.1; see FINDINGS.md of the audit.)
#[test]
fn a_time_beyond_the_final_time_is_invalid() {
    let (_, [a]) = world::<1>(TimeKind::Float64, false);
    a.tar(1.0);
    assert_eq!(a.events(), ["grant @1"]);
    let time = Some(time_f64(f64::INFINITY));
    a.expect_exception(proto::TimeAdvanceRequestRequest { time: time.clone() }, InvalidLogicalTime);
    a.expect_exception(proto::TimeAdvanceRequestAvailableRequest { time: time.clone() }, InvalidLogicalTime);
    a.expect_exception(proto::NextMessageRequestRequest { time: time.clone() }, InvalidLogicalTime);
    a.expect_exception(proto::NextMessageRequestAvailableRequest { time: time.clone() }, InvalidLogicalTime);
    a.expect_exception(proto::FlushQueueRequestRequest { time }, InvalidLogicalTime);
    a.expect_exception(
        proto::TimeAdvanceRequestRequest { time: Some(time_f64(0.5)) },
        LogicalTimeAlreadyPassed,
    );
    a.expect_no_callbacks();
    // The final time itself is a logical time.
    a.tar(f64::MAX);
    assert_eq!(a.now(), LogicalTime::Float64(f64::MAX));
}

/// 8.8: the receive-order messages and the timestamp-order messages up to the requested time are
/// delivered, then the grant closes the requested time: it needs GALT beyond it.
#[test]
fn time_advance_request_delivers_through_the_requested_time_and_closes_it() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    a.regulate(1);
    b.constrain();
    assert!(a.send_at(fire, "m6", 6).is_some());
    assert!(a.send_at(fire, "m5", 5).is_some());
    a.send(chat, &[], "note");
    assert_eq!(b.events(), ["constrained @0"]);
    b.tar(5);
    assert_eq!(b.events(), ["receive note"]);
    // GALT 5: a can still send at 5, so the request for 5 waits (granted only below GALT, 8.1.6), and
    // the message at 5 with it, for the others of its timestamp.
    a.tara(4);
    assert_eq!(b.galt(), Some(t(5)));
    assert_eq!(b.events(), Vec::<String>::new());
    a.tara(5);
    assert_eq!(b.events(), ["receive m5 @5 TSO>TSO", "grant @5"]);
    assert_eq!((b.now(), b.lits()), (t(5), Some(t(6))));
}

// ---------------------------------------------------------------------------------------------------
// 8.9 Time Advance Request Available

/// 8.9.5, each exception alone and then with the ones it has precedence over (1.5).
#[test]
fn time_advance_request_available_exceptions() {
    let s = AdvanceStates::new();
    let request = |time: Option<proto::LogicalTime>| proto::TimeAdvanceRequestAvailableRequest { time };
    s.granted.expect_exception(request(at(11)), LogicalTimeAlreadyPassed);
    s.granted.expect_exception(request(None), InvalidLogicalTime);
    s.granted.expect_exception(request(short_time()), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(2)), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(0)), LogicalTimeAlreadyPassed);
    s.advancing.expect_exception(request(at(9)), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(9)), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(11)), RequestForTimeConstrainedPending);
    // With a time that has passed or is invalid: the state has precedence.
    s.advancing.expect_exception(request(at(-1)), InTimeAdvancingState);
    s.advancing.expect_exception(request(None), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(-1)), RequestForTimeRegulationPending);
    s.regulation_pending.expect_exception(request(None), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(9)), RequestForTimeConstrainedPending);
    s.constrained_pending.expect_exception(request(None), RequestForTimeConstrainedPending);
    s.unchanged();
}

/// 8.9: granted when the requested time does not exceed GALT, with the messages queued at that time;
/// more messages with the granted timestamp can follow, and a zero lookahead federate may send at it.
#[test]
fn time_advance_request_available_leaves_the_granted_time_open() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&b]);
    a.regulate(0);
    b.regulate(0);
    b.constrain();
    assert!(a.send_at(fire, "x5", 5).is_some());
    assert_eq!(b.events(), ["regulating @0", "constrained @0"]);
    b.tara(5);
    b.expect_no_callbacks();
    a.tara(5);
    assert_eq!(b.events(), ["receive x5 @5 TSO>TSO", "grant @5"]);
    // Both may still send at 5 (8.9), and b receives what a sends at 5 with its next request.
    assert!(b.send_at(fire, "own", 5).is_some());
    assert!(a.send_at(fire, "y5", 5).is_some());
    b.tara(5);
    assert_eq!(b.events(), ["receive y5 @5 TSO>TSO", "grant @5"]);
    // A Time Advance Request to the same time waits until a has closed it.
    b.tar(5);
    b.expect_no_callbacks();
    a.tar(5);
    assert_eq!(b.events(), ["grant @5"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.10 Next Message Request

/// 8.10.5, each exception alone and then with the ones it has precedence over (1.5).
#[test]
fn next_message_request_exceptions() {
    let s = AdvanceStates::new();
    let request = |time: Option<proto::LogicalTime>| proto::NextMessageRequestRequest { time };
    s.granted.expect_exception(request(at(11)), LogicalTimeAlreadyPassed);
    s.granted.expect_exception(request(None), InvalidLogicalTime);
    s.granted.expect_exception(request(short_time()), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(2)), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(0)), LogicalTimeAlreadyPassed);
    s.advancing.expect_exception(request(at(9)), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(9)), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(11)), RequestForTimeConstrainedPending);
    // With a time that has passed or is invalid: the state has precedence.
    s.advancing.expect_exception(request(at(-1)), InTimeAdvancingState);
    s.advancing.expect_exception(request(None), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(-1)), RequestForTimeRegulationPending);
    s.regulation_pending.expect_exception(request(None), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(9)), RequestForTimeConstrainedPending);
    s.constrained_pending.expect_exception(request(None), RequestForTimeConstrainedPending);
    s.unchanged();
}

/// 8.10: granted at the smallest timestamp that will ever be received, with every message of that
/// timestamp, once GALT is beyond it; at the requested time when no message is that early.
#[test]
fn next_message_request_grants_at_the_next_message_or_at_the_requested_time() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.regulate(1);
    b.regulate(0);
    b.constrain();
    assert!(a.send_at(fire, "m6", 6).is_some());
    assert!(a.send_at(fire, "m4a", 4).is_some());
    assert!(a.send_at(fire, "m4b", 4).is_some());
    assert_eq!(b.events(), ["regulating @0", "constrained @0"]);
    b.nmr(10);
    a.tar(3);
    b.expect_no_callbacks();
    assert_eq!((b.galt(), b.lits()), (Some(t(4)), Some(t(4))));
    a.tar(4);
    assert_eq!(b.events(), ["receive m4a @4 TSO>TSO", "receive m4b @4 TSO>TSO", "grant @4"]);
    // Zero lookahead: nothing can be sent at the granted time any more (8.10.4 b, 8.14.4 c).
    let own = interaction("Fire", &[&b], &[]);
    b.expect_exception(b.send_request(own, "no", 4), InvalidLogicalTime);
    assert!(b.send_at(own, "next", 5).is_some());
    // No message up to 5: granted at the requested time, when GALT is beyond it.
    b.nmr(5);
    b.expect_no_callbacks();
    a.tar(5);
    assert_eq!(b.events(), ["grant @5"]);
    assert_eq!(b.lits(), Some(t(6)));
}

// ---------------------------------------------------------------------------------------------------
// 8.11 Next Message Request Available

/// 8.11.5, each exception alone and then with the ones it has precedence over (1.5).
#[test]
fn next_message_request_available_exceptions() {
    let s = AdvanceStates::new();
    let request = |time: Option<proto::LogicalTime>| proto::NextMessageRequestAvailableRequest { time };
    s.granted.expect_exception(request(at(11)), LogicalTimeAlreadyPassed);
    s.granted.expect_exception(request(None), InvalidLogicalTime);
    s.granted.expect_exception(request(short_time()), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(2)), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(0)), LogicalTimeAlreadyPassed);
    s.advancing.expect_exception(request(at(9)), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(9)), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(11)), RequestForTimeConstrainedPending);
    // With a time that has passed or is invalid: the state has precedence.
    s.advancing.expect_exception(request(at(-1)), InTimeAdvancingState);
    s.advancing.expect_exception(request(None), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(-1)), RequestForTimeRegulationPending);
    s.regulation_pending.expect_exception(request(None), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(9)), RequestForTimeConstrainedPending);
    s.constrained_pending.expect_exception(request(None), RequestForTimeConstrainedPending);
    s.unchanged();
}

/// 8.11: like Next Message Request, but the grant needs GALT at the timestamp only, leaves that
/// timestamp open for more messages, and a zero lookahead federate may send at it.
#[test]
fn next_message_request_available_leaves_the_granted_time_open() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&b]);
    a.regulate(0);
    b.regulate(0);
    b.constrain();
    assert!(a.send_at(fire, "m4", 4).is_some());
    assert_eq!(b.events(), ["regulating @0", "constrained @0"]);
    b.nmra(10);
    b.expect_no_callbacks();
    a.tara(4);
    assert_eq!(b.events(), ["receive m4 @4 TSO>TSO", "grant @4"]);
    assert!(b.send_at(fire, "own", 4).is_some());
    assert!(a.send_at(fire, "n4", 4).is_some());
    b.nmra(10);
    assert_eq!(b.events(), ["receive n4 @4 TSO>TSO", "grant @4"]);
    // No message up to 6: granted at the requested time once GALT has reached it.
    b.nmra(6);
    b.expect_no_callbacks();
    a.tara(6);
    assert_eq!(b.events(), ["grant @6"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.12 Flush Queue Request

/// 8.12.5, each exception alone and then with the ones it has precedence over (1.5).
#[test]
fn flush_queue_request_exceptions() {
    let s = AdvanceStates::new();
    let request = |time: Option<proto::LogicalTime>| proto::FlushQueueRequestRequest { time };
    s.granted.expect_exception(request(at(11)), LogicalTimeAlreadyPassed);
    s.granted.expect_exception(request(None), InvalidLogicalTime);
    s.granted.expect_exception(request(short_time()), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(2)), InvalidLogicalTime);
    s.flushed.expect_exception(request(at(0)), LogicalTimeAlreadyPassed);
    s.advancing.expect_exception(request(at(9)), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(9)), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(11)), RequestForTimeConstrainedPending);
    // With a time that has passed or is invalid: the state has precedence.
    s.advancing.expect_exception(request(at(-1)), InTimeAdvancingState);
    s.advancing.expect_exception(request(None), InTimeAdvancingState);
    s.regulation_pending.expect_exception(request(at(-1)), RequestForTimeRegulationPending);
    s.regulation_pending.expect_exception(request(None), RequestForTimeRegulationPending);
    s.constrained_pending.expect_exception(request(at(9)), RequestForTimeConstrainedPending);
    s.constrained_pending.expect_exception(request(None), RequestForTimeConstrainedPending);
    s.unchanged();
}

/// 8.12: everything queued is delivered; the logical time is the smallest of the requested time, GALT
/// and the smallest timestamp delivered; the optimistic logical time is the same without GALT. A later
/// flush can lower the optimistic logical time, never below the logical time.
#[test]
fn flush_queue_request_grants_without_waiting_and_can_lower_the_optimistic_time() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    a.regulate(1);
    b.constrain();
    c.constrain();
    // Nothing queued and GALT below the requested time: GALT decides, the optimistic time is tR.
    c.fqr(10);
    assert_eq!(c.events(), ["constrained @0", "flush @1 olt 10"]);
    c.expect_exception(proto::FlushQueueRequestRequest { time: at(9) }, InvalidLogicalTime);

    assert!(a.send_at(fire, "m3", 3).is_some());
    assert!(a.send_at(fire, "m8", 8).is_some());
    b.fqr(10);
    assert_eq!(
        b.events(),
        ["constrained @0", "receive m3 @3 TSO>TSO", "receive m8 @8 TSO>TSO", "flush @1 olt 3"]
    );
    // A message below the optimistic logical time arrives: the next flush lowers it (8.12).
    assert!(a.send_at(fire, "m2", 2).is_some());
    b.fqr(3);
    assert_eq!(b.events(), ["receive m2 @2 TSO>TSO", "flush @1 olt 2"]);
    b.fqr(2);
    assert_eq!(b.events(), ["flush @1 olt 2"]);
    // GALT is not the determining value: logical time and optimistic logical time are the same.
    a.tar(9);
    b.fqr(5);
    assert_eq!(b.events(), ["flush @5 olt 5"]);
    assert_eq!(b.now(), t(5));
}

// ---------------------------------------------------------------------------------------------------
// 8.13 Flush Queue Grant †

/// 8.13.4: a pending lookahead reduction advances with the logical time (a); the federate may send
/// from the optimistic logical time plus the lookahead it would have there (b); the request it answers
/// is over, and it was a Flush Queue Request (8.13.3 c, d).
#[test]
fn flush_queue_grant_postconditions() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&b]);
    a.regulate(1);
    b.regulate(4);
    b.constrain();
    b.modify_lookahead(1);
    assert!(a.send_at(fire, "m6", 6).is_some());
    assert_eq!(b.events(), ["regulating @0", "constrained @0"]);
    b.fqr(10);
    let callbacks = b.callbacks();
    let Some(Callback::FlushQueueGrant(grant)) = callbacks.last() else {
        panic!("a Flush Queue Grant ends a Flush Queue Request: {callbacks:?}")
    };
    assert_eq!(time_of(b.kind, grant.time.as_ref()), t(1));
    assert_eq!(time_of(b.kind, grant.optimistic_time.as_ref()), t(6));
    assert_eq!(b.show(&callbacks[0]), "receive m6 @6 TSO>TSO");
    assert_eq!((b.now(), b.lookahead()), (t(1), i(3)), "4 less the one unit advanced");
    // At the optimistic logical time 6 the lookahead would be down to the requested 1.
    b.expect_exception(b.send_request(fire, "no", 6), InvalidLogicalTime);
    assert!(b.send_at(fire, "ok", 7).is_some());
    // Time Granted again: Modify Lookahead is not refused for the Time Advancing state.
    b.modify_lookahead(1);
    // No timestamp-order message below the logical time of the grant follows (c). This is not a rule
    // of its own: the grant is at b's GALT, a's logical time plus lookahead, below which a cannot
    // send, grant or not. What can be observed is the edge: a message at exactly the granted time is
    // accepted and still reaches b in timestamp order.
    a.expect_exception(a.send_request(fire, "no", 0), InvalidLogicalTime);
    assert!(a.send_at(fire, "edge", 1).is_some());
    a.tar(9);
    b.tar(6);
    assert_eq!(b.events(), ["receive edge @1 TSO>TSO", "grant @6"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.14 Time Advance Grant †

/// 8.14.4: a pending lookahead reduction advances with the logical time (a); the federate may send
/// from the granted time plus its actual lookahead (b); the four other requests are all answered by
/// a Time Advance Grant (8.14.3 d) that ends the Time Advancing state.
#[test]
fn time_advance_grant_postconditions() {
    let [a] = integer();
    let fire = interaction("Fire", &[&a], &[]);
    a.regulate(5);
    a.modify_lookahead(1);
    a.tara(2);
    let granted: proto::TimeAdvanceGrant = a
        .callbacks()
        .pop()
        .and_then(|c| match c {
            Callback::TimeAdvanceGrant(grant) => Some(grant),
            _ => None,
        })
        .expect("a Time Advance Grant");
    assert_eq!(time_of(a.kind, granted.time.as_ref()), t(2));
    assert_eq!((a.now(), a.lookahead()), (t(2), i(3)), "5 less the two units advanced");
    a.expect_exception(a.send_request(fire, "no", 4), InvalidLogicalTime);
    assert!(a.send_at(fire, "ok", 5).is_some());
    a.tar(3);
    a.nmr(4);
    a.nmra(9);
    assert_eq!(a.events(), ["grant @3", "grant @4", "grant @9"]);
    assert_eq!((a.now(), a.lookahead()), (t(9), i(1)), "the requested lookahead is reached and kept");
    a.modify_lookahead(1);
}

// ---------------------------------------------------------------------------------------------------
// 8.15 Enable Asynchronous Delivery

/// 8.15: receive-order messages reach a constrained federate in the Time Granted state too;
/// timestamp-order messages still wait for the Time Advancing state (8.6).
#[test]
fn asynchronous_delivery_releases_receive_order_messages_only() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[&b]);
    let chat = interaction("Chat", &[&a], &[&b]);
    a.regulate(1);
    b.constrain();
    assert!(a.send_at(fire, "m5", 5).is_some());
    a.send(chat, &[], "note");
    assert_eq!(b.events(), ["constrained @0"]);
    b.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    assert_eq!(b.events(), ["receive note"]);
    b.expect_exception(proto::EnableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyEnabled);
    a.tar(9);
    b.expect_no_callbacks();
    // In the Time Advancing state nothing changes: both kinds are delivered.
    a.send(chat, &[], "again");
    assert_eq!(b.events(), ["receive again"]);
    b.tar(5);
    assert_eq!(b.events(), ["receive m5 @5 TSO>TSO", "grant @5"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.16 Disable Asynchronous Delivery

/// 8.16: back to the default, a constrained federate gets receive-order messages in the Time Advancing
/// state only. The switch exists for a federate that is not constrained, without effect on it.
#[test]
fn disable_asynchronous_delivery_holds_receive_order_messages_until_the_next_request() {
    let [a, b] = integer();
    let chat = interaction("Chat", &[&a, &b], &[&a, &b]);
    b.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyDisabled);
    b.constrain();
    b.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    b.call_ok(proto::DisableAsynchronousDeliveryRequest {});
    b.expect_exception(proto::DisableAsynchronousDeliveryRequest {}, AsynchronousDeliveryAlreadyDisabled);
    a.send(chat, &[], "held");
    assert_eq!(b.events(), ["constrained @0"]);
    b.nmra(0);
    assert_eq!(b.events(), ["receive held", "grant @0"]);
    // a is not constrained: it receives at once with the switch in either position.
    a.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    a.call_ok(proto::DisableAsynchronousDeliveryRequest {});
    b.send(chat, &[], "free");
    assert_eq!(a.events(), ["receive free"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.17 Query GALT

/// 8.17 with 8.1.6: GALT is undefined without another time-regulating federate (the indicator says
/// so and no value is supplied); otherwise it follows what the others can still send.
#[test]
fn query_galt_is_defined_by_the_other_regulating_federates() {
    let [a, b] = integer();
    let undefined = b.call_ok(proto::QueryGaltRequest {}).result.expect("a time query return");
    assert_eq!((undefined.logical_time_is_valid, undefined.logical_time), (false, None));
    a.regulate(0);
    // The federate's own regulation does not define its GALT.
    assert_eq!((a.galt(), b.galt()), (None, Some(t(0))));
    let defined = b.call_ok(proto::QueryGaltRequest {}).result.expect("a time query return");
    assert_eq!((defined.logical_time_is_valid, defined.logical_time), (true, Some(time_i64(0))));
    // Zero lookahead: a Time Advance Request Available leaves the granted time open, a Time Advance
    // Request closes it (8.1.5).
    a.tara(5);
    assert_eq!(b.galt(), Some(t(5)));
    a.tar(5);
    assert_eq!(b.galt(), Some(t(6)));
    a.modify_lookahead(3);
    assert_eq!(b.galt(), Some(t(8)));
    // It applies to a federate that is not constrained too, and is undefined again without regulator.
    b.regulate(2);
    assert_eq!(a.galt(), Some(t(2)));
    a.call_ok(proto::DisableTimeRegulationRequest {});
    assert_eq!((a.galt(), b.galt()), (Some(t(2)), None));
}

// ---------------------------------------------------------------------------------------------------
// 8.18 Query Logical Time

/// 8.18 with 8.1.2: the initial time at the join, unchanged by a pending request, the time of the
/// last grant or of Time Regulation Enabled † afterwards.
#[test]
fn query_logical_time_follows_the_grants() {
    for kind in [TimeKind::Integer64, TimeKind::Float64] {
        let (_, [a, b]) = world::<2>(kind, false);
        let joined = a.call_ok(proto::QueryLogicalTimeRequest {}).result;
        assert_eq!(time_of(kind, joined.as_ref()), kind.initial());
        a.regulate(1);
        b.constrain();
        b.tar(4);
        assert_eq!(b.now(), kind.initial(), "the request alone does not advance the federate");
        a.tar(6);
        let granted = b.call_ok(proto::QueryLogicalTimeRequest {}).result;
        assert_eq!(granted, Some(b.time(4)));
        // Becoming time-regulating behind a constrained federate sets the logical time (8.3.4 a).
        let (_, [r, c, late]) = world::<3>(kind, false);
        r.regulate(1);
        c.constrain();
        r.tar(9);
        c.tara(7);
        late.regulate(0);
        assert_eq!(late.call_ok(proto::QueryLogicalTimeRequest {}).result, Some(late.time(7)));
    }
}

// ---------------------------------------------------------------------------------------------------
// 8.19 Query LITS

/// 8.19 with 8.1.6: LITS is the smaller of GALT and the first queued timestamp-order message, and is
/// undefined when both are missing.
#[test]
fn query_lits_is_galt_or_the_first_queued_message() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a], &[&b, &c]);
    let undefined = b.call_ok(proto::QueryLitsRequest {}).result.expect("a time query return");
    assert_eq!((undefined.logical_time_is_valid, undefined.logical_time), (false, None));
    a.regulate(2);
    b.constrain();
    let defined = b.call_ok(proto::QueryLitsRequest {}).result.expect("a time query return");
    assert_eq!((defined.logical_time_is_valid, defined.logical_time), (true, Some(time_i64(2))));
    assert!(a.send_at(fire, "m7", 7).is_some());
    assert_eq!((b.galt(), b.lits()), (Some(t(2)), Some(t(2))));
    a.tar(10);
    assert_eq!((b.galt(), b.lits()), (Some(t(12)), Some(t(7))));
    // c is not constrained: the message was delivered to it, nothing is queued (footnote 18).
    assert_eq!((c.galt(), c.lits()), (Some(t(12)), Some(t(12))));
    // GALT undefined, a message still queued: LITS is its timestamp.
    a.call_ok(proto::DisableTimeRegulationRequest {});
    assert_eq!((b.galt(), b.lits(), c.lits()), (None, Some(t(7)), None));
}

// ---------------------------------------------------------------------------------------------------
// 8.20 Modify Lookahead

/// 8.20.5 with 1.5: `TimeRegulationIsNotEnabled` over `InTimeAdvancingState` over `InvalidLookahead`.
#[test]
fn modify_lookahead_exception_precedence() {
    let [a, b, c] = integer();
    let modify = |lookahead: Option<proto::LogicalTimeInterval>| proto::ModifyLookaheadRequest { lookahead };
    peers(&[&a, &b], 2);
    c.constrain();
    a.tar(5);
    c.tar(5);
    assert_eq!(c.events(), ["constrained @0"]);
    // c: invalid lookahead, in the Time Advancing state, not time-regulating.
    c.expect_exception(modify(Some(interval_i64(-1))), TimeRegulationIsNotEnabled);
    c.expect_exception(modify(Some(interval_i64(1))), TimeRegulationIsNotEnabled);
    // a: invalid lookahead, in the Time Advancing state.
    a.expect_exception(modify(Some(interval_i64(-1))), InTimeAdvancingState);
    a.expect_exception(modify(Some(interval_i64(3))), InTimeAdvancingState);
    // b: the lookahead alone.
    b.expect_exception(modify(Some(interval_i64(-1))), InvalidLookahead);
    b.expect_exception(modify(None), InvalidLookahead);
    assert_eq!((a.lookahead(), b.lookahead(), a.galt()), (i(2), i(2), Some(t(2))));
}

/// 8.20: an increase is the actual lookahead at once and bounds what is sent; a reduction is reached
/// as the logical time advances; a new request replaces the pending one.
#[test]
fn modify_lookahead_takes_effect_at_once_or_gradually() {
    let [a, b] = integer();
    let fire = interaction("Fire", &[&a], &[]);
    a.regulate(2);
    a.modify_lookahead(6);
    assert_eq!((a.lookahead(), b.galt()), (i(6), Some(t(6))));
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    assert!(a.send_at(fire, "ok", 6).is_some());
    // Reduction to zero: the sum of logical time and lookahead never decreases.
    a.modify_lookahead(0);
    assert_eq!((a.lookahead(), b.galt()), (i(6), Some(t(6))));
    a.tara(4);
    assert_eq!((a.lookahead(), b.galt()), (i(2), Some(t(6))));
    a.expect_exception(a.send_request(fire, "no", 5), InvalidLogicalTime);
    // A value between the requested and the actual lookahead is still a reduction.
    a.modify_lookahead(1);
    a.tara(9);
    assert_eq!((a.lookahead(), b.galt()), (i(1), Some(t(10))));
    // The same value again is accepted and changes nothing.
    a.modify_lookahead(1);
    assert_eq!(a.lookahead(), i(1));
}

// ---------------------------------------------------------------------------------------------------
// 8.21 Query Lookahead

/// 8.21: the actual lookahead, which lags behind a requested reduction; time regulation is required.
#[test]
fn query_lookahead_returns_the_actual_lookahead() {
    let [a] = integer();
    a.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
    a.regulate(4);
    assert_eq!(a.call_ok(proto::QueryLookaheadRequest {}).result, Some(interval_i64(4)));
    a.modify_lookahead(1);
    assert_eq!(a.call_ok(proto::QueryLookaheadRequest {}).result, Some(interval_i64(4)));
    a.tar(1);
    assert_eq!(a.call_ok(proto::QueryLookaheadRequest {}).result, Some(interval_i64(3)));
    a.call_ok(proto::DisableTimeRegulationRequest {});
    a.expect_exception(proto::QueryLookaheadRequest {}, TimeRegulationIsNotEnabled);
}

// ---------------------------------------------------------------------------------------------------
// 8.22 Retract

/// 8.22.3 f and g: Time Granted, the timestamp has to be larger than the logical time plus the actual
/// lookahead; Time Advancing, larger than the requested time plus the actual lookahead. 8.22.5 with
/// 1.5: `TimeRegulationIsNotEnabled` over `InvalidMessageRetractionHandle` over
/// `MessageCanNoLongerBeRetracted`.
#[test]
fn retract_bounds_in_both_states_and_exception_precedence() {
    let [a, b, c] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&c]);
    peers(&[&a, &b], 1);
    // Both faults at once: the designator of a message of b, which b itself cannot retract any more,
    // is not one of a. The exception listed later wins (1.5).
    let of_b = b.send_at(fire, "b1", 1).expect("sent in timestamp order");
    b.expect_exception(retract(of_b), MessageCanNoLongerBeRetracted);
    a.expect_exception(retract(of_b), InvalidMessageRetractionHandle);
    assert_eq!(c.events().len(), 1);
    let m1 = a.send_at(fire, "m1", 1).expect("sent in timestamp order");
    let m6 = a.send_at(fire, "m6", 6).expect("sent in timestamp order");
    let m7 = a.send_at(fire, "m7", 7).expect("sent in timestamp order");
    let m9 = a.send_at(fire, "m9", 9).expect("sent in timestamp order");
    assert_eq!(c.events().len(), 4);
    // Time Granted at 0 with lookahead 1: a timestamp of 1 is not larger than 0 + 1.
    a.expect_exception(retract(m1), MessageCanNoLongerBeRetracted);
    // Time Advancing to 5: the bound is 5 + 1, although the logical time is still 0.
    a.tar(5);
    a.expect_no_callbacks();
    a.expect_exception(retract(m6), MessageCanNoLongerBeRetracted);
    a.call_ok(retract(m7));
    assert_eq!(c.events(), ["retract"]);
    a.expect_exception(retract(m7), MessageCanNoLongerBeRetracted);
    // A designator that was never given to a.
    a.expect_exception(retract(MessageRetractionHandle(m9.0 + 1)), InvalidMessageRetractionHandle);
    // Not time-regulating: whatever the designator is.
    a.call_ok(proto::DisableTimeRegulationRequest {});
    a.expect_exception(retract(m9), TimeRegulationIsNotEnabled);
    a.expect_exception(retract(m6), TimeRegulationIsNotEnabled);
    a.expect_exception(retract(MessageRetractionHandle(m9.0 + 1)), TimeRegulationIsNotEnabled);
    c.expect_exception(retract(m9), TimeRegulationIsNotEnabled);
    c.expect_no_callbacks();
    // A message sent in receive order has no designator to retract it with (8.22 b, Table 2).
    assert_eq!(a.send_at(fire, "plain", 9), None);
}

// ---------------------------------------------------------------------------------------------------
// 8.23 Request Retraction †

/// 8.23: the federates that received the message are asked to retract it, with the designator they
/// got; a copy still queued is dequeued and never delivered, without a callback.
#[test]
fn request_retraction_reaches_the_federates_that_received_the_message() {
    let [a, free, queued, flushed] = integer();
    let fire = interaction("Fire", &[&a], &[&free, &queued, &flushed]);
    a.regulate(1);
    queued.constrain();
    flushed.constrain();
    let handle = a.send_at(fire, "m8", 8).expect("sent in timestamp order");
    assert_eq!(free.events(), ["receive m8 @8 TSO>RO"]);
    flushed.fqr(10);
    assert_eq!(flushed.events(), ["constrained @0", "receive m8 @8 TSO>TSO", "flush @1 olt 8"]);
    assert_eq!(queued.events(), ["constrained @0"]);
    a.call_ok(retract(handle));
    for receiver in [&free, &flushed] {
        let request: proto::RequestRetraction = receiver.expect();
        assert_eq!(request.retraction, Some(handle.to_proto()));
    }
    queued.expect_no_callbacks();
    assert_eq!(queued.lits(), Some(t(1)), "nothing is queued any more");
    a.tar(20);
    queued.tar(15);
    assert_eq!(queued.events(), ["grant @15"]);
}

// ---------------------------------------------------------------------------------------------------
// 8.24 Change Attribute Order Type

fn change_attribute_order(
    instance: ObjectInstanceHandle,
    attributes: &[AttributeHandle],
    order: i32,
) -> proto::ChangeAttributeOrderTypeRequest {
    proto::ChangeAttributeOrderTypeRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(convert::encode_handle_set(attributes.iter().copied())),
        order_type: order,
    }
}

fn change_default_order(
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    order: i32,
) -> proto::ChangeDefaultAttributeOrderTypeRequest {
    proto::ChangeDefaultAttributeOrderTypeRequest {
        the_object_class: Some(class.to_proto()),
        attributes: Some(convert::encode_handle_set(attributes.iter().copied())),
        order_type: order,
    }
}

/// Moves the ownership of one instance attribute: unconditional divestiture, then acquisition of the
/// unowned attribute (7.2, 7.9).
#[track_caller]
fn transfer(from: &Fed, to: &Fed, instance: ObjectInstanceHandle, attribute: AttributeHandle) {
    from.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(convert::encode_handle_set([attribute])),
        user_supplied_tag: bytes("divest"),
    });
    to.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([attribute])),
        user_supplied_tag: bytes("acquire"),
    });
    let acquired = to
        .callbacks()
        .into_iter()
        .any(|callback| matches!(callback, Callback::AttributeOwnershipAcquisitionNotification(_)));
    assert!(acquired, "the attribute changed hands");
    from.callbacks();
}

/// 8.24: when the ownership of an instance attribute changes, its preferred order type becomes the
/// default of the new owner for the class attribute (8.25), whatever the previous owner had chosen.
/// That is for the updates that follow: a message already sent keeps its order type.
#[test]
fn an_ownership_change_resets_the_order_type_for_future_updates_only() {
    let [a, b, queue, free] = integer();
    let (instance, position, _) = track(&a, &[&b, &queue, &free]);
    let class = b.publish("Track", &["Position"]);
    a.regulate(1);
    b.regulate(1);
    queue.constrain();
    assert_eq!(queue.events(), ["constrained @0"]);
    // a sends one update in timestamp order, then prefers receive order for its instance attribute.
    assert!(a.update_at(instance, &[(position, "p")], "queued", 5).is_some());
    a.call_ok(change_attribute_order(instance, &[position], RO));
    assert_eq!(a.update_at(instance, &[(position, "p")], "plain", 5), None);
    assert_eq!(free.events(), ["reflect queued @5 TSO>RO", "reflect plain @5 RO>RO"]);

    // b comes to own it: the default of b is the order type of the FDD, timestamp order.
    transfer(&a, &b, instance, position);
    assert!(b.update_at(instance, &[(position, "p")], "from b", 6).is_some());
    b.expect_exception(b.update_request(instance, &[(position, "p")], "early", 0), InvalidLogicalTime);
    a.expect_exception(change_attribute_order(instance, &[position], RO), AttributeNotOwned);
    // Back to a, which has changed its default for the class attribute in the meantime (8.25).
    a.call_ok(change_default_order(class, &[position], RO));
    transfer(&b, &a, instance, position);
    assert_eq!(a.update_at(instance, &[(position, "p")], "from a", 0), None);
    free.callbacks();

    // The update that waited in a queue across both transfers is still a timestamp-order message.
    a.tar(9);
    b.tar(9);
    queue.tar(8);
    let lines: Vec<String> = queue
        .events()
        .into_iter()
        .filter(|line| line.contains("reflect") || line.contains("grant"))
        .collect();
    assert_eq!(
        lines,
        [
            "reflect plain @5 RO>RO",
            "reflect from a @0 RO>RO",
            "reflect queued @5 TSO>TSO",
            "reflect from b @6 TSO>TSO",
            "grant @8"
        ]
    );
}

/// 8.24.5 with 1.5: `ObjectInstanceNotKnown` over `AttributeNotDefined` over `AttributeNotOwned`.
#[test]
fn change_attribute_order_type_exception_precedence() {
    let [a, b, c] = integer();
    let (instance, position, label) = track(&a, &[&b]);
    let unknown = AttributeHandle(9999);
    // b knows the instance and owns nothing of it.
    b.expect_exception(change_attribute_order(instance, &[position], TSO), AttributeNotOwned);
    b.expect_exception(change_attribute_order(instance, &[position, unknown], TSO), AttributeNotDefined);
    b.expect_exception(change_attribute_order(instance, &[unknown], TSO), AttributeNotDefined);
    // c does not know the instance; neither attribute is owned by it, one is not even defined.
    c.expect_exception(change_attribute_order(instance, &[position], TSO), ObjectInstanceNotKnown);
    c.expect_exception(change_attribute_order(instance, &[unknown], TSO), ObjectInstanceNotKnown);
    c.expect_exception(
        change_attribute_order(ObjectInstanceHandle(77), &[label], TSO),
        ObjectInstanceNotKnown,
    );
    // One attribute that a does not own makes the whole request fail, without effect on the other.
    transfer(
        &a,
        &{
            b.publish("Track", &["Label"]);
            b.clone()
        },
        instance,
        label,
    );
    a.regulate(1);
    a.expect_exception(change_attribute_order(instance, &[position, label], RO), AttributeNotOwned);
    assert!(a.update_at(instance, &[(position, "p")], "still TSO", 5).is_some());
}

// ---------------------------------------------------------------------------------------------------
// 8.25 Change Default Attribute Order Type

/// 8.25: the default belongs to the class attribute and the federate, whatever object class was used
/// to designate the class attribute; it is used when the federate comes to own an instance attribute
/// and leaves the instance attributes it owns already alone.
#[test]
fn the_default_order_type_is_per_class_attribute_whatever_the_class_used() {
    let [a, b] = integer();
    let track_class = a.publish("Track", &["Position", "Label"]);
    let air_track = a.publish("Track.AirTrack", &["Position", "Label"]);
    b.publish("Track", &["Position"]);
    let (position, label) = (a.attribute(track_class, "Position"), a.attribute(track_class, "Label"));
    a.regulate(1);
    b.regulate(1);
    let before = a.register("Track");
    // Designated at the subclass: it is the same class attribute.
    a.call_ok(change_default_order(air_track, &[position], RO));
    let plain = a.register("Track");
    let air = a.register("Track.AirTrack");
    assert_eq!(a.update_at(plain, &[(position, "p")], "track", 5), None);
    assert_eq!(a.update_at(air, &[(position, "p")], "air track", 5), None);
    assert!(a.update_at(before, &[(position, "p")], "owned before", 5).is_some());
    // The other class attributes and the other federates keep their defaults.
    a.call_ok(change_default_order(track_class, &[label], TSO));
    assert!(a.update_at(a.register("Track"), &[(label, "l")], "label", 5).is_some());
    assert!(b.update_at(b.register("Track"), &[(position, "p")], "b", 5).is_some());
    // Changed back at the superclass: for the instances registered from now on.
    a.call_ok(change_default_order(track_class, &[position], TSO));
    assert!(a.update_at(a.register("Track.AirTrack"), &[(position, "p")], "again", 5).is_some());
    assert_eq!(a.update_at(air, &[(position, "p")], "unchanged", 5), None);
}

/// 8.25.5 with 1.5: `ObjectClassNotDefined` over `AttributeNotDefined`; an attribute that exists but
/// is not available at the designated class is not defined for it.
#[test]
fn change_default_attribute_order_type_exception_precedence() {
    let [a] = integer();
    let track_class = a.object_class("Track");
    let root = a.object_class("HLAobjectRoot");
    let position = a.attribute(track_class, "Position");
    let unknown = AttributeHandle(9999);
    a.expect_exception(change_default_order(track_class, &[position, unknown], RO), AttributeNotDefined);
    a.expect_exception(change_default_order(root, &[position], RO), AttributeNotDefined);
    a.expect_exception(change_default_order(ObjectClassHandle(9999), &[unknown], RO), ObjectClassNotDefined);
    a.expect_exception(change_default_order(ObjectClassHandle(9999), &[position], RO), ObjectClassNotDefined);
    let missing = proto::ChangeDefaultAttributeOrderTypeRequest {
        the_object_class: None,
        attributes: None,
        order_type: RO,
    };
    a.expect_exception(missing, ObjectClassNotDefined);
    // Nothing was changed by the refused requests.
    a.publish("Track", &["Position"]);
    a.regulate(1);
    assert!(a.update_at(a.register("Track"), &[(position, "p")], "default", 5).is_some());
}

// ---------------------------------------------------------------------------------------------------
// 8.26 Change Interaction Order Type

fn change_interaction_order(
    class: InteractionClassHandle,
    order: i32,
) -> proto::ChangeInteractionOrderTypeRequest {
    proto::ChangeInteractionOrderTypeRequest { interaction_class: Some(class.to_proto()), order_type: order }
}

/// 8.26: the change is for the specified interaction class (not its subclasses), for the invoking
/// federate, for the interactions it sends from then on.
#[test]
fn the_interaction_order_type_changes_for_that_class_and_that_federate() {
    let [a, b, queue] = integer();
    let fire = interaction("Fire", &[&a, &b], &[&queue]);
    let salvo = a.publish_interaction("Fire.Salvo");
    a.regulate(1);
    b.regulate(1);
    queue.constrain();
    assert!(a.send_at(fire, "before", 5).is_some());
    a.call_ok(change_interaction_order(fire, RO));
    assert_eq!(a.send_at(fire, "fire", 0), None);
    assert!(a.send_at(salvo, "salvo", 5).is_some(), "the subclass keeps the order type of the FDD");
    assert!(b.send_at(fire, "b", 5).is_some(), "the other federate keeps its own");
    a.call_ok(change_interaction_order(fire, TSO));
    a.expect_exception(a.send_request(fire, "early", 0), InvalidLogicalTime);
    // What was sent before the change keeps the order type it was sent with.
    a.tar(9);
    b.tar(9);
    queue.tar(8);
    assert_eq!(
        queue.events(),
        [
            "constrained @0",
            "receive fire @0 RO>RO",
            "receive before @5 TSO>TSO",
            "receive salvo @5 TSO>TSO",
            "receive b @5 TSO>TSO",
            "grant @8"
        ]
    );
}

/// 8.26.5 with 1.5: `InteractionClassNotDefined` over `InteractionClassNotPublished`. Publishing a
/// subclass, or publishing the class as a directed interaction only (5.8), is not publishing the class.
#[test]
fn change_interaction_order_type_exception_precedence() {
    let [a, b] = integer();
    let (_, _, _) = track(&b, &[&a]);
    let fire = a.interaction_class("Fire");
    a.publish_interaction("Fire.Salvo");
    a.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(a.object_class("Track").to_proto()),
        interaction_classes: Some(convert::encode_handle_set([fire])),
    });
    a.expect_exception(change_interaction_order(fire, RO), InteractionClassNotPublished);
    a.expect_exception(
        change_interaction_order(InteractionClassHandle(9999), RO),
        InteractionClassNotDefined,
    );
    let missing = proto::ChangeInteractionOrderTypeRequest { interaction_class: None, order_type: RO };
    a.expect_exception(missing, InteractionClassNotDefined);
    a.publish_interaction("Fire");
    a.call_ok(change_interaction_order(fire, RO));
    // Unpublishing ends the right to change it.
    a.call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(fire.to_proto()) });
    a.expect_exception(change_interaction_order(fire, TSO), InteractionClassNotPublished);
}

// ---------------------------------------------------------------------------------------------------
// follow-ups: Local Delete Object Instance (6.18) and the messages queued for the instance

/// The standard does not say what becomes of the messages queued for an object instance that the
/// receiver deletes locally. They are evaluated when they are eligible for delivery, like every queued
/// message (8.1.8): a reflection is delivered if the federate knows the instance again by then (it was
/// rediscovered), and dropped otherwise; a Remove Object Instance † is for a known instance only
/// (6.17). A dropped message neither ends a Next Message Request nor delays the grant.
#[test]
fn local_delete_and_the_messages_queued_for_the_instance() {
    let [a, b] = integer();
    let (instance, position, _) = track(&a, &[&b]);
    a.regulate(1);
    b.constrain();
    assert_eq!(b.events(), ["constrained @0"]);
    let local_delete =
        || proto::LocalDeleteObjectInstanceRequest { object_instance: Some(instance.to_proto()) };

    // Still subscribed: the instance is discovered again at once, and the queued update is reflected.
    assert!(a.update_at(instance, &[(position, "p")], "u5", 5).is_some());
    b.call_ok(local_delete());
    assert_eq!(b.events(), ["discover"]);
    b.nmr(10);
    a.tar(6);
    assert_eq!(b.events(), ["reflect u5 @5 TSO>TSO", "grant @5"]);

    // Not rediscovered (the deletion of the instance is scheduled, 6.16): the queued update and the
    // queued removal are dropped when their time comes, and the request is granted at its own time.
    assert!(a.update_at(instance, &[(position, "p")], "u8", 8).is_some());
    assert!(a.delete_at(instance, "gone", 9).is_some());
    b.call_ok(local_delete());
    b.expect_no_callbacks();
    b.expect_exception(local_delete(), ObjectInstanceNotKnown);
    b.nmr(12);
    b.expect_no_callbacks();
    a.tar(20);
    assert_eq!(b.events(), ["grant @12"]);
    assert_eq!(b.lits(), Some(t(21)), "nothing is left in the queue");
}
