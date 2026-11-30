//! End-to-end: what the RTI reports about a federate on its own (clause 11) through a real server:
//! the service report log (11.5.2), the host of a federate (Table 19), the periodic updates driven by
//! the tick thread (11.2 a), the service reports (11.5), a resignation by MOM interaction (11.3 d).

mod common;

use common::{Connect, Federate, TestRti};
use std::time::{Duration, Instant};

use microrti_client::embedded::{EmbeddedRti, RtiConfig};
use microrti_client::{
    Bytes, Callback, CallbackModel, ExceptionKind, FomModule, ParameterHandleValueMap, ResignAction,
    RtiAmbassador, decode_hla_unicode_string, encode_hla_unicode_string,
};
use microrti_server::TransportKind;

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

/// A directory of its own for the service report logs of one test, removed on drop.
struct LogDirectory(std::path::PathBuf);

impl LogDirectory {
    fn new(test: &str) -> LogDirectory {
        let directory =
            std::env::temp_dir().join(format!("microrti-e2e-{}-{test}-service-reports", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        LogDirectory(directory)
    }
}

impl Drop for LogDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn service_reports_sent_to_file_are_written_to_the_log_of_the_federate() {
    let logs = LogDirectory::new("log");
    let server = TestRti::with(|settings| settings.service_report_directory = logs.0.clone());
    let address = server.address(TransportKind::Tcp);
    let federate = Federate::connect(&address);
    let name = "Service reports / 1";
    federate.rti.create_federation_execution(name, &restaurant()).unwrap();
    let joined = federate.rti.join_federation_execution_with_name("Chef", "Cook", name).unwrap();
    assert!(!logs.0.exists(), "nothing is written before a federate logs its reports");

    federate.rti.set_service_reporting_switch(true).unwrap();
    federate.rti.set_send_service_reports_to_file_switch(true).unwrap();
    assert!(federate.rti.get_auto_provide_switch().unwrap());
    federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();

    // One file, named after the federation execution, the federate and its handle.
    let handle =
        joined.federate_handle.as_bytes().iter().fold(0_u32, |n, octet| (n << 8) | u32::from(*octet));
    let file = logs.0.join(format!("Service%20reports%20%2F%201.Chef.{handle}.log"));
    let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    let initial = format!(
        concat!(
            r#"{{"RtiConfiguration":{{"CallbackModel":null,"ConfigurationName":"","RTIaddress":"{}","#,
            r#""AdditionalSettings":""}},"HLAmanager.HLAfederation":{{"HLAfederationName":"Service reports / 1","#
        ),
        address
    );
    assert!(text.starts_with(&initial), "{text}");
    assert!(text.contains(r#""HLAfederateName":"Chef","HLAfederateType":"Cook""#), "{text}");
    let records = concat!(
        r#"{"HLAserialNumber":1,"HLAreturnedArgument":{"HLAargumentType":6,"HLAargumentValue":true},"#,
        r#""HLAservice":"GetAutoProvideSwitch","HLAsuppliedArguments":[],"#,
        r#""HLAsuccessIndicator":true,"HLAexception":null}"#,
        r#"{"HLAserialNumber":2,"HLAreturnedArgument":{"HLAargumentType":34,"HLAargumentValue":null},"#,
        r#""HLAservice":"ResignFederationExecution","HLAsuppliedArguments":[{"HLAargumentType":44,"#,
        r#""HLAargumentName":"ResignAction","HLAargumentValue":"NO_ACTION"}],"#,
        r#""HLAsuccessIndicator":true,"HLAexception":null}"#
    );
    assert!(text.ends_with(records), "{text}");

    federate.rti.destroy_federation_execution(name).unwrap();
    federate.disconnect();
    server.shutdown();
}

/// HLAfederateHost of a federate that came over the network: the address its session was created from.
#[test]
fn the_host_of_a_federate_is_the_address_of_its_peer() {
    let server = TestRti::start();
    for transport in [TransportKind::Tcp, TransportKind::WebSocket] {
        let federate = Federate::connect(&server.address(transport));
        let name = format!("Host over {transport:?}");
        federate.rti.create_federation_execution(&name, &restaurant()).unwrap();
        federate.rti.join_federation_execution_with_name("Chef", "Cook", &name).unwrap();
        let class = federate.rti.get_object_class_handle("HLAmanager.HLAfederate").unwrap();
        let host = federate.rti.get_attribute_handle(&class, "HLAfederateHost").unwrap();
        federate.rti.subscribe_object_class_attributes(&class, &[host.clone()].into()).unwrap();
        federate.rti.request_class_attribute_value_update(&class, &[host.clone()].into(), b"").unwrap();
        let reflected = federate.wait_for("the host of the federate", |callback| {
            matches!(callback, Callback::ReflectAttributeValues { attribute_values, .. }
                if attribute_values.contains_key(&host))
        });
        let Callback::ReflectAttributeValues { attribute_values, .. } = reflected else { unreachable!() };
        assert_eq!(decode_hla_unicode_string(&attribute_values[&host]).unwrap(), "127.0.0.1");
        federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        federate.rti.destroy_federation_execution(&name).unwrap();
        federate.disconnect();
    }
    server.shutdown();
}

/// A handle parameter of a MOM interaction: a variable array of the octets of the handle.
fn handle_array(handle: &[u8]) -> Bytes {
    let mut octets = Vec::from(u32::try_from(handle.len()).unwrap().to_be_bytes());
    octets.extend_from_slice(handle);
    octets.into()
}

fn int32(value: i32) -> Bytes {
    Bytes::copy_from_slice(&value.to_be_bytes())
}

/// A manager and a member joined to a new Restaurant federation execution on a server whose tick is
/// short, and the handle of each.
struct Pair {
    server: TestRti,
    name: &'static str,
    manager: Federate,
    member: Federate,
    member_handle: Bytes,
}

fn pair(name: &'static str) -> Pair {
    let server = TestRti::with(|settings| settings.tick_period = Duration::from_millis(20));
    let manager = Federate::connect(&server.address(TransportKind::Tcp));
    let member = Federate::connect(&server.address(TransportKind::WebSocket));
    manager.rti.create_federation_execution(name, &restaurant()).unwrap();
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", name).unwrap();
    let joined = member.rti.join_federation_execution_with_name("Member", "Worker", name).unwrap();
    let member_handle = handle_array(joined.federate_handle.as_bytes());
    Pair { server, name, manager, member, member_handle }
}

/// HLAsetTiming through the server: the tick thread makes the periodic updates come, period after
/// period, without any service being invoked.
#[test]
fn set_timing_makes_the_tick_thread_update_the_federate_object_periodically() {
    let Pair { server, name, manager, member, member_handle } = pair("Periodic");
    let class = manager.rti.get_object_class_handle("HLAmanager.HLAfederate").unwrap();
    let updates = manager.rti.get_attribute_handle(&class, "HLAupdatesSent").unwrap();
    manager.rti.subscribe_object_class_attributes(&class, &[updates.clone()].into()).unwrap();
    let member_object = {
        let handle = member.rti.get_federate_handle("Member").unwrap();
        let number = handle.as_bytes().iter().fold(0_u32, |n, octet| (n << 8) | u32::from(*octet));
        manager.rti.get_object_instance_handle(&format!("HLAmanager-federate-{number}")).unwrap()
    };
    let timing =
        manager.rti.get_interaction_class_handle("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming").unwrap();
    manager.rti.publish_interaction_class(&timing).unwrap();
    let parameter = |name: &str| manager.rti.get_parameter_handle(&timing, name).unwrap();
    let set_period = |seconds: i32| {
        let values = ParameterHandleValueMap::from([
            (parameter("HLAfederate"), member_handle.clone()),
            (parameter("HLAreportPeriod"), int32(seconds)),
        ]);
        manager.rti.send_interaction(&timing, &values, b"").unwrap();
    };
    let periodic_updates = || {
        manager
            .callbacks()
            .into_iter()
            .filter(|callback| {
                matches!(callback, Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
                    if *object_instance == member_object
                        && attribute_values.get(&updates).is_some_and(|value| value.as_ref() == [0; 4]))
            })
            .count()
    };
    // Without HLAsetTiming nothing comes; the tick period is 20 ms.
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(periodic_updates(), 0);

    let started = Instant::now();
    set_period(1);
    common::wait_until("the second periodic update", || periodic_updates() >= 2);
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(1900), "two periods of one second, not {elapsed:?}");

    // A period of zero ends the updates.
    set_period(0);
    let before = periodic_updates();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(periodic_updates(), before);

    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    member.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    member.disconnect();
    server.shutdown();
}

/// HLAreportServiceInvocation through the server: a service the member invokes and a service the RTI
/// invokes at the member, with consecutive serial numbers.
#[test]
fn the_services_by_and_at_a_federate_are_reported_to_a_subscriber() {
    let Pair { server, name, manager, member, member_handle } = pair("Reported");
    const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";
    let report = manager.rti.get_interaction_class_handle(REPORT).unwrap();
    manager.rti.subscribe_interaction_class(&report).unwrap();
    let parameter = |name: &str| manager.rti.get_parameter_handle(&report, name).unwrap();
    let (service, serial, federate, success) = (
        parameter("HLAservice"),
        parameter("HLAserialNumber"),
        parameter("HLAfederate"),
        parameter("HLAsuccessIndicator"),
    );
    // The report with this serial number: its service and its success indicator.
    let reported = |number: i32| -> (String, bool) {
        let (serial, report) = (serial.clone(), report.clone());
        let callback = manager.wait_for("a service report", move |callback| {
            matches!(callback, Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
                if *interaction_class == report
                    && parameter_values.get(&serial).is_some_and(|value| *value == int32(number)))
        });
        let Callback::ReceiveInteraction { parameter_values, producing_federate, .. } = callback else {
            unreachable!()
        };
        assert_eq!(producing_federate.as_bytes(), &[0; 4], "the RTI sends the reports");
        assert_eq!(parameter_values[&federate], member_handle, "about the member");
        let succeeded = parameter_values[&success].as_ref() == [0, 0, 0, 1];
        (decode_hla_unicode_string(&parameter_values[&service]).unwrap(), succeeded)
    };

    member.rti.set_service_reporting_switch(true).unwrap();
    assert!(member.rti.get_auto_provide_switch().unwrap());
    assert_eq!(reported(0), ("GetAutoProvideSwitch".to_owned(), true));
    // A service that raises an exception.
    let food = member.rti.get_interaction_class_handle("CustomerTransactions.FoodServed").unwrap();
    assert_eq!(reported(1), ("GetInteractionClassHandle".to_owned(), true));
    let error = member.rti.send_interaction(&food, &Default::default(), b"").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InteractionClassNotPublished);
    assert_eq!(reported(2), ("SendInteraction".to_owned(), false));
    // A service the RTI invokes at the member: the manager registers a synchronization point.
    manager.rti.register_federation_synchronization_point("Ready", b"").unwrap();
    member.wait_for("the announcement", |callback| {
        matches!(callback, Callback::AnnounceSynchronizationPoint { .. })
    });
    assert_eq!(reported(3), ("AnnounceSynchronizationPoint".to_owned(), true));

    member.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert_eq!(reported(4), ("ResignFederationExecution".to_owned(), true));
    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    member.disconnect();
    server.shutdown();
}

/// HLAresignFederationExecution through the server: the member is resigned by the RTI, is told so, and
/// the server counts it out.
#[test]
fn a_manager_resigns_another_federate_with_a_mom_interaction() {
    let Pair { server, name, manager, member, member_handle } = pair("Resigned");
    const RESIGN: &str = "HLAmanager.HLAfederate.HLAservice.HLAresignFederationExecution";
    const MOM_EXCEPTION: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception";
    let resign = manager.rti.get_interaction_class_handle(RESIGN).unwrap();
    let exception = manager.rti.get_interaction_class_handle(MOM_EXCEPTION).unwrap();
    manager.rti.publish_interaction_class(&resign).unwrap();
    manager.rti.subscribe_interaction_class(&exception).unwrap();
    let parameter = |name: &str| manager.rti.get_parameter_handle(&resign, name).unwrap();
    let send = |action: i32| {
        let values = ParameterHandleValueMap::from([
            (parameter("HLAfederate"), member_handle.clone()),
            (parameter("HLAresignAction"), int32(action)),
        ]);
        manager.rti.send_interaction(&resign, &values, b"").unwrap();
    };
    server.wait_until("both joined", |status| status.federates == 2);

    // NoAction is 5 in the MIM (Table 14).
    send(5);
    let told = member
        .wait_for("Federate Resigned", |callback| matches!(callback, Callback::FederateResigned { .. }));
    let Callback::FederateResigned { reason_for_resign_description, .. } = told else { unreachable!() };
    assert!(reason_for_resign_description.contains("HLAresignFederationExecution"));
    server.wait_until("the member is counted out", |status| status.federates == 1);
    let error = member.rti.get_auto_provide_switch().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateNotExecutionMember);

    // The same interaction again designates nobody: an exception that is not a parameter error.
    send(5);
    let callback = manager.wait_for("the MOM exception report", |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, .. } if *interaction_class == exception)
    });
    let Callback::ReceiveInteraction { parameter_values, .. } = callback else { unreachable!() };
    let value =
        |name: &str| parameter_values[&manager.rti.get_parameter_handle(&exception, name).unwrap()].clone();
    assert_eq!(value("HLAservice"), encode_hla_unicode_string(&format!("HLAinteractionRoot.{RESIGN}")));
    assert!(
        decode_hla_unicode_string(&value("HLAexception"))
            .unwrap()
            .starts_with("FederateNotExecutionMember: ")
    );
    assert_eq!(value("HLAparameterError").as_ref(), [0, 0, 0, 0]);

    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.rti.destroy_federation_execution(name).unwrap();
    manager.disconnect();
    member.disconnect();
    server.shutdown();
}

/// The ambassador of a member that fails the announcement of the synchronization point `Broken`.
fn fails_broken(callback: &Callback) -> Option<String> {
    matches!(callback, Callback::AnnounceSynchronizationPoint { synchronization_point_label, .. } if synchronization_point_label == "Broken")
        .then(|| "no room for Broken".to_owned())
}

/// 11.5, Table 18 and Table 20: the report about a service the RTI invokes at a federate tells whether
/// the federate ambassador failed, and with which exception. `manager` and `member` are joined to the
/// same federation execution; the ambassador of `member` is [`fails_broken`].
fn a_failed_callback_is_reported_as_a_failed_invocation(manager: &Federate, member: &Federate) {
    const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";
    let report = manager.rti.get_interaction_class_handle(REPORT).unwrap();
    manager.rti.subscribe_interaction_class(&report).unwrap();
    let parameter = |name: &str| manager.rti.get_parameter_handle(&report, name).unwrap();
    let (service, serial, success, exception, returned) = (
        parameter("HLAservice"),
        parameter("HLAserialNumber"),
        parameter("HLAsuccessIndicator"),
        parameter("HLAexception"),
        parameter("HLAreturnedArgument"),
    );
    // The report with this serial number: its service, its success indicator, its exception.
    let reported = |number: i32| -> (String, bool, String) {
        let (serial, report) = (serial.clone(), report.clone());
        let callback = manager.wait_for("a service report", move |callback| {
            matches!(callback, Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
                if *interaction_class == report
                    && parameter_values.get(&serial).is_some_and(|value| *value == int32(number)))
        });
        let Callback::ReceiveInteraction { parameter_values, .. } = callback else { unreachable!() };
        let service = decode_hla_unicode_string(&parameter_values[&service]).unwrap();
        if service == "AnnounceSynchronizationPoint" {
            // HLAargument of type Null (34) whatever the outcome: a callback returns nothing (11.5.1).
            assert_eq!(parameter_values[&returned][..4], [0, 0, 0, 34]);
        }
        (
            service,
            parameter_values[&success].as_ref() == [0, 0, 0, 1],
            decode_hla_unicode_string(&parameter_values[&exception]).unwrap(),
        )
    };
    let announced = |wanted: &'static str| {
        member.wait_for("the announcement", move |callback| {
            matches!(callback, Callback::AnnounceSynchronizationPoint { synchronization_point_label, .. } if synchronization_point_label == wanted)
        });
    };

    member.rti.set_service_reporting_switch(true).unwrap();
    manager.rti.register_federation_synchronization_point("Broken", b"").unwrap();
    announced("Broken");
    assert_eq!(
        reported(0),
        (
            "AnnounceSynchronizationPoint".to_owned(),
            false,
            "FederateInternalError: no room for Broken".to_owned()
        )
    );
    // The next callback succeeds, and a service the member invokes is reported as before.
    manager.rti.register_federation_synchronization_point("Ready", b"").unwrap();
    announced("Ready");
    assert_eq!(reported(1), ("AnnounceSynchronizationPoint".to_owned(), true, String::new()));
    assert!(member.rti.get_auto_provide_switch().unwrap());
    assert_eq!(reported(2), ("GetAutoProvideSwitch".to_owned(), true, String::new()));
    member.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert_eq!(reported(3), ("ResignFederationExecution".to_owned(), true, String::new()));
}

/// Through the server: the `HLA_CALLBACK_RESPONSE` of the federate reaches the engine.
#[test]
fn a_callback_the_federate_fails_is_reported_as_failed_through_the_server() {
    for model in [CallbackModel::Immediate, CallbackModel::Evoked] {
        let server = TestRti::start();
        let manager = Federate::connect(&server.address(TransportKind::Tcp));
        let member = Connect::to(&server.address(TransportKind::Tcp))
            .model(model)
            .connect_failing(RtiAmbassador::new(), fails_broken)
            .unwrap();
        manager.rti.create_federation_execution("Outcome", &restaurant()).unwrap();
        manager.rti.join_federation_execution_with_name("Manager", "Monitor", "Outcome").unwrap();
        member.rti.join_federation_execution_with_name("Member", "Worker", "Outcome").unwrap();
        a_failed_callback_is_reported_as_a_failed_invocation(&manager, &member);
        manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        manager.rti.destroy_federation_execution("Outcome").unwrap();
        manager.disconnect();
        member.disconnect();
        server.shutdown();
    }
}

/// The same with the embedded link: its answers reach the engine without a protocol in between.
#[test]
fn a_callback_the_federate_fails_is_reported_as_failed_by_the_embedded_rti() {
    let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(5));
    let manager = Connect::to("").connect_with(embedded.ambassador()).unwrap();
    let member = Connect::to("").connect_failing(embedded.ambassador(), fails_broken).unwrap();
    manager.rti.create_federation_execution("Outcome", &restaurant()).unwrap();
    manager.rti.join_federation_execution_with_name("Manager", "Monitor", "Outcome").unwrap();
    member.rti.join_federation_execution_with_name("Member", "Worker", "Outcome").unwrap();
    a_failed_callback_is_reported_as_a_failed_invocation(&manager, &member);
    manager.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    manager.disconnect();
    member.disconnect();
}
