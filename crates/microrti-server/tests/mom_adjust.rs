//! End-to-end: a managing federate adjusts another federate through MOM interactions (11.3 a) and gets
//! the reports of the RTI, across two transports.

mod common;

use common::{Federate, TestRti};
use microrti_client::{
    Bytes, Callback, ExceptionKind, FomModule, InteractionClassHandle, ParameterHandleValueMap, ResignAction,
    encode_hla_unicode_string,
};
use microrti_server::TransportKind;

/// A handle parameter of a MOM interaction: a variable array of the octets of the handle.
fn handle_array(handle: &[u8]) -> Bytes {
    let mut octets = Vec::from(u32::try_from(handle.len()).unwrap().to_be_bytes());
    octets.extend_from_slice(handle);
    octets.into()
}

fn received(federate: &Federate, class: &InteractionClassHandle, what: &str) -> ParameterHandleValueMap {
    let callback = federate.wait_for(what, |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, .. } if interaction_class == class)
    });
    let Callback::ReceiveInteraction { parameter_values, producing_federate, user_supplied_tag, .. } =
        callback
    else {
        unreachable!("matched a ReceiveInteraction callback");
    };
    assert_eq!(producing_federate.as_bytes(), &[0; 4], "the RTI sends the reports");
    assert!(user_supplied_tag.is_empty());
    parameter_values
}

fn switches_are_adjusted_and_exceptions_reported(manager_on: TransportKind, subject_on: TransportKind) {
    let server = TestRti::start();
    let manager = Federate::connect(&server.address(manager_on));
    let subject = Federate::connect(&server.address(subject_on));
    let name = "MomAdjust";
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    manager.rti.create_federation_execution(name, &fom).unwrap();
    let managing = manager.rti.join_federation_execution_with_name("Manager", "Monitor", name).unwrap();
    let adjusted = subject.rti.join_federation_execution_with_name("Subject", "Worker", name).unwrap();
    let class = |federate: &Federate, name: &str| federate.rti.get_interaction_class_handle(name).unwrap();
    let set_switches = class(&manager, "HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches");
    let mom_exception = class(&manager, "HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception");
    let exception = class(&manager, "HLAmanager.HLAfederate.HLAreport.HLAreportException");
    let parameter =
        |class: &InteractionClassHandle, name: &str| manager.rti.get_parameter_handle(class, name).unwrap();
    manager.rti.publish_interaction_class(&set_switches).unwrap();
    manager.rti.subscribe_interaction_class(&mom_exception).unwrap();
    manager.rti.subscribe_interaction_class(&exception).unwrap();
    subject.rti.set_exception_reporting_switch(false).unwrap();

    // No switch parameter (11.4.1 l 2): the interaction is answered with HLAreportMOMexception.
    let about = (parameter(&set_switches, "HLAfederate"), handle_array(adjusted.federate_handle.as_bytes()));
    manager
        .rti
        .send_interaction(&set_switches, &ParameterHandleValueMap::from([about.clone()]), b"")
        .unwrap();
    let report = received(&manager, &mom_exception, "the MOM exception report");
    let expected = ParameterHandleValueMap::from([
        (parameter(&mom_exception, "HLAfederate"), handle_array(managing.federate_handle.as_bytes())),
        (
            parameter(&mom_exception, "HLAservice"),
            encode_hla_unicode_string("HLAinteractionRoot.HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches"),
        ),
        (
            parameter(&mom_exception, "HLAexception"),
            encode_hla_unicode_string("no switch parameter was supplied"),
        ),
        (parameter(&mom_exception, "HLAparameterError"), Bytes::from_static(&[0, 0, 0, 1])),
    ]);
    assert_eq!(report, expected);
    assert!(!subject.rti.get_exception_reporting_switch().unwrap());

    // HLAexceptionReporting = Enabled for the other federate, which then sees its own switch set.
    let enable = (parameter(&set_switches, "HLAexceptionReporting"), Bytes::from_static(&[0, 0, 0, 1]));
    manager
        .rti
        .send_interaction(&set_switches, &ParameterHandleValueMap::from([about, enable]), b"")
        .unwrap();
    assert!(subject.rti.get_exception_reporting_switch().unwrap());

    // An exception of a service of that federate now reaches the manager as HLAreportException.
    let unpublished = subject.rti.get_interaction_class_handle("CustomerTransactions.FoodServed").unwrap();
    let error = subject.rti.send_interaction(&unpublished, &Default::default(), b"").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InteractionClassNotPublished);
    let report = received(&manager, &exception, "the exception report");
    let expected = ParameterHandleValueMap::from([
        (parameter(&exception, "HLAfederate"), handle_array(adjusted.federate_handle.as_bytes())),
        (parameter(&exception, "HLAservice"), encode_hla_unicode_string("SendInteraction")),
        (
            parameter(&exception, "HLAexception"),
            encode_hla_unicode_string(&format!("{}: {}", error.kind.name(), error.message)),
        ),
    ]);
    assert_eq!(report, expected);

    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    subject.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    subject.disconnect();
    server.shutdown();
}

#[test]
fn a_tcp_manager_adjusts_a_websocket_federate() {
    switches_are_adjusted_and_exceptions_reported(TransportKind::Tcp, TransportKind::WebSocket);
}

#[test]
fn a_websocket_manager_adjusts_a_tcp_federate() {
    switches_are_adjusted_and_exceptions_reported(TransportKind::WebSocket, TransportKind::Tcp);
}
