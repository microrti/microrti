//! Create Federation Execution (4.5), Destroy Federation Execution (4.6), List Federation Executions
//! (4.7, 4.8) and List Federation Execution Members (4.9, 4.10).

mod common;

use common::*;

const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

/// The same attribute as in the vehicle FOM with another transportation type: cannot be merged.
const CONFLICTING_FOM: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Position</name><dataType>HLAfloat64BE</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

fn vehicle_module() -> proto::FomModule {
    file_module("VehicleFOM.xml", VEHICLE_FOM)
}

fn create(name: &str, module: proto::FomModule) -> proto::CreateFederationExecutionRequest {
    proto::CreateFederationExecutionRequest { federation_name: name.into(), fom_module: Some(module) }
}

fn create_set(
    name: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> proto::CreateFederationExecutionWithModulesRequest {
    proto::CreateFederationExecutionWithModulesRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set(modules)),
    }
}

fn create_with_mim(
    name: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
    mim: proto::FomModule,
) -> proto::CreateFederationExecutionWithMimRequest {
    proto::CreateFederationExecutionWithMimRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set(modules)),
        mim_module: Some(mim),
    }
}

/// The federation executions the RTI reports, as pairs of name and logical time implementation.
#[track_caller]
fn executions(conn: &TestConn) -> Vec<(String, String)> {
    conn.call_ok(proto::ListFederationExecutionsRequest {});
    let report: proto::ReportFederationExecutions = conn.expect();
    let set = report.report.expect("the list of federation executions");
    set.federation_execution_information
        .into_iter()
        .map(|info| (info.federation_execution_name, info.logical_time_implementation_name))
        .collect()
}

fn pair(name: &str, time: &str) -> (String, String) {
    (name.to_owned(), time.to_owned())
}

/// Path of a file of the repository, as seen from the RTI host.
fn repository_file(relative: &str) -> String {
    format!("{}/../../{relative}", env!("CARGO_MANIFEST_DIR"))
}

/// Authorizes federation and federate operations for the password "admin" only.
struct AdminOnly;

impl Authorizer for AdminOnly {
    fn name(&self) -> &str {
        "AdminOnly"
    }

    fn authorize_rti_operation(&self, _: &proto::Credentials) -> auth::AuthorizationResult {
        auth::AuthorizationResult::authorized()
    }

    fn authorize_federation_operation(
        &self,
        credentials: &proto::Credentials,
        _: &str,
    ) -> auth::AuthorizationResult {
        if *credentials == password("admin") {
            auth::AuthorizationResult::authorized()
        } else {
            auth::AuthorizationResult::unauthorized("only the administrator manages federation executions")
        }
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

#[test]
fn create_with_one_module_uses_float_time_by_default() {
    let rti = TestRti::new();
    let conn = rti.connect();
    assert_eq!(executions(&conn), []);
    conn.call_ok(create("Vehicles", vehicle_module()));
    conn.expect_no_callbacks();
    assert_eq!(executions(&conn), [pair("Vehicles", "HLAfloat64Time")]);
    // Another connection sees the same directory.
    assert_eq!(executions(&rti.connect()), [pair("Vehicles", "HLAfloat64Time")]);
}

#[test]
fn create_with_logical_time_implementation() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(proto::CreateFederationExecutionWithTimeRequest {
        federation_name: "Integer".into(),
        fom_module: Some(vehicle_module()),
        logical_time_implementation_name: "HLAinteger64Time".into(),
    });
    conn.call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
        federation_name: "Float".into(),
        fom_modules: Some(module_set([vehicle_module()])),
        logical_time_implementation_name: "HLAfloat64Time".into(),
    });
    assert_eq!(executions(&conn), [pair("Float", "HLAfloat64Time"), pair("Integer", "HLAinteger64Time")]);
    // The federate learns the time implementation when it joins.
    let response = conn.call_ok(proto::JoinFederationExecutionRequest {
        federate_type: "t".into(),
        federation_name: "Integer".into(),
    });
    assert_eq!(response.result.unwrap().logical_time_implementation_name, "HLAinteger64Time");
}

/// The C++ API of the standard gives the logical time implementation name the default value `L""`
/// (12.12.5.1), which a federate library sends as it is: an empty name is "not provided" (4.5.1 d).
#[test]
fn an_empty_logical_time_implementation_name_is_the_default() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(proto::CreateFederationExecutionWithTimeRequest {
        federation_name: "One".into(),
        fom_module: Some(vehicle_module()),
        logical_time_implementation_name: String::new(),
    });
    conn.call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
        federation_name: "Two".into(),
        fom_modules: Some(module_set([vehicle_module()])),
        logical_time_implementation_name: String::new(),
    });
    assert_eq!(executions(&conn), [pair("One", "HLAfloat64Time"), pair("Two", "HLAfloat64Time")]);
}

#[test]
fn unknown_logical_time_implementation() {
    let rti = TestRti::new();
    let conn = rti.connect();
    for name in ["HLAfloat32Time", "hlafloat64time", " "] {
        let e = conn.expect_exception(
            proto::CreateFederationExecutionWithTimeRequest {
                federation_name: "F".into(),
                fom_module: Some(vehicle_module()),
                logical_time_implementation_name: name.into(),
            },
            ExceptionKind::CouldNotCreateLogicalTimeFactory,
        );
        assert!(e.message.contains("HLAinteger64Time"), "{}", e.message);
    }
    // The FOM exceptions have precedence over the logical time implementation.
    conn.expect_exception(
        proto::CreateFederationExecutionWithModulesAndTimeRequest {
            federation_name: "F".into(),
            fom_modules: Some(module_set([file_module("bad.xml", "<notAnObjectModel/>")])),
            logical_time_implementation_name: "NoSuchTime".into(),
        },
        ExceptionKind::InvalidFOM,
    );
    assert_eq!(executions(&conn), [], "a refused creation leaves nothing behind");
}

#[test]
fn create_with_a_set_of_modules_merges_them() {
    let rti = TestRti::new();
    // The extension comes first: modules of one call may depend on each other in any order.
    let creator = rti.connect();
    creator.call_ok(create_set("F", [restaurant_extension_module(), restaurant_module(), vehicle_module()]));
    let a = rti.join("F", "A");
    let soda = a.object_class("Food.Drink.Soda");
    assert_ne!(a.object_class("HLAobjectRoot.Food.Drink.Wine"), soda, "a class of the extension");
    a.attribute(soda, "Organic");
    a.attribute(a.object_class("Vehicle.Car"), "Position");
    a.interaction_class("CustomerTransactions.OrderTaken.FromCatchOfTheDay");
}

#[test]
fn modules_as_zip_archive_url_and_path() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(create("zip", zip_module("RestaurantFOMmodule.xml", RESTAURANT_FOM)));
    let path = repository_file("fom/RestaurantFOMmodule-2025.xml");
    conn.call_ok(create("path", url_module(&path)));
    conn.call_ok(create("url", url_module(&format!("file://{path}"))));
    conn.call_ok(create("localhost", url_module(&format!("file://localhost{path}"))));
    // All four have the same FDD, and with it the same handles (12.2).
    let handles: Vec<ObjectClassHandle> = ["zip", "path", "url", "localhost"]
        .into_iter()
        .map(|federation| rti.join(federation, "A").object_class("Food.Drink.Soda"))
        .collect();
    assert!(handles.windows(2).all(|pair| pair[0] == pair[1]), "{handles:?}");
}

#[test]
fn module_that_cannot_be_opened() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let kind = ExceptionKind::CouldNotOpenFOM;
    let missing = repository_file("fom/NoSuchModule.xml");
    for url in ["http://example.org/fom.xml", "https://example.org/fom.xml", missing.as_str(), ""] {
        let e = conn.expect_exception(create("F", url_module(url)), kind);
        assert!(e.message.contains(url), "{}", e.message);
    }
    conn.expect_exception(create("F", url_module("file://fileserver/share/fom.xml")), kind);
    // No module at all: the field is missing, the oneof is empty, the set is empty.
    let no_field = proto::CreateFederationExecutionRequest { federation_name: "F".into(), fom_module: None };
    conn.expect_exception(no_field, kind);
    conn.expect_exception(create("F", proto::FomModule { fom_module: None }), kind);
    conn.expect_exception(create_set("F", []), kind);
    let no_set =
        proto::CreateFederationExecutionWithModulesRequest { federation_name: "F".into(), fom_modules: None };
    conn.expect_exception(no_set, kind);
    assert_eq!(executions(&conn), []);
}

#[test]
fn module_that_cannot_be_read() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let kind = ExceptionKind::ErrorReadingFOM;
    conn.expect_exception(create("F", file_module("truncated.xml", "<objectModel")), kind);
    conn.expect_exception(create("F", file_module("empty.xml", "")), kind);
    let not_a_zip = proto::fom_module::FomModule::CompressedModule(bytes("this is not a Zip archive"));
    conn.expect_exception(create("F", proto::FomModule { fom_module: Some(not_a_zip) }), kind);
    // A Zip archive without any file in it.
    let empty = zip::ZipWriter::new(std::io::Cursor::new(Vec::new())).finish().unwrap().into_inner();
    let empty = proto::fom_module::FomModule::CompressedModule(Bytes::from(empty));
    let e = conn.expect_exception(create("F", proto::FomModule { fom_module: Some(empty) }), kind);
    assert!(e.message.contains("no file"), "{}", e.message);
    // A directory is opened but cannot be read.
    conn.expect_exception(create("F", url_module(&repository_file("fom"))), kind);
    conn.expect_exception(create("F", zip_module("broken.xml", "<objectModel")), kind);
}

/// A URL or path that names a named pipe or a device is refused without being opened: opening a named
/// pipe waits for a writer and reading a device may never end, and the engine would wait with every
/// federate of the RTI behind it.
#[cfg(unix)]
#[test]
fn a_module_that_is_not_a_regular_file_is_refused_without_waiting() {
    use std::sync::mpsc;
    use std::time::Duration;

    let directory = std::env::temp_dir().join(format!("microrti-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let pipe = directory.join("module.xml");
    let _ = std::fs::remove_file(&pipe);
    let made = std::process::Command::new("mkfifo").arg(&pipe).status().expect("run mkfifo");
    assert!(made.success(), "mkfifo failed");
    let pipe_text = pipe.display().to_string();
    let (done, outcome) = mpsc::channel();
    let urls =
        [pipe_text.clone(), format!("file://{pipe_text}"), "/dev/null".to_owned(), "/dev/zero".to_owned()];
    std::thread::spawn(move || {
        let rti = TestRti::new();
        let conn = rti.connect();
        for url in urls {
            let error = conn.call_err(create("F", url_module(&url)));
            let _ = done.send((url, error));
        }
    });
    for _ in 0..4 {
        let Ok((url, error)) = outcome.recv_timeout(Duration::from_secs(10)) else {
            // Free the thread that waits in the pipe before failing.
            let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
            let _ = std::fs::remove_dir_all(&directory);
            panic!("the RTI waits on a module that is not a regular file");
        };
        assert_eq!(error.kind, ExceptionKind::ErrorReadingFOM, "{url}: {}", error.message);
        assert!(error.message.contains("not a regular file"), "{url}: {}", error.message);
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn invalid_module() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let e = conn.expect_exception(
        create("F", file_module("other.xml", "<notAnObjectModel/>")),
        ExceptionKind::InvalidFOM,
    );
    assert!(e.message.contains("other.xml"), "the designator is named: {}", e.message);
    // Over all modules: could not open, then error reading, then invalid.
    let invalid = file_module("invalid.xml", "<notAnObjectModel/>");
    let unreadable = file_module("unreadable.xml", "<objectModel");
    let unreachable = url_module("http://example.org/fom.xml");
    conn.expect_exception(create_set("F", [vehicle_module(), invalid.clone()]), ExceptionKind::InvalidFOM);
    conn.expect_exception(
        create_set("F", [invalid.clone(), unreadable.clone()]),
        ExceptionKind::ErrorReadingFOM,
    );
    conn.expect_exception(
        create_set("F", [invalid, unreadable, unreachable]),
        ExceptionKind::CouldNotOpenFOM,
    );
}

#[test]
fn inconsistent_modules() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let conflicting = file_module("Conflict.xml", CONFLICTING_FOM);
    let e = conn.expect_exception(
        create_set("F", [vehicle_module(), conflicting.clone()]),
        ExceptionKind::InconsistentFOM,
    );
    assert!(e.message.contains("Position"), "{}", e.message);
    // An extension without the module it extends leaves classes without full definition.
    conn.expect_exception(create("F", restaurant_extension_module()), ExceptionKind::InconsistentFOM);
    // Each module alone is fine.
    conn.call_ok(create("one", conflicting));
    conn.call_ok(create("other", vehicle_module()));
    assert_eq!(executions(&conn).len(), 2);
}

#[test]
fn create_with_user_supplied_mim() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(create_with_mim("F", [restaurant_module()], file_module("OurMIM.xml", STANDARD_MIM)));
    conn.call_ok(proto::CreateFederationExecutionWithMimAndTimeRequest {
        federation_name: "G".into(),
        fom_modules: Some(module_set([vehicle_module()])),
        mim_module: Some(zip_module("OurMIM.xml", STANDARD_MIM)),
        logical_time_implementation_name: "HLAinteger64Time".into(),
    });
    assert_eq!(executions(&conn), [pair("F", "HLAfloat64Time"), pair("G", "HLAinteger64Time")]);
    // The MOM classes of the MIM and the classes of the FOM module are there.
    let a = rti.join("F", "A");
    a.object_class("HLAmanager.HLAfederate");
    a.object_class("Food.Drink.Soda");
}

#[test]
fn mim_exceptions() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let fom = || [restaurant_module()];
    conn.expect_exception(
        create_with_mim("F", fom(), file_module("HLAstandardMIM", STANDARD_MIM)),
        ExceptionKind::DesignatorIsHLAstandardMIM,
    );
    // A FOM module is not a MIM: it lacks what the standard MIM defines.
    conn.expect_exception(
        create_with_mim("F", fom(), file_module("NotAMim.xml", RESTAURANT_FOM)),
        ExceptionKind::InvalidMIM,
    );
    conn.expect_exception(
        create_with_mim("F", fom(), file_module("Broken.xml", "<objectModel")),
        ExceptionKind::ErrorReadingMIM,
    );
    conn.expect_exception(
        create_with_mim("F", fom(), url_module("http://example.org/mim.xml")),
        ExceptionKind::CouldNotOpenMIM,
    );
    let no_mim = proto::CreateFederationExecutionWithMimRequest {
        federation_name: "F".into(),
        fom_modules: Some(module_set(fom())),
        mim_module: None,
    };
    conn.expect_exception(no_mim, ExceptionKind::CouldNotOpenMIM);
    assert_eq!(executions(&conn), []);
}

#[test]
fn mim_exceptions_have_precedence() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let bad_fom = || [url_module("http://example.org/fom.xml")];
    // Among the MIM exceptions the reserved designator comes last: an invalid MIM under the reserved
    // designator is an invalid MIM.
    conn.expect_exception(
        create_with_mim("F", bad_fom(), file_module("HLAstandardMIM", RESTAURANT_FOM)),
        ExceptionKind::InvalidMIM,
    );
    conn.expect_exception(
        create_with_mim("F", bad_fom(), file_module("HLAstandardMIM", "<objectModel")),
        ExceptionKind::ErrorReadingMIM,
    );
    // Every MIM exception comes before every FOM exception.
    conn.expect_exception(
        create_with_mim("F", bad_fom(), file_module("HLAstandardMIM", STANDARD_MIM)),
        ExceptionKind::DesignatorIsHLAstandardMIM,
    );
    conn.expect_exception(
        create_with_mim("F", bad_fom(), file_module("OurMIM.xml", STANDARD_MIM)),
        ExceptionKind::CouldNotOpenFOM,
    );
}

#[test]
fn federation_execution_already_exists() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(create("F", vehicle_module()));
    let other = rti.connect();
    let e = other
        .expect_exception(create("F", restaurant_module()), ExceptionKind::FederationExecutionAlreadyExists);
    assert!(e.message.contains("'F'"), "{}", e.message);
    // It has precedence over everything about the modules and the MIM.
    other.expect_exception(
        create("F", url_module("http://example.org/fom.xml")),
        ExceptionKind::FederationExecutionAlreadyExists,
    );
    other.expect_exception(
        create_with_mim("F", [], file_module("HLAstandardMIM", "")),
        ExceptionKind::FederationExecutionAlreadyExists,
    );
    // Names are case sensitive.
    other.call_ok(create("f", vehicle_module()));
    assert_eq!(executions(&other), [pair("F", "HLAfloat64Time"), pair("f", "HLAfloat64Time")]);
}

#[test]
fn create_and_destroy_need_authorization() {
    let rti = TestRti::with_authorizer(Box::new(AdminOnly));
    let admin = rti.connect_with(password("admin"));
    let guest = rti.connect_with(password("guest"));
    let anonymous = rti.connect();
    for conn in [&guest, &anonymous] {
        let e = conn.expect_exception(create("F", vehicle_module()), ExceptionKind::Unauthorized);
        assert!(e.message.contains("administrator"), "{}", e.message);
    }
    admin.call_ok(create("F", vehicle_module()));
    // Unauthorized has precedence over every other exception of both services.
    guest.expect_exception(create("F", vehicle_module()), ExceptionKind::Unauthorized);
    guest
        .expect_exception(create("G", url_module("http://example.org/fom.xml")), ExceptionKind::Unauthorized);
    let destroy = |name: &str| proto::DestroyFederationExecutionRequest { federation_name: name.into() };
    guest.expect_exception(destroy("F"), ExceptionKind::Unauthorized);
    guest.expect_exception(destroy("no such federation"), ExceptionKind::Unauthorized);
    // Listing needs no authorization.
    assert_eq!(executions(&guest), [pair("F", "HLAfloat64Time")]);
    admin.call_ok(destroy("F"));
    assert_eq!(executions(&guest), []);
}

#[test]
fn destroy_federation_execution() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let destroy = |name: &str| proto::DestroyFederationExecutionRequest { federation_name: name.into() };
    conn.expect_exception(destroy("F"), ExceptionKind::FederationExecutionDoesNotExist);
    conn.call_ok(create("F", vehicle_module()));
    conn.call_ok(create("G", vehicle_module()));
    // Any connected federate may destroy it, not only the creator.
    rti.connect().call_ok(destroy("F"));
    assert_eq!(executions(&conn), [pair("G", "HLAfloat64Time")]);
    conn.expect_exception(destroy("F"), ExceptionKind::FederationExecutionDoesNotExist);
    conn.expect_exception(destroy("g"), ExceptionKind::FederationExecutionDoesNotExist);
    // The name can be used again, with another FOM.
    conn.call_ok(create("F", restaurant_module()));
    rti.join("F", "A").object_class("Food");
}

#[test]
fn destroy_is_refused_while_federates_are_joined() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let destroy = || proto::DestroyFederationExecutionRequest { federation_name: "F".into() };
    let outsider = rti.connect();
    let e = outsider.expect_exception(destroy(), ExceptionKind::FederatesCurrentlyJoined);
    assert!(e.message.contains("A, B"), "{}", e.message);
    a.expect_exception(destroy(), ExceptionKind::FederatesCurrentlyJoined);
    a.resign(proto::ResignAction::NoAction);
    outsider.expect_exception(destroy(), ExceptionKind::FederatesCurrentlyJoined);
    b.resign(proto::ResignAction::NoAction);
    outsider.call_ok(destroy());
    assert_eq!(executions(&outsider), []);
    // The former members are connected and can create it again.
    a.call_ok(create("F", vehicle_module()));
}

#[test]
fn destroying_a_federation_execution_drops_its_objects_and_reservations() {
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let first = a.register_named("Food.Drink.Water", "glass");
    a.resign(proto::ResignAction::UnconditionallyDivestAttributes);
    a.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "F".into() });
    // A new federation execution with the same name starts from nothing.
    let [a, b] = rti.restaurant("F");
    assert_eq!(a.handle, FederateHandle(1));
    b.subscribe("Food.Drink.Water", &["NumberCups"]);
    b.expect_no_callbacks();
    a.publish("Food.Drink.Water", &["NumberCups"]);
    assert_eq!(a.register_named("Food.Drink.Water", "glass"), first, "handles start again");
}

#[test]
fn federation_executions_are_independent() {
    let rti = TestRti::new();
    let [a1, b1] = rti.restaurant("One");
    let [a2] = rti.restaurant("Two");
    assert_eq!((a1.handle, b1.handle, a2.handle), (FederateHandle(1), FederateHandle(2), FederateHandle(1)));
    // The same names in both, no interference.
    b1.subscribe("Food.Drink.Water", &["NumberCups"]);
    a2.publish("Food.Drink.Water", &["NumberCups"]);
    a2.register("Food.Drink.Water");
    b1.expect_no_callbacks();
    a1.publish("Food.Drink.Water", &["NumberCups"]);
    let instance = a1.register("Food.Drink.Water");
    let discovery: proto::DiscoverObjectInstance = b1.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    a2.expect_no_callbacks();
}

#[test]
fn list_federation_execution_members() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let viewer = rti.connect();
    let members = |name: &str| {
        viewer.call_ok(proto::ListFederationExecutionMembersRequest { federation_name: name.into() });
        let report: proto::ReportFederationExecutionMembers = viewer.expect();
        assert_eq!(report.federation_name, name);
        let set = report.report.expect("the list of members");
        set.federation_execution_member_information
            .into_iter()
            .map(|member| (member.federate_name, member.federate_type))
            .collect::<Vec<_>>()
    };
    assert_eq!(members("F"), [], "a federation execution without federates");
    let b = rti.join("F", "second-joins-first");
    let other = rti.connect();
    other.call_ok(proto::JoinFederationExecutionWithNameRequest {
        federate_name: "another".into(),
        federate_type: "logger".into(),
        federation_name: "F".into(),
    });
    assert_eq!(
        members("F"),
        [pair("second-joins-first", "test"), pair("another", "logger")],
        "in join order"
    );
    b.resign(proto::ResignAction::NoAction);
    assert_eq!(members("F"), [pair("another", "logger")]);
    // A joined federate can ask too, also about another federation execution.
    other.call_ok(proto::ListFederationExecutionMembersRequest { federation_name: "F".into() });
    let report: proto::ReportFederationExecutionMembers = other.expect();
    assert_eq!(report.report.unwrap().federation_execution_member_information.len(), 1);
}

#[test]
fn list_members_of_a_federation_execution_that_does_not_exist() {
    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(proto::ListFederationExecutionMembersRequest { federation_name: "nowhere".into() });
    let report: proto::ReportFederationExecutionDoesNotExist = conn.expect();
    assert_eq!(report.federation_name, "nowhere");
    assert_eq!(rti.ready(), [], "taking the callback cleared the ready mark");
}

#[test]
fn the_report_goes_to_the_caller_only() {
    let rti = TestRti::new();
    let asking = rti.connect();
    let other = rti.connect();
    asking.call_ok(proto::ListFederationExecutionsRequest {});
    assert_eq!(rti.ready(), [asking.id()]);
    other.expect_no_callbacks();
    let _: proto::ReportFederationExecutions = asking.expect();
}

#[test]
fn federation_management_needs_a_connection() {
    let rti = TestRti::new();
    let conn = rti.open();
    conn.expect_exception(create("F", vehicle_module()), ExceptionKind::NotConnected);
    conn.expect_exception(
        proto::DestroyFederationExecutionRequest { federation_name: "F".into() },
        ExceptionKind::NotConnected,
    );
    conn.expect_exception(proto::ListFederationExecutionsRequest {}, ExceptionKind::NotConnected);
    conn.expect_exception(
        proto::ListFederationExecutionMembersRequest { federation_name: "F".into() },
        ExceptionKind::NotConnected,
    );
    conn.expect_no_callbacks();
}
