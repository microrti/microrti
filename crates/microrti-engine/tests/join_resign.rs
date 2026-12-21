//! Join Federation Execution (4.11), Resign Federation Execution (4.12) with its six resign actions,
//! and the lost federate (4.1.6).

use crate::common;

use common::*;
use proto::ResignAction;

const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

/// The same attribute as in the vehicle FOM with another order type: cannot be merged.
const CONFLICTING_FOM: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Position</name><dataType>HLAfloat64BE</dataType>
        <transportation>HLAbestEffort</transportation><order>TimeStamp</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

fn join(federation: &str) -> proto::JoinFederationExecutionRequest {
    proto::JoinFederationExecutionRequest { federate_type: "test".into(), federation_name: federation.into() }
}

fn join_named(federation: &str, name: &str) -> proto::JoinFederationExecutionWithNameRequest {
    proto::JoinFederationExecutionWithNameRequest {
        federate_name: name.into(),
        federate_type: "test".into(),
        federation_name: federation.into(),
    }
}

fn join_with_modules(
    federation: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> proto::JoinFederationExecutionWithModulesRequest {
    proto::JoinFederationExecutionWithModulesRequest {
        federate_type: "test".into(),
        federation_name: federation.into(),
        additional_fom_modules: Some(module_set(modules)),
    }
}

fn resign(action: ResignAction) -> proto::ResignFederationExecutionRequest {
    proto::ResignFederationExecutionRequest { resign_action: action as i32 }
}

/// Names of the federates joined to a federation execution, in join order.
#[track_caller]
fn members(conn: &TestConn, federation: &str) -> Vec<String> {
    conn.call_ok(proto::ListFederationExecutionMembersRequest { federation_name: federation.into() });
    let report: proto::ReportFederationExecutionMembers = conn.expect();
    let set = report.report.expect("the list of members");
    set.federation_execution_member_information.into_iter().map(|member| member.federate_name).collect()
}

#[track_caller]
fn federate_name(conn: &TestConn, handle: FederateHandle) -> String {
    conn.call_ok(proto::GetFederateNameRequest { federate: Some(handle.to_proto()) }).result
}

/// Whether a class exists in the FDD of the federation execution the connection is joined to.
fn has_class(conn: &TestConn, name: &str) -> bool {
    conn.call(proto::GetObjectClassHandleRequest { object_class_name: name.into() }).is_ok()
}

/// Federates `A` (owner of one Water instance with a known name), `B` (subscribed to it) and `C`.
fn owner_and_subscriber(rti: &TestRti) -> ([TestFederate; 3], ObjectInstanceHandle) {
    owner_and_subscriber_with(rti, [restaurant_module()])
}

/// As [`owner_and_subscriber`], with the federation execution created from the given FOM modules.
fn owner_and_subscriber_with(
    rti: &TestRti,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> ([TestFederate; 3], ObjectInstanceHandle) {
    rti.create_federation("F", modules);
    let [a, b, c] = ["A", "B", "C"].map(|name| rti.join("F", name));
    b.subscribe("Food.Drink", &["NumberCups"]);
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let instance = a.register("Food.Drink.Water");
    let _: proto::DiscoverObjectInstance = b.expect();
    ([a, b, c], instance)
}

/// Authorizes joining for the federate type "viewer" only, and never the federate name "root".
struct ViewersOnly;

impl Authorizer for ViewersOnly {
    fn name(&self) -> &str {
        "ViewersOnly"
    }

    fn authorize_rti_operation(&self, _: &proto::Credentials) -> auth::AuthorizationResult {
        auth::AuthorizationResult::authorized()
    }

    fn authorize_federation_operation(&self, _: &proto::Credentials, _: &str) -> auth::AuthorizationResult {
        auth::AuthorizationResult::authorized()
    }

    fn authorize_federate_operation(
        &self,
        _: &proto::Credentials,
        federation_name: &str,
        federate_name: Option<&str>,
        federate_type: &str,
    ) -> auth::AuthorizationResult {
        if federate_type == "viewer" && federate_name != Some("root") && federation_name != "secret" {
            auth::AuthorizationResult::authorized()
        } else {
            auth::AuthorizationResult::unauthorized("viewers only")
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// Join Federation Execution

#[test]
fn join_without_name_gets_a_unique_name_and_a_new_handle() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let (a, b) = (rti.connect(), rti.connect());
    let first = a.call_ok(join("F")).result.expect("join result");
    let second = b.call_ok(join("F")).result.expect("join result");
    assert_eq!(first.logical_time_implementation_name, "HLAfloat64Time");
    let (first, second) = (federate_of(&first.federate_handle), federate_of(&second.federate_handle));
    assert_ne!(first, second);
    let (name_a, name_b) = (federate_name(&a, first), federate_name(&a, second));
    assert_ne!(name_a, name_b);
    assert_eq!(members(&a, "F"), [name_a.clone(), name_b]);
    // The federate finds its own handle again by the name the RTI gave it.
    let handle = a.call_ok(proto::GetFederateHandleRequest { federate_name: name_a }).result;
    assert_eq!(federate_of(&handle), first);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
}

#[test]
fn join_with_name() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let a = rti.join("F", "alpha");
    assert_eq!(federate_name(&a, a.handle), "alpha");
    // An empty name counts as no name.
    let b = rti.connect();
    let handle = federate_of(&b.call_ok(join_named("F", "")).result.unwrap().federate_handle);
    assert!(!federate_name(&b, handle).is_empty());
    // Every alternative gives the same kind of result.
    let c = rti.connect();
    let result = c
        .call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
            federate_name: "gamma".into(),
            federate_type: "test".into(),
            federation_name: "F".into(),
            additional_fom_modules: None,
        })
        .result
        .unwrap();
    assert_eq!(federate_name(&c, federate_of(&result.federate_handle)), "gamma");
    assert_eq!(members(&c, "F").len(), 3);
}

#[test]
fn the_host_reads_the_name_of_the_federate_joined_on_a_connection() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let name_on = |conn: &TestConn| rti.with_rti(|rti| rti.federate_name(conn.id()).map(str::to_owned));
    let a = rti.connect();
    assert_eq!(name_on(&a), None, "connected, not joined");
    let handle = federate_of(&a.call_ok(join("F")).result.unwrap().federate_handle);
    // The name the RTI chose, as Get Federate Name (10.3) gives it.
    let chosen = federate_name(&a, handle);
    assert_eq!(name_on(&a), Some(chosen));
    let b = rti.join("F", "beta");
    assert_eq!(name_on(&b), Some("beta".to_owned()));
    a.call_ok(resign(ResignAction::NoAction));
    assert_eq!(name_on(&a), None, "resigned");
    assert_eq!(rti.with_rti(|rti| rti.federate_name(u64::MAX).map(str::to_owned)), None, "unknown");
}

#[test]
fn federate_name_already_in_use() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    rti.create_federation("G", [restaurant_module()]);
    let a = rti.join("F", "alpha");
    let b = rti.connect();
    let e = b.expect_exception(join_named("F", "alpha"), ExceptionKind::FederateNameAlreadyInUse);
    assert!(e.message.contains("alpha"), "{}", e.message);
    assert_eq!(members(&b, "F"), ["alpha"], "the refused federate is not a member");
    // Names are case sensitive and per federation execution.
    b.call_ok(join_named("G", "alpha"));
    rti.join("F", "Alpha");
    // When the federate has resigned its name is free, but its handle is not used again.
    a.resign(ResignAction::NoAction);
    let again = rti.join("F", "alpha");
    assert_ne!(again.handle, a.handle);
    assert_eq!(again.handle, FederateHandle(3));
}

#[test]
fn join_a_federation_execution_that_does_not_exist() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let e = conn.expect_exception(join("nowhere"), ExceptionKind::FederationExecutionDoesNotExist);
    assert!(e.message.contains("nowhere"), "{}", e.message);
    conn.expect_exception(join_named("nowhere", "x"), ExceptionKind::FederationExecutionDoesNotExist);
    // Still not joined: the services for members are refused.
    conn.expect_exception(resign(ResignAction::NoAction), ExceptionKind::FederateNotExecutionMember);
    // Modules that cannot be used are reported first (4.11.5).
    let invalid = file_module("invalid.xml", "<notAnObjectModel/>");
    conn.expect_exception(join_with_modules("nowhere", [invalid]), ExceptionKind::InvalidFOM);
    conn.expect_exception(
        join_with_modules("nowhere", [restaurant_module()]),
        ExceptionKind::FederationExecutionDoesNotExist,
    );
}

#[test]
fn federate_already_execution_member() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    rti.create_federation("G", [restaurant_module()]);
    let a = rti.join("F", "A");
    let e = a.expect_exception(join("F"), ExceptionKind::FederateAlreadyExecutionMember);
    assert!(e.message.contains("'F'"), "{}", e.message);
    // A connection is one federate: it cannot join a second federation execution either.
    a.expect_exception(join_named("G", "other"), ExceptionKind::FederateAlreadyExecutionMember);
    // It has precedence over the modules and over the existence of the federation execution.
    a.expect_exception(join("nowhere"), ExceptionKind::FederateAlreadyExecutionMember);
    let invalid = file_module("invalid.xml", "<notAnObjectModel/>");
    a.expect_exception(join_with_modules("F", [invalid]), ExceptionKind::FederateAlreadyExecutionMember);
    assert_eq!(members(&a, "F"), ["A"]);
    assert_eq!(members(&a, "G"), [] as [&str; 0]);
}

#[test]
fn join_with_additional_modules_extends_the_fdd_for_everybody() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let a = rti.join("F", "A");
    let soda = a.object_class("Food.Drink.Soda");
    let flavor = a.attribute(soda, "Flavor");
    assert!(!has_class(&a, "Food.Drink.Wine") && !has_class(&a, "Vehicle"));

    let b = rti.connect();
    b.call_ok(join_with_modules("F", [restaurant_extension_module(), file_module("V.xml", VEHICLE_FOM)]));
    // The new classes and attributes are there for the federate that was joined before, and the
    // handles it has are unchanged (12.2).
    assert!(has_class(&a, "Food.Drink.Wine") && has_class(&a, "Vehicle.Car"));
    assert_eq!(a.object_class("Food.Drink.Soda"), soda);
    assert_eq!(a.attribute(soda, "Flavor"), flavor);
    assert_ne!(a.attribute(soda, "Organic"), flavor);
    // Supplying a module again, also under another name, is not a conflict.
    let c = rti.connect();
    c.call_ok(join_with_modules(
        "F",
        [file_module("again.xml", RESTAURANT_FOM), restaurant_extension_module()],
    ));
    assert_eq!(members(&c, "F").len(), 3);
}

#[test]
fn join_with_modules_that_cannot_be_used() {
    let rti = TestRti::new();
    rti.create_federation("F", [file_module("V.xml", VEHICLE_FOM)]);
    let a = rti.join("F", "A");
    let b = rti.connect();
    let conflicting = file_module("Conflict.xml", CONFLICTING_FOM);
    let e = b.expect_exception(join_with_modules("F", [conflicting.clone()]), ExceptionKind::InconsistentFOM);
    assert!(e.message.contains("Position"), "{}", e.message);
    b.expect_exception(
        join_with_modules("F", [file_module("invalid.xml", "<notAnObjectModel/>")]),
        ExceptionKind::InvalidFOM,
    );
    b.expect_exception(
        join_with_modules("F", [file_module("broken.xml", "<objectModel")]),
        ExceptionKind::ErrorReadingFOM,
    );
    b.expect_exception(
        join_with_modules("F", [url_module("http://example.org/fom.xml")]),
        ExceptionKind::CouldNotOpenFOM,
    );
    // One bad module refuses the whole call: the good one next to it is not merged.
    b.expect_exception(
        join_with_modules("F", [restaurant_module(), conflicting]),
        ExceptionKind::InconsistentFOM,
    );
    assert!(!has_class(&a, "Food"), "the FDD is unchanged");
    assert_eq!(members(&a, "F"), ["A"], "nobody joined");
    b.expect_exception(resign(ResignAction::NoAction), ExceptionKind::FederateNotExecutionMember);
}

#[test]
fn refused_join_does_not_extend_the_fdd() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let a = rti.join("F", "A");
    let b = rti.connect();
    // The modules are fine, the name is taken: nothing of the call takes effect.
    b.expect_exception(
        proto::JoinFederationExecutionWithNameAndModulesRequest {
            federate_name: "A".into(),
            federate_type: "test".into(),
            federation_name: "F".into(),
            additional_fom_modules: Some(module_set([restaurant_extension_module()])),
        },
        ExceptionKind::FederateNameAlreadyInUse,
    );
    assert!(!has_class(&a, "Food.Drink.Wine"));
    // An inconsistent module is reported before the name that is in use.
    b.expect_exception(
        proto::JoinFederationExecutionWithNameAndModulesRequest {
            federate_name: "A".into(),
            federate_type: "test".into(),
            federation_name: "F".into(),
            additional_fom_modules: Some(module_set([
                file_module("V.xml", VEHICLE_FOM),
                file_module("C.xml", CONFLICTING_FOM),
            ])),
        },
        ExceptionKind::InconsistentFOM,
    );
}

#[test]
fn join_needs_authorization_for_federation_name_and_type() {
    let rti = TestRti::with_authorizer(Box::new(ViewersOnly));
    rti.create_federation("F", [restaurant_module()]);
    rti.create_federation("secret", [restaurant_module()]);
    let conn = rti.connect();
    let request =
        |name: &str, federate_type: &str, federation: &str| proto::JoinFederationExecutionWithNameRequest {
            federate_name: name.into(),
            federate_type: federate_type.into(),
            federation_name: federation.into(),
        };
    conn.expect_exception(request("x", "admin", "F"), ExceptionKind::Unauthorized);
    conn.expect_exception(request("root", "viewer", "F"), ExceptionKind::Unauthorized);
    conn.expect_exception(request("x", "viewer", "secret"), ExceptionKind::Unauthorized);
    conn.expect_exception(join("F"), ExceptionKind::Unauthorized);
    // Unauthorized has precedence over every other exception of the service.
    conn.expect_exception(request("x", "admin", "nowhere"), ExceptionKind::Unauthorized);
    conn.call_ok(request("x", "viewer", "F"));
    conn.expect_exception(request("y", "admin", "F"), ExceptionKind::Unauthorized);
    conn.expect_exception(request("y", "viewer", "F"), ExceptionKind::FederateAlreadyExecutionMember);
}

#[test]
fn join_needs_a_connection() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let conn = rti.open();
    conn.expect_exception(join("F"), ExceptionKind::NotConnected);
    conn.expect_exception(join_named("F", "A"), ExceptionKind::NotConnected);
    conn.expect_exception(join_with_modules("F", []), ExceptionKind::NotConnected);
}

// ---------------------------------------------------------------------------------------------------
// Resign Federation Execution

#[test]
fn resign_ends_the_membership() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.resign(ResignAction::NoAction);
    assert_eq!(members(&a, "F"), ["B"]);
    // Not joined any more: member services are refused, a second resign too.
    a.expect_exception(resign(ResignAction::NoAction), ExceptionKind::FederateNotExecutionMember);
    a.expect_exception(
        proto::GetObjectClassHandleRequest { object_class_name: "Food".into() },
        ExceptionKind::FederateNotExecutionMember,
    );
    // The others see that the handle is not known any more, and the name is gone.
    let e = b.expect_exception(
        proto::GetFederateNameRequest { federate: Some(a.handle.to_proto()) },
        ExceptionKind::FederateHandleNotKnown,
    );
    assert!(e.message.contains("not joined"), "{}", e.message);
    b.expect_exception(
        proto::GetFederateHandleRequest { federate_name: "A".into() },
        ExceptionKind::NameNotFound,
    );
    // The connection stays connected: it can join again or disconnect.
    let again = a.call_ok(join_named("F", "A")).result.unwrap();
    assert_eq!(federate_of(&again.federate_handle), FederateHandle(3));
    a.resign(ResignAction::NoAction);
    a.call_ok(proto::DisconnectRequest {});
    b.expect_no_callbacks();
}

#[test]
fn invalid_resign_action() {
    let rti = TestRti::new();
    let [a, _b] = rti.restaurant("F");
    for value in [6, -1, 99] {
        let request = proto::ResignFederationExecutionRequest { resign_action: value };
        a.expect_exception(request, ExceptionKind::InvalidResignAction);
    }
    assert_eq!(members(&a, "F"), ["A", "B"], "still joined");
}

#[test]
fn resign_with_no_action_requires_that_nothing_is_owned() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    let e = a.expect_exception(resign(ResignAction::NoAction), ExceptionKind::FederateOwnsAttributes);
    assert!(e.message.contains(&instance.to_string()), "{}", e.message);
    a.expect_exception(
        resign(ResignAction::CancelPendingOwnershipAcquisitions),
        ExceptionKind::FederateOwnsAttributes,
    );
    assert_eq!(members(&a, "F"), ["A", "B", "C"], "a refused resignation has no effect");
    b.expect_no_callbacks();
    // Federates that own nothing resign with these actions.
    b.resign(ResignAction::CancelPendingOwnershipAcquisitions);
    c.resign(ResignAction::NoAction);
    assert_eq!(members(&a, "F"), ["A"]);
}

/// 4.12 has the last federate leave with the Delete Objects directive whatever directive it supplies,
/// while 4.12.3 ties the preconditions to the directive supplied, and the text does not say which wins.
/// Here the preconditions of the directive supplied still hold: a last federate that owns attributes
/// cannot resign with No Action.
#[test]
fn the_last_federate_is_held_to_the_preconditions_of_the_directive_it_gives() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    b.resign(ResignAction::NoAction);
    c.resign(ResignAction::NoAction);
    assert_eq!(members(&a, "F"), ["A"], "a is the last federate");
    let e = a.expect_exception(resign(ResignAction::NoAction), ExceptionKind::FederateOwnsAttributes);
    assert!(e.message.contains(&instance.to_string()), "{}", e.message);
    assert_eq!(members(&a, "F"), ["A"], "a refused resignation has no effect");
    // A directive whose preconditions hold is accepted: the last federate is gone, the federation
    // execution can be destroyed (FederatesCurrentlyJoined otherwise).
    a.call_ok(resign(ResignAction::UnconditionallyDivestAttributes));
    a.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "F".into() });
}

#[test]
fn resign_with_delete_objects_removes_them_for_the_others() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    a.resign(ResignAction::DeleteObjects);
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    assert_eq!(federate_of(&removal.producing_federate), a.handle, "the federate that registered it");
    assert!(removal.user_supplied_tag.is_empty());
    c.expect_no_callbacks();
    a.expect_no_callbacks();
    // The instance is gone: b does not know it, and a late subscriber does not discover it.
    b.expect_exception(
        proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    c.subscribe("Food.Drink.Water", &["NumberCups"]);
    c.expect_no_callbacks();
}

#[test]
fn resign_with_divest_leaves_the_objects_unowned() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    a.resign(ResignAction::UnconditionallyDivestAttributes);
    b.expect_no_callbacks();
    // b still knows the instance; nobody holds the privilege to delete it.
    let name = b.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
    assert!(!name.result.is_empty());
    b.expect_exception(
        proto::DeleteObjectInstanceRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::DeletePrivilegeNotHeld,
    );
    // Unowned attributes do not make an instance discoverable (6.1.1).
    c.subscribe("Food.Drink.Water", &["NumberCups"]);
    c.expect_no_callbacks();
}

#[test]
fn resign_with_the_combined_actions_deletes_what_can_be_deleted() {
    for action in [ResignAction::DeleteObjectsThenDivest, ResignAction::CancelThenDeleteThenDivest] {
        let rti = TestRti::new();
        let ([a, b, _c], deletable) = owner_and_subscriber(&rti);
        // A second instance of which a owns an attribute but not the privilege to delete.
        let coffee = a.publish("Food.Drink.Coffee", &["NumberCups"]);
        let privilege = a.attribute_set(coffee, &["HLAprivilegeToDeleteObject"]);
        a.call_ok(proto::UnpublishObjectClassAttributesRequest {
            object_class: Some(coffee.to_proto()),
            attributes: Some(privilege),
        });
        let kept = a.register("Food.Drink.Coffee");
        let _: proto::DiscoverObjectInstance = b.expect();

        a.resign(action);
        let removal: proto::RemoveObjectInstance = b.expect();
        assert_eq!(instance_of(&removal.object_instance), deletable, "{action:?}");
        // The other instance was divested: b keeps it.
        b.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(kept.to_proto()) });
    }
}

#[test]
fn delete_objects_does_not_settle_attributes_without_the_privilege() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let coffee = a.publish("Food.Drink.Coffee", &["NumberCups"]);
    let privilege = a.attribute_set(coffee, &["HLAprivilegeToDeleteObject"]);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(coffee.to_proto()),
        attributes: Some(privilege),
    });
    a.register("Food.Drink.Coffee");
    a.expect_exception(resign(ResignAction::DeleteObjects), ExceptionKind::FederateOwnsAttributes);
    a.resign(ResignAction::DeleteObjectsThenDivest);
    assert_eq!(members(&b, "F"), ["B"]);
}

#[test]
fn resign_releases_the_name_reservations() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let reserve = || proto::ReserveObjectInstanceNameRequest { object_instance_name: "table-1".into() };
    a.call_ok(reserve());
    let _: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    b.call_ok(reserve());
    let _: proto::ObjectInstanceNameReservationFailed = b.expect();
    a.resign(ResignAction::NoAction);
    b.call_ok(reserve());
    let reserved: proto::ObjectInstanceNameReservationSucceeded = b.expect();
    assert_eq!(reserved.object_instance_name, "table-1");
}

#[test]
fn the_last_federate_deletes_its_objects_whatever_the_action() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    b.resign(ResignAction::NoAction);
    c.resign(ResignAction::NoAction);
    // Divest is supplied, but the last federate resigns with "delete objects" (4.12).
    a.resign(ResignAction::UnconditionallyDivestAttributes);
    let late = rti.join("F", "late");
    late.subscribe("Food.Drink", &["NumberCups"]);
    late.expect_no_callbacks();
    late.expect_exception(
        proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) },
        ExceptionKind::ObjectInstanceNotKnown,
    );
    // Object instance handles are not used again either.
    late.publish("Food.Drink.Water", &["NumberCups"]);
    assert_ne!(late.register("Food.Drink.Water"), instance);
}

#[test]
fn an_instance_nobody_knows_or_owns_disappears() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    let name =
        b.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) }).result;
    a.resign(ResignAction::UnconditionallyDivestAttributes);
    // b is the only one that knows the unowned instance. When it resigns the instance is an orphan
    // (6.1.6): c, which stays, can reserve its name.
    b.resign(ResignAction::NoAction);
    assert!(
        !name.starts_with("HLA") || {
            // A name the RTI created cannot be reserved by a federate anyway.
            c.expect_exception(
                proto::ReserveObjectInstanceNameRequest { object_instance_name: name.clone() },
                ExceptionKind::IllegalName,
            );
            true
        }
    );
    c.subscribe("Food.Drink", &["NumberCups"]);
    c.expect_no_callbacks();
    c.resign(ResignAction::NoAction);
    c.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "F".into() });
}

// ---------------------------------------------------------------------------------------------------
// lost federates (4.1.6)

/// A FOM module that only sets the Automatic Resign Directive of the switches table to No Action.
const NO_ACTION_SWITCH: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
    <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">\
    <switches><automaticResignAction resignAction=\"NoAction\"/></switches></objectModel>";

#[test]
fn lost_federate_is_resigned_with_the_directive_of_the_fdd() {
    let rti = TestRti::new();
    let ([a, b, _c], instance) =
        owner_and_subscriber_with(&rti, [restaurant_module(), file_module("NoAction.xml", NO_ACTION_SWITCH)]);
    // The FOM sets the Automatic Resign Directive to No Action.
    let directive = a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result;
    assert_eq!(directive, ResignAction::NoAction as i32);
    a.lose("heartbeat timeout");
    let lost: proto::ConnectionLost = a.expect();
    assert_eq!(lost.fault_description, "heartbeat timeout");
    assert_eq!(members(&b, "F"), ["B", "C"]);
    // Nothing was deleted; what the lost federate owned is unowned now.
    b.expect_no_callbacks();
    b.expect_exception(
        proto::DeleteObjectInstanceRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::DeletePrivilegeNotHeld,
    );
    // The lost federate can connect and join again; it gets a new handle and does not know the instance
    // that outlived it.
    a.call_ok(proto::ConnectRequest {});
    let again = a.call_ok(join_named("F", "A")).result.unwrap();
    assert_eq!(federate_of(&again.federate_handle), FederateHandle(4));
    a.expect_exception(
        proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) },
        ExceptionKind::ObjectInstanceNotKnown,
    );
}

#[test]
fn lost_federate_is_resigned_with_the_default_directive() {
    let rti = TestRti::new();
    let ([a, b, _c], instance) = owner_and_subscriber(&rti);
    // The Restaurant FOM does not specify the Automatic Resign Directive: the default is
    // CancelThenDeleteThenDivest (IEEE 1516.2-2025 4.13.3).
    let directive = a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result;
    assert_eq!(directive, ResignAction::CancelThenDeleteThenDivest as i32);
    a.lose("heartbeat timeout");
    let lost: proto::ConnectionLost = a.expect();
    assert_eq!(lost.fault_description, "heartbeat timeout");
    // The instance of the lost federate was deleted.
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    b.expect_no_callbacks();
    assert_eq!(members(&b, "F"), ["B", "C"]);
}

#[test]
fn lost_federate_with_no_action_leaves_its_instances_unowned() {
    let rti = TestRti::new();
    let ([a, b, _c], instance) = owner_and_subscriber(&rti);
    // No Action set by the federate itself (10.45), not by the FOM.
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: ResignAction::NoAction as i32 });
    a.lose("cable cut");
    let lost: proto::ConnectionLost = a.expect();
    assert_eq!(lost.fault_description, "cable cut");
    assert_eq!(members(&b, "F"), ["B", "C"]);
    // Nothing was deleted; what the lost federate owned is unowned now.
    b.expect_no_callbacks();
    b.expect_exception(
        proto::DeleteObjectInstanceRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes(""),
        },
        ExceptionKind::DeletePrivilegeNotHeld,
    );
}

#[test]
fn lost_federate_is_resigned_with_its_own_directive() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: ResignAction::DeleteObjects as i32 });
    // The directive is per federate: c keeps the default.
    assert_eq!(
        c.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result,
        ResignAction::CancelThenDeleteThenDivest as i32
    );
    a.lose("cable cut");
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    assert_eq!(rti.ready(), [a.id()], "only the Connection Lost notice is left to take");
    c.expect_no_callbacks();
}

#[test]
fn closing_the_connection_of_a_joined_federate_resigns_it() {
    let rti = TestRti::new();
    let ([a, b, c], instance) = owner_and_subscriber(&rti);
    a.call_ok(proto::SetAutomaticResignDirectiveRequest {
        value: ResignAction::CancelThenDeleteThenDivest as i32,
    });
    a.close();
    let removal: proto::RemoveObjectInstance = b.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    assert_eq!(members(&b, "F"), ["B", "C"]);
    // Losing the others empties the federation execution, which can then be destroyed.
    b.lose("gone");
    c.close();
    let outsider = rti.connect();
    assert_eq!(members(&outsider, "F"), [] as [&str; 0]);
    outsider.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "F".into() });
}

#[test]
fn losing_a_federate_does_not_disturb_other_federation_executions() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("One");
    let [b] = rti.restaurant("Two");
    a.lose("gone");
    assert_eq!(members(&b, "One"), [] as [&str; 0]);
    assert_eq!(members(&b, "Two"), ["B".replace('B', "A")]);
    b.expect_no_callbacks();
}
