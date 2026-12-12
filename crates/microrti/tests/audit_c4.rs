//! End-to-end scenarios for the federation management services (clause 4): real federates
//! (`RtiAmbassador`) against a real server, one scenario per family of services that had none.
//!
//! * the life of a federation execution with its listings (4.5 to 4.12),
//! * synchronization points (4.14 to 4.18),
//! * federation save with its status and abort (4.19 to 4.26),
//! * federation restore with its status and abort (4.27 to 4.35),
//! * the services that cannot be invoked from within a callback (12.8).

use crate::common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Connect, Federate, TestRti, wait_until};
use microrti::TransportKind;
use microrti_client::{
    Callback, CallbackFn, CallbackModel, Credentials, ExceptionKind, FederateHandleSet, FomModule,
    NullFederateAmbassador, ResignAction, RestoreFailureReason, RestoreStatus, RtiAmbassador,
    RtiConfiguration, RtiResult, SaveFailureReason, SaveStatus, SynchronizationPointFailureReason,
};

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

/// Waits until the federate has received `count` callbacks that satisfy `predicate` and returns the
/// last one. The record of a federate keeps every callback, so repeated callbacks are counted.
fn nth(federate: &Federate, what: &str, count: usize, predicate: impl Fn(&Callback) -> bool) -> Callback {
    let matching =
        || federate.callbacks().into_iter().filter(|callback| predicate(callback)).collect::<Vec<_>>();
    wait_until(what, || matching().len() >= count);
    let found = matching();
    assert_eq!(found.len(), count, "{what}: {found:?}");
    found.into_iter().next_back().expect("at least one callback")
}

/// A server and the federates `A` (TCP) and `B` (WebSocket), joined to the federation execution `name`.
fn two_federates(name: &str) -> (TestRti, Federate, Federate) {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    a.rti.create_federation_execution(name, &restaurant()).unwrap();
    a.rti.join_federation_execution_with_name("A", "test", name).unwrap();
    b.rti.join_federation_execution_with_name("B", "test", name).unwrap();
    (server, a, b)
}

fn leave(server: TestRti, name: &str, a: Federate, b: Federate) {
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.destroy_federation_execution(name).unwrap();
    b.disconnect();
    a.disconnect();
    server.shutdown();
}

#[test]
fn a_federation_execution_is_created_listed_joined_and_destroyed() {
    let server = TestRti::start();
    let a = Federate::connect(&server.address(TransportKind::Tcp));
    let b = Federate::connect(&server.address(TransportKind::WebSocket));
    let name = "AuditLifecycle";

    // 4.5, 4.7 to 4.10.
    a.rti.create_federation_execution(name, &restaurant()).unwrap();
    let again = a.rti.create_federation_execution(name, &restaurant()).unwrap_err();
    assert_eq!(again.kind, ExceptionKind::FederationExecutionAlreadyExists);
    b.rti.list_federation_executions().unwrap();
    let listed =
        b.wait_for("the federation executions", |c| matches!(c, Callback::ReportFederationExecutions { .. }));
    let Callback::ReportFederationExecutions { report } = listed else { unreachable!() };
    let entry = report.iter().find(|entry| entry.federation_execution_name == name).expect("the new one");
    assert_eq!(entry.logical_time_implementation_name, "HLAfloat64Time");
    b.rti.list_federation_execution_members("no such federation").unwrap();
    b.wait_for("the report of a federation execution that does not exist", |c| {
        matches!(c, Callback::ReportFederationExecutionDoesNotExist { federation_name }
            if federation_name == "no such federation")
    });

    // 4.11.
    let joined_a = a.rti.join_federation_execution_with_name("A", "chef", name).unwrap();
    let joined_b = b.rti.join_federation_execution("guest", name).unwrap();
    assert_ne!(joined_a.federate_handle, joined_b.federate_handle);
    let taken = b.rti.join_federation_execution_with_name("A", "guest", name).unwrap_err();
    assert_eq!(taken.kind, ExceptionKind::FederateAlreadyExecutionMember);
    let missing = Federate::connect(&server.address(TransportKind::Tcp));
    let error = missing.rti.join_federation_execution("guest", "no such federation").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederationExecutionDoesNotExist);
    let error = missing.rti.join_federation_execution_with_name("A", "guest", name).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateNameAlreadyInUse);
    a.rti.list_federation_execution_members(name).unwrap();
    let members =
        a.wait_for("the members", |c| matches!(c, Callback::ReportFederationExecutionMembers { .. }));
    let Callback::ReportFederationExecutionMembers { federation_name, report } = members else {
        unreachable!()
    };
    assert_eq!(federation_name, name);
    assert_eq!(report.len(), 2);
    assert!(report.iter().any(|member| member.federate_name == "A" && member.federate_type == "chef"));
    assert!(report.iter().any(|member| member.federate_type == "guest" && !member.federate_name.is_empty()));

    // 4.3, 4.6, 4.12.
    let error = a.rti.destroy_federation_execution(name).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederatesCurrentlyJoined);
    let error = a.rti.disconnect().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateIsExecutionMember);
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    let error = b.rti.resign_federation_execution(ResignAction::NoAction).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateNotExecutionMember);
    a.rti.resign_federation_execution(ResignAction::CancelThenDeleteThenDivest).unwrap();
    missing.rti.destroy_federation_execution(name).unwrap();
    let error = a.rti.destroy_federation_execution(name).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederationExecutionDoesNotExist);
    missing.disconnect();
    b.disconnect();
    a.disconnect();
    server.shutdown();
}

#[test]
fn every_alternative_of_create_and_join_reaches_the_engine() {
    let fom_path = |file: &str| format!("{}/../../fom/{file}", env!("CARGO_MANIFEST_DIR"));
    let extension = FomModule::file(fom_path("RestaurantExtensionFOMmodule-2025.xml"));
    let mim = FomModule::content("OurMIM.xml", std::fs::read(fom_path("HLAstandardMIM-2025.xml")).unwrap());
    let server = TestRti::start();
    // 4.2 with credentials: an RTI without authorization accepts the predefined "no credentials".
    let a = Connect::to(&server.address(TransportKind::Tcp))
        .credentials(Credentials::no_credentials())
        .connect()
        .expect("connect with credentials");
    let b = Federate::connect(&server.address(TransportKind::WebSocket));

    // 4.5: a set of modules, a user-supplied MIM, a logical time implementation.
    a.rti.create_federation_execution_with_modules("Modules", &[restaurant()]).unwrap();
    a.rti
        .create_federation_execution_with_modules_and_time("ModulesTime", &[restaurant()], "HLAinteger64Time")
        .unwrap();
    a.rti.create_federation_execution_with_mim("Mim", &[restaurant()], &mim).unwrap();
    a.rti
        .create_federation_execution_with_mim_and_time("MimTime", &[restaurant()], &mim, "HLAinteger64Time")
        .unwrap();
    let error = a.rti.create_federation_execution_with_modules("Empty", &[]).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM);
    let error =
        a.rti.create_federation_execution_with_modules_and_time("NoTime", &[restaurant()], "NoSuchTime");
    assert_eq!(error.unwrap_err().kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    let reserved =
        FomModule::content("HLAstandardMIM", std::fs::read(fom_path("HLAstandardMIM-2025.xml")).unwrap());
    let error =
        a.rti.create_federation_execution_with_mim("Reserved", &[restaurant()], &reserved).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::DesignatorIsHLAstandardMIM);
    b.rti.list_federation_executions().unwrap();
    let listed =
        b.wait_for("the federation executions", |c| matches!(c, Callback::ReportFederationExecutions { .. }));
    let Callback::ReportFederationExecutions { report } = listed else { unreachable!() };
    let listed: Vec<(&str, &str)> = report
        .iter()
        .map(|entry| {
            (entry.federation_execution_name.as_str(), entry.logical_time_implementation_name.as_str())
        })
        .collect();
    for expected in [
        ("Modules", "HLAfloat64Time"),
        ("ModulesTime", "HLAinteger64Time"),
        ("Mim", "HLAfloat64Time"),
        ("MimTime", "HLAinteger64Time"),
    ] {
        assert!(listed.contains(&expected), "{expected:?} in {listed:?}");
    }
    assert_eq!(listed.len(), 4);

    // 4.11 with additional modules: the FDD is extended for the federates that are joined already.
    let joined = a.rti.join_federation_execution_with_name("A", "test", "MimTime").unwrap();
    assert_eq!(joined.logical_time_implementation_name, "HLAinteger64Time");
    assert!(a.rti.get_object_class_handle("HLAobjectRoot.HLAmanager.HLAfederate").is_ok());
    let error = a.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Wine").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::NameNotFound);
    b.rti
        .join_federation_execution_with_modules("test", "MimTime", std::slice::from_ref(&extension))
        .unwrap();
    a.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Wine").unwrap();
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    b.rti
        .join_federation_execution_with_name_and_modules(
            "B",
            "test",
            "MimTime",
            std::slice::from_ref(&extension),
        )
        .unwrap();
    let error = b
        .rti
        .join_federation_execution_with_name_and_modules("B", "test", "Mim", std::slice::from_ref(&extension))
        .unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateAlreadyExecutionMember);

    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    for name in ["Modules", "ModulesTime", "Mim", "MimTime"] {
        b.rti.destroy_federation_execution(name).unwrap();
    }
    b.disconnect();
    a.disconnect();
    server.shutdown();
}

#[test]
fn a_federation_synchronizes_at_a_point() {
    let name = "AuditSync";
    let (server, a, b) = two_federates(name);
    let handle_of = |federate: &Federate, name: &str| federate.rti.get_federate_handle(name).unwrap();
    let handle_b = handle_of(&a, "B");

    // 4.14 to 4.16: the confirmation for the registering federate, the announcement for everybody.
    a.rti.register_federation_synchronization_point("ready", b"go").unwrap();
    a.wait_for("the confirmation", |c| {
        matches!(c, Callback::SynchronizationPointRegistrationSucceeded { synchronization_point_label }
            if synchronization_point_label == "ready")
    });
    for federate in [&a, &b] {
        federate.wait_for("the announcement", |c| {
            matches!(c, Callback::AnnounceSynchronizationPoint { synchronization_point_label, user_supplied_tag }
                if synchronization_point_label == "ready" && &user_supplied_tag[..] == b"go")
        });
    }
    b.rti.register_federation_synchronization_point("ready", b"").unwrap();
    b.wait_for("the refusal", |c| {
        matches!(c, Callback::SynchronizationPointRegistrationFailed { synchronization_point_label, reason }
            if synchronization_point_label == "ready"
                && *reason == SynchronizationPointFailureReason::SynchronizationPointLabelNotUnique)
    });

    // 4.17, 4.18: the federation synchronizes when the last member has achieved the point; the
    // federates that reported a failure are named.
    let error = a.rti.synchronization_point_achieved("never announced", true).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SynchronizationPointLabelNotAnnounced);
    a.rti.synchronization_point_achieved("ready", true).unwrap();
    assert!(!a.saw(|c| matches!(c, Callback::FederationSynchronized { .. })));
    b.rti.synchronization_point_achieved("ready", false).unwrap();
    for federate in [&a, &b] {
        let done = federate
            .wait_for("the synchronization", |c| matches!(c, Callback::FederationSynchronized { .. }));
        let Callback::FederationSynchronized { synchronization_point_label, failed_to_sync_set } = done
        else {
            unreachable!()
        };
        assert_eq!(synchronization_point_label, "ready");
        assert_eq!(failed_to_sync_set, FederateHandleSet::from([handle_b.clone()]));
    }

    // 4.14 with a set: only its members are announced the point and synchronize.
    let only_b = FederateHandleSet::from([handle_b]);
    a.rti.register_federation_synchronization_point_with_set("private", b"", &only_b).unwrap();
    b.wait_for("the announcement of the private point", |c| {
        matches!(c, Callback::AnnounceSynchronizationPoint { synchronization_point_label, .. }
            if synchronization_point_label == "private")
    });
    b.rti.synchronization_point_achieved("private", true).unwrap();
    b.wait_for("the private synchronization", |c| {
        matches!(c, Callback::FederationSynchronized { synchronization_point_label, .. }
            if synchronization_point_label == "private")
    });
    a.wait_for("the confirmation of the private point", |c| {
        matches!(c, Callback::SynchronizationPointRegistrationSucceeded { synchronization_point_label }
            if synchronization_point_label == "private")
    });
    assert!(!a.saw(|c| {
        matches!(c, Callback::AnnounceSynchronizationPoint { synchronization_point_label, .. }
            | Callback::FederationSynchronized { synchronization_point_label, .. }
            if synchronization_point_label == "private")
    }));
    leave(server, name, a, b);
}

#[test]
fn a_federation_is_saved_and_a_save_is_aborted() {
    let name = "AuditSave";
    let (server, a, b) = two_federates(name);
    let is_status = |c: &Callback| matches!(c, Callback::FederationSaveStatusResponse { .. });
    let statuses = |federate: &Federate, count: usize| -> Vec<SaveStatus> {
        federate.rti.query_federation_save_status().unwrap();
        let Callback::FederationSaveStatusResponse { response } =
            nth(federate, "the save status", count, is_status)
        else {
            unreachable!()
        };
        assert_eq!(response.len(), 2);
        response.into_iter().map(|pair| pair.save_status).collect()
    };
    assert_eq!(statuses(&a, 1), [SaveStatus::NoSaveInProgress, SaveStatus::NoSaveInProgress]);
    let error = a.rti.federate_save_begun().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SaveNotInitiated);
    let error = a.rti.abort_federation_save().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SaveNotInProgress);

    // 4.19, 4.20: every federate is instructed, the requesting one included.
    b.rti.request_federation_save("first").unwrap();
    for federate in [&a, &b] {
        federate.wait_for(
            "the instruction to save",
            |c| matches!(c, Callback::InitiateFederateSave { label } if label == "first"),
        );
    }
    let error = a.rti.request_federation_save("second").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SaveInProgress);
    let error = a.rti.register_federation_synchronization_point("during save", b"").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::SaveInProgress);
    let error = a.rti.federate_save_complete().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::FederateHasNotBegunSave);
    // 4.21, 4.22, 4.25, 4.26.
    a.rti.federate_save_begun().unwrap();
    assert_eq!(statuses(&b, 1), [SaveStatus::FederateSaving, SaveStatus::FederateInstructedToSave]);
    a.rti.federate_save_complete().unwrap();
    b.rti.federate_save_begun().unwrap();
    assert_eq!(statuses(&a, 2), [SaveStatus::FederateWaitingForFederationToSave, SaveStatus::FederateSaving]);
    assert!(!a.saw(|c| matches!(c, Callback::FederationSaved)));
    b.rti.federate_save_complete().unwrap();
    // 4.23.
    for federate in [&a, &b] {
        federate.wait_for("the end of the save", |c| matches!(c, Callback::FederationSaved));
    }

    // A save that a federate fails (4.22, 4.23), and a save that is aborted (4.24).
    a.rti.request_federation_save("failing").unwrap();
    for federate in [&a, &b] {
        federate.wait_for(
            "the instruction to save",
            |c| matches!(c, Callback::InitiateFederateSave { label } if label == "failing"),
        );
        federate.rti.federate_save_begun().unwrap();
    }
    a.rti.federate_save_not_complete().unwrap();
    b.rti.federate_save_complete().unwrap();
    for federate in [&a, &b] {
        federate.wait_for("the failed save", |c| {
            matches!(c, Callback::FederationNotSaved { reason }
                if *reason == SaveFailureReason::FederateReportedFailureDuringSave)
        });
    }
    a.rti.request_federation_save("aborted").unwrap();
    for federate in [&a, &b] {
        federate.wait_for(
            "the instruction to save",
            |c| matches!(c, Callback::InitiateFederateSave { label } if label == "aborted"),
        );
    }
    b.rti.abort_federation_save().unwrap();
    for federate in [&a, &b] {
        federate.wait_for("the aborted save", |c| {
            matches!(c, Callback::FederationNotSaved { reason } if *reason == SaveFailureReason::SaveAborted)
        });
    }
    leave(server, name, a, b);
}

#[test]
fn a_federation_is_restored_and_a_restore_is_aborted() {
    let name = "AuditRestore";
    let (server, a, b) = two_federates(name);
    let handle_a = a.rti.get_federate_handle("A").unwrap();
    let handle_b = a.rti.get_federate_handle("B").unwrap();
    let is_status = |c: &Callback| matches!(c, Callback::FederationRestoreStatusResponse { .. });
    let saved = |c: &Callback| matches!(c, Callback::FederationSaved);
    a.rti.request_federation_save("S").unwrap();
    for federate in [&a, &b] {
        federate.wait_for("the instruction to save", |c| matches!(c, Callback::InitiateFederateSave { .. }));
        federate.rti.federate_save_begun().unwrap();
        federate.rti.federate_save_complete().unwrap();
    }
    for federate in [&a, &b] {
        federate.wait_for("the end of the save", saved);
    }

    // 4.34, 4.35 without a restore: one descriptor per federate, without post-restore designator.
    a.rti.query_federation_restore_status().unwrap();
    let Callback::FederationRestoreStatusResponse { response } = nth(&a, "the restore status", 1, is_status)
    else {
        unreachable!()
    };
    assert_eq!(response.len(), 2);
    for (status, handle) in response.iter().zip([&handle_a, &handle_b]) {
        assert_eq!(&status.pre_restore_handle, handle);
        assert_eq!(status.post_restore_handle, None);
        assert_eq!(status.restore_status, RestoreStatus::NoRestoreInProgress);
    }
    let error = a.rti.federate_restore_complete().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RestoreNotRequested);
    let error = a.rti.abort_federation_restore().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RestoreNotInProgress);

    // 4.27, 4.28: a request that cannot be honoured is refused through the confirmation.
    b.rti.request_federation_restore("no such save").unwrap();
    b.wait_for(
        "the refusal",
        |c| matches!(c, Callback::RequestFederationRestoreFailed { label } if label == "no such save"),
    );
    assert!(!a.saw(|c| matches!(c, Callback::FederationRestoreBegun)));

    // 4.27 to 4.30: confirmation for the requesting federate, then every federate is told that the
    // restore begins and which saved federate it restores.
    b.rti.request_federation_restore("S").unwrap();
    b.wait_for(
        "the confirmation",
        |c| matches!(c, Callback::RequestFederationRestoreSucceeded { label } if label == "S"),
    );
    for (federate, federate_name, handle) in [(&a, "A", &handle_a), (&b, "B", &handle_b)] {
        federate.wait_for("the beginning of the restore", |c| matches!(c, Callback::FederationRestoreBegun));
        federate.wait_for("the instruction to restore", |c| {
            matches!(c, Callback::InitiateFederateRestore { label, federate_name: name, post_restore_federate_handle }
                if label == "S" && name == federate_name && post_restore_federate_handle == handle)
        });
    }
    let error = a.rti.request_federation_restore("S").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RestoreInProgress);
    let error = a.rti.request_federation_save("during restore").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RestoreInProgress);
    // 4.31, 4.34, 4.35.
    a.rti.federate_restore_complete().unwrap();
    b.rti.query_federation_restore_status().unwrap();
    let Callback::FederationRestoreStatusResponse { response } = nth(&b, "the restore status", 1, is_status)
    else {
        unreachable!()
    };
    let seen: Vec<_> =
        response.iter().map(|status| (&status.post_restore_handle, status.restore_status)).collect();
    assert_eq!(
        seen,
        [
            (&Some(handle_a.clone()), RestoreStatus::FederateWaitingForFederationToRestore),
            (&Some(handle_b.clone()), RestoreStatus::FederateRestoring),
        ]
    );
    assert!(!a.saw(|c| matches!(c, Callback::FederationRestored)));
    b.rti.federate_restore_complete().unwrap();
    // 4.32.
    for federate in [&a, &b] {
        federate.wait_for("the end of the restore", |c| matches!(c, Callback::FederationRestored));
    }

    // A restore that a federate fails (4.31, 4.32), and a restore that is aborted (4.33).
    a.rti.request_federation_restore("S").unwrap();
    for federate in [&a, &b] {
        nth(federate, "the second instruction to restore", 2, |c| {
            matches!(c, Callback::InitiateFederateRestore { .. })
        });
    }
    a.rti.federate_restore_not_complete().unwrap();
    b.rti.federate_restore_complete().unwrap();
    for federate in [&a, &b] {
        federate.wait_for("the failed restore", |c| {
            matches!(c, Callback::FederationNotRestored { reason }
                if *reason == RestoreFailureReason::FederateReportedFailureDuringRestore)
        });
    }
    b.rti.request_federation_restore("S").unwrap();
    for federate in [&a, &b] {
        nth(federate, "the third instruction to restore", 3, |c| {
            matches!(c, Callback::InitiateFederateRestore { .. })
        });
    }
    a.rti.abort_federation_restore().unwrap();
    for federate in [&a, &b] {
        federate.wait_for("the aborted restore", |c| {
            matches!(c, Callback::FederationNotRestored { reason } if *reason == RestoreFailureReason::RestoreAborted)
        });
    }
    leave(server, name, a, b);
}

/// 12.8 against a real RTI, in both callback models: inside a callback of the federate, every alternative
/// of Connect and of Join Federation Execution, Disconnect and Resign Federation Execution is refused with
/// `CallNotAllowedFromWithinCallback` (the exception the API mappings add, 12.11.5 and 12.12.5.3, .14,
/// .33, .34) and never reaches the RTI, while a service of the allowed subset invoked in the same callback
/// does. The federate is still connected and joined afterwards. The engine cannot raise the exception
/// itself: the callbacks are delivered by the federate's library (12.13.3.2).
#[test]
fn services_forbidden_inside_a_callback_never_reach_the_rti() {
    type Outcome = (&'static str, Result<(), ExceptionKind>);
    let server = TestRti::start();
    let address = server.address(TransportKind::Tcp);
    for model in [CallbackModel::Immediate, CallbackModel::Evoked] {
        let rti = RtiAmbassador::new();
        let weak = rti.downgrade();
        let outcomes: Arc<Mutex<Vec<Outcome>>> = Arc::default();
        let sink = Arc::clone(&outcomes);
        let configuration = RtiConfiguration::new().with_rti_address(address.clone());
        let inside = configuration.clone();
        let federate = CallbackFn::new(move |callback: Callback| {
            let Callback::ReportFederationExecutions { .. } = callback else {
                return Ok(());
            };
            let rti = weak.upgrade().ok_or("the RTI ambassador is gone")?;
            let credentials = Credentials::no_credentials();
            let modules = [restaurant()];
            let fresh = || NullFederateAmbassador;
            let results: [(&'static str, RtiResult<()>); 11] = [
                ("connect", rti.connect(fresh(), CallbackModel::Evoked).map(drop)),
                (
                    "connect_with_credentials",
                    rti.connect_with_credentials(fresh(), CallbackModel::Evoked, &credentials).map(drop),
                ),
                (
                    "connect_with_configuration",
                    rti.connect_with_configuration(fresh(), CallbackModel::Immediate, &inside).map(drop),
                ),
                (
                    "connect_with_configuration_and_credentials",
                    rti.connect_with_configuration_and_credentials(
                        fresh(),
                        CallbackModel::Immediate,
                        &inside,
                        &credentials,
                    )
                    .map(drop),
                ),
                ("disconnect", rti.disconnect()),
                ("join_federation_execution", rti.join_federation_execution("test", "Forbidden").map(drop)),
                (
                    "join_federation_execution_with_modules",
                    rti.join_federation_execution_with_modules("test", "Forbidden", &modules).map(drop),
                ),
                (
                    "join_federation_execution_with_name",
                    rti.join_federation_execution_with_name("B", "test", "Forbidden").map(drop),
                ),
                (
                    "join_federation_execution_with_name_and_modules",
                    rti.join_federation_execution_with_name_and_modules("B", "test", "Forbidden", &modules)
                        .map(drop),
                ),
                ("resign_federation_execution", rti.resign_federation_execution(ResignAction::NoAction)),
                ("get_object_class_handle", rti.get_object_class_handle("HLAobjectRoot").map(drop)),
            ];
            let mut sink = sink.lock().unwrap();
            sink.extend(results.into_iter().map(|(name, result)| (name, result.map_err(|error| error.kind))));
            Ok(())
        });
        rti.connect_with_configuration(federate, model, &configuration).unwrap();
        rti.create_federation_execution("Forbidden", &restaurant()).unwrap();
        rti.join_federation_execution_with_name("A", "test", "Forbidden").unwrap();
        let before = server.snapshot();
        assert_eq!((before.connected, before.federates), (1, 1), "{model:?}");

        rti.list_federation_executions().unwrap();
        wait_until("the callback that invokes the services", || {
            if model == CallbackModel::Evoked {
                let _ = rti.evoke_callback(Duration::from_millis(10));
            }
            outcomes.lock().unwrap().len() == 11
        });
        let forbidden = [
            "connect",
            "connect_with_credentials",
            "connect_with_configuration",
            "connect_with_configuration_and_credentials",
            "disconnect",
            "join_federation_execution",
            "join_federation_execution_with_modules",
            "join_federation_execution_with_name",
            "join_federation_execution_with_name_and_modules",
            "resign_federation_execution",
        ];
        let expected: Vec<Outcome> = forbidden
            .into_iter()
            .map(|name| (name, Err(ExceptionKind::CallNotAllowedFromWithinCallback)))
            .chain([("get_object_class_handle", Ok(()))])
            .collect();
        assert_eq!(*outcomes.lock().unwrap(), expected, "{model:?}");
        // The RTI executed List Federation Executions and the allowed service, nothing else.
        let after = server.snapshot();
        assert_eq!(after.calls - before.calls, 2, "{model:?}");
        assert_eq!((after.connected, after.federates), (1, 1), "{model:?}");

        rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        rti.destroy_federation_execution("Forbidden").unwrap();
        rti.disconnect().unwrap();
    }
    server.shutdown();
}
