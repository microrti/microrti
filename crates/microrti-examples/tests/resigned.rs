//! Scenario: the RTI resigns a federate of a tool (Federate Resigned, IEEE 1516.1-2025, 4.13), here
//! through the MOM interaction `HLAresignFederationExecution` (clause 11), on an RTI inside the process.
//! The tool tells why it ends even when a call of its own met the resignation before it took the notice.
//! (The tools themselves, resigned through the administration API, are in `restaurant.rs`.)

use std::time::{Duration, Instant};

use anyhow::anyhow;
use microrti_client::embedded::{EmbeddedRti, RtiConfig};
use microrti_client::{Bytes, CallbackModel, ExceptionKind, FomModule, ParameterHandleValueMap};
use microrti_examples::restaurant::{RESTAURANT_FOM, RESTAURANT_FOM_NAME};
use microrti_examples::session::{ConnectOptions, ResignedByRti};

const RESIGN: &str = "HLAmanager.HLAfederate.HLAservice.HLAresignFederationExecution";

/// An `HLAhandle` (the MIM): the octets of the handle in an `HLAvariableArray`.
fn handle_array(handle: &[u8]) -> Bytes {
    let mut octets = Vec::from(u32::try_from(handle.len()).unwrap().to_be_bytes());
    octets.extend_from_slice(handle);
    octets.into()
}

#[test]
fn a_call_that_meets_the_resignation_ends_the_tool_with_the_notice() {
    let rti = EmbeddedRti::new(RtiConfig::default());
    let options = ConnectOptions::to("embedded");
    let manager = options.connect_with(rti.ambassador(), CallbackModel::Immediate).unwrap();
    let member = options.connect_with(rti.ambassador(), CallbackModel::Immediate).unwrap();
    let module = FomModule::content(RESTAURANT_FOM_NAME, RESTAURANT_FOM);
    assert!(manager.create_federation_if_needed("Resigned", &module).unwrap());
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", "Resigned").unwrap();
    let joined = member.rti.join_federation_execution_with_name("Member", "Worker", "Resigned").unwrap();

    let resign = manager.rti.get_interaction_class_handle(RESIGN).unwrap();
    manager.rti.publish_interaction_class(&resign).unwrap();
    let parameter = |name: &str| manager.rti.get_parameter_handle(&resign, name).unwrap();
    let values = ParameterHandleValueMap::from([
        (parameter("HLAfederate"), handle_array(joined.federate_handle.as_bytes())),
        // NoAction is 5 in the MIM.
        (parameter("HLAresignAction"), Bytes::copy_from_slice(&5_i32.to_be_bytes())),
    ]);
    manager.rti.send_interaction(&resign, &values, b"").unwrap();

    // The member calls a service before it takes its callbacks: the call fails.
    let deadline = Instant::now() + Duration::from_secs(10);
    let failure = loop {
        match member.rti.get_auto_provide_switch() {
            Err(error) => break error,
            Ok(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(_) => panic!("the member was not resigned"),
        }
    };
    assert_eq!(failure.kind, ExceptionKind::FederateNotExecutionMember);
    let outcome: anyhow::Result<()> = Err(anyhow!(failure).context("Get Auto Provide Switch"));
    let ended = member.end(outcome).unwrap_err();
    let notice = ended.downcast_ref::<ResignedByRti>().unwrap_or_else(|| panic!("not the notice: {ended:#}"));
    assert!(notice.reason.contains("HLAresignFederationExecution"), "{notice}");
    assert!(ended.to_string().starts_with("the RTI resigned this federate"), "{ended}");

    // A federate that never joined gets the same exception, and no notice: the error stays as it was.
    let lone = options.connect_with(rti.ambassador(), CallbackModel::Immediate).unwrap();
    let failure = lone.rti.get_auto_provide_switch().unwrap_err();
    assert_eq!(failure.kind, ExceptionKind::FederateNotExecutionMember);
    let ended = lone.end::<()>(Err(anyhow!(failure))).unwrap_err();
    assert!(ended.downcast_ref::<ResignedByRti>().is_none(), "{ended:#}");
    assert!(ended.to_string().contains("FederateNotExecutionMember"), "{ended}");

    manager.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).unwrap();
    assert!(manager.destroy_federation_if_last("Resigned").unwrap());
    manager.end(Ok(())).unwrap();
}
