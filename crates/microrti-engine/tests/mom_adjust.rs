//! The MOM adjust interactions and the unsolicited federate reports (11.3 a, 11.4.1, 11.5), through
//! the services a managing federate uses.

use crate::common;
use crate::om;
use common::*;

const SET_TIMING: &str = "HLAmanager.HLAfederate.HLAadjust.HLAsetTiming";
const MODIFY_STATE: &str = "HLAmanager.HLAfederate.HLAadjust.HLAmodifyAttributeState";
const FEDERATE_SWITCHES: &str = "HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches";
const FEDERATION_SWITCHES: &str = "HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches";
const MOM_EXCEPTION: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception";
const FEDERATE_LOST: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportFederateLost";

/// `HLAunicodeString`: the number of UTF-16 code units, then the units, big-endian.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut octets = Vec::from(u32::try_from(units.len()).unwrap().to_be_bytes());
    octets.extend(units.into_iter().flat_map(u16::to_be_bytes));
    octets
}

/// A handle parameter: a variable array of the octets of the handle.
fn handle_array(handle: impl AsRef<[u8]>) -> Vec<u8> {
    let handle = handle.as_ref();
    let mut octets = Vec::from(u32::try_from(handle.len()).unwrap().to_be_bytes());
    octets.extend_from_slice(handle);
    octets
}

fn int32(value: i32) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

/// A managing federate that sends one class of interaction and watches the MOM exception reports.
struct Manager<'a> {
    federate: &'a TestFederate,
    class: InteractionClassHandle,
    report: InteractionClassHandle,
    service: String,
}

impl<'a> Manager<'a> {
    fn new(federate: &'a TestFederate, class_name: &str) -> Self {
        let class = federate.publish_interaction(class_name);
        let report = federate.subscribe_interaction(MOM_EXCEPTION);
        Self { federate, class, report, service: format!("HLAinteractionRoot.{class_name}") }
    }

    fn send(&self, values: &[(&str, Vec<u8>)]) {
        let values = values.iter().map(|(name, value)| (self.federate.parameter(self.class, name).0, value));
        self.federate.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(self.class.to_proto()),
            parameter_values: Some(parameter_values(values)),
            user_supplied_tag: bytes("tag"),
        });
    }

    /// Sends and expects that the RTI acted on the interaction: no report.
    #[track_caller]
    fn accepted(&self, values: &[(&str, Vec<u8>)]) {
        self.send(values);
        let reports: Vec<proto::ReceiveInteraction> = self.federate.take();
        assert!(reports.is_empty(), "unexpected MOM report: {reports:?}");
    }

    /// Sends and expects `HLAreportMOMexception` with exactly these octets.
    #[track_caller]
    fn refused(&self, values: &[(&str, Vec<u8>)], exception: &str, parameter_error: bool) {
        self.send(values);
        let message: proto::ReceiveInteraction = self.federate.expect();
        assert_eq!(message.interaction_class, Some(self.report.to_proto()));
        assert!(message.user_supplied_tag.is_empty());
        assert_eq!(message.producing_federate, Some(FederateHandle(0).to_proto()));
        let parameter = |name| self.federate.parameter(self.report, name);
        let expected = BTreeMap::from([
            (parameter("HLAfederate"), Bytes::from(handle_array(self.federate.handle.encode()))),
            (parameter("HLAservice"), Bytes::from(unicode(&self.service))),
            (parameter("HLAexception"), Bytes::from(unicode(exception))),
            (parameter("HLAparameterError"), Bytes::from(int32(parameter_error.into()))),
        ]);
        assert_eq!(parameter_values_of(message.parameter_values.as_ref().unwrap()), expected);
    }
}

fn federate_parameter(federate: &TestFederate) -> (&'static str, Vec<u8>) {
    ("HLAfederate", handle_array(federate.handle.encode()))
}

#[test]
fn a_malformed_adjust_interaction_is_answered_with_a_mom_exception_report() {
    let rti = TestRti::new();
    let [manager, subject, observer] = rti.restaurant("MOM");
    let timing = Manager::new(&manager, SET_TIMING);
    observer.subscribe_interaction(MOM_EXCEPTION);

    // Table 20: a missing parameter and a parameter that cannot be decoded are parameter errors.
    timing.refused(&[federate_parameter(&subject)], "parameter HLAreportPeriod is missing", true);
    let _: proto::ReceiveInteraction = observer.expect();
    timing.refused(&[("HLAreportPeriod", int32(5))], "parameter HLAfederate is missing", true);
    timing.refused(
        &[("HLAfederate", handle_array([0, 0, 1])), ("HLAreportPeriod", int32(5))],
        "parameter HLAfederate has 3 octets",
        true,
    );
    timing.refused(
        &[federate_parameter(&subject), ("HLAreportPeriod", int32(-1))],
        "parameter HLAreportPeriod is negative",
        true,
    );
    timing.send(&[("HLAfederate", vec![0, 0, 0, 9, 1]), ("HLAreportPeriod", int32(5))]);
    let message: proto::ReceiveInteraction = manager.expect();
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    assert_eq!(values[&manager.parameter(timing.report, "HLAparameterError")].as_ref(), [0, 0, 0, 1]);

    // A well-formed handle that designates no joined federate is not a parameter error.
    timing.refused(
        &[("HLAfederate", handle_array(FederateHandle(77).encode())), ("HLAreportPeriod", int32(5))],
        "FederateNotExecutionMember: federate 77 is not joined",
        false,
    );
    subject.expect_no_callbacks();
}

#[test]
fn set_timing_accepts_a_period_for_a_joined_federate() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    let timing = Manager::new(&manager, SET_TIMING);
    timing.accepted(&[federate_parameter(&subject), ("HLAreportPeriod", int32(2))]);
    timing.accepted(&[federate_parameter(&subject), ("HLAreportPeriod", int32(0))]);
    // The wall clock runs without anything to reflect for a federate whose period is zero.
    rti.tick();
    manager.expect_no_callbacks();
    subject.expect_no_callbacks();
}

fn owns(f: &TestFederate, instance: ObjectInstanceHandle, attribute: AttributeHandle) -> bool {
    f.call_ok(proto::IsAttributeOwnedByFederateRequest {
        object_instance: Some(instance.to_proto()),
        attribute: Some(attribute.to_proto()),
    })
    .result
}

#[test]
fn modify_attribute_state_moves_ownership_without_telling_the_federates() {
    let rti = TestRti::new();
    let [manager, a, b, c] = rti.restaurant("MOM");
    let modify = Manager::new(&manager, MODIFY_STATE);
    let class = a.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    b.publish("Food.Drink.Soda", &["NumberCups"]);
    b.subscribe("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let [cups, flavor] = [a.attribute(class, "NumberCups"), a.attribute(class, "Flavor")];
    let instance = a.register("Food.Drink.Soda");
    let _: proto::DiscoverObjectInstance = b.expect();
    a.callbacks();
    b.callbacks();
    let state = |federate: &TestFederate, attribute: AttributeHandle, owned: i32| {
        vec![
            federate_parameter(federate),
            ("HLAobjectInstance", handle_array(instance.encode())),
            ("HLAattribute", handle_array(attribute.encode())),
            ("HLAattributeState", int32(owned)),
        ]
    };
    let ownership_callbacks = |federate: &TestFederate| {
        federate
            .callbacks()
            .into_iter()
            .filter(|callback| {
                matches!(
                    callback,
                    Callback::AttributeOwnershipAcquisitionNotification(_)
                        | Callback::RequestAttributeOwnershipRelease(_)
                        | Callback::RequestAttributeOwnershipAssumption(_)
                        | Callback::RequestDivestitureConfirmation(_)
                        | Callback::AttributeOwnershipUnavailable(_)
                )
            })
            .count()
    };

    // Owned: the owner is divested and the designated federate owns, with no notification.
    modify.accepted(&state(&b, cups, 1));
    assert!(owns(&b, instance, cups));
    assert!(!owns(&a, instance, cups));
    assert!(owns(&a, instance, flavor));
    assert_eq!(ownership_callbacks(&a) + ownership_callbacks(&b), 0);
    // Repeating it changes nothing.
    modify.accepted(&state(&b, cups, 1));
    assert!(owns(&b, instance, cups));

    // Unowned: the designated federate loses the attribute; nobody owns it.
    modify.accepted(&state(&b, cups, 0));
    assert!(!owns(&b, instance, cups));
    assert!(!owns(&a, instance, cups));
    assert_eq!(ownership_callbacks(&a) + ownership_callbacks(&b), 0);

    // The three conditions of Table 18, each reported and without effect.
    let about = |federate: &TestFederate, attribute: AttributeHandle| {
        format!("(federate {}, object instance {instance}, attribute {attribute})", federate.handle)
    };
    modify.refused(
        &state(&c, cups, 1),
        &format!("the federate does not know the object instance {}", about(&c, cups)),
        false,
    );
    modify.refused(
        &state(&b, flavor, 1),
        &format!(
            "the federate does not publish the class attribute at its known class of the object instance {}",
            about(&b, flavor)
        ),
        false,
    );
    assert!(owns(&a, instance, flavor));
    let mom_class = manager.subscribe("HLAmanager.HLAfederate", &["HLAfederateName"]);
    manager.publish("HLAmanager.HLAfederate", &["HLAfederateName"]);
    let name = manager.attribute(mom_class, "HLAfederateName");
    let discovered: Vec<proto::DiscoverObjectInstance> = manager.take();
    let mom_instance = instance_of(&discovered[0].object_instance);
    modify.refused(
        &[
            federate_parameter(&manager),
            ("HLAobjectInstance", handle_array(mom_instance.encode())),
            ("HLAattribute", handle_array(name.encode())),
            ("HLAattributeState", int32(1)),
        ],
        &format!(
            "the instance attribute is owned by the RTI (federate {}, object instance {mom_instance}, attribute {name})",
            manager.handle
        ),
        false,
    );

    // Malformed or unknown designators.
    modify.refused(
        &state(&b, cups, 2),
        "parameter HLAattributeState is not an enumerator of HLAownership",
        true,
    );
    modify.refused(&state(&b, cups, 1)[..3], "parameter HLAattributeState is missing", true);
    modify.refused(
        &[
            federate_parameter(&b),
            ("HLAobjectInstance", handle_array(ObjectInstanceHandle(4242).encode())),
            ("HLAattribute", handle_array(cups.encode())),
            ("HLAattributeState", int32(1)),
        ],
        "ObjectInstanceNotKnown: no object instance 4242",
        false,
    );
}

#[test]
fn set_switches_sets_only_the_supplied_switches_of_the_designated_federate() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    let switches = Manager::new(&manager, FEDERATE_SWITCHES);
    let read = |federate: &TestFederate| {
        [
            federate.call_ok(proto::GetObjectClassRelevanceAdvisorySwitchRequest {}).result,
            federate.call_ok(proto::GetAttributeRelevanceAdvisorySwitchRequest {}).result,
            federate.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result,
            federate.call_ok(proto::GetInteractionRelevanceAdvisorySwitchRequest {}).result,
            federate.call_ok(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).result,
            federate.call_ok(proto::GetServiceReportingSwitchRequest {}).result,
            federate.call_ok(proto::GetExceptionReportingSwitchRequest {}).result,
            federate.call_ok(proto::GetSendServiceReportsToFileSwitchRequest {}).result,
        ]
    };
    let directive =
        |federate: &TestFederate| federate.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result;
    const NAMES: [&str; 8] = [
        "HLAobjectClassRelevanceAdvisory",
        "HLAattributeRelevanceAdvisory",
        "HLAattributeScopeAdvisory",
        "HLAinteractionRelevanceAdvisory",
        "HLAconveyRegionDesignatorSets",
        "HLAserviceReporting",
        "HLAexceptionReporting",
        "HLAsendServiceReportsToFile",
    ];
    let before = read(&subject);
    let untouched = read(&manager);

    // One parameter at a time: only that switch changes, and only for the designated federate.
    for (index, name) in NAMES.into_iter().enumerate() {
        let mut expected = read(&subject);
        expected[index] = !expected[index];
        switches.accepted(&[federate_parameter(&subject), (name, int32(expected[index].into()))]);
        assert_eq!(read(&subject), expected, "{name}");
    }
    assert_eq!(read(&subject), before.map(|value| !value));
    assert_eq!(read(&manager), untouched);

    // All of them at once, with the resign action (enumerators of HLAresignAction, 0 to 5).
    let mut all = vec![federate_parameter(&subject)];
    all.extend(NAMES.into_iter().zip(before).map(|(name, value)| (name, int32(value.into()))));
    all.push(("HLAautomaticResignAction", int32(1)));
    switches.accepted(&all);
    assert_eq!(read(&subject), before);
    assert_eq!(directive(&subject), proto::ResignAction::DeleteObjects as i32);
    for (value, action) in [
        (0, proto::ResignAction::UnconditionallyDivestAttributes),
        (2, proto::ResignAction::CancelPendingOwnershipAcquisitions),
        (3, proto::ResignAction::DeleteObjectsThenDivest),
        (4, proto::ResignAction::CancelThenDeleteThenDivest),
        (5, proto::ResignAction::NoAction),
    ] {
        switches.accepted(&[federate_parameter(&subject), ("HLAautomaticResignAction", int32(value))]);
        assert_eq!(directive(&subject), action as i32);
    }

    // 11.4.1 l 2: at least one switch; a bad value leaves every switch as it was.
    switches.refused(&[federate_parameter(&subject)], "no switch parameter was supplied", true);
    switches.refused(
        &[
            federate_parameter(&subject),
            ("HLAexceptionReporting", int32((!before[6]).into())),
            ("HLAautomaticResignAction", int32(6)),
        ],
        "parameter HLAautomaticResignAction is not an enumerator of HLAresignAction",
        true,
    );
    switches.refused(
        &[federate_parameter(&subject), ("HLAattributeScopeAdvisory", int32(2))],
        "parameter HLAattributeScopeAdvisory is not an enumerator of HLAswitch",
        true,
    );
    assert_eq!(read(&subject), before);
    assert_eq!(directive(&subject), proto::ResignAction::NoAction as i32);
}

#[test]
fn service_reporting_cannot_be_enabled_for_a_subscriber_of_the_service_reports() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    let switches = Manager::new(&manager, FEDERATE_SWITCHES);
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    subject.subscribe_interaction("HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation");
    let text = format!(
        "ReportServiceInvocationsAreSubscribed: federate {} is subscribed to HLAreportServiceInvocation",
        subject.handle
    );
    let before = subject.call_ok(proto::GetExceptionReportingSwitchRequest {}).result;
    switches.refused(
        &[
            federate_parameter(&subject),
            ("HLAexceptionReporting", int32((!before).into())),
            ("HLAserviceReporting", int32(1)),
        ],
        &text,
        false,
    );
    assert!(!subject.call_ok(proto::GetServiceReportingSwitchRequest {}).result);
    assert_eq!(subject.call_ok(proto::GetExceptionReportingSwitchRequest {}).result, before);
    // Disabling stays possible.
    switches.accepted(&[federate_parameter(&subject), ("HLAserviceReporting", int32(0))]);
}

#[test]
fn federation_set_switches_sets_the_auto_provide_switch() {
    let _shown = show_object_advisories();
    let rti = TestRti::new();
    let [manager, owner, reader] = rti.restaurant("MOM");
    let switches = Manager::new(&manager, FEDERATION_SWITCHES);
    let auto_provide = || reader.call_ok(proto::GetAutoProvideSwitchRequest {}).result;
    switches.accepted(&[("HLAautoProvide", int32(0))]);
    assert!(!auto_provide());

    owner.publish("Food.Drink.Soda", &["NumberCups"]);
    reader.subscribe("Food.Drink.Soda", &["NumberCups"]);
    let instance = owner.register("Food.Drink.Soda");
    owner.callbacks();
    reader.callbacks();

    // Enabling the switch solicits what is in scope from its owner (6.1.9).
    switches.accepted(&[("HLAautoProvide", int32(1))]);
    assert!(auto_provide());
    let provide: proto::ProvideAttributeValueUpdate = owner.expect();
    assert_eq!(provide.object_instance, Some(instance.to_proto()));
    switches.accepted(&[("HLAautoProvide", int32(1))]);
    owner.expect_no_callbacks();
    switches.accepted(&[("HLAautoProvide", int32(0))]);
    assert!(!auto_provide());

    switches.refused(&[], "no switch parameter was supplied", true);
    switches.refused(
        &[("HLAautoProvide", int32(7))],
        "parameter HLAautoProvide is not an enumerator of HLAswitch",
        true,
    );
    switches.refused(
        &[("HLAautoProvide", vec![1])],
        "parameter HLAautoProvide is not an encoded HLAswitch: cannot decode HLAswitch at offset 0: \
         truncated input: 4 octet(s) needed at offset 0, 1 remaining",
        true,
    );
}

#[test]
fn a_lost_federate_is_reported_before_it_is_resigned() {
    let rti = TestRti::new();
    let [manager, victim] = rti.restaurant("MOM");
    let report = manager.subscribe_interaction(FEDERATE_LOST);
    victim.lose("heartbeat timeout");
    let message: proto::ReceiveInteraction = manager.expect();
    assert_eq!(message.interaction_class, Some(report.to_proto()));
    assert!(message.user_supplied_tag.is_empty());
    let parameter = |name| manager.parameter(report, name);
    // HLAfloat64Time zero: a variable array of the eight octets of the encoded logical time.
    let mut time = vec![0, 0, 0, 8];
    time.extend(0.0_f64.to_be_bytes());
    let expected = BTreeMap::from([
        (parameter("HLAfederate"), Bytes::from(handle_array(victim.handle.encode()))),
        (parameter("HLAfederateName"), Bytes::from(unicode("B"))),
        (parameter("HLAtimeStamp"), Bytes::from(time)),
        (parameter("HLAfaultDescription"), Bytes::from(unicode("heartbeat timeout"))),
    ]);
    assert_eq!(parameter_values_of(message.parameter_values.as_ref().unwrap()), expected);
}

const REPORT_EXCEPTION: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportException";
const REPORT_SERVICE: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";

fn pad4(octets: &mut Vec<u8>) {
    octets.resize(octets.len().next_multiple_of(4), 0);
}

/// `HLAargument`: a fixed record of a 32-bit enumerator and two strings, each on a 4-octet boundary.
fn argument(kind: i32, name: &str, value: &str) -> Vec<u8> {
    let mut octets = int32(kind);
    octets.extend(unicode(name));
    pad4(&mut octets);
    octets.extend(unicode(value));
    octets
}

/// `HLAargumentList`: the count, then the records, padded between them.
fn argument_list(arguments: &[Vec<u8>]) -> Vec<u8> {
    let mut octets = int32(i32::try_from(arguments.len()).unwrap());
    for (position, argument) in arguments.iter().enumerate() {
        if position > 0 {
            pad4(&mut octets);
        }
        octets.extend_from_slice(argument);
    }
    octets
}

fn null_argument() -> Vec<u8> {
    argument(34, "", "null")
}

#[test]
fn an_exception_of_a_service_is_reported_when_the_switch_is_enabled() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    let report = manager.subscribe_interaction(REPORT_EXCEPTION);
    let failing = proto::PublishInteractionClassRequest { interaction_class: Some(interaction_class(9999)) };

    subject.call_ok(proto::SetExceptionReportingSwitchRequest { value: false });
    subject.call_err(failing.clone());
    manager.expect_no_callbacks();

    subject.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    manager.expect_no_callbacks();
    let error = subject.call_err(failing);
    let message: proto::ReceiveInteraction = manager.expect();
    assert_eq!(message.interaction_class, Some(report.to_proto()));
    assert!(message.user_supplied_tag.is_empty());
    let parameter = |name| manager.parameter(report, name);
    let text = format!("{}: {}", error.kind.name(), error.message);
    assert!(text.starts_with("InteractionClassNotDefined: "));
    let expected = BTreeMap::from([
        (parameter("HLAfederate"), Bytes::from(handle_array(subject.handle.encode()))),
        (parameter("HLAservice"), Bytes::from(unicode("PublishInteractionClass"))),
        (parameter("HLAexception"), Bytes::from(unicode(&text))),
    ]);
    assert_eq!(parameter_values_of(message.parameter_values.as_ref().unwrap()), expected);

    // The reports are about the federate that invoked the service only.
    manager
        .call_err(proto::PublishInteractionClassRequest { interaction_class: Some(interaction_class(9999)) });
    manager.expect_no_callbacks();
}

#[test]
fn service_invocations_by_and_at_a_federate_are_reported_with_their_arguments() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report = manager.subscribe_interaction(REPORT_SERVICE);
    let timing = manager.publish_interaction(SET_TIMING);
    let parameter = |name| manager.parameter(report, name);
    // One report: (service, service group, supplied arguments, returned argument, exception, serial).
    type Expected<'a> = (&'a str, i16, Vec<Vec<u8>>, Vec<u8>, String, i32);
    let check = |message: proto::ReceiveInteraction, expected: Expected<'_>| {
        let (service, group, supplied, returned, exception, serial) = expected;
        assert_eq!(message.interaction_class, Some(report.to_proto()));
        assert!(message.user_supplied_tag.is_empty());
        let expected = BTreeMap::from([
            (parameter("HLAfederate"), Bytes::from(handle_array(subject.handle.encode()))),
            (parameter("HLAservice"), Bytes::from(unicode(service))),
            (parameter("HLAserviceType"), Bytes::copy_from_slice(&group.to_be_bytes())),
            (parameter("HLAsuccessIndicator"), Bytes::from(int32(exception.is_empty().into()))),
            (parameter("HLAsuppliedArguments"), Bytes::from(argument_list(&supplied))),
            (parameter("HLAreturnedArgument"), Bytes::from(returned)),
            (parameter("HLAexception"), Bytes::from(unicode(&exception))),
            (parameter("HLAserialNumber"), Bytes::from(int32(serial))),
        ]);
        assert_eq!(parameter_values_of(message.parameter_values.as_ref().unwrap()), expected, "{service}");
    };

    // The invocation that enables the switch is not reported: the switch was disabled when it came.
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    manager.expect_no_callbacks();

    // A service that returns a value (serial number 0).
    let name = format!("HLAinteractionRoot.{SET_TIMING}");
    let class =
        subject.call_ok(proto::GetInteractionClassHandleRequest { interaction_class_name: name.clone() });
    let class: InteractionClassHandle = interaction_of(&class.result);
    check(
        manager.expect(),
        (
            "GetInteractionClassHandle",
            6,
            vec![argument(53, "InteractionClassName", &format!("\"{name}\""))],
            argument(27, "Result", &format!("\"InteractionClassHandle<{}>\"", class.0)),
            String::new(),
            0,
        ),
    );

    // A service that raises an exception: no returned argument, the text of the exception.
    let error = subject
        .call_err(proto::PublishInteractionClassRequest { interaction_class: Some(interaction_class(9999)) });
    check(
        manager.expect(),
        (
            "PublishInteractionClass",
            1,
            vec![argument(27, "InteractionClass", "\"InteractionClassHandle<9999>\"")],
            null_argument(),
            format!("{}: {}", error.kind.name(), error.message),
            1,
        ),
    );

    // Send Service Reports To File: the reports are counted and not sent to the subscribers (11.5).
    // Like the Service Reporting Switch it is read when the service is invoked: the invocation that
    // enables it is still sent, the one that disables it is not.
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    check(
        manager.expect(),
        (
            "SetSendServiceReportsToFileSwitch",
            6,
            vec![argument(6, "Value", "true")],
            null_argument(),
            String::new(),
            2,
        ),
    );
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: false });
    manager.expect_no_callbacks();

    // A service without result whose optional argument is not used: Null, in its place (11.5.1, 5.10).
    // Then a service the RTI invokes at the federate.
    subject.call_ok(proto::SubscribeInteractionClassRequest { interaction_class: Some(class.to_proto()) });
    check(
        manager.expect(),
        (
            "SubscribeInteractionClass",
            1,
            vec![
                argument(27, "InteractionClass", &format!("\"InteractionClassHandle<{}>\"", class.0)),
                argument(34, "Passive", "null"),
            ],
            null_argument(),
            String::new(),
            5,
        ),
    );
    manager.send(timing, &[], "tag");
    let received: proto::ReceiveInteraction = subject.expect();
    let transportation = transportation_of(&received.transportation_type);
    check(
        manager.expect(),
        (
            "ReceiveInteraction",
            2,
            vec![
                argument(27, "InteractionClass", &format!("\"InteractionClassHandle<{}>\"", class.0)),
                argument(40, "ParameterValues", "{}"),
                argument(60, "UserSuppliedTag", "\"dGFn\""),
                // The ten arguments of 6.13 in its order: an interaction without timestamp was sent
                // in receive order, and its four optional arguments are not used.
                argument(38, "SentOrderType", "\"RECEIVE\""),
                argument(
                    59,
                    "TransportationType",
                    &format!("\"TransportationTypeHandle<{}>\"", transportation.0),
                ),
                argument(15, "ProducingFederate", &format!("\"FederateHandle<{}>\"", manager.handle.0)),
                argument(34, "Time", "null"),
                argument(34, "ReceivedOrderType", "null"),
                argument(34, "OptionalRetraction", "null"),
                argument(34, "OptionalSentRegions", "null"),
            ],
            null_argument(),
            String::new(),
            6,
        ),
    );

    // The invocation that disables the switch came while it was enabled: it is the last one reported.
    // The manager's own invocations were never reported.
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    check(
        manager.expect(),
        (
            "SetServiceReportingSwitch",
            6,
            vec![argument(6, "Value", "false")],
            null_argument(),
            String::new(),
            7,
        ),
    );
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    manager.expect_no_callbacks();
}

/// A FOM module whose switches table enables service reporting for every federate that joins.
const REPORTING_FOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <modelIdentification><name>Reporting</name></modelIdentification>
  <switches>
    <serviceReporting isEnabled="true"/>
  </switches>
</objectModel>
"#;

/// 11.5 with service reporting enabled from the FDD: the services a joined federate invokes are
/// reported from its first one to Resign Federation Execution, its last one. Join Federation Execution
/// is not one of them: no joined federate invokes it.
#[test]
fn resign_is_the_last_service_report_about_a_federate_and_join_is_not_reported() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Reporting.xml", REPORTING_FOM)]);
    let manager = rti.join("MOM", "manager");
    // A federate with service reporting enabled cannot subscribe to the reports (11.5).
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report = manager.subscribe_interaction(REPORT_SERVICE);
    manager.callbacks();

    let member = rti.join("MOM", "member");
    assert!(member.call_ok(proto::GetServiceReportingSwitchRequest {}).result, "enabled by the FDD");
    assert_eq!(service_reports(&manager, report), [("GetServiceReportingSwitch".to_owned(), 0)]);

    // A resignation that is refused leaves the federate joined and is reported like any failure.
    member.call_err(proto::ResignFederationExecutionRequest { resign_action: 99 });
    assert_eq!(service_reports(&manager, report), [("ResignFederationExecution".to_owned(), 1)]);

    member.call_ok(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    });
    let message: proto::ReceiveInteraction = manager.expect();
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    let value = |name: &str| values[&manager.parameter(report, name)].to_vec();
    assert_eq!(value("HLAfederate"), handle_array(member.handle.encode()));
    assert_eq!(value("HLAservice"), unicode("ResignFederationExecution"));
    assert_eq!(value("HLAserviceType"), 0_i16.to_be_bytes());
    assert_eq!(value("HLAsuccessIndicator"), int32(1));
    assert_eq!(
        value("HLAsuppliedArguments"),
        argument_list(&[argument(44, "ResignAction", "\"NO_ACTION\"")])
    );
    assert_eq!(value("HLAreturnedArgument"), null_argument());
    assert_eq!(value("HLAexception"), unicode(""));
    assert_eq!(value("HLAserialNumber"), int32(2));
    manager.expect_no_callbacks();

    // The serial numbers of a federate that joins later start at zero again: handles are not reused.
    let late = rti.join("MOM", "late");
    late.call_ok(proto::GetAutoProvideSwitchRequest {});
    assert_eq!(service_reports(&manager, report), [("GetAutoProvideSwitch".to_owned(), 0)]);
}

fn decode_unicode(value: &[u8]) -> String {
    let units: Vec<u16> = value[4..].as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes).collect();
    String::from_utf16(&units).unwrap()
}

/// The service and the serial number of each service report queued for the manager; the other
/// callbacks are dropped.
fn service_reports(manager: &TestFederate, report: InteractionClassHandle) -> Vec<(String, i32)> {
    let service = manager.parameter(report, "HLAservice");
    let serial = manager.parameter(report, "HLAserialNumber");
    manager
        .callbacks()
        .into_iter()
        .filter_map(|callback| match callback {
            Callback::ReceiveInteraction(message) => Some(message),
            _ => None,
        })
        .map(|message| {
            let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
            let number = i32::from_be_bytes(values[&serial].as_ref().try_into().unwrap());
            (decode_unicode(&values[&service]), number)
        })
        .collect()
}

#[test]
fn a_restore_brings_back_the_serial_numbers_of_the_service_reports() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report = manager.subscribe_interaction(REPORT_SERVICE);
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    let reports = || service_reports(&manager, report);
    let named = |reports: &[(&str, i32)]| -> Vec<(String, i32)> {
        reports.iter().map(|(service, serial)| ((*service).to_owned(), *serial)).collect()
    };

    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    subject.call_ok(proto::FederateSaveBegunRequest {});
    subject.call_ok(proto::FederateSaveCompleteRequest {});
    manager.call_ok(proto::FederateSaveBegunRequest {});
    // The save ends here: the snapshot holds the serial number of the next report, 4.
    manager.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(
        reports(),
        named(&[
            ("GetAutoProvideSwitch", 0),
            ("InitiateFederateSave", 1),
            ("FederateSaveBegun", 2),
            ("FederateSaveComplete", 3),
            ("FederationSaved", 4),
        ])
    );
    for _ in 0..3 {
        subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    }
    assert_eq!(
        reports(),
        named(&[("GetAutoProvideSwitch", 5), ("GetAutoProvideSwitch", 6), ("GetAutoProvideSwitch", 7)])
    );

    manager.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    manager.call_ok(proto::FederateRestoreCompleteRequest {});
    subject.call_ok(proto::FederateRestoreCompleteRequest {});
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    // The three reports the manager was owed when the snapshot was taken (it was saving, 4.1.1) come
    // again with the saved state. The reports that follow continue from 4, not from 8.
    assert_eq!(
        reports(),
        named(&[
            ("InitiateFederateSave", 1),
            ("FederateSaveBegun", 2),
            ("FederateSaveComplete", 3),
            ("FederationRestoreBegun", 4),
            ("InitiateFederateRestore", 5),
            ("FederationRestored", 6),
            ("FederateRestoreComplete", 7),
            ("GetAutoProvideSwitch", 8),
        ])
    );
    assert!(subject.call_ok(proto::GetServiceReportingSwitchRequest {}).result);
}

// ---------------------------------------------------------------------------------------------------
// the service report log (11.5.2)

/// An RTI whose service report log the test can read.
fn rti_with_log() -> (TestRti, microrti_engine::MemoryServiceReportLog) {
    let rti = TestRti::new();
    let log = microrti_engine::MemoryServiceReportLog::new();
    rti.with_rti(|engine| engine.set_service_report_log(Box::new(log.clone())));
    (rti, log)
}

/// The initial record of the log of a federate of the Restaurant federation `MOM` (Table 5,
/// ServiceReportInitialRecord), for a federate that supplied this configuration to Connect.
fn initial_record(configuration: [&str; 3], handle: u32, name: &str) -> String {
    let [configuration_name, address, settings] = configuration;
    format!(
        concat!(
            r#"{{"RtiConfiguration":{{"CallbackModel":null,"ConfigurationName":"{}","RTIaddress":"{}","#,
            r#""AdditionalSettings":"{}"}},"HLAmanager.HLAfederation":{{"HLAfederationName":"MOM","#,
            r#""HLARTIversion":"{}","HLAMIMDesignator":"HLAstandardMIM","#,
            r#""HLAFOMmoduleDesignatorList":["RestaurantFOMmodule.xml"],"#,
            r#""HLAtimeImplementationName":"HLAfloat64Time","HLAautoProvide":true}},"#,
            r#""HLAmanager.HLAfederate":{{"HLAfederateHandle":"FederateHandle<{}>","HLAfederateName":"{}","#,
            r#""HLAfederateType":"test","HLAfederateHost":"","HLAFOMmoduleDesignatorList":[]}}}}"#
        ),
        configuration_name,
        address,
        settings,
        env!("CARGO_PKG_VERSION"),
        handle,
        name
    )
}

#[test]
fn service_reports_are_logged_instead_of_sent_while_the_switch_is_enabled() {
    let (rti, log) = rti_with_log();
    let [manager, subject] = rti.restaurant("MOM");
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report = manager.subscribe_interaction(REPORT_SERVICE);
    let federate = manager.subscribe("HLAmanager.HLAfederate", &["HLAreportServiceFile"]);
    let file = manager.attribute(federate, "HLAreportServiceFile");
    manager.callbacks();
    let reports = || service_reports(&manager, report);
    let named = |service: &str, serial: i32| vec![(service.to_owned(), serial)];

    // Both switches are enabled for the first time: the log is opened, with its initial record, and
    // the attribute is updated with its designator. The invocation itself came before: it is sent.
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    assert!(log.designators().is_empty());
    manager.expect_no_callbacks();
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    let designator = "memory:MOM/B-2";
    assert_eq!(log.designators(), [designator]);
    let initial = initial_record(["", "", ""], 2, "B");
    assert_eq!(log.text(designator).unwrap(), initial);
    let callbacks = manager.callbacks();
    let [Callback::ReflectAttributeValues(update), Callback::ReceiveInteraction(_)] = callbacks.as_slice()
    else {
        panic!("the update of HLAreportServiceFile, then the report of the invocation: {callbacks:?}")
    };
    assert_eq!(
        attribute_values_of(update.attribute_values.as_ref().unwrap()),
        BTreeMap::from([(file, Bytes::from(unicode(designator)))])
    );

    // Logged, not sent: a service with a result, one that fails, one without arguments.
    let name = format!("HLAinteractionRoot.{SET_TIMING}");
    let class =
        subject.call_ok(proto::GetInteractionClassHandleRequest { interaction_class_name: name.clone() });
    let class: InteractionClassHandle = interaction_of(&class.result);
    let error = subject
        .call_err(proto::PublishInteractionClassRequest { interaction_class: Some(interaction_class(9999)) });
    subject.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    manager.expect_no_callbacks();
    let records = format!(
        concat!(
            r#"{{"HLAserialNumber":1,"HLAreturnedArgument":{{"HLAargumentType":27,"#,
            r#""HLAargumentValue":"InteractionClassHandle<{class}>"}},"HLAservice":"GetInteractionClassHandle","#,
            r#""HLAsuppliedArguments":[{{"HLAargumentType":53,"HLAargumentName":"InteractionClassName","#,
            r#""HLAargumentValue":"{name}"}}],"HLAsuccessIndicator":true,"HLAexception":null}}"#,
            r#"{{"HLAserialNumber":2,"HLAreturnedArgument":{{"HLAargumentType":34,"HLAargumentValue":null}},"#,
            r#""HLAservice":"PublishInteractionClass","HLAsuppliedArguments":[{{"HLAargumentType":27,"#,
            r#""HLAargumentName":"InteractionClass","HLAargumentValue":"InteractionClassHandle<9999>"}}],"#,
            r#""HLAsuccessIndicator":false,"HLAexception":"{exception}"}}"#,
            r#"{{"HLAserialNumber":3,"HLAreturnedArgument":{{"HLAargumentType":34,"HLAargumentValue":null}},"#,
            r#""HLAservice":"EnableAsynchronousDelivery","HLAsuppliedArguments":[],"#,
            r#""HLAsuccessIndicator":true,"HLAexception":null}}"#
        ),
        class = class.0,
        name = name,
        exception = format_args!("{}: {}", error.kind.name(), error.message)
    );
    assert_eq!(log.text(designator).unwrap(), format!("{initial}{records}"));

    // Disabled: sent again, and the serial numbers go on. The invocation that disables is logged.
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: false });
    manager.expect_no_callbacks();
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    assert_eq!(reports(), named("GetAutoProvideSwitch", 5));
    let length = log.text(designator).unwrap().len();

    // Enabled again: the same log, without a second initial record (11.5.2). The record of Resign
    // Federation Execution is its last one.
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    assert_eq!(reports(), named("SetSendServiceReportsToFileSwitch", 6));
    subject.resign(proto::ResignAction::NoAction);
    manager.callbacks();
    assert_eq!(log.designators(), [designator]);
    let text = log.text(designator).unwrap();
    assert_eq!(
        &text[length..],
        concat!(
            r#"{"HLAserialNumber":7,"HLAreturnedArgument":{"HLAargumentType":34,"HLAargumentValue":null},"#,
            r#""HLAservice":"ResignFederationExecution","HLAsuppliedArguments":[{"HLAargumentType":44,"#,
            r#""HLAargumentName":"ResignAction","HLAargumentValue":"NO_ACTION"}],"#,
            r#""HLAsuccessIndicator":true,"HLAexception":null}"#
        )
    );
    assert_eq!(text.matches("RtiConfiguration").count(), 1);
}

#[test]
fn the_log_of_a_federate_begins_with_what_it_supplied_to_connect_and_follows_it_through_a_restore() {
    let (rti, log) = rti_with_log();
    let [manager] = rti.restaurant("MOM");
    // A federate that supplies a configuration to Connect.
    let conn = rti.open();
    conn.call_ok(proto::ConnectWithConfigurationRequest {
        rti_configuration: Some(proto::RtiConfiguration {
            configuration_name: "Lab \"5\"".into(),
            rti_address: "rti.example:15164".into(),
            additional_settings: "A=1\nB=2".into(),
        }),
    });
    let subject = rti.join_connected(conn, "MOM", "B");
    let federate = manager.subscribe("HLAmanager.HLAfederate", &["HLAreportServiceFile"]);
    let file = manager.attribute(federate, "HLAreportServiceFile");
    manager.callbacks();
    let object = |federate: &TestFederate| {
        let name = format!("HLAmanager-federate-{}", federate.handle);
        instance_of(
            &manager.call_ok(proto::GetObjectInstanceHandleRequest { object_instance_name: name }).result,
        )
    };
    // The designator on request: empty until the log is open.
    let designator_of = |federate: &TestFederate| {
        manager.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: Some(object(federate).to_proto()),
            attributes: Some(manager.attribute_set(federate_class(&manager), &["HLAreportServiceFile"])),
            user_supplied_tag: Bytes::new(),
        });
        let update: proto::ReflectAttributeValues = manager.expect();
        decode_unicode(&attribute_values_of(update.attribute_values.as_ref().unwrap())[&file])
    };
    assert_eq!(designator_of(&subject), "");

    om::save_federation(&[&manager, &subject], "before");
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    manager.callbacks();
    let designator = "memory:MOM/B-2";
    assert_eq!(designator_of(&subject), designator);
    let initial = initial_record(["Lab \\\"5\\\"", "rti.example:15164", "A=1\\nB=2"], 2, "B");
    assert_eq!(log.text(designator).unwrap(), initial);

    // The saved state has both switches disabled and knows no log: the federate keeps its log, and
    // uses it again when the switches are enabled after the restore.
    om::restore_federation(&[&manager, &subject], "before");
    assert_eq!(designator_of(&subject), designator);
    subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    assert_eq!(log.designators(), [designator]);
    let text = log.text(designator).unwrap();
    assert!(text.starts_with(&initial));
    assert_eq!(text.matches("RtiConfiguration").count(), 1, "one initial record");
    assert!(text.ends_with(concat!(
        r#"{"HLAserialNumber":0,"HLAreturnedArgument":{"HLAargumentType":6,"HLAargumentValue":true},"#,
        r#""HLAservice":"GetAutoProvideSwitch","HLAsuppliedArguments":[],"#,
        r#""HLAsuccessIndicator":true,"HLAexception":null}"#
    )));
}

fn federate_class(federate: &TestFederate) -> ObjectClassHandle {
    federate.object_class("HLAmanager.HLAfederate")
}
