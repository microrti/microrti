//! The MOM interactions `HLAmanager.HLAfederate.HLAservice.*` (11.3 d, Tables 18 and 20), the
//! conditional attributes of the object `HLAmanager.HLAfederation` (Table 8) and the relevance of the
//! MOM interactions the RTI subscribes to (11.4.1 f), through the services a federation manager uses.
//!
//! Parameter and attribute values are written and compared as octets, in the encodings of the MIM.

use crate::common;
use crate::om;

use common::*;
use proto::ResignAction;

const SERVICE: &str = "HLAmanager.HLAfederate.HLAservice.";
const MOM_EXCEPTION: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception";
const FEDERATION: &str = "HLAmanager.HLAfederation";
const DIRECTED_FOM: &[u8] = include_bytes!("data/DirectedFOM.xml");
const TIME_FOM: &[u8] = include_bytes!("data/TimeFOM.xml");

// ---------------------------------------------------------------------------------------------------
// encodings of the MIM

/// `HLAvariableArray` of `HLAbyte`: every handle type, `HLAopaqueData`, `HLAlogicalTime`,
/// `HLAtimeInterval`.
fn octets(value: impl AsRef<[u8]>) -> Vec<u8> {
    let value = value.as_ref();
    let mut encoded = u32::try_from(value.len()).unwrap().to_be_bytes().to_vec();
    encoded.extend_from_slice(value);
    encoded
}

/// `HLAvariableArray` of arrays of octets: the handle lists. Every element starts on a multiple of four.
fn list<T: AsRef<[u8]>>(items: &[T]) -> Vec<u8> {
    let mut encoded = u32::try_from(items.len()).unwrap().to_be_bytes().to_vec();
    for item in items {
        while encoded.len() % 4 != 0 {
            encoded.push(0);
        }
        encoded.extend(octets(item));
    }
    encoded
}

/// `HLAunicodeString`: a count of UTF-16 code units, then the units, big-endian.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut encoded = u32::try_from(units.len()).unwrap().to_be_bytes().to_vec();
    encoded.extend(units.into_iter().flat_map(u16::to_be_bytes));
    encoded
}

/// `HLAinteger32BE`: the enumerated data types, `HLAboolean` among them.
fn int(value: i32) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn decode_unicode(value: &[u8]) -> String {
    let (length, utf16) = value.split_at(4);
    let (units, remainder) = utf16.as_chunks::<2>();
    assert!(remainder.is_empty());
    assert_eq!(u32::from_be_bytes(length.try_into().unwrap()) as usize, units.len());
    let units: Vec<_> = units.iter().copied().map(u16::from_be_bytes).collect();
    String::from_utf16(&units).unwrap()
}

// ---------------------------------------------------------------------------------------------------
// the manager

type Parameters<'a> = &'a [(&'a str, Vec<u8>)];

/// A published service interaction class with the handles of its parameters: what a manager needs to
/// send it while it cannot publish or ask for handles (a federation save or restore in progress).
struct Service {
    class: InteractionClassHandle,
    parameters: BTreeMap<String, ParameterHandle>,
}

#[track_caller]
fn prepare(manager: &TestFederate, service: &str, parameters: &[&str]) -> Service {
    let class = manager.publish_interaction(&format!("{SERVICE}{service}"));
    let parameters = ["HLAfederate"]
        .iter()
        .chain(parameters)
        .map(|name| ((*name).to_owned(), manager.parameter(class, name)))
        .collect();
    Service { class, parameters }
}

impl Service {
    fn request(&self, target: &[u8], parameters: Parameters<'_>) -> proto::SendInteractionRequest {
        let mut values = vec![(self.parameters["HLAfederate"].0, octets(target))];
        values.extend(parameters.iter().map(|(name, value)| (self.parameters[*name].0, value.clone())));
        proto::SendInteractionRequest {
            interaction_class: Some(self.class.to_proto()),
            parameter_values: Some(parameter_values(values)),
            user_supplied_tag: Bytes::new(),
        }
    }
}

/// Sends the service interaction `service` for the federate with the encoded handle `target`.
#[track_caller]
fn invoke_for(manager: &TestFederate, service: &str, target: &[u8], parameters: Parameters<'_>) {
    let names: Vec<&str> = parameters.iter().map(|(name, _)| *name).collect();
    let prepared = prepare(manager, service, &names);
    manager.call_ok(prepared.request(target, parameters));
}

#[track_caller]
fn invoke(manager: &TestFederate, service: &str, target: &TestFederate, parameters: Parameters<'_>) {
    invoke_for(manager, service, &target.handle.encode(), parameters);
}

/// What one `HLAreportMOMexception` says.
#[derive(Debug, PartialEq)]
struct Failure {
    service: String,
    exception: String,
    parameter_error: bool,
}

/// Subscribes the manager to the exception reports.
fn watch_failures(manager: &TestFederate) {
    manager.subscribe_interaction(MOM_EXCEPTION);
}

/// The one exception report the manager has received, compared octet by octet except for the text.
#[track_caller]
fn failure(manager: &TestFederate) -> Failure {
    let class = manager.interaction_class(MOM_EXCEPTION);
    let message: proto::ReceiveInteraction = manager.expect();
    assert_eq!(message.interaction_class, Some(class.to_proto()));
    assert!(message.user_supplied_tag.is_empty());
    assert_eq!(federate_of(&message.producing_federate), FederateHandle(0));
    let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
    assert_eq!(values.len(), 4, "all the parameters of the class and no more (11.4.1 e)");
    let value = |name: &str| values[&manager.parameter(class, name)].clone();
    assert_eq!(value("HLAfederate"), octets(manager.handle.encode()), "the sender is reported");
    let parameter_error = match value("HLAparameterError").as_ref() {
        [0, 0, 0, 0] => false,
        [0, 0, 0, 1] => true,
        other => panic!("not an HLAboolean: {other:?}"),
    };
    Failure {
        service: decode_unicode(&value("HLAservice")),
        exception: decode_unicode(&value("HLAexception")),
        parameter_error,
    }
}

/// The report of a service that was refused with `exception`.
#[track_caller]
fn refused(manager: &TestFederate, service: &str, exception: ExceptionKind) {
    let failure = failure(manager);
    assert_eq!(failure.service, format!("HLAinteractionRoot.{SERVICE}{service}"));
    let name = exception.name();
    assert!(failure.exception.starts_with(&format!("{name}: ")), "{name} expected: {failure:?}");
    assert!(!failure.parameter_error, "{failure:?}");
}

/// The report of an interaction whose parameters are not usable.
#[track_caller]
fn malformed(manager: &TestFederate, service: &str, parameter: &str) {
    let failure = failure(manager);
    assert_eq!(failure.service, format!("HLAinteractionRoot.{SERVICE}{service}"));
    assert!(failure.exception.starts_with(&format!("parameter {parameter} ")), "{parameter}: {failure:?}");
    assert!(failure.parameter_error, "{failure:?}");
}

/// A manager that watches the exception reports, and one more federate per name, in the Restaurant
/// federation.
fn restaurant<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    let federates = rti.restaurant::<N>("MOM");
    watch_failures(&federates[0]);
    federates
}

fn federation_with<const N: usize>(rti: &TestRti, module: proto::FomModule) -> [TestFederate; N] {
    rti.create_federation("MOM", [module]);
    let federates: [TestFederate; N] = std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("a few federates"));
        rti.join("MOM", &letter.to_string())
    });
    watch_failures(&federates[0]);
    federates
}

/// The alternatives of the callbacks a federate has received, in order.
fn names(federate: &TestConn) -> Vec<String> {
    let name = |callback: &Callback| format!("{callback:?}").split('(').next().unwrap_or_default().to_owned();
    federate.callbacks().iter().map(name).collect()
}

// ---------------------------------------------------------------------------------------------------
// the path of a service interaction

#[test]
fn a_service_interaction_reports_unusable_parameters_octet_for_octet() {
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let report = manager.interaction_class(MOM_EXCEPTION);
    let service = "HLAinteractionRoot.HLAmanager.HLAfederate.HLAservice.HLAenableTimeConstrained";

    // A federate handle nobody has: the whole report, octet for octet.
    invoke_for(&manager, "HLAenableTimeConstrained", &9_u32.to_be_bytes(), &[]);
    let message: proto::ReceiveInteraction = manager.expect();
    assert_eq!(message.interaction_class, Some(report.to_proto()));
    assert!(message.optional_sent_regions.is_none());
    assert_eq!(
        parameter_values_of(message.parameter_values.as_ref().unwrap()),
        BTreeMap::from([
            (manager.parameter(report, "HLAfederate"), Bytes::from(octets(1_u32.to_be_bytes()))),
            (manager.parameter(report, "HLAservice"), Bytes::from(unicode(service))),
            (
                manager.parameter(report, "HLAexception"),
                Bytes::from(unicode("FederateNotExecutionMember: federate 9 is not joined")),
            ),
            (manager.parameter(report, "HLAparameterError"), Bytes::from(int(0))),
        ])
    );
    member.expect_no_callbacks();

    // Octets that are not a federate handle, and octets that are not an array at all.
    invoke_for(&manager, "HLAenableTimeConstrained", &[1, 2], &[]);
    malformed(&manager, "HLAenableTimeConstrained", "HLAfederate");
    let class = manager.interaction_class(&format!("{SERVICE}HLAenableTimeConstrained"));
    let send = |values: Vec<(u32, Vec<u8>)>| {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values(values)),
            user_supplied_tag: Bytes::new(),
        });
    };
    send(vec![(manager.parameter(class, "HLAfederate").0, vec![0, 0, 0, 9, 1])]);
    malformed(&manager, "HLAenableTimeConstrained", "HLAfederate");
    // The parameter every class of HLAmanager.HLAfederate has is missing.
    send(Vec::new());
    malformed(&manager, "HLAenableTimeConstrained", "HLAfederate");

    // A parameter that stands for a required argument is missing; one that cannot be decoded.
    invoke(&manager, "HLApublishInteractionClass", &member, &[]);
    malformed(&manager, "HLApublishInteractionClass", "HLAinteractionClass");
    invoke(&manager, "HLAfederateSaveComplete", &member, &[("HLAsuccessIndicator", vec![1])]);
    malformed(&manager, "HLAfederateSaveComplete", "HLAsuccessIndicator");
    invoke(&manager, "HLAfederateSaveComplete", &member, &[("HLAsuccessIndicator", int(7))]);
    malformed(&manager, "HLAfederateSaveComplete", "HLAsuccessIndicator");
    member.expect_no_callbacks();
    assert!(member.call_ok(proto::QueryLogicalTimeRequest {}).result.is_some(), "nothing was invoked");
}

#[test]
fn a_service_interaction_runs_after_its_send_interaction_and_only_when_that_succeeds() {
    let rti = TestRti::new();
    let [manager, member, observer] = restaurant(&rti);
    let class = manager.publish_interaction(&format!("{SERVICE}HLAenableTimeConstrained"));
    let target = manager.parameter(class, "HLAfederate");
    observer.subscribe_interaction("HLAmanager.HLAfederate.HLAservice");

    // Send Interaction is refused (a parameter of another class): the service is not invoked.
    let foreign = manager.parameter(manager.interaction_class(MOM_EXCEPTION), "HLAexception");
    manager.expect_exception(
        proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values([
                (target.0, octets(member.handle.encode())),
                (foreign.0, Vec::new()),
            ])),
            user_supplied_tag: Bytes::new(),
        },
        ExceptionKind::InteractionParameterNotDefined,
    );
    member.expect_no_callbacks();
    manager.expect_no_callbacks();

    // The interaction is an interaction like any other for a federate that subscribes to it, and the
    // federate it designates gets the callback of the service the RTI invoked for it.
    invoke(&manager, "HLAenableTimeConstrained", &member, &[]);
    let received: proto::ReceiveInteraction = observer.expect();
    assert_eq!(federate_of(&received.producing_federate), manager.handle);
    let enabled: proto::TimeConstrainedEnabled = member.expect();
    assert_eq!(time_of(TimeKind::Float64, enabled.time.as_ref()), LogicalTime::Float64(0.0));
    manager.expect_no_callbacks();

    // The preconditions are those of the service: the second invocation is refused, and reported.
    invoke(&manager, "HLAenableTimeConstrained", &member, &[]);
    refused(&manager, "HLAenableTimeConstrained", ExceptionKind::TimeConstrainedAlreadyEnabled);
    member.expect_no_callbacks();
}

#[test]
fn an_extension_subclass_is_promoted_and_other_classes_are_ignored() {
    const EXTENSION: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <modelIdentification><name>MomExtension</name></modelIdentification>
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>HLAmanager</name><interactionClass><name>HLAfederate</name>
      <interactionClass><name>HLAservice</name>
        <interactionClass><name>HLAenableTimeConstrained</name>
          <interactionClass><name>Audited</name><sharing>PublishSubscribe</sharing>
            <transportation>HLAreliable</transportation><order>Receive</order>
            <parameter><name>Reason</name><dataType>HLAunicodeString</dataType></parameter>
          </interactionClass>
        </interactionClass>
        <interactionClass><name>Homemade</name><sharing>PublishSubscribe</sharing>
          <transportation>HLAreliable</transportation><order>Receive</order>
        </interactionClass>
      </interactionClass>
    </interactionClass></interactionClass>
  </interactionClass></interactions>
</objectModel>"#;
    let rti = TestRti::new();
    let [manager, member] = federation_with(&rti, file_module("MomExtension.xml", EXTENSION));

    // 11.3.1 b: the RTI acts on the predefined parameters of the extension subclass.
    invoke(&manager, "HLAenableTimeConstrained.Audited", &member, &[("Reason", unicode("test"))]);
    let _: proto::TimeConstrainedEnabled = member.expect();
    // A failure names the class of the MIM.
    invoke(&manager, "HLAenableTimeConstrained.Audited", &member, &[]);
    refused(&manager, "HLAenableTimeConstrained", ExceptionKind::TimeConstrainedAlreadyEnabled);

    // 11.3.1 c: a class the MIM does not have is neither acted upon nor reported.
    invoke(&manager, "Homemade", &member, &[]);
    manager.expect_no_callbacks();
    member.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// federation management (clause 4)

#[test]
fn resign_federation_execution_resigns_the_designated_federate() {
    const SERVICE: &str = "HLAresignFederationExecution";
    const ACTION: &str = "HLAresignAction";
    let rti = TestRti::new();
    let [manager, member, observer] = restaurant(&rti);
    member.publish("Food.Drink.Soda", &["NumberCups"]);
    observer.subscribe("Food.Drink.Soda", &["NumberCups"]);
    let instance = member.register("Food.Drink.Soda");
    observer.callbacks();

    // The exceptions of 4.12: a number that is no directive, a directive that leaves attributes owned.
    invoke(&manager, SERVICE, &member, &[(ACTION, int(9))]);
    refused(&manager, SERVICE, ExceptionKind::InvalidResignAction);
    invoke(
        &manager,
        SERVICE,
        &member,
        &[(ACTION, int(ResignAction::CancelPendingOwnershipAcquisitions as i32))],
    );
    refused(&manager, SERVICE, ExceptionKind::FederateOwnsAttributes);
    invoke(&manager, SERVICE, &member, &[]);
    malformed(&manager, SERVICE, ACTION);
    member.expect_no_callbacks();
    observer.expect_no_callbacks();

    // DeleteObjectInstances is 1 in the MIM: the directive is carried out, the federate is told (4.13).
    invoke(&manager, SERVICE, &member, &[(ACTION, int(1))]);
    let removed: proto::RemoveObjectInstance = observer.expect();
    assert_eq!(instance_of(&removed.object_instance), instance);
    let notice: proto::FederateResigned = member.expect();
    assert!(notice.reason_for_resign_description.contains("HLAresignFederationExecution"));
    member.expect_exception(proto::QueryLogicalTimeRequest {}, ExceptionKind::FederateNotExecutionMember);
    manager.expect_no_callbacks();

    // The federate is gone: the same interaction now designates nobody. Its parameters are all there
    // and well formed, so this is not a parameter error (Table 20, HLAparameterError).
    invoke(&manager, SERVICE, &member, &[(ACTION, int(5))]);
    refused(&manager, SERVICE, ExceptionKind::FederateNotExecutionMember);

    // A federate may designate itself; it is resigned by the RTI and told like anybody else.
    invoke(&manager, SERVICE, &manager, &[(ACTION, int(ResignAction::NoAction as i32))]);
    let _: proto::FederateResigned = manager.expect();
    manager.expect_exception(proto::QueryLogicalTimeRequest {}, ExceptionKind::FederateNotExecutionMember);
}

#[test]
fn synchronization_point_achieved_counts_for_the_designated_federate() {
    const SERVICE: &str = "HLAsynchronizationPointAchieved";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    manager.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "Prêt".into(),
        user_supplied_tag: Bytes::new(),
    });
    manager.callbacks();
    let _: proto::AnnounceSynchronizationPoint = member.expect();

    invoke(&manager, SERVICE, &member, &[("HLAlabel", unicode("Autre"))]);
    refused(&manager, SERVICE, ExceptionKind::SynchronizationPointLabelNotAnnounced);
    invoke(&manager, SERVICE, &member, &[]);
    malformed(&manager, SERVICE, "HLAlabel");

    invoke(&manager, SERVICE, &member, &[("HLAlabel", unicode("Prêt"))]);
    invoke(&manager, SERVICE, &manager, &[("HLAlabel", unicode("Prêt"))]);
    for federate in [&manager, &member] {
        let done: proto::FederationSynchronized = federate.expect();
        assert_eq!(done.synchronization_point_label, "Prêt");
        assert!(set_of(done.failed_to_sync_set.as_ref().unwrap()).is_empty(), "achieved successfully");
    }
    // 4.17: the label is not pending any more.
    invoke(&manager, SERVICE, &member, &[("HLAlabel", unicode("Prêt"))]);
    refused(&manager, SERVICE, ExceptionKind::SynchronizationPointLabelNotAnnounced);
}

#[test]
fn save_and_restore_interactions_are_sent_and_act_while_the_sender_saves_or_restores() {
    const SUCCESS: &str = "HLAsuccessIndicator";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    // A federate that saves or restores cannot publish or ask for handles: before the save.
    let begun = prepare(&manager, "HLAfederateSaveBegun", &[]);
    let complete = prepare(&manager, "HLAfederateSaveComplete", &[SUCCESS]);
    let restored = prepare(&manager, "HLAfederateRestoreComplete", &[SUCCESS]);
    let constrain = prepare(&manager, "HLAenableTimeConstrained", &[]);
    let (me, other) = (manager.handle.encode(), member.handle.encode());

    // Outside a save and a restore the preconditions of 4.21, 4.22 and 4.31 fail.
    manager.call_ok(begun.request(&other, &[]));
    refused(&manager, "HLAfederateSaveBegun", ExceptionKind::SaveNotInitiated);
    manager.call_ok(complete.request(&other, &[(SUCCESS, int(1))]));
    refused(&manager, "HLAfederateSaveComplete", ExceptionKind::FederateHasNotBegunSave);
    manager.call_ok(restored.request(&other, &[(SUCCESS, int(1))]));
    refused(&manager, "HLAfederateRestoreComplete", ExceptionKind::RestoreNotRequested);

    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    for federate in [&manager, &member] {
        let initiate: proto::InitiateFederateSave = federate.expect();
        assert_eq!(initiate.label, "S");
    }
    // 11.4.2: only the save interactions pass while the sender saves.
    manager.expect_exception(constrain.request(&other, &[]), ExceptionKind::SaveInProgress);
    manager.expect_exception(restored.request(&other, &[(SUCCESS, int(1))]), ExceptionKind::SaveInProgress);
    manager.call_ok(begun.request(&other, &[]));
    manager.call_ok(begun.request(&me, &[]));
    member.expect_exception(proto::FederateSaveBegunRequest {}, ExceptionKind::SaveNotInitiated);
    manager.call_ok(complete.request(&other, &[(SUCCESS, int(1))]));
    manager.expect_no_callbacks();
    manager.call_ok(complete.request(&me, &[(SUCCESS, int(1))]));
    for federate in [&manager, &member] {
        let _: proto::FederationSaved = federate.expect();
    }

    manager.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    assert_eq!(
        names(&manager),
        ["RequestFederationRestoreSucceeded", "FederationRestoreBegun", "InitiateFederateRestore"]
    );
    assert_eq!(names(&member), ["FederationRestoreBegun", "InitiateFederateRestore"]);
    manager.expect_exception(constrain.request(&other, &[]), ExceptionKind::RestoreInProgress);
    manager.expect_exception(begun.request(&other, &[]), ExceptionKind::RestoreInProgress);
    manager.call_ok(restored.request(&other, &[(SUCCESS, int(1))]));
    member.expect_exception(proto::FederateRestoreCompleteRequest {}, ExceptionKind::RestoreNotRequested);
    manager.call_ok(restored.request(&me, &[(SUCCESS, int(1))]));
    for federate in [&manager, &member] {
        let _: proto::FederationRestored = federate.expect();
    }
    // Back to normal: the other service interactions are sent and act again.
    manager.call_ok(constrain.request(&other, &[]));
    let _: proto::TimeConstrainedEnabled = member.expect();
}

/// 11.4.2 lists the interactions a federate may send while it saves or restores, and
/// `HLAresignFederationExecution` is not one of them: Send Interaction refuses it like any other
/// interaction (6.12), nothing is queued and the designated federate stays joined. Resign Federation
/// Execution itself (4.12) has no such precondition: the federate can still resign on its own.
#[test]
fn resign_federation_execution_is_not_sent_while_the_sender_saves_or_restores() {
    const ACTION: &str = "HLAresignAction";
    let rti = TestRti::new();
    let [manager, member, other] = restaurant(&rti);
    let resign = prepare(&manager, "HLAresignFederationExecution", &[ACTION]);
    let action = [(ACTION, int(ResignAction::NoAction as i32))];
    let (target, bystander) = (member.handle.encode(), other.handle.encode());
    watch_failures(&manager);
    // Whatever else a saving or restoring federate is refused, it is not for not being joined.
    let joined = |federate: &TestFederate| {
        !matches!(federate.call(proto::QueryLogicalTimeRequest {}),
            Err(error) if error.kind == ExceptionKind::FederateNotExecutionMember)
    };

    om::save_federation(&[&manager, &member, &other], "before");
    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    for federate in [&manager, &member, &other] {
        let _: proto::InitiateFederateSave = federate.expect();
    }
    manager.expect_exception(resign.request(&target, &action), ExceptionKind::SaveInProgress);
    manager
        .expect_exception(resign.request(&manager.handle.encode(), &action), ExceptionKind::SaveInProgress);
    manager.expect_no_callbacks();
    member.expect_no_callbacks();
    assert!(joined(&member) && joined(&manager));
    for federate in [&manager, &member, &other] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in [&manager, &member, &other] {
        let _: proto::FederationSaved = federate.expect();
    }

    manager.call_ok(proto::RequestFederationRestoreRequest { label: "before".into() });
    manager.callbacks();
    member.callbacks();
    other.callbacks();
    manager.expect_exception(resign.request(&target, &action), ExceptionKind::RestoreInProgress);
    manager.expect_no_callbacks();
    assert!(joined(&member));
    // 4.12: the bystander resigns on its own during the restore; the restore then goes on without it.
    other.resign(proto::ResignAction::NoAction);
    for federate in [&manager, &member] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    manager.callbacks();
    member.callbacks();

    // Neither saving nor restoring: the interaction is sent and acts; nothing was left queued from the
    // refused attempts (the member is resigned once, the bystander is reported as not joined).
    manager.call_ok(resign.request(&target, &action));
    let _: proto::FederateResigned = member.expect();
    member.expect_exception(proto::QueryLogicalTimeRequest {}, ExceptionKind::FederateNotExecutionMember);
    manager.expect_no_callbacks();
    manager.call_ok(resign.request(&bystander, &action));
    refused(&manager, "HLAresignFederationExecution", ExceptionKind::FederateNotExecutionMember);
}

#[test]
fn an_unsuccessful_indicator_fails_the_save_and_the_restore() {
    const SUCCESS: &str = "HLAsuccessIndicator";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let begun = prepare(&manager, "HLAfederateSaveBegun", &[]);
    let complete = prepare(&manager, "HLAfederateSaveComplete", &[SUCCESS]);
    let restored = prepare(&manager, "HLAfederateRestoreComplete", &[SUCCESS]);
    let other = member.handle.encode();

    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    manager.call_ok(proto::FederateSaveBegunRequest {});
    manager.call_ok(proto::FederateSaveCompleteRequest {});
    manager.call_ok(begun.request(&other, &[]));
    manager.call_ok(complete.request(&other, &[(SUCCESS, int(0))]));
    for federate in [&manager, &member] {
        let callbacks = federate.callbacks();
        let Some(Callback::FederationNotSaved(failed)) = callbacks.last() else {
            panic!("the save fails, got {callbacks:?}")
        };
        assert_eq!(failed.reason, proto::SaveFailureReason::FederateReportedFailureDuringSave as i32);
    }

    // A save that succeeds, then a restore one federate fails through the manager.
    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    for federate in [&manager, &member] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    manager.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    manager.call_ok(proto::FederateRestoreCompleteRequest {});
    for federate in [&manager, &member] {
        federate.callbacks();
    }
    manager.call_ok(restored.request(&other, &[(SUCCESS, int(0))]));
    for federate in [&manager, &member] {
        let callbacks = federate.callbacks();
        let Some(Callback::FederationNotRestored(failed)) = callbacks.last() else {
            panic!("the restore fails, got {callbacks:?}")
        };
        assert_eq!(failed.reason, proto::RestoreFailureReason::FederateReportedFailureDuringRestore as i32);
    }
}

// ---------------------------------------------------------------------------------------------------
// declaration management (clause 5)

/// An encoded handle as a parameter value.
fn handle<H: Handle>(handle: H) -> Vec<u8> {
    octets(handle.encode())
}

/// A list of encoded handles as a parameter value.
fn handles<H: Handle>(items: &[H]) -> Vec<u8> {
    list(&items.iter().map(|handle| handle.encode()).collect::<Vec<_>>())
}

/// A handle no class, attribute or instance has.
fn nothing() -> Vec<u8> {
    octets(0x00ff_ffff_u32.to_be_bytes())
}

#[test]
fn object_class_attributes_are_published_and_unpublished_for_the_designated_federate() {
    const PUBLISH: &str = "HLApublishObjectClassAttributes";
    const UNPUBLISH: &str = "HLAunpublishObjectClassAttributes";
    const CLASS: &str = "HLAobjectClass";
    const LIST: &str = "HLAattributeList";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let soda = member.object_class("Food.Drink.Soda");
    let (cups, flavor) = (member.attribute(soda, "NumberCups"), member.attribute(soda, "Flavor"));
    let register = || proto::RegisterObjectInstanceRequest { object_class: Some(soda.to_proto()) };
    member.expect_exception(register(), ExceptionKind::ObjectClassNotPublished);

    // The exceptions of 5.2, and the parameters of its required arguments.
    invoke(&manager, PUBLISH, &member, &[(CLASS, nothing()), (LIST, handles(&[cups]))]);
    refused(&manager, PUBLISH, ExceptionKind::ObjectClassNotDefined);
    invoke(&manager, PUBLISH, &member, &[(CLASS, handle(soda)), (LIST, list(&[[0, 0xff, 0xff, 0xff]]))]);
    refused(&manager, PUBLISH, ExceptionKind::AttributeNotDefined);
    invoke(&manager, PUBLISH, &member, &[(CLASS, handle(soda))]);
    malformed(&manager, PUBLISH, LIST);
    invoke(&manager, PUBLISH, &member, &[(LIST, handles(&[cups]))]);
    malformed(&manager, PUBLISH, CLASS);
    invoke(&manager, PUBLISH, &member, &[(CLASS, handle(soda)), (LIST, vec![0, 0, 0, 2, 0])]);
    malformed(&manager, PUBLISH, LIST);
    member.expect_exception(register(), ExceptionKind::ObjectClassNotPublished);

    invoke(&manager, PUBLISH, &member, &[(CLASS, handle(soda)), (LIST, handles(&[cups, flavor]))]);
    manager.expect_no_callbacks();
    let instance: ObjectInstanceHandle = handle_of(member.call_ok(register()).result.as_ref());
    member.update(instance, &[(cups, "2"), (flavor, "cola")], "");

    // 5.3 with the attribute list: the federate stops publishing, and with it owning, one attribute.
    invoke(&manager, UNPUBLISH, &member, &[(CLASS, handle(soda)), (LIST, handles(&[flavor]))]);
    manager.expect_no_callbacks();
    member.update(instance, &[(cups, "3")], "");
    member.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(flavor.0, "x")])),
            user_supplied_tag: Bytes::new(),
        },
        ExceptionKind::AttributeNotOwned,
    );
    // Without the list (an optional argument, 11.4.1 l): the whole class.
    invoke(&manager, UNPUBLISH, &member, &[(CLASS, handle(soda))]);
    manager.expect_no_callbacks();
    member.expect_exception(register(), ExceptionKind::ObjectClassNotPublished);
    invoke(&manager, UNPUBLISH, &member, &[(CLASS, nothing())]);
    refused(&manager, UNPUBLISH, ExceptionKind::ObjectClassNotDefined);
}

#[test]
fn interaction_classes_are_published_and_unpublished_for_the_designated_federate() {
    const PUBLISH: &str = "HLApublishInteractionClass";
    const UNPUBLISH: &str = "HLAunpublishInteractionClass";
    const CLASS: &str = "HLAinteractionClass";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let served = member.interaction_class("CustomerTransactions.FoodServed");
    let send = || proto::SendInteractionRequest {
        interaction_class: Some(served.to_proto()),
        parameter_values: Some(parameter_values(Vec::<(u32, Vec<u8>)>::new())),
        user_supplied_tag: Bytes::new(),
    };
    member.expect_exception(send(), ExceptionKind::InteractionClassNotPublished);

    invoke(&manager, PUBLISH, &member, &[(CLASS, nothing())]);
    refused(&manager, PUBLISH, ExceptionKind::InteractionClassNotDefined);
    invoke(&manager, PUBLISH, &member, &[(CLASS, handle(served))]);
    manager.expect_no_callbacks();
    member.call_ok(send());

    invoke(&manager, UNPUBLISH, &member, &[(CLASS, nothing())]);
    refused(&manager, UNPUBLISH, ExceptionKind::InteractionClassNotDefined);
    invoke(&manager, UNPUBLISH, &member, &[]);
    malformed(&manager, UNPUBLISH, CLASS);
    member.call_ok(send());
    invoke(&manager, UNPUBLISH, &member, &[(CLASS, handle(served))]);
    manager.expect_no_callbacks();
    member.expect_exception(send(), ExceptionKind::InteractionClassNotPublished);
}

#[test]
fn object_class_attributes_are_subscribed_and_unsubscribed_for_the_designated_federate() {
    const SUBSCRIBE: &str = "HLAsubscribeObjectClassAttributes";
    const UNSUBSCRIBE: &str = "HLAunsubscribeObjectClassAttributes";
    const CLASS: &str = "HLAobjectClass";
    const LIST: &str = "HLAattributeList";
    const ACTIVE: &str = "HLAactive";
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [manager, member, publisher] = restaurant(&rti);
    // With the advisories shown the manager is told that the RTI subscribes to what it publishes.
    for service in [SUBSCRIBE, UNSUBSCRIBE] {
        prepare(&manager, service, &[]);
    }
    assert_eq!(names(&manager), ["TurnInteractionsOn", "TurnInteractionsOn"]);
    let soda = publisher.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let (cups, flavor) = (member.attribute(soda, "NumberCups"), member.attribute(soda, "Flavor"));
    let instance = publisher.register("Food.Drink.Soda");
    publisher.expect_no_callbacks();
    let class = (CLASS, handle(soda));

    invoke(&manager, SUBSCRIBE, &member, &[(CLASS, nothing()), (LIST, handles(&[cups]))]);
    refused(&manager, SUBSCRIBE, ExceptionKind::ObjectClassNotDefined);
    invoke(&manager, SUBSCRIBE, &member, std::slice::from_ref(&class));
    malformed(&manager, SUBSCRIBE, LIST);
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (LIST, handles(&[cups])), (ACTIVE, int(2))]);
    malformed(&manager, SUBSCRIBE, ACTIVE);
    member.expect_no_callbacks();

    // A passive subscription (5.8): the federate discovers, the publisher is not advised (5.14).
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (LIST, handles(&[cups])), (ACTIVE, int(0))]);
    let discovery: proto::DiscoverObjectInstance = member.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    publisher.expect_no_callbacks();
    // An active one replaces it.
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (LIST, handles(&[cups])), (ACTIVE, int(1))]);
    let _: proto::StartRegistrationForObjectClass = publisher.expect();
    publisher.update(instance, &[(cups, "1"), (flavor, "cola")], "");
    let reflected: proto::ReflectAttributeValues = member.expect();
    assert_eq!(values_of(&reflected.attribute_values), BTreeMap::from([(cups, "1".to_owned())]));

    // 5.9 with the list: the one attribute; the publisher has no active subscriber left (5.15).
    invoke(&manager, UNSUBSCRIBE, &member, &[class.clone(), (LIST, handles(&[cups]))]);
    let _: proto::StopRegistrationForObjectClass = publisher.expect();
    publisher.update(instance, &[(cups, "2")], "");
    member.expect_no_callbacks();

    // HLAactive left out is an active subscription; the list left out unsubscribes the class.
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (LIST, handles(&[cups, flavor]))]);
    let _: proto::StartRegistrationForObjectClass = publisher.expect();
    invoke(&manager, UNSUBSCRIBE, &member, std::slice::from_ref(&class));
    let _: proto::StopRegistrationForObjectClass = publisher.expect();
    invoke(&manager, UNSUBSCRIBE, &member, &[(CLASS, nothing())]);
    refused(&manager, UNSUBSCRIBE, ExceptionKind::ObjectClassNotDefined);
    manager.expect_no_callbacks();
}

#[test]
fn interaction_classes_are_subscribed_and_unsubscribed_for_the_designated_federate() {
    const SUBSCRIBE: &str = "HLAsubscribeInteractionClass";
    const UNSUBSCRIBE: &str = "HLAunsubscribeInteractionClass";
    const CLASS: &str = "HLAinteractionClass";
    const ACTIVE: &str = "HLAactive";
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let [manager, member, publisher] = restaurant(&rti);
    // With the advisories shown the manager is told that the RTI subscribes to what it publishes.
    for service in [SUBSCRIBE, UNSUBSCRIBE] {
        prepare(&manager, service, &[]);
    }
    assert_eq!(names(&manager), ["TurnInteractionsOn", "TurnInteractionsOn"]);
    let served = publisher.publish_interaction("CustomerTransactions.FoodServed");
    publisher.expect_no_callbacks();
    let class = (CLASS, handle(served));

    invoke(&manager, SUBSCRIBE, &member, &[(CLASS, nothing())]);
    refused(&manager, SUBSCRIBE, ExceptionKind::InteractionClassNotDefined);
    invoke(&manager, SUBSCRIBE, &member, &[]);
    malformed(&manager, SUBSCRIBE, CLASS);

    // Passive (5.10): the federate receives, the publisher is not advised (5.16).
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (ACTIVE, int(0))]);
    publisher.expect_no_callbacks();
    publisher.send(served, &[], "passive");
    let received: proto::ReceiveInteraction = member.expect();
    assert_eq!(received.user_supplied_tag, bytes("passive"));
    invoke(&manager, SUBSCRIBE, &member, &[class.clone(), (ACTIVE, int(1))]);
    let _: proto::TurnInteractionsOn = publisher.expect();

    invoke(&manager, UNSUBSCRIBE, &member, std::slice::from_ref(&class));
    let _: proto::TurnInteractionsOff = publisher.expect();
    publisher.send(served, &[], "nobody");
    member.expect_no_callbacks();
    // HLAactive left out is an active subscription.
    invoke(&manager, SUBSCRIBE, &member, std::slice::from_ref(&class));
    let _: proto::TurnInteractionsOn = publisher.expect();
    invoke(&manager, UNSUBSCRIBE, &member, &[(CLASS, nothing())]);
    refused(&manager, UNSUBSCRIBE, ExceptionKind::InteractionClassNotDefined);
    invoke(&manager, UNSUBSCRIBE, &member, &[]);
    malformed(&manager, UNSUBSCRIBE, CLASS);
}

#[test]
fn directed_interactions_are_declared_for_the_designated_federate() {
    const PUBLISH: &str = "HLApublishObjectClassDirectedInteractions";
    const UNPUBLISH: &str = "HLAunpublishObjectClassDirectedInteractions";
    const SUBSCRIBE: &str = "HLAsubscribeObjectClassDirectedInteractions";
    const UNSUBSCRIBE: &str = "HLAunsubscribeObjectClassDirectedInteractions";
    const CLASS: &str = "HLAobjectClass";
    const LIST: &str = "HLAinteractionClassList";
    let rti = TestRti::new();
    let [manager, owner, sender] = federation_with(&rti, file_module("DirectedFOM.xml", DIRECTED_FOM));
    owner.publish("Unit", &["Position"]);
    let unit_class = sender.subscribe("Unit", &["Position"]);
    let unit = owner.register("Unit");
    sender.callbacks();
    let order = sender.interaction_class("Order");
    let send = |tag: &str| proto::SendDirectedInteractionRequest {
        interaction_class: Some(order.to_proto()),
        object_instance: Some(unit.to_proto()),
        parameter_values: Some(parameter_values(Vec::<(u32, Vec<u8>)>::new())),
        user_supplied_tag: bytes(tag),
    };
    let class = (CLASS, handle(unit_class));
    let orders = (LIST, handles(&[order]));
    sender.expect_exception(send(""), ExceptionKind::InteractionClassNotPublished);

    // 5.6 and 5.12: the sender publishes, the owner subscribes, both through the manager.
    for service in [PUBLISH, SUBSCRIBE] {
        invoke(&manager, service, &sender, &[(CLASS, nothing()), orders.clone()]);
        refused(&manager, service, ExceptionKind::ObjectClassNotDefined);
        invoke(&manager, service, &sender, std::slice::from_ref(&class));
        malformed(&manager, service, LIST);
    }
    invoke(&manager, PUBLISH, &sender, &[class.clone(), orders.clone()]);
    sender.call_ok(send("unheard"));
    owner.expect_no_callbacks();
    invoke(&manager, SUBSCRIBE, &owner, &[class.clone(), orders.clone()]);
    manager.expect_no_callbacks();
    sender.call_ok(send("first"));
    let received: proto::ReceiveDirectedInteraction = owner.expect();
    assert_eq!(received.user_supplied_tag, bytes("first"));
    assert_eq!(instance_of(&received.object_instance), unit);

    // 5.13 with and without the list.
    invoke(&manager, UNSUBSCRIBE, &owner, &[class.clone(), orders.clone()]);
    sender.call_ok(send("unheard"));
    owner.expect_no_callbacks();
    invoke(&manager, SUBSCRIBE, &owner, &[class.clone(), orders.clone()]);
    sender.call_ok(send("second"));
    let _: proto::ReceiveDirectedInteraction = owner.expect();
    invoke(&manager, UNSUBSCRIBE, &owner, std::slice::from_ref(&class));
    sender.call_ok(send("unheard"));
    owner.expect_no_callbacks();

    // 5.7 with and without the list.
    invoke(&manager, UNPUBLISH, &sender, &[class.clone(), orders.clone()]);
    sender.expect_exception(send(""), ExceptionKind::InteractionClassNotPublished);
    invoke(&manager, PUBLISH, &sender, &[class.clone(), orders.clone()]);
    sender.call_ok(send("unheard"));
    invoke(&manager, UNPUBLISH, &sender, std::slice::from_ref(&class));
    sender.expect_exception(send(""), ExceptionKind::InteractionClassNotPublished);
    for service in [UNPUBLISH, UNSUBSCRIBE] {
        invoke(&manager, service, &sender, &[(CLASS, nothing())]);
        refused(&manager, service, ExceptionKind::ObjectClassNotDefined);
        invoke(&manager, service, &sender, std::slice::from_ref(&orders));
        malformed(&manager, service, CLASS);
    }
    manager.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// object and ownership management (clauses 6 and 7)

/// `HLAlogicalTime` and `HLAtimeInterval` of a federation execution with `HLAfloat64Time`.
fn float_time(value: f64) -> Vec<u8> {
    octets(value.to_be_bytes())
}

/// The manager, the owner of one registered `Food.Drink.Soda` and an observer that discovered it.
struct Sodas {
    manager: TestFederate,
    owner: TestFederate,
    observer: TestFederate,
    instance: ObjectInstanceHandle,
    cups: AttributeHandle,
    flavor: AttributeHandle,
}

fn sodas(rti: &TestRti) -> Sodas {
    let [manager, owner, observer] = restaurant(rti);
    let soda = owner.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    observer.subscribe("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let instance = owner.register("Food.Drink.Soda");
    let _: proto::DiscoverObjectInstance = observer.expect();
    let (cups, flavor) = (owner.attribute(soda, "NumberCups"), owner.attribute(soda, "Flavor"));
    Sodas { manager, owner, observer, instance, cups, flavor }
}

#[test]
fn delete_object_instance_deletes_for_the_owner_with_tag_and_optional_timestamp() {
    const SERVICE: &str = "HLAdeleteObjectInstance";
    const INSTANCE: &str = "HLAobjectInstance";
    const TAG: &str = "HLAtag";
    const TIME: &str = "HLAtimeStamp";
    let rti = TestRti::new();
    let Sodas { manager, owner, observer, instance, .. } = sodas(&rti);
    let target = (INSTANCE, handle(instance));
    let tag = (TAG, octets("bye"));

    // The exceptions of 6.16 and the required parameters.
    invoke(&manager, SERVICE, &observer, &[target.clone(), tag.clone()]);
    refused(&manager, SERVICE, ExceptionKind::DeletePrivilegeNotHeld);
    invoke(&manager, SERVICE, &owner, &[(INSTANCE, octets(77_u64.to_be_bytes())), tag.clone()]);
    refused(&manager, SERVICE, ExceptionKind::ObjectInstanceNotKnown);
    invoke(&manager, SERVICE, &owner, &[target.clone(), tag.clone(), (TIME, octets([1, 2, 3]))]);
    refused(&manager, SERVICE, ExceptionKind::InvalidLogicalTime);
    invoke(&manager, SERVICE, &owner, std::slice::from_ref(&target));
    malformed(&manager, SERVICE, TAG);
    invoke(&manager, SERVICE, &owner, std::slice::from_ref(&tag));
    malformed(&manager, SERVICE, INSTANCE);
    observer.expect_no_callbacks();

    // Without timestamp; an empty HLAlogicalTime is an undefined one.
    invoke(&manager, SERVICE, &owner, &[target.clone(), tag.clone(), (TIME, octets([]))]);
    let removed: proto::RemoveObjectInstance = observer.expect();
    assert_eq!(instance_of(&removed.object_instance), instance);
    assert_eq!(removed.user_supplied_tag, bytes("bye"));
    assert_eq!(federate_of(&removed.producing_federate), owner.handle);
    owner.expect_no_callbacks();

    // With timestamp: the alternative of the service with a timestamp, its retraction designator dropped.
    let second = owner.register("Food.Drink.Soda");
    let _: proto::DiscoverObjectInstance = observer.expect();
    invoke(&manager, SERVICE, &owner, &[(INSTANCE, handle(second)), tag.clone(), (TIME, float_time(5.0))]);
    let removed: proto::RemoveObjectInstanceWithTime = observer.expect();
    assert_eq!(instance_of(&removed.object_instance), second);
    assert_eq!(time_of(TimeKind::Float64, removed.time.as_ref()), LogicalTime::Float64(5.0));
    manager.expect_no_callbacks();
    owner.expect_no_callbacks();
}

#[test]
fn local_delete_object_instance_makes_the_designated_federate_forget_the_instance() {
    const SERVICE: &str = "HLAlocalDeleteObjectInstance";
    const INSTANCE: &str = "HLAobjectInstance";
    let rti = TestRti::new();
    let Sodas { manager, owner, observer, instance, .. } = sodas(&rti);

    invoke(&manager, SERVICE, &owner, &[(INSTANCE, handle(instance))]);
    refused(&manager, SERVICE, ExceptionKind::FederateOwnsAttributes);
    invoke(&manager, SERVICE, &observer, &[(INSTANCE, octets(77_u64.to_be_bytes()))]);
    refused(&manager, SERVICE, ExceptionKind::ObjectInstanceNotKnown);
    invoke(&manager, SERVICE, &observer, &[]);
    malformed(&manager, SERVICE, INSTANCE);
    observer.expect_no_callbacks();

    // 6.18: the federate forgets the instance and, still subscribed, discovers it anew.
    invoke(&manager, SERVICE, &observer, &[(INSTANCE, handle(instance))]);
    let discovery: proto::DiscoverObjectInstance = observer.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    manager.expect_no_callbacks();
}

#[test]
fn transportation_types_are_changed_for_the_designated_federate() {
    const ATTRIBUTE: &str = "HLArequestAttributeTransportationTypeChange";
    const INTERACTION: &str = "HLArequestInteractionTransportationTypeChange";
    const TRANSPORTATION: &str = "HLAtransportation";
    let rti = TestRti::new();
    let Sodas { manager, owner, observer, instance, cups, .. } = sodas(&rti);
    let best_effort: TransportationTypeHandle = handle_of(
        owner
            .call_ok(proto::GetTransportationTypeHandleRequest {
                transportation_type_name: "HLAbestEffort".into(),
            })
            .result
            .as_ref(),
    );
    let transportation = (TRANSPORTATION, handle(best_effort));
    let target = ("HLAobjectInstance", handle(instance));
    let list = ("HLAattributeList", handles(&[cups]));

    // 6.25
    invoke(&manager, ATTRIBUTE, &observer, &[target.clone(), list.clone(), transportation.clone()]);
    refused(&manager, ATTRIBUTE, ExceptionKind::AttributeNotOwned);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), (TRANSPORTATION, nothing())]);
    refused(&manager, ATTRIBUTE, ExceptionKind::InvalidTransportationTypeHandle);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone()]);
    malformed(&manager, ATTRIBUTE, TRANSPORTATION);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), transportation.clone()]);
    malformed(&manager, ATTRIBUTE, "HLAattributeList");
    owner.expect_no_callbacks();
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), transportation.clone()]);
    let confirmed: proto::ConfirmAttributeTransportationTypeChange = owner.expect();
    assert_eq!(instance_of(&confirmed.object_instance), instance);
    assert_eq!(set_of(confirmed.attributes.as_ref().unwrap()), BTreeSet::from([cups]));
    assert_eq!(transportation_of(&confirmed.transportation_type), best_effort);
    owner.update(instance, &[(cups, "1")], "");
    let reflected: proto::ReflectAttributeValues = observer.expect();
    assert_eq!(transportation_of(&reflected.transportation_type), best_effort);

    // 6.30
    let served = owner.interaction_class("CustomerTransactions.FoodServed");
    let class = ("HLAinteractionClass", handle(served));
    invoke(&manager, INTERACTION, &owner, &[class.clone(), transportation.clone()]);
    refused(&manager, INTERACTION, ExceptionKind::InteractionClassNotPublished);
    invoke(&manager, INTERACTION, &owner, std::slice::from_ref(&class));
    malformed(&manager, INTERACTION, TRANSPORTATION);
    owner.publish_interaction("CustomerTransactions.FoodServed");
    invoke(&manager, INTERACTION, &owner, &[class.clone(), transportation.clone()]);
    let confirmed: proto::ConfirmInteractionTransportationTypeChange = owner.expect();
    assert_eq!(interaction_of(&confirmed.interaction_class), served);
    assert_eq!(transportation_of(&confirmed.transportation_type), best_effort);
    manager.expect_no_callbacks();
}

#[test]
fn unconditional_attribute_ownership_divestiture_leaves_the_attributes_unowned() {
    const SERVICE: &str = "HLAunconditionalAttributeOwnershipDivestiture";
    let rti = TestRti::new();
    let Sodas { manager, owner, observer, instance, cups, flavor } = sodas(&rti);
    let target = ("HLAobjectInstance", handle(instance));

    invoke(&manager, SERVICE, &observer, &[target.clone(), ("HLAattributeList", handles(&[cups]))]);
    refused(&manager, SERVICE, ExceptionKind::AttributeNotOwned);
    invoke(&manager, SERVICE, &owner, std::slice::from_ref(&target));
    malformed(&manager, SERVICE, "HLAattributeList");
    invoke(&manager, SERVICE, &owner, &[("HLAattributeList", handles(&[cups]))]);
    malformed(&manager, SERVICE, "HLAobjectInstance");

    invoke(&manager, SERVICE, &owner, &[target.clone(), ("HLAattributeList", handles(&[cups]))]);
    manager.expect_no_callbacks();
    owner.update(instance, &[(flavor, "cola")], "");
    owner.expect_exception(
        proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(cups.0, "1")])),
            user_supplied_tag: Bytes::new(),
        },
        ExceptionKind::AttributeNotOwned,
    );
    observer.callbacks();
    observer.call_ok(proto::QueryAttributeOwnershipRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(attributes([cups.0])),
    });
    let unowned: proto::AttributeIsNotOwned = observer.expect();
    assert_eq!(instance_of(&unowned.object_instance), instance);
}

// ---------------------------------------------------------------------------------------------------
// time management (clause 8)

fn granted(federate: &TestFederate) -> LogicalTime {
    let grant: proto::TimeAdvanceGrant = federate.expect();
    time_of(TimeKind::Float64, grant.time.as_ref())
}

#[test]
fn time_regulation_and_lookahead_are_set_for_the_designated_federate() {
    const ENABLE: &str = "HLAenableTimeRegulation";
    const DISABLE: &str = "HLAdisableTimeRegulation";
    const MODIFY: &str = "HLAmodifyLookahead";
    const LOOKAHEAD: &str = "HLAlookahead";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let lookahead = || {
        let interval = member.call_ok(proto::QueryLookaheadRequest {}).result;
        f64::from_be_bytes(interval.unwrap().data.as_ref().try_into().unwrap())
    };

    // Not regulating yet: the exceptions of 8.4 and 8.20, then those of 8.2.
    invoke(&manager, DISABLE, &member, &[]);
    refused(&manager, DISABLE, ExceptionKind::TimeRegulationIsNotEnabled);
    invoke(&manager, MODIFY, &member, &[(LOOKAHEAD, float_time(2.0))]);
    refused(&manager, MODIFY, ExceptionKind::TimeRegulationIsNotEnabled);
    invoke(&manager, ENABLE, &member, &[(LOOKAHEAD, octets([1, 2, 3]))]);
    refused(&manager, ENABLE, ExceptionKind::InvalidLookahead);
    // An empty HLAtimeInterval is an undefined one: the service has no lookahead to work with.
    invoke(&manager, ENABLE, &member, &[(LOOKAHEAD, octets([]))]);
    refused(&manager, ENABLE, ExceptionKind::InvalidLookahead);
    invoke(&manager, ENABLE, &member, &[]);
    malformed(&manager, ENABLE, LOOKAHEAD);
    member.expect_no_callbacks();

    invoke(&manager, ENABLE, &member, &[(LOOKAHEAD, float_time(1.0))]);
    let enabled: proto::TimeRegulationEnabled = member.expect();
    assert_eq!(time_of(TimeKind::Float64, enabled.time.as_ref()), LogicalTime::Float64(0.0));
    assert_eq!(lookahead(), 1.0);
    invoke(&manager, ENABLE, &member, &[(LOOKAHEAD, float_time(1.0))]);
    refused(&manager, ENABLE, ExceptionKind::TimeRegulationAlreadyEnabled);

    invoke(&manager, MODIFY, &member, &[(LOOKAHEAD, float_time(2.5))]);
    manager.expect_no_callbacks();
    assert_eq!(lookahead(), 2.5);
    invoke(&manager, MODIFY, &member, &[]);
    malformed(&manager, MODIFY, LOOKAHEAD);

    invoke(&manager, DISABLE, &member, &[]);
    manager.expect_no_callbacks();
    member.expect_exception(proto::QueryLookaheadRequest {}, ExceptionKind::TimeRegulationIsNotEnabled);
}

#[test]
fn time_constrained_and_asynchronous_delivery_are_switched_for_the_designated_federate() {
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let toggles = [
        ("HLAenableTimeConstrained", ExceptionKind::TimeConstrainedAlreadyEnabled),
        ("HLAdisableTimeConstrained", ExceptionKind::TimeConstrainedIsNotEnabled),
        ("HLAenableAsynchronousDelivery", ExceptionKind::AsynchronousDeliveryAlreadyEnabled),
        ("HLAdisableAsynchronousDelivery", ExceptionKind::AsynchronousDeliveryAlreadyDisabled),
    ];
    for (service, repeated) in toggles {
        // The first invocation acts, the second meets the precondition the first one removed.
        invoke(&manager, service, &member, &[]);
        manager.expect_no_callbacks();
        if service == "HLAenableTimeConstrained" {
            let _: proto::TimeConstrainedEnabled = member.expect();
        }
        member.expect_no_callbacks();
        invoke(&manager, service, &member, &[]);
        refused(&manager, service, repeated);
    }
    // What the member itself is refused shows the state the manager left: both are disabled.
    member.expect_exception(
        proto::DisableTimeConstrainedRequest {},
        ExceptionKind::TimeConstrainedIsNotEnabled,
    );
    member.expect_exception(
        proto::DisableAsynchronousDeliveryRequest {},
        ExceptionKind::AsynchronousDeliveryAlreadyDisabled,
    );
}

#[test]
fn time_advances_are_requested_for_the_designated_federate() {
    const TIME: &str = "HLAtimeStamp";
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let advances = [
        ("HLAtimeAdvanceRequest", 1.0),
        ("HLAtimeAdvanceRequestAvailable", 2.0),
        ("HLAnextMessageRequest", 3.0),
        ("HLAnextMessageRequestAvailable", 4.0),
    ];
    for (service, time) in advances {
        invoke(&manager, service, &member, &[(TIME, float_time(time))]);
        assert_eq!(granted(&member), LogicalTime::Float64(time), "{service}");
        manager.expect_no_callbacks();
    }
    invoke(&manager, "HLAflushQueueRequest", &member, &[(TIME, float_time(5.0))]);
    let grant: proto::FlushQueueGrant = member.expect();
    assert_eq!(time_of(TimeKind::Float64, grant.time.as_ref()), LogicalTime::Float64(5.0));
    let now = member.call_ok(proto::QueryLogicalTimeRequest {}).result;
    assert_eq!(time_of(TimeKind::Float64, now.as_ref()), LogicalTime::Float64(5.0));

    // The exceptions of 8.8 to 8.12 and the required timestamp, for each of the five.
    for service in advances.map(|(service, _)| service).into_iter().chain(["HLAflushQueueRequest"]) {
        invoke(&manager, service, &member, &[(TIME, float_time(0.5))]);
        refused(&manager, service, ExceptionKind::LogicalTimeAlreadyPassed);
        invoke(&manager, service, &member, &[(TIME, octets([9]))]);
        refused(&manager, service, ExceptionKind::InvalidLogicalTime);
        invoke(&manager, service, &member, &[]);
        malformed(&manager, service, TIME);
    }
    member.expect_no_callbacks();
}

#[test]
fn order_types_are_changed_for_the_designated_federate() {
    const ATTRIBUTE: &str = "HLAchangeAttributeOrderType";
    const INTERACTION: &str = "HLAchangeInteractionOrderType";
    const ORDER: &str = "HLAsendOrder";
    // HLAorderType in the MIM: Receive is 1 and TimeStamp is 2.
    let (receive, timestamp) = ((ORDER, int(1)), (ORDER, int(2)));
    let rti = TestRti::new();
    let Sodas { manager, owner, observer, instance, cups, .. } = sodas(&rti);
    owner.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    let _: proto::TimeRegulationEnabled = owner.expect();
    let target = ("HLAobjectInstance", handle(instance));
    let list = ("HLAattributeList", handles(&[cups]));
    let update = |time: f64| {
        owner.call_ok(proto::UpdateAttributeValuesWithTimeRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values([(cups.0, "1")])),
            user_supplied_tag: Bytes::new(),
            time: Some(time_f64(time)),
        });
        let reflected: proto::ReflectAttributeValuesWithTime = observer.expect();
        reflected.sent_order_type
    };
    // The Restaurant FOM gives the attribute timestamp order.
    assert_eq!(update(2.0), proto::OrderType::Timestamp as i32);

    // 8.24
    invoke(&manager, ATTRIBUTE, &observer, &[target.clone(), list.clone(), receive.clone()]);
    refused(&manager, ATTRIBUTE, ExceptionKind::AttributeNotOwned);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), (ORDER, int(7))]);
    malformed(&manager, ATTRIBUTE, ORDER);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone()]);
    malformed(&manager, ATTRIBUTE, ORDER);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), (ORDER, vec![0, 1])]);
    malformed(&manager, ATTRIBUTE, ORDER);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), receive.clone()]);
    manager.expect_no_callbacks();
    assert_eq!(update(3.0), proto::OrderType::Receive as i32);
    invoke(&manager, ATTRIBUTE, &owner, &[target.clone(), list.clone(), timestamp.clone()]);
    assert_eq!(update(4.0), proto::OrderType::Timestamp as i32);

    // 8.26
    let served = owner.interaction_class("CustomerTransactions.FoodServed");
    let class = ("HLAinteractionClass", handle(served));
    invoke(&manager, INTERACTION, &owner, &[class.clone(), receive.clone()]);
    refused(&manager, INTERACTION, ExceptionKind::InteractionClassNotPublished);
    owner.publish_interaction("CustomerTransactions.FoodServed");
    observer.subscribe_interaction("CustomerTransactions.FoodServed");
    invoke(&manager, INTERACTION, &owner, &[class.clone(), (ORDER, int(0))]);
    malformed(&manager, INTERACTION, ORDER);
    invoke(&manager, INTERACTION, &owner, std::slice::from_ref(&receive));
    malformed(&manager, INTERACTION, "HLAinteractionClass");
    let send = |time: f64| {
        owner.call_ok(proto::SendInteractionWithTimeRequest {
            interaction_class: Some(served.to_proto()),
            parameter_values: Some(parameter_values(Vec::<(u32, Vec<u8>)>::new())),
            user_supplied_tag: Bytes::new(),
            time: Some(time_f64(time)),
        });
        let received: proto::ReceiveInteractionWithTime = observer.expect();
        received.sent_order_type
    };
    assert_eq!(send(5.0), proto::OrderType::Timestamp as i32);
    invoke(&manager, INTERACTION, &owner, &[class.clone(), receive.clone()]);
    assert_eq!(send(6.0), proto::OrderType::Receive as i32);
    invoke(&manager, INTERACTION, &owner, &[class.clone(), timestamp.clone()]);
    assert_eq!(send(7.0), proto::OrderType::Timestamp as i32);
    manager.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// the object HLAmanager.HLAfederation (Table 8)

/// `HLAvariableArray` of `HLAunicodeString`: `HLAmoduleDesignatorList`.
fn strings(items: &[&str]) -> Vec<u8> {
    let mut encoded = u32::try_from(items.len()).unwrap().to_be_bytes().to_vec();
    for item in items {
        while encoded.len() % 4 != 0 {
            encoded.push(0);
        }
        encoded.extend(unicode(item));
    }
    encoded
}

/// An observer of attributes of the HLAfederation object.
struct Watch<'a> {
    observer: &'a TestFederate,
    class: ObjectClassHandle,
    instance: Option<proto::ObjectInstanceHandle>,
}

impl<'a> Watch<'a> {
    /// Subscribes and discovers. Nothing is reflected for that: no value changed.
    #[track_caller]
    fn new(observer: &'a TestFederate, attributes: &[&str]) -> Self {
        let class = observer.subscribe(FEDERATION, attributes);
        let discovery: proto::DiscoverObjectInstance = observer.expect();
        assert_eq!(federate_of(&discovery.producing_federate), FederateHandle(0));
        Self { observer, class, instance: discovery.object_instance }
    }

    /// The attribute values of the reflections among `callbacks`, by attribute name, in order.
    #[track_caller]
    fn reflections(&self, callbacks: Vec<Callback>) -> Vec<BTreeMap<String, Vec<u8>>> {
        let named = |update: proto::ReflectAttributeValues| {
            assert_eq!(update.object_instance, self.instance);
            assert_eq!(federate_of(&update.producing_federate), FederateHandle(0));
            assert!(update.user_supplied_tag.is_empty());
            attribute_values_of(update.attribute_values.as_ref().unwrap())
                .into_iter()
                .map(|(attribute, value)| {
                    let name = self.observer.call_ok(proto::GetAttributeNameRequest {
                        object_class: Some(self.class.to_proto()),
                        attribute: Some(attribute.to_proto()),
                    });
                    (name.result, value.to_vec())
                })
                .collect()
        };
        callbacks
            .into_iter()
            .filter_map(|callback| match callback {
                Callback::ReflectAttributeValues(update) => Some(named(update)),
                _ => None,
            })
            .collect()
    }

    /// The one reflection the observer has received, and nothing else.
    #[track_caller]
    fn reflected(&self) -> BTreeMap<String, Vec<u8>> {
        let update: proto::ReflectAttributeValues = self.observer.expect();
        self.reflections(vec![Callback::ReflectAttributeValues(update)]).remove(0)
    }

    /// The current values of `attributes`, as an explicit request returns them (11.2.1).
    #[track_caller]
    fn request(&self, attributes: &[&str]) -> BTreeMap<String, Vec<u8>> {
        self.observer.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: self.instance.clone(),
            attributes: Some(self.observer.attribute_set(self.class, attributes)),
            user_supplied_tag: bytes("not echoed"),
        });
        self.reflected()
    }
}

fn values<const N: usize>(pairs: [(&str, Vec<u8>); N]) -> BTreeMap<String, Vec<u8>> {
    pairs.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}

#[test]
fn the_federation_object_follows_the_joined_federates() {
    const MEMBERS: &str = "HLAfederatesInFederation";
    let rti = TestRti::new();
    // No switches table: nothing is provided automatically, every reflection is an update.
    rti.create_federation("MOM", [file_module("DirectedFOM.xml", DIRECTED_FOM)]);
    let observer = rti.join("MOM", "Observer");
    let watch = Watch::new(&observer, &[MEMBERS, "HLAfederationName"]);
    observer.expect_no_callbacks();
    // HLAfederateReferenceList: a count, then each handle as an array of octets.
    let members = |handles: &[u32]| {
        values([(MEMBERS, list(&handles.iter().map(|handle| handle.to_be_bytes()).collect::<Vec<_>>()))])
    };
    assert_eq!(watch.request(&[MEMBERS]), members(&[1]));
    assert_eq!(members(&[1])[MEMBERS], [0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 1]);

    let second = rti.join("MOM", "Second");
    assert_eq!(watch.reflected(), members(&[1, 2]));
    let third = rti.join("MOM", "Third");
    assert_eq!(watch.reflected(), members(&[1, 2, 3]));
    // A service that changes nothing about the federation execution reflects nothing.
    third.publish_interaction("Chat");
    observer.expect_no_callbacks();

    second.resign(ResignAction::NoAction);
    assert_eq!(watch.reflected(), members(&[1, 3]));
    third.lose("cable");
    assert_eq!(watch.reflected(), members(&[1]));
    // Handles are not reused: the list tells a new federate from the ones that left.
    let fourth = rti.join("MOM", "Fourth");
    assert_eq!(watch.reflected(), members(&[1, 4]));

    // Resigned through the manager's interaction, the federate leaves the list like any other.
    invoke(&observer, "HLAresignFederationExecution", &fourth, &[("HLAresignAction", int(5))]);
    assert_eq!(watch.reflected(), members(&[1]));
}

#[test]
fn the_federation_object_follows_the_fom_modules_and_the_current_fdd() {
    const MODULES: &str = "HLAFOMmoduleDesignatorList";
    const FDD: &str = "HLAcurrentFDD";
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Directed.xml", DIRECTED_FOM)]);
    let observer = rti.join("MOM", "Observer");
    let watch = Watch::new(&observer, &[MODULES, FDD]);
    let before = watch.request(&[MODULES, FDD]);
    assert_eq!(before[MODULES], strings(&["Directed.xml"]));
    let fdd = decode_unicode(&before[FDD]);
    assert!(fdd.contains("<name>Tank</name>") && fdd.contains("HLAreportMOMexception"), "FOM and MIM");
    assert!(!fdd.contains("<name>Track</name>"));
    // The document is a FOM module the RTI itself accepts.
    rti.create_federation("Copy", [file_module("Current.xml", &fdd)]);

    // A join without modules, and one with a module that adds nothing: neither value changes.
    let join = |name: &str, modules: Vec<proto::FomModule>| {
        rti.connect().call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
            federate_name: name.into(),
            federate_type: "test".into(),
            federation_name: "MOM".into(),
            additional_fom_modules: Some(module_set(modules)),
        });
    };
    join("Plain", Vec::new());
    join("Same", vec![file_module("DirectedAgain.xml", DIRECTED_FOM)]);
    observer.expect_no_callbacks();

    // A module that adds to the FDD: both attributes, in one reflection.
    join("Timed", vec![file_module("Time.xml", TIME_FOM)]);
    let after = watch.reflected();
    assert_eq!(after.len(), 2);
    assert_eq!(after[MODULES], strings(&["Directed.xml", "Time.xml"]));
    // Each HLAunicodeString of the list starts on a multiple of four octets.
    let mut expected = vec![0, 0, 0, 2];
    expected.extend(unicode("Directed.xml"));
    assert_eq!(expected.len() % 4, 0);
    expected.extend(unicode("Time.xml"));
    assert_eq!(after[MODULES], expected);
    let fdd = decode_unicode(&after[FDD]);
    assert!(fdd.contains("<name>Tank</name>") && fdd.contains("<name>Track</name>"));
    assert_eq!(watch.request(&[MODULES, FDD]), after);
}

#[test]
fn the_federation_object_follows_the_federation_saves() {
    const NAMES: [&str; 4] = ["HLAlastSaveName", "HLAlastSaveTime", "HLAnextSaveName", "HLAnextSaveTime"];
    let [last_name, last_time, next_name, next_time] = NAMES;
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Time.xml", TIME_FOM)]);
    let (observer, member) = (rti.join("MOM", "Observer"), rti.join("MOM", "Member"));
    let watch = Watch::new(&observer, &NAMES);
    // No save yet: empty names, empty (undefined) times.
    let none = values([
        (last_name, unicode("")),
        (last_time, octets([])),
        (next_name, unicode("")),
        (next_time, octets([])),
    ]);
    assert_eq!(watch.request(&NAMES), none);
    assert_eq!(none[last_name], [0, 0, 0, 0]);
    assert_eq!(none[last_time], [0, 0, 0, 0]);

    // 4.18: the next save has a name and no time. The observer saves too: what it is reflected
    // waits for the end of the save (4.1.1).
    observer.call_ok(proto::RequestFederationSaveRequest { label: "Été".into() });
    for federate in [&observer, &member] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    let callbacks = observer.callbacks();
    assert!(matches!(callbacks[0], Callback::InitiateFederateSave(_)), "{callbacks:?}");
    assert!(callbacks.iter().any(|callback| matches!(callback, Callback::FederationSaved(_))));
    assert_eq!(
        watch.reflections(callbacks),
        [
            values([(next_name, unicode("Été")), (next_time, octets([]))]),
            // Federation Saved †: the save is the last one, and no save is requested any more.
            values([
                (last_name, unicode("Été")),
                (last_time, octets([])),
                (next_name, unicode("")),
                (next_time, octets([])),
            ]),
        ]
    );

    // A save that fails leaves the last save alone.
    observer.call_ok(proto::RequestFederationSaveRequest { label: "Raté".into() });
    observer.call_ok(proto::AbortFederationSaveRequest {});
    assert_eq!(
        watch.reflections(observer.callbacks()),
        [
            values([(next_name, unicode("Raté")), (next_time, octets([]))]),
            values([(next_name, unicode("")), (next_time, octets([]))]),
        ]
    );

    // 4.18 with a timestamp: HLAlogicalTime carries the encoded time of the federation execution.
    member.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    member.call_ok(proto::EnableTimeConstrainedRequest {});
    member.callbacks();
    observer.call_ok(proto::RequestFederationSaveWithTimeRequest {
        label: "Daté".into(),
        time: Some(time_f64(10.0)),
    });
    let timed = values([(next_name, unicode("Daté")), (next_time, float_time(10.0))]);
    assert_eq!(timed[next_time], [0, 0, 0, 8, 0x40, 0x24, 0, 0, 0, 0, 0, 0]);
    assert_eq!(watch.reflected(), timed);
    member.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(10.0)) });
    for federate in [&observer, &member] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    let reflections = watch.reflections(observer.callbacks());
    assert_eq!(
        reflections,
        [values([
            (last_name, unicode("Daté")),
            (last_time, float_time(10.0)),
            (next_name, unicode("")),
            (next_time, octets([])),
        ])]
    );
    assert_eq!(watch.request(&NAMES), reflections[0]);
}

#[test]
fn the_federation_object_provides_the_federation_wide_switches() {
    const SWITCHES: [&str; 5] = [
        "HLAautoProvide",
        "HLAadvisoriesUseKnownClass",
        "HLAdelaySubscriptionEvaluation",
        "HLAnonRegulatedGrant",
        "HLAallowRelaxedDDM",
    ];
    const TABLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <switches>
    <advisoriesUseKnownClass isEnabled="true"/>
    <nonRegulatedGrant isEnabled="true"/>
  </switches>
</objectModel>
"#;
    let (enabled, disabled) = (int(1), int(0));
    assert_eq!((enabled.as_slice(), disabled.as_slice()), (&[0, 0, 0, 1][..], &[0, 0, 0, 0][..]));
    let rti = TestRti::new();
    rti.create_federation("Plain", [file_module("Directed.xml", DIRECTED_FOM)]);
    rti.create_federation("MOM", [file_module("Switches.xml", TABLE)]);
    for (federation, expected) in [("Plain", [0, 0, 0, 0, 0]), ("MOM", [0, 1, 0, 1, 0])] {
        let observer = rti.join(federation, "Observer");
        let watch = Watch::new(&observer, &SWITCHES);
        // HLAswitch: Enabled is 1 and Disabled is 0, as HLAinteger32BE.
        let expected: BTreeMap<String, Vec<u8>> = SWITCHES
            .iter()
            .zip(expected)
            .map(|(name, on)| ((*name).to_owned(), if on == 1 { enabled.clone() } else { disabled.clone() }))
            .collect();
        assert_eq!(watch.request(&SWITCHES), expected, "{federation}");
        // The switches are what the support services report (10.52 to 10.56).
        let on = |value: &Vec<u8>| *value == enabled;
        assert_eq!(
            observer.call_ok(proto::GetAutoProvideSwitchRequest {}).result,
            on(&expected[SWITCHES[0]])
        );
        assert_eq!(
            observer.call_ok(proto::GetNonRegulatedGrantSwitchRequest {}).result,
            on(&expected[SWITCHES[3]])
        );
    }

    // The Restaurant FOM enables Auto-Provide.
    let [observer] = rti.restaurant("Restaurant");
    let watch = Watch::new(&observer, &SWITCHES[..1]);
    assert_eq!(watch.request(&SWITCHES[..1]), values([(SWITCHES[0], enabled)]));
}

// ---------------------------------------------------------------------------------------------------
// the RTI as a subscriber (11.4.1 f) and federation restore

#[test]
fn publishers_of_the_interactions_the_rti_acts_upon_are_advised_of_their_relevance() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    // The Restaurant FOM enables the Interaction Relevance Advisory Switch.
    let [manager, other] = rti.restaurant("MOM");
    let on = |federate: &TestFederate, class: InteractionClassHandle| {
        let advisory: proto::TurnInteractionsOn = federate.expect();
        assert_eq!(interaction_of(&advisory.interaction_class), class);
    };

    // The RTI subscribes actively to the requests, adjustments and service invocations (5.16).
    for acted_upon in [
        "HLAmanager.HLAfederate.HLAservice.HLAtimeAdvanceRequest",
        "HLAmanager.HLAfederate.HLAadjust.HLAsetTiming",
        "HLAmanager.HLAfederate.HLArequest.HLArequestPublications",
        "HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches",
        "HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPoints",
    ] {
        let class = manager.publish_interaction(acted_upon);
        on(&manager, class);
        // Publishing again changes nothing, and the end of a publication is never told (5.17).
        manager.publish_interaction(acted_upon);
        manager
            .call_ok(proto::UnpublishInteractionClassRequest { interaction_class: Some(class.to_proto()) });
        manager.expect_no_callbacks();
    }

    // It does not subscribe to what it sends, nor to the classes above the leaves: there the
    // relevance is decided by the federates, as for any class.
    let report = manager.publish_interaction(MOM_EXCEPTION);
    let family = manager.publish_interaction("HLAmanager.HLAfederate.HLAservice");
    manager.expect_no_callbacks();
    other.subscribe_interaction(MOM_EXCEPTION);
    on(&manager, report);
    other.subscribe_interaction("HLAmanager.HLAfederate");
    on(&manager, family);
    other.resign(ResignAction::NoAction);
    let off: Vec<proto::TurnInteractionsOff> = manager.take();
    assert_eq!(off.len(), 2);

    // The RTI stays subscribed whoever leaves: no Turn Interactions Off for its classes.
    let class = manager.publish_interaction("HLAmanager.HLAfederate.HLAservice.HLAtimeAdvanceRequest");
    on(&manager, class);
    let late = rti.join("MOM", "Late");
    late.subscribe_interaction("HLAmanager.HLAfederate.HLAservice.HLAtimeAdvanceRequest");
    late.resign(ResignAction::NoAction);
    manager.expect_no_callbacks();
}

#[test]
fn a_restored_federation_reflects_its_conditional_attributes_and_keeps_serving() {
    const CONDITIONAL: [&str; 8] = [
        "HLAfederatesInFederation",
        "HLAFOMmoduleDesignatorList",
        "HLAcurrentFDD",
        "HLAlastSaveName",
        "HLAlastSaveTime",
        "HLAnextSaveName",
        "HLAnextSaveTime",
        "HLAautoProvide",
    ];
    let rti = TestRti::new();
    let [manager, member] = federation_with(&rti, file_module("Directed.xml", DIRECTED_FOM));
    let mut subscribed = CONDITIONAL.to_vec();
    subscribed.push("HLAnonRegulatedGrant");
    let watch = Watch::new(&manager, &subscribed);
    let publish = prepare(&manager, "HLApublishInteractionClass", &["HLAinteractionClass"]);
    let chat = member.interaction_class("Chat");
    let publish_chat = || {
        manager.call_ok(publish.request(&member.handle.encode(), &[("HLAinteractionClass", handle(chat))]));
    };
    let send_chat = || proto::SendInteractionRequest {
        interaction_class: Some(chat.to_proto()),
        parameter_values: Some(parameter_values(Vec::<(u32, Vec<u8>)>::new())),
        user_supplied_tag: Bytes::new(),
    };
    let save = |label: &str| {
        manager.call_ok(proto::RequestFederationSaveRequest { label: label.into() });
        for federate in [&manager, &member] {
            federate.call_ok(proto::FederateSaveBegunRequest {});
            federate.call_ok(proto::FederateSaveCompleteRequest {});
        }
        member.callbacks();
        manager.callbacks()
    };
    assert_eq!(watch.reflections(save("One")).len(), 2, "the save is requested, the save is done");

    // After the save: the member publishes through the manager, and a second save.
    publish_chat();
    member.call_ok(send_chat());
    save("Two");
    let before = watch.request(&CONDITIONAL);
    assert_eq!(before["HLAlastSaveName"], unicode("Two"));

    manager.call_ok(proto::RequestFederationRestoreRequest { label: "One".into() });
    for federate in [&manager, &member] {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    member.callbacks();
    // The values the subscribers hold may be those of another state: the eight conditional
    // attributes are reflected behind Federation Restored †, and the static one is not.
    let callbacks = manager.callbacks();
    let restored = callbacks.iter().position(|callback| matches!(callback, Callback::FederationRestored(_)));
    let reflected =
        callbacks.iter().position(|callback| matches!(callback, Callback::ReflectAttributeValues(_)));
    assert!(restored.is_some() && restored < reflected, "{callbacks:?}");
    let reflections = watch.reflections(callbacks);
    // The snapshot holds what waited for the saving manager (4.1.1): the reflection of the save that
    // was requested then comes out again. The reflection of the restored state follows and corrects it.
    assert_eq!(reflections.len(), 2);
    assert_eq!(
        reflections[0],
        values([("HLAnextSaveName", unicode("One")), ("HLAnextSaveTime", octets([]))])
    );
    let names: Vec<&str> = reflections[1].keys().map(String::as_str).collect();
    let mut expected = CONDITIONAL.to_vec();
    expected.sort_unstable();
    assert_eq!(names, expected);
    // The record of the last successful save is not rolled back by a restore; nothing else changed.
    assert_eq!(reflections[1], before);
    manager.expect_no_callbacks();
    assert_eq!(watch.request(&CONDITIONAL), before);

    // The restored member does not publish; the manager's own publication and subscriptions are
    // those of the saved state, and the service is invoked for the member again.
    member.expect_exception(send_chat(), ExceptionKind::InteractionClassNotPublished);
    publish_chat();
    manager.expect_no_callbacks();
    member.call_ok(send_chat());
}

#[test]
fn a_universal_directed_subscription_needs_the_parameter_the_mim_document_lacks() {
    // Table 20 has HLAuniversal for this class; the MIM document does not. A federation execution
    // whose FDD adds it (11.3.1) gets the universal subscription of 5.12.
    const UNIVERSAL: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <modelIdentification><name>Universal</name></modelIdentification>
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>HLAmanager</name><interactionClass><name>HLAfederate</name>
      <interactionClass><name>HLAservice</name>
        <interactionClass><name>HLAsubscribeObjectClassDirectedInteractions</name>
          <parameter><name>HLAuniversal</name><dataType>HLAboolean</dataType></parameter>
        </interactionClass>
      </interactionClass>
    </interactionClass></interactionClass>
  </interactionClass></interactions>
</objectModel>"#;
    const SUBSCRIBE: &str = "HLAsubscribeObjectClassDirectedInteractions";
    let rti = TestRti::new();
    rti.create_federation(
        "MOM",
        [file_module("DirectedFOM.xml", DIRECTED_FOM), file_module("Universal.xml", UNIVERSAL)],
    );
    let [manager, owner, watcher] = ["A", "B", "C"].map(|name| rti.join("MOM", name));
    watch_failures(&manager);
    owner.publish("Unit", &["Position"]);
    let unit_class = watcher.subscribe("Unit", &["Position"]);
    let unit = owner.register("Unit");
    watcher.callbacks();
    let order = owner.interaction_class("Order");
    owner.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(unit_class.to_proto()),
        interaction_classes: Some(convert::encode_handle_set([order])),
    });
    let send = |tag: &str| {
        owner.call_ok(proto::SendDirectedInteractionRequest {
            interaction_class: Some(order.to_proto()),
            object_instance: Some(unit.to_proto()),
            parameter_values: Some(parameter_values(Vec::<(u32, Vec<u8>)>::new())),
            user_supplied_tag: bytes(tag),
        });
    };
    let parameters = [("HLAobjectClass", handle(unit_class)), ("HLAinteractionClassList", handles(&[order]))];

    // By ownership, with the parameter left out or false: the watcher owns nothing of the unit.
    invoke(&manager, SUBSCRIBE, &watcher, &parameters);
    send("by ownership");
    watcher.expect_no_callbacks();
    let mut with = parameters.to_vec();
    with.push(("HLAuniversal", int(1)));
    invoke(&manager, SUBSCRIBE, &watcher, &with);
    send("universal");
    let received: proto::ReceiveDirectedInteraction = watcher.expect();
    assert_eq!(received.user_supplied_tag, bytes("universal"));
    manager.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// with the other MOM components (regions of the reports, switches, service reports)

#[test]
fn the_exception_report_of_a_service_interaction_is_sent_at_the_point_of_its_sender() {
    let rti = TestRti::new();
    let [watcher, first, second, member] = rti.restaurant("MOM");
    // The watcher listens to the MOM exception reports about `first` only (11.4.1 j).
    let report = watcher.interaction_class(MOM_EXCEPTION);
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
    member.call_ok(proto::EnableTimeConstrainedRequest {});
    member.callbacks();

    // A refused service and an unusable parameter, from each sender: two reports about `first`.
    for sender in [&second, &first] {
        invoke(sender, "HLAenableTimeConstrained", &member, &[]);
        invoke_for(sender, "HLAenableTimeConstrained", &[7], &[]);
    }
    let received: Vec<proto::ReceiveInteraction> = watcher.take();
    assert_eq!(received.len(), 2);
    let dimension: DimensionHandle = handle_of(
        watcher
            .call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAfederate".into() })
            .result
            .as_ref(),
    );
    let extent = BTreeMap::from([(dimension, convert::Range::new(point, point + 1).unwrap())]);
    for (message, parameter_error) in received.into_iter().zip([0, 1]) {
        let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
        assert_eq!(values[&watcher.parameter(report, "HLAfederate")], octets(first.handle.encode()));
        assert_eq!(values[&watcher.parameter(report, "HLAparameterError")], int(parameter_error));
        let conveyed = convert::decode_conveyed_region_set(&message.optional_sent_regions.unwrap());
        assert_eq!(conveyed, Some(BTreeSet::from([extent.clone()])));
    }
}

#[test]
fn set_switches_updates_the_auto_provide_attribute_once_and_leaves_the_static_switches() {
    const SWITCHES: [&str; 5] = [
        "HLAautoProvide",
        "HLAadvisoriesUseKnownClass",
        "HLAdelaySubscriptionEvaluation",
        "HLAnonRegulatedGrant",
        "HLAallowRelaxedDDM",
    ];
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Directed.xml", DIRECTED_FOM)]);
    let (manager, observer) = (rti.join("MOM", "Manager"), rti.join("MOM", "Observer"));
    let watch = Watch::new(&observer, &SWITCHES);
    let set = manager.publish_interaction("HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches");
    let parameter = manager.parameter(set, "HLAautoProvide");
    let switch = |enabled: bool| {
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(set.to_proto()),
            parameter_values: Some(parameter_values([(parameter.0, int(i32::from(enabled)))])),
            user_supplied_tag: Bytes::new(),
        });
    };
    let all = |auto_provide: i32| {
        let mut expected: BTreeMap<String, Vec<u8>> =
            SWITCHES.iter().map(|name| ((*name).to_owned(), int(0))).collect();
        expected.insert(SWITCHES[0].to_owned(), int(auto_provide));
        expected
    };
    assert_eq!(watch.request(&SWITCHES), all(0));

    // The interaction of mom-adjust sets the switch; the attribute is reflected once, alone.
    switch(true);
    assert_eq!(watch.reflected(), values([(SWITCHES[0], int(1))]));
    assert!(observer.call_ok(proto::GetAutoProvideSwitchRequest {}).result);
    assert_eq!(watch.request(&SWITCHES), all(1));
    // The value it already has is no change.
    switch(true);
    observer.expect_no_callbacks();
    switch(false);
    assert_eq!(watch.reflected(), values([(SWITCHES[0], int(0))]));
    assert!(!observer.call_ok(proto::GetAutoProvideSwitchRequest {}).result);

    // The per-federate switches of HLAfederate.HLAadjust.HLAsetSwitches are attributes of the
    // HLAfederate object: setting them says nothing about the federation object.
    let federate_switches = manager.publish_interaction("HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches");
    manager.call_ok(proto::SendInteractionRequest {
        interaction_class: Some(federate_switches.to_proto()),
        parameter_values: Some(parameter_values([
            (manager.parameter(federate_switches, "HLAfederate").0, octets(observer.handle.encode())),
            (manager.parameter(federate_switches, "HLAconveyRegionDesignatorSets").0, int(1)),
        ])),
        user_supplied_tag: Bytes::new(),
    });
    assert!(observer.call_ok(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).result);
    assert!(watch.reflections(observer.callbacks()).is_empty());
    assert_eq!(watch.request(&SWITCHES), all(0));
}

#[test]
fn a_service_invoked_through_mom_is_reported_as_an_invocation_of_the_designated_federate() {
    const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";
    const EXCEPTION: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportException";
    let rti = TestRti::new();
    let [manager, member] = rti.restaurant("MOM");
    // 11.5: a federate whose own invocations are reported cannot subscribe to the reports.
    manager.call_ok(proto::SetServiceReportingSwitchRequest { value: false });
    let report = manager.subscribe_interaction(REPORT);
    let exception = manager.subscribe_interaction(EXCEPTION);
    let constrain = prepare(&manager, "HLAenableTimeConstrained", &[]);
    member.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
    member.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    manager.expect_no_callbacks();

    // 11.3 d: the RTI reacts as if the member had invoked the service, and 11.5 reports every
    // service invoked by or at a federate whose Service Reporting Switch is enabled. Both
    // invocations and the callback are reported about the member, with its serial numbers.
    manager.call_ok(constrain.request(&member.handle.encode(), &[]));
    manager.call_ok(constrain.request(&member.handle.encode(), &[]));
    let _: proto::TimeConstrainedEnabled = member.expect();
    let mut invocations = Vec::new();
    let mut exceptions = Vec::new();
    for message in manager.take::<proto::ReceiveInteraction>() {
        let class = interaction_of(&message.interaction_class);
        let values = parameter_values_of(message.parameter_values.as_ref().unwrap());
        let value = |name: &str| values[&manager.parameter(class, name)].clone();
        assert_eq!(value("HLAfederate"), octets(member.handle.encode()), "about the member");
        let service = decode_unicode(&value("HLAservice"));
        if class == report {
            let success = value("HLAsuccessIndicator") == int(1);
            let serial = i32::from_be_bytes(value("HLAserialNumber").as_ref().try_into().unwrap());
            invocations.push((service, success, serial));
        } else {
            assert_eq!(class, exception);
            exceptions.push((service, decode_unicode(&value("HLAexception"))));
        }
    }
    assert_eq!(
        invocations,
        [
            // As for an invocation by the member itself, `dispatch` commits the callbacks of a
            // service (reported when they leave) before it reports the invocation.
            ("TimeConstrainedEnabled".to_owned(), true, 0),
            ("EnableTimeConstrained".to_owned(), true, 1),
            ("EnableTimeConstrained".to_owned(), false, 2),
        ]
    );
    // The exception the member would have been raised is reported for it (Exception Reporting
    // Switch); the manager, whose interaction it was, has no MOM exception report subscribed here.
    assert_eq!(exceptions.len(), 1);
    assert_eq!(exceptions[0].0, "EnableTimeConstrained");
    assert!(exceptions[0].1.starts_with("TimeConstrainedAlreadyEnabled"), "{exceptions:?}");
}

#[test]
fn only_send_interaction_without_regions_passes_during_a_save() {
    // 6.12 refers to 11.4.2 in its save and restore preconditions; 9.12 has the plain preconditions,
    // and the RTI uses no DDM with the MOM interactions it receives (11.4.1 k).
    let rti = TestRti::new();
    let [manager, member] = restaurant(&rti);
    let begun = prepare(&manager, "HLAfederateSaveBegun", &[]);
    let region = om::new_region(&manager, &[("HLAfederate", 0, 10)]);
    manager.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    let plain = begun.request(&member.handle.encode(), &[]);
    manager.expect_exception(
        proto::SendInteractionWithRegionsRequest {
            interaction_class: plain.interaction_class.clone(),
            parameter_values: plain.parameter_values.clone(),
            regions: Some(convert::encode_handle_set([region])),
            user_supplied_tag: Bytes::new(),
        },
        ExceptionKind::SaveInProgress,
    );
    member.expect_exception(proto::FederateSaveCompleteRequest {}, ExceptionKind::FederateHasNotBegunSave);
    manager.call_ok(plain);
    member.call_ok(proto::FederateSaveCompleteRequest {});
}

#[test]
fn a_queued_mom_report_is_received_at_the_class_subscribed_when_it_is_delivered() {
    const FEDERATION_REPORTS: &str = "HLAmanager.HLAfederation.HLAreport";
    const POINTS: &str = "HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPoints";
    const FEDERATE_REPORTS: &str = "HLAmanager.HLAfederate.HLAreport";
    let rti = TestRti::new();
    let [manager, narrowing, widening] = rti.restaurant("MOM");
    let request =
        manager.publish_interaction("HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPoints");
    // A time-constrained federate that is not advancing queues receive-order messages (8.1.6).
    for observer in [&narrowing, &widening] {
        observer.call_ok(proto::EnableTimeConstrainedRequest {});
        let _: proto::TimeConstrainedEnabled = observer.expect();
    }
    let subscribe = |observer: &TestFederate, classes: [&str; 2]| {
        classes.map(|name| observer.subscribe_interaction(name))
    };
    let families = subscribe(&narrowing, [FEDERATION_REPORTS, FEDERATE_REPORTS]);
    let leaves = subscribe(&widening, [POINTS, MOM_EXCEPTION]);

    // One report of each kind is generated and waits in the queues of both observers.
    manager.send(request, &[], "");
    invoke_for(&manager, "HLAenableTimeConstrained", &[7], &[]);
    narrowing.expect_no_callbacks();
    widening.expect_no_callbacks();
    // Before delivery one observer subscribes to the leaf classes too, the other one only keeps the
    // classes above them: the received class is the candidate at the moment of receipt (6.1.7).
    subscribe(&narrowing, [POINTS, MOM_EXCEPTION]);
    subscribe(&widening, [FEDERATION_REPORTS, FEDERATE_REPORTS]);
    for leaf in leaves {
        widening
            .call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(leaf.to_proto()) });
    }
    let delivered = |observer: &TestFederate| -> Vec<proto::ReceiveInteraction> {
        observer.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(1.0)) });
        observer
            .callbacks()
            .into_iter()
            .filter_map(|callback| match callback {
                Callback::ReceiveInteraction(message) => Some(message),
                _ => None,
            })
            .collect()
    };
    let parameters =
        |message: &proto::ReceiveInteraction| parameter_values_of(message.parameter_values.as_ref().unwrap());

    // Received at the leaves, with all their parameters.
    let received = delivered(&narrowing);
    let classes: Vec<_> = received.iter().map(|message| interaction_of(&message.interaction_class)).collect();
    assert_eq!(classes, leaves);
    let points = narrowing.parameter(leaves[0], "HLAsyncPoints");
    assert_eq!(parameters(&received[0]), BTreeMap::from([(points, Bytes::from(strings(&[])))]));
    assert_eq!(parameters(&received[1]).len(), 4);

    // Promoted to the classes above, without the parameters of the leaves.
    let received = delivered(&widening);
    let classes: Vec<_> = received.iter().map(|message| interaction_of(&message.interaction_class)).collect();
    assert_eq!(classes, families);
    assert!(parameters(&received[0]).is_empty());
    let federate = widening.parameter(families[1], "HLAfederate");
    assert_eq!(
        parameters(&received[1]),
        BTreeMap::from([(federate, Bytes::from(octets(manager.handle.encode())))])
    );
}

/// The Delay Subscription Evaluation switch (8.1.8) holds for the receive-order messages the RTI sends
/// too: 11.4.1 makes no exception for them. A time-constrained federate that is not advancing queues
/// receive-order messages (8.1.6); it subscribes to the report class after the report is generated and
/// before the report is eligible for delivery.
#[test]
fn a_queued_mom_report_follows_the_delay_subscription_evaluation_switch() {
    const POINTS: &str = "HLAmanager.HLAfederation.HLAreport.HLAreportSynchronizationPoints";
    for enabled in [false, true] {
        let fom = std::str::from_utf8(RESTAURANT_FOM).unwrap().replace(
            "<interactionRelevanceAdvisory isEnabled=\"true\"/>",
            &format!(
                "<interactionRelevanceAdvisory isEnabled=\"true\"/>\
                 <delaySubscriptionEvaluation isEnabled=\"{enabled}\"/>"
            ),
        );
        assert!(fom.contains("delaySubscriptionEvaluation"));
        let rti = TestRti::new();
        let [manager, late, early] = federation_with(&rti, file_module("RestaurantFOMmodule.xml", fom));
        let request = manager
            .publish_interaction("HLAmanager.HLAfederation.HLArequest.HLArequestSynchronizationPoints");
        for observer in [&late, &early] {
            observer.call_ok(proto::EnableTimeConstrainedRequest {});
            let _: proto::TimeConstrainedEnabled = observer.expect();
        }
        let points = early.subscribe_interaction(POINTS);

        manager.send(request, &[], "");
        late.expect_no_callbacks();
        early.expect_no_callbacks();
        late.subscribe_interaction(POINTS);
        let delivered = |observer: &TestFederate| -> Vec<String> {
            // Without a time-regulating federate the grant comes at once at the current time only.
            observer.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_f64(0.0)) });
            observer
                .callbacks()
                .into_iter()
                .map(|callback| match callback {
                    Callback::ReceiveInteraction(message) => {
                        assert_eq!(interaction_of(&message.interaction_class), points);
                        "report".to_owned()
                    }
                    Callback::TimeAdvanceGrant(_) => "grant".to_owned(),
                    other => format!("{other:?}"),
                })
                .collect()
        };
        // Subscribed when the report was generated: received whatever the switch.
        assert_eq!(delivered(&early), ["report", "grant"], "delay={enabled}");
        // Subscribed only before delivery: the switch decides (8.1.8).
        let expected: &[&str] = if enabled { &["report", "grant"] } else { &["grant"] };
        assert_eq!(delivered(&late), expected, "delay={enabled}");
    }
}

/// A well-formed federate handle nobody is joined with is answered the same way by the three families
/// of HLAmanager.HLAfederate the RTI acts on: an exception that is not a parameter error (Table 20:
/// HLAparameterError is about the number and the format of the parameters).
#[test]
fn a_federate_that_is_not_joined_is_the_same_exception_in_every_family() {
    let rti = TestRti::new();
    let [manager, _member] = restaurant(&rti);
    for (class, more) in [
        ("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming", Some(("HLAreportPeriod", int(5)))),
        ("HLAmanager.HLAfederate.HLArequest.HLArequestPublications", None),
        ("HLAmanager.HLAfederate.HLAservice.HLAenableTimeConstrained", None),
    ] {
        let handle = manager.publish_interaction(class);
        let mut values =
            vec![(manager.parameter(handle, "HLAfederate").0, octets(FederateHandle(77).encode()))];
        values.extend(more.map(|(name, value)| (manager.parameter(handle, name).0, value)));
        manager.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(handle.to_proto()),
            parameter_values: Some(parameter_values(values)),
            user_supplied_tag: Bytes::new(),
        });
        assert_eq!(
            failure(&manager),
            Failure {
                service: format!("HLAinteractionRoot.{class}"),
                exception: "FederateNotExecutionMember: federate 77 is not joined".into(),
                parameter_error: false,
            }
        );
    }
}
