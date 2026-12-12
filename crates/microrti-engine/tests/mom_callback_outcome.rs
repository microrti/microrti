//! The service report about a service the RTI invokes at a federate tells the outcome of the callback
//! (11.5, Table 18 and Table 20, `HLAreportServiceInvocation`) when the host of the engine tells it:
//! `Rti::expect_callback_responses` and `Rti::callback_response`.

use crate::common;
use std::cell::Cell;

use common::*;

const SET_TIMING: &str = "HLAmanager.HLAfederate.HLAadjust.HLAsetTiming";
const REPORT_SERVICE: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";

/// `HLAunicodeString`: the number of UTF-16 code units, then the units, big-endian.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut octets = Vec::from(u32::try_from(units.len()).unwrap().to_be_bytes());
    octets.extend(units.into_iter().flat_map(u16::to_be_bytes));
    octets
}

fn decode_unicode(value: &[u8]) -> String {
    let units: Vec<u16> = value[4..].as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes).collect();
    String::from_utf16(&units).unwrap()
}

/// The `HLAargument` of a service that returns nothing: type Null (34), no name, the text `null`.
fn null_argument() -> Vec<u8> {
    let mut octets = 34_i32.to_be_bytes().to_vec();
    octets.extend(unicode(""));
    octets.extend(unicode("null"));
    octets
}

fn succeeded() -> proto::CallbackResponse {
    use proto::callback_response::CallbackResponse as Outcome;
    proto::CallbackResponse {
        callback_response: Some(Outcome::CallbackSucceeded(proto::CallbackSucceeded {})),
    }
}

fn failed(details: &str) -> proto::CallbackResponse {
    use proto::callback_response::CallbackResponse as Outcome;
    proto::CallbackResponse {
        callback_response: Some(Outcome::CallbackFailed(proto::ExceptionData {
            exception_name: "FederateInternalError".to_owned(),
            details: details.to_owned(),
        })),
    }
}

/// One service report as the manager receives it: service, success indicator, returned argument,
/// exception, serial number.
type Report = (String, i32, Vec<u8>, String, i32);

fn report(service: &str, success: bool, exception: &str, serial: i32) -> Report {
    (service.to_owned(), success.into(), null_argument(), exception.to_owned(), serial)
}

/// A manager that receives the service reports, and a subject with service reporting enabled whose
/// host tells the outcome of its callbacks, like a Federate Protocol session.
struct Scene {
    rti: TestRti,
    manager: TestFederate,
    subject: TestFederate,
    report: InteractionClassHandle,
    timing: InteractionClassHandle,
    /// Callbacks taken for the subject so far: the position of the next one.
    taken: Cell<u64>,
}

impl Scene {
    fn new(rti: TestRti) -> Scene {
        rti.create_federation("MOM", [restaurant_module()]);
        let manager = rti.join("MOM", "manager");
        let connection = rti.connect();
        rti.with_rti(|engine| engine.expect_callback_responses(connection.id()));
        let subject = rti.join_connected(connection, "MOM", "subject");
        manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
        let report = manager.subscribe_interaction(REPORT_SERVICE);
        let timing = manager.publish_interaction(SET_TIMING);
        subject
            .call_ok(proto::SubscribeInteractionClassRequest { interaction_class: Some(timing.to_proto()) });
        let scene = Scene { rti, manager, subject, report, timing, taken: Cell::new(0) };
        scene.take();
        scene.manager.callbacks();
        // The invocation that enables the switch is not reported: serial number 0 is the next report.
        scene.subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
        scene
    }

    /// Takes the callbacks of the subject, all of them, and returns the positions they have.
    fn take(&self) -> Vec<u64> {
        let count = self.rti.with_rti(|engine| engine.take_callbacks(self.subject.id())).len() as u64;
        let first = self.taken.get();
        self.taken.set(first + count);
        (first..first + count).collect()
    }

    /// The RTI invokes Receive Interaction at the subject once; returns the position of the callback.
    #[track_caller]
    fn invoke(&self) -> u64 {
        self.manager.send(self.timing, &[], "tag");
        let positions = self.take();
        assert_eq!(positions.len(), 1, "one Receive Interaction for the subject");
        positions[0]
    }

    fn answer(&self, position: u64, response: proto::CallbackResponse) {
        self.rti.with_rti(|engine| engine.callback_response(self.subject.id(), position, response));
    }

    fn awaited(&self) -> bool {
        self.rti.with_rti(|engine| engine.awaits_callback_response(self.subject.id()))
    }

    /// The service reports queued for the manager.
    #[track_caller]
    fn reports(&self) -> Vec<Report> {
        let parameter = |name| self.manager.parameter(self.report, name);
        let messages: Vec<proto::ReceiveInteraction> = self.manager.take();
        messages
            .into_iter()
            .map(|message| {
                assert_eq!(message.interaction_class, Some(self.report.to_proto()));
                let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
                let number = |name| i32::from_be_bytes(values[&parameter(name)].as_ref().try_into().unwrap());
                (
                    decode_unicode(&values[&parameter("HLAservice")]),
                    number("HLAsuccessIndicator"),
                    values[&parameter("HLAreturnedArgument")].to_vec(),
                    decode_unicode(&values[&parameter("HLAexception")]),
                    number("HLAserialNumber"),
                )
            })
            .collect()
    }
}

/// Table 18 and Table 20: the report tells whether the invocation succeeded and, if not, the exception
/// that was raised to the invoker, here the RTI; the returned argument is Null either way (11.5.1). It
/// is made once the outcome is known, and has the serial number it has then.
#[test]
fn the_report_about_a_callback_waits_for_its_outcome_and_tells_it() {
    let scene = Scene::new(TestRti::new());
    assert!(!scene.awaited());

    let first = scene.invoke();
    assert!(scene.awaited());
    assert_eq!(scene.reports(), [], "the outcome of the callback is not known yet");

    // What the federate invokes meanwhile is reported at once and takes the next serial number.
    scene.subject.call_ok(proto::GetAutoProvideSwitchRequest {});
    assert_eq!(scene.reports().len(), 1);

    scene.answer(first, failed("the federate ambassador failed"));
    assert_eq!(
        scene.reports(),
        [report("ReceiveInteraction", false, "FederateInternalError: the federate ambassador failed", 1)]
    );
    assert!(!scene.awaited());

    let second = scene.invoke();
    scene.answer(second, succeeded());
    assert_eq!(scene.reports(), [report("ReceiveInteraction", true, "", 2)]);

    // An exception without details, and an answer without alternative, which is not a failure.
    let third = scene.invoke();
    scene.answer(third, failed(""));
    assert_eq!(scene.reports(), [report("ReceiveInteraction", false, "FederateInternalError", 3)]);
    let fourth = scene.invoke();
    scene.answer(fourth, proto::CallbackResponse { callback_response: None });
    assert_eq!(scene.reports(), [report("ReceiveInteraction", true, "", 4)]);

    // An outcome is used once; one that names no callback with a report is ignored.
    scene.answer(second, failed("again"));
    scene.answer(fourth + 100, failed("never sent"));
    assert_eq!(scene.reports(), []);
}

/// 12.13.4.6 b) 5 obliges a federate to answer every callback; one that answers a later callback has
/// left the older ones for good. Their invocations are still reported (Table 18), as successes: no
/// exception was raised to the RTI.
#[test]
fn a_callback_that_was_skipped_is_reported_as_a_success_before_the_one_that_is_answered() {
    let scene = Scene::new(TestRti::new());
    let first = scene.invoke();
    let second = scene.invoke();
    let third = scene.invoke();
    let fourth = scene.invoke();
    assert_eq!([second, third, fourth], [first + 1, first + 2, first + 3]);

    scene.answer(third, failed("third"));
    assert_eq!(
        scene.reports(),
        [
            report("ReceiveInteraction", true, "", 0),
            report("ReceiveInteraction", true, "", 1),
            report("ReceiveInteraction", false, "FederateInternalError: third", 2),
        ]
    );
    assert!(scene.awaited(), "the fourth callback");

    // The late answers of the callbacks that were skipped change nothing.
    scene.answer(first, failed("late"));
    scene.answer(second, failed("late"));
    assert_eq!(scene.reports(), []);
    scene.answer(fourth, succeeded());
    assert_eq!(scene.reports(), [report("ReceiveInteraction", true, "", 3)]);
}

/// The callbacks are positions in what was taken, whatever else the connection receives: a callback
/// that is not reported (the switch was disabled when the RTI invoked it) keeps its position.
#[test]
fn only_the_callbacks_invoked_while_the_switch_is_enabled_wait_for_a_report() {
    let scene = Scene::new(TestRti::new());
    scene.subject.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    assert_eq!(scene.reports().len(), 1, "the invocation that disables the switch");
    let unreported = scene.invoke();
    assert!(!scene.awaited());
    scene.subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });

    // Two callbacks taken together, the switch is disabled before they are answered: it was enabled
    // when the RTI invoked them, and that is what counts (11.5).
    scene.manager.send(scene.timing, &[], "tag");
    scene.manager.send(scene.timing, &[], "tag");
    let positions = scene.take();
    assert_eq!(positions, [unreported + 1, unreported + 2]);
    scene.subject.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    assert_eq!(scene.reports(), [report("SetServiceReportingSwitch", true, "", 1)]);

    scene.answer(unreported, failed("not reported"));
    assert_eq!(scene.reports(), []);
    scene.answer(positions[0], succeeded());
    scene.answer(positions[1], failed("second"));
    assert_eq!(
        scene.reports(),
        [
            report("ReceiveInteraction", true, "", 2),
            report("ReceiveInteraction", false, "FederateInternalError: second", 3),
        ]
    );
}

/// The reports are about a joined federate (11.5): the callbacks a federate has not answered when it
/// resigns are not reported, and neither are they when it joins again on the same connection.
#[test]
fn a_callback_that_is_not_answered_before_the_federate_resigns_is_not_reported() {
    let scene = Scene::new(TestRti::new());
    let pending = scene.invoke();
    // One callback still in the outbox, not taken.
    scene.manager.send(scene.timing, &[], "tag");

    scene.subject.resign(proto::ResignAction::NoAction);
    assert_eq!(scene.reports(), [report("ResignFederationExecution", true, "", 0)]);
    assert!(!scene.awaited());
    scene.answer(pending, failed("too late"));
    let left = scene.take();
    assert_eq!(left, [pending + 1]);
    scene.answer(left[0], failed("too late"));
    assert_eq!(scene.reports(), []);

    // The same connection joins again: the positions go on, the reports start again.
    let again = scene.rti.join_connected((*scene.subject).clone(), "MOM", "again");
    again.call_ok(proto::SubscribeInteractionClassRequest {
        interaction_class: Some(scene.timing.to_proto()),
    });
    again.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    scene.take();
    scene.manager.callbacks();
    let position = scene.invoke();
    assert!(position > left[0]);
    scene.answer(position, failed("after the second join"));
    assert_eq!(
        scene.reports(),
        [report("ReceiveInteraction", false, "FederateInternalError: after the second join", 0)]
    );
}

/// 11.5.2: with the Send Service Reports To File Switch the record of the log tells the outcome too.
#[test]
fn the_record_of_a_failed_callback_in_the_service_report_log_tells_the_exception() {
    let rti = TestRti::new();
    let log = microrti_engine::MemoryServiceReportLog::new();
    rti.with_rti(|engine| engine.set_service_report_log(Box::new(log.clone())));
    let scene = Scene::new(rti);
    scene.subject.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value: true });
    scene.manager.callbacks();
    let designators = log.designators();
    let [designator] = designators.as_slice() else { panic!("one log: {designators:?}") };
    let before = log.text(designator).unwrap().len();

    let first = scene.invoke();
    let second = scene.invoke();
    assert_eq!(log.text(designator).unwrap().len(), before, "nothing is recorded before the outcome");
    scene.answer(first, failed("logged"));
    scene.answer(second, succeeded());
    assert_eq!(scene.reports(), [], "recorded, not sent");

    let text = log.text(designator).unwrap();
    let records = &text[before..];
    let failure = concat!(
        r#"{"HLAserialNumber":1,"HLAreturnedArgument":{"HLAargumentType":34,"HLAargumentValue":null},"#,
        r#""HLAservice":"ReceiveInteraction","#
    );
    assert!(records.starts_with(failure), "{records}");
    let outcome =
        r#""HLAsuccessIndicator":false,"HLAexception":"FederateInternalError: logged"}{"HLAserialNumber":2,"#;
    assert!(records.contains(outcome), "{records}");
    assert!(records.ends_with(r#""HLAsuccessIndicator":true,"HLAexception":null}"#), "{records}");
}

/// A host that never tells the outcome of a callback gets the report when the RTI invokes the service,
/// as a success: nothing else will ever be known. `Rti::callback_response` has no effect there.
#[test]
fn without_callback_responses_the_report_is_made_when_the_rti_invokes_the_service() {
    let rti = TestRti::new();
    let [manager, subject] = rti.restaurant("MOM");
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report_class = manager.subscribe_interaction(REPORT_SERVICE);
    let timing = manager.publish_interaction(SET_TIMING);
    subject.call_ok(proto::SubscribeInteractionClassRequest { interaction_class: Some(timing.to_proto()) });
    subject.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    subject.callbacks();
    manager.callbacks();

    manager.send(timing, &[], "tag");
    let serial = manager.parameter(report_class, "HLAserialNumber");
    let success = manager.parameter(report_class, "HLAsuccessIndicator");
    let message: proto::ReceiveInteraction = manager.expect();
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    assert_eq!(values[&serial].as_ref(), 0_i32.to_be_bytes());
    assert_eq!(values[&success].as_ref(), 1_i32.to_be_bytes());

    assert!(!rti.with_rti(|engine| engine.awaits_callback_response(subject.id())));
    rti.with_rti(|engine| engine.callback_response(subject.id(), 0, failed("ignored")));
    rti.with_rti(|engine| engine.callback_response(9999, 0, failed("no such connection")));
    manager.expect_no_callbacks();
}
