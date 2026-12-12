//! The administration actions of the engine (module `microrti_engine::admin`) and the passwords of their
//! own that federation executions can have with the `HLAauthorizer`: each with its normal case and every
//! error, on federation executions driven through the public API.

use crate::common;

use common::*;
use microrti_engine::AdminError;
use microrti_engine::admin::{
    ADMIN_RESIGN_REASON, ResignAction, resign_action_from_name, resign_action_name,
};
use microrti_engine::inspect::{AuthorizationView, Named};

const SODA: &str = "Food.Drink.Soda";
const DRINK: &str = "Food.Drink";

/// `F` with the Restaurant FOM, `A` owning a soda that `B` knows as a drink.
fn restaurant() -> (TestRti, TestFederate, TestFederate, ObjectInstanceHandle) {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(SODA, &["NumberCups"]);
    b.subscribe(DRINK, &["NumberCups"]);
    let soda = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    a.callbacks();
    (rti, a, b, soda)
}

fn joined(rti: &TestRti, federation: &str) -> Vec<FederateHandle> {
    rti.with_rti(|rti| rti.inspect_federates(federation))
        .unwrap_or_default()
        .into_iter()
        .map(|federate| federate.identity.handle)
        .collect()
}

/// B asks for the NumberCups of the soda that A owns: B has a pending ownership acquisition.
fn acquire(a: &TestFederate, b: &TestFederate, soda: ObjectInstanceHandle) {
    let drink = b.publish(DRINK, &["NumberCups"]);
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(soda.to_proto()),
        desired_attributes: Some(b.attribute_set(drink, &["NumberCups"])),
        user_supplied_tag: Bytes::new(),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();
}

// ---------------------------------------------------------------------------------------------------
// resign action names

#[test]
fn resign_actions_have_snake_case_names() {
    let names: Vec<&str> = ResignAction::ALL.iter().map(|action| resign_action_name(*action)).collect();
    assert_eq!(
        names,
        [
            "unconditionally_divest_attributes",
            "delete_objects",
            "cancel_pending_ownership_acquisitions",
            "delete_objects_then_divest",
            "cancel_then_delete_then_divest",
            "no_action",
        ]
    );
    for action in ResignAction::ALL {
        assert_eq!(resign_action_from_name(resign_action_name(*action)), Some(*action));
    }
    for unknown in ["", "NoAction", "NO_ACTION", "delete", "no_action "] {
        assert_eq!(resign_action_from_name(unknown), None, "{unknown:?}");
    }
}

// ---------------------------------------------------------------------------------------------------
// Resign Federation Execution on behalf of a federate

#[test]
fn the_administrator_resigns_a_federate_which_stays_connected() {
    let (rti, a, b, soda) = restaurant();
    rti.ready();
    let resigned = rti.with_rti(|rti| rti.admin_resign("F", a.handle, ResignAction::DeleteObjects));
    assert_eq!(resigned, Ok(()));

    // The callbacks leave through take_ready and take_callbacks: A is told, B loses the soda.
    assert_eq!(rti.ready(), [a.id(), b.id()]);
    let notice: proto::FederateResigned = a.expect();
    assert_eq!(notice.reason_for_resign_description, ADMIN_RESIGN_REASON);
    let removed: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removed.object_instance), soda);
    assert_eq!(joined(&rti, "F"), [b.handle]);
    assert!(rti.with_rti(|rti| rti.inspect_object("F", soda)).is_none(), "deleted by the directive");
    // A is connected and not joined any more: it may disconnect, or join again.
    assert!(rti.with_rti(|rti| rti.federate_of(a.id())).is_none());
    let again = a.call_ok(proto::JoinFederationExecutionWithNameRequest {
        federate_name: "A".into(),
        federate_type: "test".into(),
        federation_name: "F".into(),
    });
    assert_eq!(federate_of(&again.result.expect("joined").federate_handle), FederateHandle(3));
}

#[test]
fn resigning_runs_the_service_with_its_exceptions() {
    let (rti, a, b, soda) = restaurant();
    let resign = |federation: &str, federate: FederateHandle, action: ResignAction| {
        rti.with_rti(|rti| rti.admin_resign(federation, federate, action))
    };

    let error = resign("G", a.handle, ResignAction::DeleteObjects).unwrap_err();
    assert_eq!(error, AdminError::FederationNotFound("G".into()));
    assert_eq!(error.code(), "federation_not_found");
    assert!(error.to_string().contains("'G'"), "{error}");

    let error = resign("F", FederateHandle(9), ResignAction::DeleteObjects).unwrap_err();
    assert_eq!(error, AdminError::FederateNotFound { federation: "F".into(), federate: FederateHandle(9) });
    assert_eq!(error.code(), "federate_not_found");

    // The directive does not settle what A owns (4.12): FederateOwnsAttributes, and A stays joined.
    let error = resign("F", a.handle, ResignAction::NoAction).unwrap_err();
    let AdminError::Refused { federate, exception, message, resigned } = &error else {
        panic!("a refusal, got {error:?}");
    };
    assert_eq!((*federate, *exception), (a.handle, ExceptionKind::FederateOwnsAttributes));
    assert!(message.contains("owns instance attributes"), "{message}");
    assert!(resigned.is_empty());
    assert_eq!(error.code(), "conflict");
    a.expect_no_callbacks();
    assert_eq!(joined(&rti, "F"), [a.handle, b.handle]);
    a.update(soda, &[(a.attribute(a.object_class(SODA), "NumberCups"), "3")], "still joined");
    let _: proto::ReflectAttributeValues = b.expect();

    // A pending acquisition that the directive does not cancel: OwnershipAcquisitionPending.
    acquire(&a, &b, soda);
    let error = resign("F", b.handle, ResignAction::DeleteObjects).unwrap_err();
    assert!(
        matches!(error, AdminError::Refused { exception: ExceptionKind::OwnershipAcquisitionPending, .. }),
        "{error:?}"
    );
    // The directive that cancels it resigns B.
    assert_eq!(resign("F", b.handle, ResignAction::CancelThenDeleteThenDivest), Ok(()));
    let of_b = b.callbacks();
    let Some(Callback::FederateResigned(notice)) = of_b.last() else { panic!("{of_b:#?}") };
    assert_eq!(notice.reason_for_resign_description, ADMIN_RESIGN_REASON);
    assert_eq!(joined(&rti, "F"), [a.handle]);
    // Resigned already: the federate is not found any more.
    let error = resign("F", b.handle, ResignAction::NoAction).unwrap_err();
    assert_eq!(error.code(), "federate_not_found");
}

#[test]
fn a_resignation_during_a_save_fails_the_save_like_any_resignation() {
    let (rti, a, b, _soda) = restaurant();
    a.call_ok(proto::RequestFederationSaveRequest { label: "snap".into() });
    let _: proto::InitiateFederateSave = a.expect();
    let _: proto::InitiateFederateSave = b.expect();
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    // Resign Federation Execution is allowed during a save (4.12): the save cannot succeed any more.
    assert_eq!(rti.with_rti(|rti| rti.admin_resign("F", b.handle, ResignAction::NoAction)), Ok(()));
    let not_saved: proto::FederationNotSaved = a.expect();
    assert_eq!(not_saved.reason, proto::SaveFailureReason::FederateResignedDuringSave as i32);
    let _: proto::FederateResigned = b.expect();
}

// ---------------------------------------------------------------------------------------------------
// Destroy Federation Execution

#[test]
fn destroying_a_federation_with_joined_federates_needs_force() {
    let (rti, a, b, _soda) = restaurant();
    let error = rti.with_rti(|rti| rti.admin_destroy("F", None)).unwrap_err();
    let named = |handle: FederateHandle, name: &str| Named { handle, name: name.to_owned() };
    assert_eq!(
        error,
        AdminError::FederatesCurrentlyJoined {
            federation: "F".into(),
            federates: vec![named(a.handle, "A"), named(b.handle, "B")],
        }
    );
    assert_eq!(error.code(), "federates_currently_joined");
    assert!(error.to_string().contains("A (1), B (2)"), "{error}");
    assert_eq!(joined(&rti, "F"), [a.handle, b.handle], "nothing changed");
    a.expect_no_callbacks();
    b.expect_no_callbacks();

    let error = rti.with_rti(|rti| rti.admin_destroy("G", None)).unwrap_err();
    assert_eq!(error, AdminError::FederationNotFound("G".into()));
}

#[test]
fn an_empty_federation_is_destroyed_and_its_name_is_free_again() {
    let (rti, a, b, _soda) = restaurant();
    a.resign(proto::ResignAction::DeleteObjects);
    b.resign(proto::ResignAction::DeleteObjects);
    assert_eq!(rti.with_rti(|rti| rti.admin_destroy("F", None)), Ok(vec![]));
    assert!(rti.with_rti(|rti| rti.inspect_federation("F")).is_none());
    assert!(rti.with_rti(|rti| rti.inspect_federations()).is_empty());
    // The name can be used again.
    rti.create_federation("F", [restaurant_module()]);
    assert_eq!(rti.with_rti(|rti| rti.inspect_federations()).len(), 1);
    // A forced destroy of an empty federation execution resigns nobody.
    assert_eq!(rti.with_rti(|rti| rti.admin_destroy("F", Some(ResignAction::NoAction))), Ok(vec![]));
}

#[test]
fn a_forced_destroy_resigns_every_federate_in_handle_order() {
    let (rti, a, b, soda) = restaurant();
    acquire(&a, &b, soda);
    let destroyed =
        rti.with_rti(|rti| rti.admin_destroy("F", Some(ResignAction::CancelThenDeleteThenDivest)));
    assert_eq!(destroyed, Ok(vec![a.handle, b.handle]));
    let notice: proto::FederateResigned = a.expect();
    assert_eq!(notice.reason_for_resign_description, ADMIN_RESIGN_REASON);
    // B lost the soda when A resigned first, then was resigned itself.
    let of_b = b.callbacks();
    assert!(matches!(of_b.first(), Some(Callback::RemoveObjectInstance(_))), "{of_b:#?}");
    assert!(matches!(of_b.last(), Some(Callback::FederateResigned(_))), "{of_b:#?}");
    assert!(rti.with_rti(|rti| rti.inspect_federations()).is_empty());
    // Both are connected and not joined: Disconnect works.
    a.call_ok(proto::DisconnectRequest {});
    b.call_ok(proto::DisconnectRequest {});
}

#[test]
fn a_forced_destroy_that_an_action_cannot_settle_resigns_nobody() {
    let (rti, a, b, soda) = restaurant();
    // A owns the soda; B, which comes second, owns something too: the check covers every federate
    // before anyone resigns.
    b.publish("Food.Drink.Water", &["NumberCups"]);
    let water = b.register("Food.Drink.Water");
    let error = rti.with_rti(|rti| rti.admin_destroy("F", Some(ResignAction::NoAction))).unwrap_err();
    assert!(
        matches!(
            &error,
            AdminError::Refused { federate, exception: ExceptionKind::FederateOwnsAttributes, resigned, .. }
                if *federate == a.handle && resigned.is_empty()
        ),
        "{error:?}"
    );
    assert_eq!(error.code(), "conflict");
    // Only B owns something: still refused, for B, and A was not resigned.
    a.delete(soda, "gone");
    let error = rti.with_rti(|rti| rti.admin_destroy("F", Some(ResignAction::NoAction))).unwrap_err();
    assert!(
        matches!(&error, AdminError::Refused { federate, resigned, .. } if *federate == b.handle && resigned.is_empty()),
        "{error:?}"
    );
    assert_eq!(joined(&rti, "F"), [a.handle, b.handle]);
    a.callbacks();
    assert!(!b.callbacks().iter().any(|callback| matches!(callback, Callback::FederateResigned(_))));
    assert!(rti.with_rti(|rti| rti.inspect_object("F", water)).is_some());
    // A directive that settles ownership works.
    assert_eq!(
        rti.with_rti(|rti| rti.admin_destroy("F", Some(ResignAction::DeleteObjects))),
        Ok(vec![a.handle, b.handle])
    );
}

// ---------------------------------------------------------------------------------------------------
// passwords of their own for federation executions (HLAauthorizer)

fn secured(global: &str, own: &[(&str, &str)]) -> RtiConfig {
    let mut config = RtiConfig::with_password(global);
    config.authorization.federation_passwords =
        own.iter().map(|(federation, password)| ((*federation).to_owned(), (*password).to_owned())).collect();
    config
}

fn create(name: &str) -> proto::CreateFederationExecutionWithModulesRequest {
    proto::CreateFederationExecutionWithModulesRequest {
        federation_name: name.to_owned(),
        fom_modules: Some(module_set([restaurant_module()])),
    }
}

fn join(federation: &str, name: &str) -> proto::JoinFederationExecutionWithNameRequest {
    proto::JoinFederationExecutionWithNameRequest {
        federate_name: name.to_owned(),
        federate_type: "test".to_owned(),
        federation_name: federation.to_owned(),
    }
}

fn destroy(name: &str) -> proto::DestroyFederationExecutionRequest {
    proto::DestroyFederationExecutionRequest { federation_name: name.to_owned() }
}

#[test]
fn a_federation_with_its_own_password_accepts_that_password_only() {
    let config = secured("global-pw", &[("Secret", "secret-pw")]);
    assert_eq!(config.validate(), Ok(()));
    let rti = TestRti::with_config(config);

    // Connect names no federation execution: the global password and every federation password pass.
    let global = rti.connect_with(password("global-pw"));
    let secret = rti.connect_with(password("secret-pw"));
    rti.open().expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: Some(password("nope")) },
        ExceptionKind::Unauthorized,
    );

    // Create, Join and Destroy of "Secret" need its password; the others need the global one.
    global.expect_exception(create("Secret"), ExceptionKind::Unauthorized);
    secret.call_ok(create("Secret"));
    global.expect_exception(join("Secret", "G"), ExceptionKind::Unauthorized);
    secret.call_ok(join("Secret", "S"));
    secret.expect_exception(create("Open"), ExceptionKind::Unauthorized);
    global.call_ok(create("Open"));
    global.call_ok(join("Open", "G"));
    let other = rti.connect_with(password("secret-pw"));
    other.expect_exception(join("Open", "O"), ExceptionKind::Unauthorized);
    secret.call_ok(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    });
    other.expect_exception(destroy("Open"), ExceptionKind::Unauthorized);
    global.expect_exception(destroy("Secret"), ExceptionKind::Unauthorized);
    other.call_ok(destroy("Secret"));
    assert!(rti.with_rti(|rti| rti.inspect_federation("Secret")).is_none());

    // Which federation executions have a password of their own, without any password.
    let view = rti.with_rti(|rti| rti.inspect_authorization());
    assert_eq!(
        view,
        AuthorizationView {
            enabled: true,
            authorizer: "HLAauthorizer".into(),
            federations_with_own_password: vec!["Secret".into()],
        }
    );
    let text = serde_json::to_string(&view).expect("serializes");
    assert!(!text.contains("secret-pw") && !text.contains("global-pw"), "{text}");
    let debug = rti.with_rti(|rti| format!("{rti:?} {:?}", rti.config()));
    assert!(
        debug.contains("Secret") && !debug.contains("secret-pw") && !debug.contains("global-pw"),
        "{debug}"
    );
    let dump = rti.with_rti(|rti| serde_json::to_string(&rti.inspect_all()).expect("serializes"));
    assert!(!dump.contains("secret-pw") && !dump.contains("global-pw"));
}

#[test]
fn without_a_global_password_only_the_federations_with_their_own_can_be_reached() {
    let config = secured("", &[("Secret", "secret-pw")]);
    assert_eq!(config.validate(), Ok(()));
    let rti = TestRti::with_config(config);
    let secret = rti.connect_with(password("secret-pw"));
    secret.call_ok(create("Secret"));
    let error = secret.expect_exception(create("Open"), ExceptionKind::Unauthorized);
    assert!(error.message.contains("no password"), "{error}");
    rti.open().expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: Some(password("")) },
        ExceptionKind::Unauthorized,
    );
}

#[test]
fn federation_passwords_are_validated_and_read_from_the_settings() {
    assert_eq!(
        secured("global-pw", &[("Secret", "")]).validate(),
        Err(microrti_engine::ConfigError::EmptyFederationPassword("Secret".into()))
    );
    assert_eq!(secured("", &[]).validate(), Err(microrti_engine::ConfigError::EmptyPassword));
    // Only enabled authorization is validated.
    let mut disabled = secured("", &[("Secret", "")]);
    disabled.authorization.enabled = false;
    assert_eq!(disabled.validate(), Ok(()));

    // The settings a host reads from its RID.
    let config: RtiConfig = serde_json::from_value(serde_json::json!({
        "authorization": {
            "enabled": true,
            "password": "global-pw",
            "federation_passwords": { "Restaurant": "r-pw", "Kitchen": "k-pw" }
        }
    }))
    .expect("valid settings");
    assert_eq!(config.authorization.federations_with_own_password(), ["Kitchen", "Restaurant"]);
    assert_eq!(config.authorization.federation_passwords["Restaurant"], "r-pw");
    let default: RtiConfig = serde_json::from_value(serde_json::json!({})).expect("defaults");
    assert!(default.authorization.federation_passwords.is_empty());
}

#[test]
fn the_authorization_view_follows_the_configured_service() {
    let open = TestRti::new();
    assert_eq!(
        open.with_rti(|rti| rti.inspect_authorization()),
        AuthorizationView {
            enabled: false,
            authorizer: "HLAauthorizer".into(),
            federations_with_own_password: vec![]
        }
    );
    // A service that is not built in: its name, and no password table.
    struct Everyone;
    impl Authorizer for Everyone {
        fn name(&self) -> &str {
            "Everyone"
        }
        fn authorize_rti_operation(&self, _: &proto::Credentials) -> auth::AuthorizationResult {
            auth::AuthorizationResult::authorized()
        }
        fn authorize_federation_operation(
            &self,
            _: &proto::Credentials,
            _: &str,
        ) -> auth::AuthorizationResult {
            auth::AuthorizationResult::authorized()
        }
        fn authorize_federate_operation(
            &self,
            _: &proto::Credentials,
            _: &str,
            _: Option<&str>,
            _: &str,
        ) -> auth::AuthorizationResult {
            auth::AuthorizationResult::authorized()
        }
    }
    let custom = TestRti::with_authorizer(Box::new(Everyone));
    assert_eq!(
        custom.with_rti(|rti| rti.inspect_authorization()),
        AuthorizationView {
            enabled: true,
            authorizer: "Everyone".into(),
            federations_with_own_password: vec![]
        }
    );
}
