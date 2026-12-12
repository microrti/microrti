//! Audit of clause 4, first part: Connect to Federate Resigned (4.2 to 4.13).
//!
//! One test per alternative of a service. Every test names the request type and the exceptions the
//! alternative can raise in the engine, in decreasing precedence (1.6: of two exceptions whose conditions
//! are met, the one that is later in the exception list of the service is raised). The scenarios make
//! the conditions of every exception of lower precedence true as well, as far as they can hold together.
//!
//! Never raised by the engine: `ConnectionFailed`, `UnsupportedCallbackModel` and
//! `CallNotAllowedFromWithinCallback` belong to the federate side of the Federate Protocol (12.13.3.2),
//! and `CouldNotCreateLogicalTimeFactory` of Join Federation Execution to the federate library, which
//! instantiates the logical time implementation the RTI names in the join result.

use crate::common;

use std::fmt::Debug;

use common::ExceptionKind::*;
use common::*;
use proto::ResignAction;

const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

/// The attribute `Vehicle.Position` of the vehicle FOM with another transportation type (4.1.4.1).
const CONFLICTING_FOM: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Position</name><dataType>HLAfloat64BE</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

/// A module that adds the object class `Boat` to any FDD.
const BOAT_FOM: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Boat</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Draft</name><dataType>HLAfloat64BE</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

// ---------------------------------------------------------------------------------------------------
// helpers

fn boat() -> proto::FomModule {
    file_module("BoatFOM.xml", BOAT_FOM)
}

fn vehicle() -> proto::FomModule {
    file_module("VehicleFOM.xml", VEHICLE_FOM)
}

fn conflicting() -> proto::FomModule {
    file_module("Conflict.xml", CONFLICTING_FOM)
}

fn unreachable() -> proto::FomModule {
    url_module("http://example.org/fom.xml")
}

fn unreadable() -> proto::FomModule {
    file_module("unreadable.xml", "<objectModel")
}

fn invalid() -> proto::FomModule {
    file_module("invalid.xml", "<notAnObjectModel/>")
}

/// The object class that only the user-supplied MIM of these tests defines.
const MIM_ONLY_CLASS: &str = "HLAobjectRoot.OurMimOnly";

/// A MIM of our own (4.5): everything of the standard MIM, and one object class more. The class tells
/// the FDD that was built from this MIM from the one that was built from the standard MIM.
fn our_mim() -> proto::FomModule {
    let standard = std::str::from_utf8(STANDARD_MIM).expect("the standard MIM is text");
    let manager = standard.find("<name>HLAmanager</name>").expect("the MOM root object class");
    let at = standard[..manager].rfind("<objectClass>").expect("the start of the MOM root object class");
    let extra = "<objectClass><name>OurMimOnly</name><sharing>Neither</sharing></objectClass>\n";
    file_module("OurMIM.xml", format!("{}{extra}{}", &standard[..at], &standard[at..]))
}

/// Everything is allowed, except that only the password "admin" may create, destroy or join a
/// federation execution whose name starts with "secret".
struct SecretsForAdmin;

impl SecretsForAdmin {
    fn decide(credentials: &proto::Credentials, federation: &str) -> auth::AuthorizationResult {
        if !federation.starts_with("secret") || *credentials == password("admin") {
            auth::AuthorizationResult::authorized()
        } else {
            auth::AuthorizationResult::unauthorized("secret federation executions are for the administrator")
        }
    }
}

impl Authorizer for SecretsForAdmin {
    fn name(&self) -> &str {
        "SecretsForAdmin"
    }

    fn authorize_rti_operation(&self, _: &proto::Credentials) -> auth::AuthorizationResult {
        auth::AuthorizationResult::authorized()
    }

    fn authorize_federation_operation(
        &self,
        credentials: &proto::Credentials,
        federation: &str,
    ) -> auth::AuthorizationResult {
        Self::decide(credentials, federation)
    }

    fn authorize_federate_operation(
        &self,
        credentials: &proto::Credentials,
        federation: &str,
        _: Option<&str>,
        _: &str,
    ) -> auth::AuthorizationResult {
        Self::decide(credentials, federation)
    }
}

/// The federation executions the RTI reports (4.7, 4.8): name and logical time implementation.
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

/// The members the RTI reports for a federation execution (4.9, 4.10): name and type, or `None` when
/// the RTI reports that the federation execution does not exist.
#[track_caller]
fn members(conn: &TestConn, federation: &str) -> Option<Vec<(String, String)>> {
    conn.call_ok(proto::ListFederationExecutionMembersRequest { federation_name: federation.into() });
    match conn.expect_callback() {
        Callback::ReportFederationExecutionMembers(report) => {
            assert_eq!(report.federation_name, federation);
            let set = report.report.expect("the list of members");
            Some(
                set.federation_execution_member_information
                    .into_iter()
                    .map(|info| (info.federate_name, info.federate_type))
                    .collect(),
            )
        }
        Callback::ReportFederationExecutionDoesNotExist(report) => {
            assert_eq!(report.federation_name, federation);
            None
        }
        other => panic!("unexpected callback {other:?}"),
    }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

/// Calls a service that must raise exactly `kind` and notes the exception the RTI raised. The list a
/// test compares at its end is therefore what the RTI answered, not what the scenario expected.
#[track_caller]
fn raise<R: ServiceRequest>(raised: &mut Vec<ExceptionKind>, conn: &TestConn, request: R, kind: ExceptionKind)
where
    R::Response: Debug,
{
    let answered = conn.expect_exception(request, kind).kind;
    if !raised.contains(&answered) {
        raised.push(answered);
    }
}

/// A complete federation save with the label "S" by the only federate of a federation execution.
#[track_caller]
fn save_alone(federate: &TestConn) {
    federate.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    federate.call_ok(proto::FederateSaveBegunRequest {});
    federate.call_ok(proto::FederateSaveCompleteRequest {});
    federate.callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 4.2 Connect

fn configuration() -> Option<proto::RtiConfiguration> {
    Some(proto::RtiConfiguration {
        configuration_name: "Lab".into(),
        rti_address: "rti.example.org".into(),
        additional_settings: "color=blue".into(),
    })
}

/// Connected is observable through a service that needs nothing but the connection.
fn is_connected(conn: &TestConn) -> bool {
    conn.call(proto::ListFederationExecutionsRequest {}).map(|_| conn.callbacks()).is_ok()
}

#[test]
fn connect_without_arguments() {
    // No authorization configured: connected, the settings are reported as ignored (4.2).
    let rti = TestRti::new();
    let conn = rti.open();
    assert!(!is_connected(&conn));
    let result = conn.call_ok(proto::ConnectRequest {}).configuration_result.expect("a result");
    assert_eq!(
        result.additional_settings_result_code,
        proto::AdditionalSettingsResultCode::SettingsIgnored as i32
    );
    assert!(is_connected(&conn));
    conn.expect_exception(proto::ConnectRequest {}, AlreadyConnected);
    assert!(is_connected(&conn), "a refused Connect changes nothing");

    // Authorization required: the alternative without credentials is not authorized.
    let rti = TestRti::with_password("secret");
    let conn = rti.open();
    conn.expect_exception(proto::ConnectRequest {}, Unauthorized);
    assert!(!is_connected(&conn));
    // Already connected has precedence over unauthorized.
    conn.call_ok(proto::ConnectWithCredentialsRequest { credentials: Some(password("secret")) });
    conn.expect_exception(proto::ConnectRequest {}, AlreadyConnected);
}

#[test]
fn connect_with_configuration() {
    let rti = TestRti::new();
    let conn = rti.open();
    let request = proto::ConnectWithConfigurationRequest { rti_configuration: configuration() };
    let result = conn.call_ok(request.clone()).configuration_result.expect("a result");
    // Settings the RTI cannot use do not stop the connection (4.2).
    assert_eq!(
        result.additional_settings_result_code,
        proto::AdditionalSettingsResultCode::SettingsIgnored as i32
    );
    assert!(!result.message.is_empty());
    assert!(is_connected(&conn));
    conn.expect_exception(request.clone(), AlreadyConnected);
    // The argument is optional.
    let other = rti.open();
    other.call_ok(proto::ConnectWithConfigurationRequest { rti_configuration: None });
    assert!(is_connected(&other));

    let rti = TestRti::with_password("secret");
    let conn = rti.open();
    conn.expect_exception(request.clone(), Unauthorized);
    assert!(!is_connected(&conn));
    conn.call_ok(proto::ConnectWithCredentialsRequest { credentials: Some(password("secret")) });
    conn.expect_exception(request, AlreadyConnected);
}

#[test]
fn connect_with_credentials() {
    let connect = |credentials| proto::ConnectWithCredentialsRequest { credentials };
    let rti = TestRti::with_password("secret");
    let conn = rti.open();
    conn.expect_exception(connect(Some(password("guess"))), Unauthorized);
    conn.expect_exception(connect(Some(auth::no_credentials())), Unauthorized);
    // Credentials that are not what their type promises, and a request without the argument.
    let malformed = credentials(auth::HLA_PLAIN_TEXT_PASSWORD_TYPE, [0xff_u8]);
    conn.expect_exception(connect(Some(malformed.clone())), InvalidCredentials);
    conn.expect_exception(connect(None), InvalidCredentials);
    assert!(!is_connected(&conn));
    conn.call_ok(connect(Some(password("secret"))));
    assert!(is_connected(&conn));
    // Already connected has precedence over invalid credentials and unauthorized.
    conn.expect_exception(connect(Some(malformed)), AlreadyConnected);
    conn.expect_exception(connect(None), AlreadyConnected);
    conn.expect_exception(connect(Some(password("guess"))), AlreadyConnected);

    // An RTI without authorization treats supplied credentials as unauthorized (12.5), except the
    // predefined "no credentials".
    let rti = TestRti::new();
    let conn = rti.open();
    conn.expect_exception(connect(Some(password("whatever"))), Unauthorized);
    assert!(!is_connected(&conn));
    conn.call_ok(connect(Some(auth::no_credentials())));
    assert!(is_connected(&conn));
}

#[test]
fn connect_with_configuration_and_credentials() {
    let connect = |credentials| proto::ConnectWithConfigurationAndCredentialsRequest {
        rti_configuration: configuration(),
        credentials,
    };
    let rti = TestRti::with_password("secret");
    let conn = rti.open();
    conn.expect_exception(connect(Some(password("guess"))), Unauthorized);
    let malformed = credentials(auth::HLA_PLAIN_TEXT_PASSWORD_TYPE, [0xff_u8]);
    conn.expect_exception(connect(Some(malformed.clone())), InvalidCredentials);
    conn.expect_exception(connect(None), InvalidCredentials);
    assert!(!is_connected(&conn));
    let result = conn.call_ok(connect(Some(password("secret")))).configuration_result.expect("a result");
    assert_eq!(
        result.additional_settings_result_code,
        proto::AdditionalSettingsResultCode::SettingsIgnored as i32
    );
    assert!(is_connected(&conn));
    conn.expect_exception(connect(Some(malformed)), AlreadyConnected);
    conn.expect_exception(connect(Some(password("guess"))), AlreadyConnected);
}

#[test]
fn the_credentials_of_connect_decide_later_services() {
    // 4.1.7: Create, Join and Destroy are authorized with the credentials given to Connect.
    let rti = TestRti::with_authorizer(Box::new(SecretsForAdmin));
    let admin = rti.connect_with(password("admin"));
    let guest = rti.connect_with(password("guest"));
    let create = |name: &str| proto::CreateFederationExecutionRequest {
        federation_name: name.into(),
        fom_module: Some(vehicle()),
    };
    guest.expect_exception(create("secret"), Unauthorized);
    admin.call_ok(create("secret"));
    // A new Connect on the same connection replaces the credentials.
    guest.call_ok(proto::DisconnectRequest {});
    guest.call_ok(proto::ConnectWithCredentialsRequest { credentials: Some(password("admin")) });
    guest.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "secret".into() });
}

// ---------------------------------------------------------------------------------------------------
// 4.3 Disconnect, 4.4 Connection Lost

#[test]
fn disconnect() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.expect_exception(proto::DisconnectRequest {}, FederateIsExecutionMember);
    assert_eq!(members(&b, "F"), Some(vec![pair("A", "test"), pair("B", "test")]));
    assert!(is_connected(&a), "a refused Disconnect changes nothing");
    a.resign(ResignAction::NoAction);
    // Callbacks that were not delivered do not survive the connection.
    a.call_ok(proto::ListFederationExecutionsRequest {});
    a.call_ok(proto::DisconnectRequest {});
    a.expect_no_callbacks();
    assert!(!is_connected(&a));
    a.expect_exception(proto::ListFederationExecutionsRequest {}, NotConnected);
    // The service has no "not connected" exception (4.3.5): nothing to do, no error.
    a.call_ok(proto::DisconnectRequest {});
    // The federate may connect and join again (4.1.1).
    a.call_ok(proto::ConnectRequest {});
    a.call_ok(proto::JoinFederationExecutionRequest {
        federate_type: "test".into(),
        federation_name: "F".into(),
    });
}

#[test]
fn connection_lost() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(proto::ListFederationExecutionsRequest {});
    a.lose("link down");
    // The fault description is delivered, whatever was pending is not (4.4).
    let lost: proto::ConnectionLost = a.expect();
    assert_eq!(lost.fault_description, "link down");
    // Not connected and no longer joined (4.4, 4.1.6).
    a.expect_exception(proto::ListFederationExecutionsRequest {}, NotConnected);
    a.expect_exception(
        proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction as i32 },
        NotConnected,
    );
    assert_eq!(members(&b, "F"), Some(vec![pair("B", "test")]));
    // No Federate Resigned for a lost federate (4.13), and nothing for a connection that is lost twice.
    a.lose("again");
    a.expect_no_callbacks();
    // The connect and join sequence works again (4.1.6).
    a.call_ok(proto::ConnectRequest {});
    a.call_ok(proto::JoinFederationExecutionWithNameRequest {
        federate_name: "A".into(),
        federate_type: "test".into(),
        federation_name: "F".into(),
    });
}

// ---------------------------------------------------------------------------------------------------
// 4.5 Create Federation Execution

/// The six alternatives of Create Federation Execution.
trait CreateAlternative: ServiceRequest {
    /// Has a MIM argument.
    const MIM: bool;
    /// Has a logical time implementation argument.
    const TIME: bool;
    /// Takes a set of FOM modules instead of one.
    const SET: bool;

    /// The request; arguments the alternative does not have are dropped, as are all modules but the
    /// last one when it takes a single module.
    fn build(name: &str, modules: Vec<proto::FomModule>, mim: proto::FomModule, time: &str) -> Self;
}

impl CreateAlternative for proto::CreateFederationExecutionRequest {
    const MIM: bool = false;
    const TIME: bool = false;
    const SET: bool = false;

    fn build(name: &str, mut modules: Vec<proto::FomModule>, _: proto::FomModule, _: &str) -> Self {
        Self { federation_name: name.into(), fom_module: modules.pop() }
    }
}

impl CreateAlternative for proto::CreateFederationExecutionWithTimeRequest {
    const MIM: bool = false;
    const TIME: bool = true;
    const SET: bool = false;

    fn build(name: &str, mut modules: Vec<proto::FomModule>, _: proto::FomModule, time: &str) -> Self {
        Self {
            federation_name: name.into(),
            fom_module: modules.pop(),
            logical_time_implementation_name: time.into(),
        }
    }
}

impl CreateAlternative for proto::CreateFederationExecutionWithModulesRequest {
    const MIM: bool = false;
    const TIME: bool = false;
    const SET: bool = true;

    fn build(name: &str, modules: Vec<proto::FomModule>, _: proto::FomModule, _: &str) -> Self {
        Self { federation_name: name.into(), fom_modules: Some(module_set(modules)) }
    }
}

impl CreateAlternative for proto::CreateFederationExecutionWithModulesAndTimeRequest {
    const MIM: bool = false;
    const TIME: bool = true;
    const SET: bool = true;

    fn build(name: &str, modules: Vec<proto::FomModule>, _: proto::FomModule, time: &str) -> Self {
        Self {
            federation_name: name.into(),
            fom_modules: Some(module_set(modules)),
            logical_time_implementation_name: time.into(),
        }
    }
}

impl CreateAlternative for proto::CreateFederationExecutionWithMimRequest {
    const MIM: bool = true;
    const TIME: bool = false;
    const SET: bool = true;

    fn build(name: &str, modules: Vec<proto::FomModule>, mim: proto::FomModule, _: &str) -> Self {
        Self { federation_name: name.into(), fom_modules: Some(module_set(modules)), mim_module: Some(mim) }
    }
}

impl CreateAlternative for proto::CreateFederationExecutionWithMimAndTimeRequest {
    const MIM: bool = true;
    const TIME: bool = true;
    const SET: bool = true;

    fn build(name: &str, modules: Vec<proto::FomModule>, mim: proto::FomModule, time: &str) -> Self {
        Self {
            federation_name: name.into(),
            fom_modules: Some(module_set(modules)),
            mim_module: Some(mim),
            logical_time_implementation_name: time.into(),
        }
    }
}

/// Runs the normal case and one scenario per exception of an alternative of Create Federation Execution
/// and returns the exceptions that were raised, in decreasing precedence (4.5.5 read from the end).
#[track_caller]
fn create_scenarios<R: CreateAlternative>() -> Vec<ExceptionKind>
where
    R::Response: Debug,
{
    const NO_TIME: &str = "NoSuchTime";
    let mut raised = Vec::new();
    // The worst arguments: nothing of lower precedence than the exception under test is in order.
    let worst =
        |name: &str| R::build(name, vec![invalid(), unreadable(), unreachable()], unreachable(), NO_TIME);

    let rti = TestRti::with_authorizer(Box::new(SecretsForAdmin));
    let admin = rti.connect_with(password("admin"));
    admin.call_ok(R::build("secret", vec![vehicle()], our_mim(), "HLAfloat64Time"));
    raise(&mut raised, &rti.open(), worst("secret"), NotConnected);
    raise(&mut raised, &rti.connect(), worst("secret"), Unauthorized);

    let rti = TestRti::new();
    let conn = rti.connect();
    conn.call_ok(R::build("F", vec![vehicle()], our_mim(), "HLAfloat64Time"));
    raise(&mut raised, &conn, worst("F"), FederationExecutionAlreadyExists);
    raise(&mut raised, &rti.connect(), worst("F"), FederationExecutionAlreadyExists);

    if R::MIM {
        // The reserved designator is the MIM exception of lowest precedence: it is used throughout.
        let reserved = |content: &[u8]| file_module("HLAstandardMIM", content);
        let bad_fom = || vec![invalid(), unreadable(), unreachable()];
        raise(&mut raised, &conn, R::build("G", bad_fom(), unreachable(), NO_TIME), CouldNotOpenMIM);
        raise(
            &mut raised,
            &conn,
            R::build("G", bad_fom(), reserved(b"<objectModel"), NO_TIME),
            ErrorReadingMIM,
        );
        raise(&mut raised, &conn, R::build("G", bad_fom(), reserved(RESTAURANT_FOM), NO_TIME), InvalidMIM);
        raise(
            &mut raised,
            &conn,
            R::build("G", bad_fom(), reserved(STANDARD_MIM), NO_TIME),
            DesignatorIsHLAstandardMIM,
        );
    }
    let incomplete = restaurant_extension_module;
    raise(
        &mut raised,
        &conn,
        R::build("G", vec![incomplete(), invalid(), unreadable(), unreachable()], our_mim(), NO_TIME),
        CouldNotOpenFOM,
    );
    if R::SET {
        // Create needs one FOM module or more (4.5).
        raise(&mut raised, &conn, R::build("G", vec![], our_mim(), NO_TIME), CouldNotOpenFOM);
    }
    raise(
        &mut raised,
        &conn,
        R::build("G", vec![incomplete(), invalid(), unreadable()], our_mim(), NO_TIME),
        ErrorReadingFOM,
    );
    raise(&mut raised, &conn, R::build("G", vec![incomplete(), invalid()], our_mim(), NO_TIME), InvalidFOM);
    // A module that extends classes nobody defines, and two modules that contradict each other.
    raise(&mut raised, &conn, R::build("G", vec![incomplete()], our_mim(), NO_TIME), InconsistentFOM);
    if R::SET {
        let modules = vec![vehicle(), conflicting()];
        raise(&mut raised, &conn, R::build("G", modules, our_mim(), NO_TIME), InconsistentFOM);
    }
    if R::TIME {
        let request = R::build("G", vec![vehicle()], our_mim(), NO_TIME);
        raise(&mut raised, &conn, request, CouldNotCreateLogicalTimeFactory);
        // A name in another letter case is not an implementation of the RTI either. (The empty name is
        // not an error: it is how the C++ API of the standard says "not provided", see `create.rs`.)
        raise(
            &mut raised,
            &conn,
            R::build("G", vec![vehicle()], our_mim(), "hlafloat64time"),
            CouldNotCreateLogicalTimeFactory,
        );
    }
    // Exceptions are free of side effects: nothing was created.
    assert_eq!(executions(&conn), [pair("F", "HLAfloat64Time")]);
    assert_eq!(members(&conn, "G"), None);

    // The normal case: the federation execution exists, has no members and can be joined (4.5.4).
    conn.call_ok(R::build("G", vec![vehicle()], our_mim(), "HLAinteger64Time"));
    let time = if R::TIME { "HLAinteger64Time" } else { "HLAfloat64Time" };
    assert_eq!(executions(&conn), [pair("F", "HLAfloat64Time"), pair("G", time)]);
    assert_eq!(members(&conn, "G"), Some(vec![]));
    let joined = conn
        .call_ok(proto::JoinFederationExecutionRequest {
            federate_type: "t".into(),
            federation_name: "G".into(),
        })
        .result
        .expect("a join result");
    assert_eq!(joined.logical_time_implementation_name, time);
    // The MIM and the FOM module are in the FDD (4.1.4).
    for class in ["HLAobjectRoot.HLAmanager.HLAfederate", "HLAobjectRoot.Vehicle"] {
        conn.call_ok(proto::GetObjectClassHandleRequest { object_class_name: class.into() });
    }
    // It is the supplied MIM, when there is one, and the standard MIM otherwise (4.5).
    assert_eq!(has_class(&conn, MIM_ONLY_CLASS), R::MIM);
    conn.expect_exception(
        proto::GetObjectClassHandleRequest { object_class_name: "HLAobjectRoot.Boat".into() },
        NameNotFound,
    );
    raised
}

#[test]
fn create_federation_execution_with_one_module() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
        ]
    );
}

#[test]
fn create_federation_execution_with_one_module_and_time() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionWithTimeRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
            CouldNotCreateLogicalTimeFactory,
        ]
    );
}

#[test]
fn create_federation_execution_with_modules() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionWithModulesRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
        ]
    );
}

#[test]
fn create_federation_execution_with_modules_and_time() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionWithModulesAndTimeRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
            CouldNotCreateLogicalTimeFactory,
        ]
    );
}

#[test]
fn create_federation_execution_with_mim() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionWithMimRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenMIM,
            ErrorReadingMIM,
            InvalidMIM,
            DesignatorIsHLAstandardMIM,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
        ]
    );
}

#[test]
fn create_federation_execution_with_mim_and_time() {
    assert_eq!(
        create_scenarios::<proto::CreateFederationExecutionWithMimAndTimeRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederationExecutionAlreadyExists,
            CouldNotOpenMIM,
            ErrorReadingMIM,
            InvalidMIM,
            DesignatorIsHLAstandardMIM,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
            CouldNotCreateLogicalTimeFactory,
        ]
    );
}

#[test]
fn federation_executions_do_not_share_anything() {
    // 4.5: federation executions are independent, also when they are made from the same modules.
    let rti = TestRti::new();
    let conn = rti.connect();
    for name in ["one", "two"] {
        conn.call_ok(proto::CreateFederationExecutionRequest {
            federation_name: name.into(),
            fom_module: Some(restaurant_module()),
        });
    }
    let a = rti.join("one", "A");
    let b = rti.join("two", "A");
    assert_eq!((a.handle, b.handle), (FederateHandle(1), FederateHandle(1)));
    // Witnesses: a federate of each federation execution with the subscription of b.
    let in_one = rti.join("one", "W");
    let in_two = rti.join("two", "W");
    b.subscribe("Food.Drink", &["NumberCups"]);
    in_one.subscribe("Food.Drink", &["NumberCups"]);
    in_two.subscribe("Food.Drink", &["NumberCups"]);
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let instance = a.register_named("Food.Drink.Water", "glass");
    let discovery: proto::DiscoverObjectInstance = in_one.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    b.expect_no_callbacks();
    in_two.expect_no_callbacks();
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "ready".into(),
        user_supplied_tag: bytes(""),
    });
    let announced: proto::AnnounceSynchronizationPoint = in_one.expect();
    assert_eq!(announced.synchronization_point_label, "ready");
    b.expect_no_callbacks();
    in_two.expect_no_callbacks();
    // Names and labels are per federation execution: the same ones are free in the other one, and the
    // subscription of b does work there.
    in_two.publish("Food.Drink.Water", &["NumberCups"]);
    let twin = in_two.register_named("Food.Drink.Water", "glass");
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), twin);
    assert_eq!(discovery.object_instance_name, "glass");
    b.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "ready".into(),
        user_supplied_tag: bytes(""),
    });
    let own: Vec<Callback> = b.callbacks();
    assert!(
        matches!(
            own.as_slice(),
            [
                Callback::SynchronizationPointRegistrationSucceeded(_),
                Callback::AnnounceSynchronizationPoint(_)
            ]
        ),
        "{own:?}"
    );
    in_one.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 4.6 Destroy Federation Execution

#[test]
fn destroy_federation_execution() {
    let destroy = |name: &str| proto::DestroyFederationExecutionRequest { federation_name: name.into() };
    let rti = TestRti::with_authorizer(Box::new(SecretsForAdmin));
    let admin = rti.connect_with(password("admin"));
    let guest = rti.connect();
    for name in ["secret", "F"] {
        admin.call_ok(proto::CreateFederationExecutionRequest {
            federation_name: name.into(),
            fom_module: Some(vehicle()),
        });
    }
    let member = rti.connect_with(password("admin"));
    member.call_ok(proto::JoinFederationExecutionRequest {
        federate_type: "t".into(),
        federation_name: "secret".into(),
    });
    let other = rti.join("F", "A");

    // In decreasing precedence (4.6.5): not connected, unauthorized, does not exist, federates joined.
    rti.open().expect_exception(destroy("secret"), NotConnected);
    guest.expect_exception(destroy("secret"), Unauthorized);
    guest.expect_exception(destroy("secret that does not exist"), Unauthorized);
    admin.expect_exception(destroy("secret that does not exist"), FederationExecutionDoesNotExist);
    guest.expect_exception(destroy("G"), FederationExecutionDoesNotExist);
    admin.expect_exception(destroy("secret"), FederatesCurrentlyJoined);
    guest.expect_exception(destroy("F"), FederatesCurrentlyJoined);
    // A member cannot destroy its own federation execution either.
    other.expect_exception(destroy("F"), FederatesCurrentlyJoined);
    assert_eq!(executions(&guest).len(), 2, "a refused Destroy changes nothing");

    // Once the last federate has resigned, anybody who is authorized destroys it; joined or not.
    other.resign(ResignAction::NoAction);
    member.call_ok(destroy("F"));
    assert_eq!(executions(&guest), [pair("secret", "HLAfloat64Time")]);
    assert_eq!(members(&guest, "F"), None);
    guest.expect_exception(destroy("F"), FederationExecutionDoesNotExist);
    // A lost federate is resigned by the RTI (4.1.6): the federation execution can be destroyed.
    member.lose("gone");
    admin.call_ok(destroy("secret"));
    assert_eq!(executions(&guest), []);
    // The name is free again and nothing of the old federation execution is left.
    guest.call_ok(proto::CreateFederationExecutionRequest {
        federation_name: "F".into(),
        fom_module: Some(restaurant_module()),
    });
    let fresh = rti.join("F", "A");
    assert_eq!(fresh.handle, FederateHandle(1));
    fresh.expect_exception(
        proto::GetObjectClassHandleRequest { object_class_name: "Vehicle".into() },
        NameNotFound,
    );
}

// ---------------------------------------------------------------------------------------------------
// 4.7 to 4.10 List Federation Executions, List Federation Execution Members and their reports

#[test]
fn list_federation_executions() {
    let rti = TestRti::new();
    let conn = rti.connect();
    rti.open().expect_exception(proto::ListFederationExecutionsRequest {}, NotConnected);
    // The report comes also when there is nothing to report (4.8), and only to the caller.
    assert_eq!(executions(&conn), []);
    let other = rti.connect();
    other.call_ok(proto::CreateFederationExecutionWithTimeRequest {
        federation_name: "int".into(),
        fom_module: Some(vehicle()),
        logical_time_implementation_name: "HLAinteger64Time".into(),
    });
    other.call_ok(proto::CreateFederationExecutionRequest {
        federation_name: "float".into(),
        fom_module: Some(vehicle()),
    });
    assert_eq!(executions(&conn), [pair("float", "HLAfloat64Time"), pair("int", "HLAinteger64Time")]);
    other.expect_no_callbacks();
    // A joined federate may ask as well, also during a save of its federation execution.
    let a = rti.join("int", "A");
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    a.callbacks();
    // The report has no precondition (4.8.3): it does not wait for the end of the save.
    assert_eq!(executions(&a).len(), 2);
    a.call_ok(proto::AbortFederationSaveRequest {});
}

#[test]
fn list_federation_execution_members() {
    let list = |name: &str| proto::ListFederationExecutionMembersRequest { federation_name: name.into() };
    let rti = TestRti::new();
    rti.open().expect_exception(list("F"), NotConnected);
    let conn = rti.connect();
    // A federation execution that does not exist is reported, not an exception (4.10).
    assert_eq!(members(&conn, "F"), None);
    conn.call_ok(proto::CreateFederationExecutionRequest {
        federation_name: "F".into(),
        fom_module: Some(vehicle()),
    });
    assert_eq!(members(&conn, "F"), Some(vec![]));
    let a = rti.join_as("F", "A", "viewer");
    let b = rti.join_as("F", "B", "driver");
    assert_eq!(members(&conn, "F"), Some(vec![pair("A", "viewer"), pair("B", "driver")]));
    a.expect_no_callbacks();
    // Names are case sensitive.
    assert_eq!(members(&conn, "f"), None);
    a.resign(ResignAction::NoAction);
    assert_eq!(members(&b, "F"), Some(vec![pair("B", "driver")]));
    b.resign(ResignAction::NoAction);
    conn.call_ok(proto::DestroyFederationExecutionRequest { federation_name: "F".into() });
    assert_eq!(members(&conn, "F"), None);
}

// ---------------------------------------------------------------------------------------------------
// 4.11 Join Federation Execution

/// The four alternatives of Join Federation Execution.
trait JoinAlternative: ServiceRequest {
    /// Has a federate name argument.
    const NAME: bool;
    /// Has a set of additional FOM modules.
    const MODULES: bool;

    /// The request; arguments the alternative does not have are dropped.
    fn build(federation: &str, name: &str, federate_type: &str, modules: Vec<proto::FomModule>) -> Self;

    /// The returned arguments.
    fn result(response: Self::Response) -> proto::JoinResult;
}

impl JoinAlternative for proto::JoinFederationExecutionRequest {
    const NAME: bool = false;
    const MODULES: bool = false;

    fn build(federation: &str, _: &str, federate_type: &str, _: Vec<proto::FomModule>) -> Self {
        Self { federate_type: federate_type.into(), federation_name: federation.into() }
    }

    fn result(response: Self::Response) -> proto::JoinResult {
        response.result.expect("a join result")
    }
}

impl JoinAlternative for proto::JoinFederationExecutionWithModulesRequest {
    const NAME: bool = false;
    const MODULES: bool = true;

    fn build(federation: &str, _: &str, federate_type: &str, modules: Vec<proto::FomModule>) -> Self {
        Self {
            federate_type: federate_type.into(),
            federation_name: federation.into(),
            additional_fom_modules: Some(module_set(modules)),
        }
    }

    fn result(response: Self::Response) -> proto::JoinResult {
        response.result.expect("a join result")
    }
}

impl JoinAlternative for proto::JoinFederationExecutionWithNameRequest {
    const NAME: bool = true;
    const MODULES: bool = false;

    fn build(federation: &str, name: &str, federate_type: &str, _: Vec<proto::FomModule>) -> Self {
        Self {
            federate_name: name.into(),
            federate_type: federate_type.into(),
            federation_name: federation.into(),
        }
    }

    fn result(response: Self::Response) -> proto::JoinResult {
        response.result.expect("a join result")
    }
}

impl JoinAlternative for proto::JoinFederationExecutionWithNameAndModulesRequest {
    const NAME: bool = true;
    const MODULES: bool = true;

    fn build(federation: &str, name: &str, federate_type: &str, modules: Vec<proto::FomModule>) -> Self {
        Self {
            federate_name: name.into(),
            federate_type: federate_type.into(),
            federation_name: federation.into(),
            additional_fom_modules: Some(module_set(modules)),
        }
    }

    fn result(response: Self::Response) -> proto::JoinResult {
        response.result.expect("a join result")
    }
}

fn has_class(conn: &TestConn, name: &str) -> bool {
    conn.call(proto::GetObjectClassHandleRequest { object_class_name: name.into() }).is_ok()
}

/// Runs the normal case and one scenario per exception of an alternative of Join Federation Execution
/// and returns the exceptions that were raised, in decreasing precedence (4.11.5 read from the end).
#[track_caller]
fn join_scenarios<R: JoinAlternative>() -> Vec<ExceptionKind>
where
    R::Response: Debug,
{
    let mut raised = Vec::new();
    let bad = || vec![conflicting(), invalid(), unreadable(), unreachable()];

    // Federation executions made from the vehicle FOM: "secret" (authorization), "F" with the federate
    // "A", "saving" and "restoring" with one federate each that is in the state of the name.
    let rti = TestRti::with_authorizer(Box::new(SecretsForAdmin));
    let admin = rti.connect_with(password("admin"));
    for name in ["secret", "F", "saving", "restoring"] {
        admin.call_ok(proto::CreateFederationExecutionRequest {
            federation_name: name.into(),
            fom_module: Some(vehicle()),
        });
    }
    let a = rti.join("F", "A");
    let saving = rti.join("saving", "A");
    saving.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    let restoring = rti.join("restoring", "A");
    save_alone(&restoring);
    restoring.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    let _: proto::RequestFederationRestoreSucceeded = match restoring.callbacks().into_iter().next() {
        Some(Callback::RequestFederationRestoreSucceeded(confirmation)) => confirmation,
        other => panic!("the restore was not accepted: {other:?}"),
    };

    raise(&mut raised, &rti.open(), R::build("secret", "A", "t", bad()), NotConnected);
    // Unauthorized has precedence over everything but not connected: here the caller is joined already.
    raise(&mut raised, &a, R::build("secret", "A", "t", bad()), Unauthorized);
    raise(&mut raised, &rti.connect(), R::build("secret", "A", "t", bad()), Unauthorized);
    // Already a member, of this or of another federation execution, whatever state that one is in.
    for federation in ["F", "saving", "restoring", "no such federation"] {
        raise(&mut raised, &a, R::build(federation, "A", "t", bad()), FederateAlreadyExecutionMember);
    }
    let conn = rti.connect();
    raise(&mut raised, &conn, R::build("restoring", "A", "t", bad()), RestoreInProgress);
    raise(&mut raised, &conn, R::build("saving", "A", "t", bad()), SaveInProgress);
    if R::MODULES {
        raise(&mut raised, &conn, R::build("F", "A", "t", bad()), CouldNotOpenFOM);
        let modules = vec![conflicting(), invalid(), unreadable()];
        raise(&mut raised, &conn, R::build("F", "A", "t", modules), ErrorReadingFOM);
        raise(&mut raised, &conn, R::build("F", "A", "t", vec![conflicting(), invalid()]), InvalidFOM);
        raise(&mut raised, &conn, R::build("F", "A", "t", vec![conflicting()]), InconsistentFOM);
        // The modules are looked at before anything is known about the federation execution.
        raise(&mut raised, &conn, R::build("G", "A", "t", vec![invalid()]), InvalidFOM);
    }
    let extension = || vec![boat()];
    raise(&mut raised, &conn, R::build("G", "A", "t", extension()), FederationExecutionDoesNotExist);
    if R::NAME {
        raise(&mut raised, &conn, R::build("F", "A", "t", extension()), FederateNameAlreadyInUse);
    }
    // Exceptions are free of side effects (4.1.4.1 for the FDD): nobody joined, the FDD is unchanged.
    assert_eq!(members(&conn, "F"), Some(vec![pair("A", "test")]));
    assert!(!has_class(&a, "Boat"));
    a.expect_no_callbacks();

    // The normal case: a member with a new designator, a unique name and the given type (4.11.4).
    let result = R::result(conn.call_ok(R::build("F", "B", "driver", extension())));
    assert_eq!(federate_of(&result.federate_handle), FederateHandle(2));
    assert_eq!(result.logical_time_implementation_name, "HLAfloat64Time");
    let listed = members(&a, "F").expect("F exists");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].1, "driver");
    if R::NAME {
        assert_eq!(listed[1].0, "B");
    } else {
        assert!(!listed[1].0.is_empty() && listed[1].0 != "A", "a unique name: {}", listed[1].0);
    }
    let name = conn.call_ok(proto::GetFederateNameRequest { federate: result.federate_handle }).result;
    assert_eq!(name, listed[1].0);
    // The additional modules extend the FDD for every member (4.1.4.1).
    assert_eq!(has_class(&a, "Boat"), R::MODULES);
    assert_eq!(has_class(&conn, "Boat"), R::MODULES);
    assert!(has_class(&conn, "Vehicle"));
    raised
}

#[test]
fn join_federation_execution() {
    assert_eq!(
        join_scenarios::<proto::JoinFederationExecutionRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederateAlreadyExecutionMember,
            RestoreInProgress,
            SaveInProgress,
            FederationExecutionDoesNotExist,
        ]
    );
}

#[test]
fn join_federation_execution_with_modules() {
    assert_eq!(
        join_scenarios::<proto::JoinFederationExecutionWithModulesRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederateAlreadyExecutionMember,
            RestoreInProgress,
            SaveInProgress,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
            FederationExecutionDoesNotExist,
        ]
    );
}

#[test]
fn join_federation_execution_with_name() {
    assert_eq!(
        join_scenarios::<proto::JoinFederationExecutionWithNameRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederateAlreadyExecutionMember,
            RestoreInProgress,
            SaveInProgress,
            FederationExecutionDoesNotExist,
            FederateNameAlreadyInUse,
        ]
    );
}

#[test]
fn join_federation_execution_with_name_and_modules() {
    assert_eq!(
        join_scenarios::<proto::JoinFederationExecutionWithNameAndModulesRequest>(),
        [
            NotConnected,
            Unauthorized,
            FederateAlreadyExecutionMember,
            RestoreInProgress,
            SaveInProgress,
            CouldNotOpenFOM,
            ErrorReadingFOM,
            InvalidFOM,
            InconsistentFOM,
            FederationExecutionDoesNotExist,
            FederateNameAlreadyInUse,
        ]
    );
}

#[test]
fn federate_names_and_designators() {
    let join = |name: &str| proto::JoinFederationExecutionWithNameRequest {
        federate_name: name.into(),
        federate_type: "t".into(),
        federation_name: "F".into(),
    };
    let unnamed =
        || proto::JoinFederationExecutionRequest { federate_type: "t".into(), federation_name: "F".into() };
    let name_of = |conn: &TestConn, handle: u32| {
        conn.call_ok(proto::GetFederateNameRequest { federate: Some(federate(handle)) }).result
    };
    let rti = TestRti::new();
    rti.create_federation("F", [vehicle()]);
    let [a, b, c, d] = std::array::from_fn(|_| rti.connect());

    // The RTI assigns a name nobody has; a federate may then ask for a name the RTI would have chosen.
    a.call_ok(unnamed());
    let first = name_of(&a, 1);
    let predicted = first.replace('1', "3");
    b.call_ok(join(&predicted));
    c.call_ok(unnamed());
    let third = name_of(&c, 3);
    assert_ne!(third, predicted, "the assigned name is unique (4.11)");
    assert_ne!(third, first);
    // Names are case sensitive, and an empty name is no name.
    d.expect_exception(join(&first), FederateNameAlreadyInUse);
    d.call_ok(join(&first.to_uppercase()));
    d.call_ok(proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction as i32 });
    d.call_ok(join(""));
    assert!(!name_of(&d, 5).is_empty());

    // A name is unique at any given time only: it is free once its federate has resigned. A designator
    // is never used again (4.12).
    b.call_ok(proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction as i32 });
    let again = d.clone();
    again.call_ok(proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction as i32 });
    let result = again.call_ok(join(&predicted)).result.expect("a join result");
    assert_eq!(federate_of(&result.federate_handle), FederateHandle(6));
    // The designator of a resigned federate stays valid but designates nobody (10.3.3 d, 10.3.5 b); a
    // designator that was never returned by a join is invalid.
    a.expect_exception(proto::GetFederateNameRequest { federate: Some(federate(2)) }, FederateHandleNotKnown);
    a.expect_exception(proto::GetFederateNameRequest { federate: Some(federate(99)) }, InvalidFederateHandle);
}

// ---------------------------------------------------------------------------------------------------
// 4.12 Resign Federation Execution, 4.13 Federate Resigned

fn resign(action: ResignAction) -> proto::ResignFederationExecutionRequest {
    proto::ResignFederationExecutionRequest { resign_action: action as i32 }
}

/// `A` and `B` both own one Water instance the other one knows, and `A` has asked for the attribute
/// `NumberCups` of the instance of `B`: an ownership acquisition is pending for it.
fn owners_with_a_pending_acquisition(rti: &TestRti) -> ([TestFederate; 3], [ObjectInstanceHandle; 2]) {
    let [a, b, c] = rti.restaurant("F");
    for federate in [&a, &b] {
        federate.publish("Food.Drink.Water", &["NumberCups"]);
        federate.subscribe("Food.Drink.Water", &["NumberCups"]);
    }
    let of_a = a.register("Food.Drink.Water");
    let of_b = b.register("Food.Drink.Water");
    let class = a.object_class("Food.Drink.Water");
    a.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(of_b.to_proto()),
        desired_attributes: Some(a.attribute_set(class, &["NumberCups"])),
        user_supplied_tag: bytes(""),
    });
    for federate in [&a, &b, &c] {
        federate.callbacks();
    }
    ([a, b, c], [of_a, of_b])
}

#[test]
fn resign_federation_execution_exceptions() {
    let rti = TestRti::new();
    let ([a, b, c], _) = owners_with_a_pending_acquisition(&rti);
    // In decreasing precedence (4.12.5).
    rti.open().expect_exception(proto::ResignFederationExecutionRequest { resign_action: 99 }, NotConnected);
    rti.connect().expect_exception(
        proto::ResignFederationExecutionRequest { resign_action: 99 },
        FederateNotExecutionMember,
    );
    // Directives 3 and 6 need a federate that owns nothing (4.12.3 e); for 6 the pending acquisition
    // is a second reason, of lower precedence.
    a.expect_exception(resign(ResignAction::CancelPendingOwnershipAcquisitions), FederateOwnsAttributes);
    a.expect_exception(resign(ResignAction::NoAction), FederateOwnsAttributes);
    // Directives 1, 2, 4 and 6 need a federate without pending acquisition (4.12.3 f).
    for directive in [
        ResignAction::UnconditionallyDivestAttributes,
        ResignAction::DeleteObjects,
        ResignAction::DeleteObjectsThenDivest,
    ] {
        a.expect_exception(resign(directive), OwnershipAcquisitionPending);
    }
    a.expect_exception(proto::ResignFederationExecutionRequest { resign_action: 99 }, InvalidResignAction);
    a.expect_exception(proto::ResignFederationExecutionRequest { resign_action: -1 }, InvalidResignAction);
    // The refused calls had no effect.
    assert_eq!(members(&c, "F").map(|list| list.len()), Some(3));
    for federate in [&a, &b, &c] {
        federate.expect_no_callbacks();
    }
    // b owns its instance and has nothing pending.
    b.expect_exception(resign(ResignAction::NoAction), FederateOwnsAttributes);
    // Directive 5 has no precondition.
    a.call_ok(resign(ResignAction::CancelThenDeleteThenDivest));
    a.expect_exception(resign(ResignAction::NoAction), FederateNotExecutionMember);
    assert_eq!(members(&c, "F").map(|list| list.len()), Some(2));
}

#[test]
fn resign_directives_and_their_postconditions() {
    // Directive 2 deletes what the federate may delete (4.12.4 c).
    let rti = TestRti::new();
    let ([a, b, _c], [_, of_b]) = owners_with_a_pending_acquisition(&rti);
    b.call_ok(resign(ResignAction::DeleteObjects));
    let removed: proto::RemoveObjectInstance =
        match a.callbacks().into_iter().find_map(|callback| match callback {
            Callback::RemoveObjectInstance(removal) => Some(removal),
            _ => None,
        }) {
            Some(removal) => removal,
            None => panic!("the instance of the resigned federate was not removed"),
        };
    assert_eq!(instance_of(&removed.object_instance), of_b);
    // The acquisition of a went with the instance: nothing is pending, a may use directive 1.
    a.call_ok(resign(ResignAction::UnconditionallyDivestAttributes));

    // Directive 1 leaves the instances in place and unowned (4.12.4 b); they can be acquired.
    let rti = TestRti::new();
    let ([a, b, c], [_, of_b]) = owners_with_a_pending_acquisition(&rti);
    let class = c.object_class("Food.Drink.Water");
    let cups = c.attribute(class, "NumberCups");
    c.subscribe("Food.Drink.Water", &["NumberCups"]);
    c.callbacks();
    b.call_ok(resign(ResignAction::UnconditionallyDivestAttributes));
    // The pending acquisition of a is served by the divestiture (7.7).
    let acquired = a.callbacks().into_iter().any(|callback| match callback {
        Callback::AttributeOwnershipAcquisitionNotification(notification) => {
            instance_of(&notification.object_instance) == of_b
        }
        _ => false,
    });
    assert!(acquired, "the divested attribute goes to the federate that is acquiring it");
    // c, which knows the instance, sees it so: NumberCups went to a, and the privilege to delete,
    // which nobody was acquiring, is unowned (4.12.4 b), not left to the resigned federate.
    let privilege = c.attribute(class, "HLAprivilegeToDeleteObject");
    c.call_ok(proto::QueryAttributeOwnershipRequest {
        object_instance: Some(of_b.to_proto()),
        attributes: Some(convert::encode_handle_set([cups, privilege])),
    });
    let answers = c.callbacks();
    let [Callback::InformAttributeOwnership(owned), Callback::AttributeIsNotOwned(unowned)] =
        answers.as_slice()
    else {
        panic!("expected a as the owner and one unowned attribute: {answers:?}");
    };
    assert_eq!(owned.federate, Some(a.handle.to_proto()));
    assert_eq!(owned.attributes, Some(convert::encode_handle_set([cups])));
    assert_eq!(unowned.attributes, Some(convert::encode_handle_set([privilege])));
    // It can be acquired: a takes it and may then delete the instance, which c is told to remove.
    a.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(of_b.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([privilege])),
        user_supplied_tag: bytes(""),
    });
    let taken: proto::AttributeOwnershipAcquisitionNotification = a.expect();
    assert_eq!(taken.secured_attributes, Some(convert::encode_handle_set([privilege])));
    a.delete(of_b, "mine");
    let removed: proto::RemoveObjectInstance = c.expect();
    assert_eq!(instance_of(&removed.object_instance), of_b);

    // Directive 3 cancels the pending acquisitions (4.12.4 d): nothing is left of the resigned federate.
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    for federate in [&a, &b] {
        federate.publish("Food.Drink.Water", &["NumberCups"]);
        federate.subscribe("Food.Drink.Water", &["NumberCups"]);
    }
    let of_b = b.register("Food.Drink.Water");
    let class = a.object_class("Food.Drink.Water");
    a.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(of_b.to_proto()),
        desired_attributes: Some(a.attribute_set(class, &["NumberCups"])),
        user_supplied_tag: bytes(""),
    });
    // Witness: the acquisition is pending, b was asked to release the attribute.
    let asked: proto::RequestAttributeOwnershipRelease = b.expect();
    assert_eq!(instance_of(&asked.object_instance), of_b);
    a.expect_exception(resign(ResignAction::NoAction), OwnershipAcquisitionPending);
    a.call_ok(resign(ResignAction::CancelPendingOwnershipAcquisitions));
    // The resignation tells b nothing about ownership.
    b.expect_no_callbacks();
    // b still owns its attribute, and nobody is waiting for it any more: Attribute Ownership
    // Divestiture If Wanted (7.13) divests nothing.
    let cups = b.attribute(class, "NumberCups");
    let divested = b.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
        object_instance: Some(of_b.to_proto()),
        attributes: Some(convert::encode_handle_set([cups])),
        user_supplied_tag: bytes(""),
    });
    assert_eq!(divested.result, Some(convert::encode_handle_set(Vec::<AttributeHandle>::new())));
    let owned = b.call_ok(proto::IsAttributeOwnedByFederateRequest {
        object_instance: Some(of_b.to_proto()),
        attribute: Some(cups.to_proto()),
    });
    assert!(owned.result);
    b.expect_no_callbacks();
}

#[test]
fn the_last_federate_resigns_with_directive_2() {
    let reserve = |federate: &TestFederate| {
        federate.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "cup".into() });
        federate.expect_callback()
    };
    // Witness: with another federate joined, directive 1 leaves the object instance in the federation
    // execution; b still knows it and its name is in use (6.2).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    b.subscribe("Food.Drink.Water", &["NumberCups"]);
    let instance = a.register_named("Food.Drink.Water", "cup");
    let _: proto::DiscoverObjectInstance = b.expect();
    a.call_ok(resign(ResignAction::UnconditionallyDivestAttributes));
    b.expect_no_callbacks();
    let name = b.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
    assert_eq!(name.result, "cup");
    let answer = reserve(&b);
    assert!(matches!(answer, Callback::ObjectInstanceNameReservationFailed(_)), "{answer:?}");

    // 4.12: when no other federate is joined, directive 2 is processed whatever was supplied: the
    // object instance is deleted, so its name is free again and nobody can discover it.
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    let instance = a.register_named("Food.Drink.Water", "cup");
    a.call_ok(resign(ResignAction::UnconditionallyDivestAttributes));
    let late = rti.join("F", "late");
    late.subscribe("Food.Drink.Water", &["NumberCups"]);
    late.expect_no_callbacks();
    late.expect_exception(
        proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) },
        ObjectInstanceNotKnown,
    );
    let answer = reserve(&late);
    assert!(matches!(answer, Callback::ObjectInstanceNameReservationSucceeded(_)), "{answer:?}");
}

#[test]
fn resign_is_possible_during_a_save_and_a_restore() {
    // 4.12.5 lists neither save in progress nor restore in progress (4.1.1).
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    a.call_ok(resign(ResignAction::NoAction));
    // The save has failed; b is told when it has reported the end of its own save (4.23).
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveCompleteRequest {});
    let outcome = b.callbacks();
    assert!(
        matches!(
            outcome.last(),
            Some(Callback::FederationNotSaved(failure))
                if failure.reason == proto::SaveFailureReason::FederateResignedDuringSave as i32
        ),
        "{outcome:?}"
    );
    save_alone(&b);
    b.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    // The restore was accepted and is in progress: b is told to restore, services are refused, and
    // nobody can join (4.11.5).
    let begun = b.callbacks();
    assert!(
        matches!(
            begun.as_slice(),
            [
                Callback::RequestFederationRestoreSucceeded(_),
                Callback::FederationRestoreBegun(_),
                Callback::InitiateFederateRestore(_)
            ]
        ),
        "{begun:?}"
    );
    b.expect_exception(proto::RequestFederationSaveRequest { label: "T".into() }, RestoreInProgress);
    let join = || proto::JoinFederationExecutionRequest {
        federate_type: "test".into(),
        federation_name: "F".into(),
    };
    rti.connect().expect_exception(join(), RestoreInProgress);
    b.call_ok(resign(ResignAction::NoAction));
    assert_eq!(members(&b, "F"), Some(vec![]));
    // The restore ended with its last federate: the federation execution can be joined again.
    b.call_ok(join());
}
