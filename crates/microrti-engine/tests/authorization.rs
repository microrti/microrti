//! Authorization of the Connect service (4.1.7, 4.2, 12.5, 12.6): the matrix of RTI configuration and
//! supplied credentials.

use crate::common;

use std::sync::{Arc, Mutex};

use common::auth::AuthorizationResult;
use common::*;

/// What a federate can present to Connect.
#[derive(Clone, Copy, Debug)]
enum Supplied {
    /// Connect without credentials argument.
    Nothing,
    /// Connect with configuration, without credentials argument.
    ConfigurationOnly,
    /// `HLAnoCredentials` with empty data.
    NoCredentials,
    /// `HLAplainTextPassword` with this password.
    Password(&'static str),
    /// A credentials type nobody knows.
    UnknownType,
    /// `HLAplainTextPassword` whose data is not an `HLAunicodeString`.
    MalformedPassword,
    /// `HLAnoCredentials` with data.
    NoCredentialsWithData,
    /// The alternative with credentials, but the mandatory field is absent.
    MissingField,
}

fn attempt(conn: &TestConn, supplied: Supplied, with_configuration: bool) -> Result<(), RtiError> {
    let credentials = match supplied {
        Supplied::Nothing => return conn.call(proto::ConnectRequest {}).map(drop),
        Supplied::ConfigurationOnly => {
            let request =
                proto::ConnectWithConfigurationRequest { rti_configuration: Some(Default::default()) };
            return conn.call(request).map(drop);
        }
        Supplied::NoCredentials => Some(auth::no_credentials()),
        Supplied::Password(text) => Some(password(text)),
        Supplied::UnknownType => Some(credentials("X509certificate", "-----BEGIN CERTIFICATE-----")),
        Supplied::MalformedPassword => Some(credentials("HLAplainTextPassword", "secret")),
        Supplied::NoCredentialsWithData => Some(credentials("HLAnoCredentials", [1u8])),
        Supplied::MissingField => None,
    };
    if with_configuration {
        let request = proto::ConnectWithConfigurationAndCredentialsRequest {
            rti_configuration: Some(Default::default()),
            credentials,
        };
        conn.call(request).map(drop)
    } else {
        conn.call(proto::ConnectWithCredentialsRequest { credentials }).map(drop)
    }
}

/// Runs every row of a matrix against a fresh connection, for both alternatives that carry credentials,
/// and checks that a refused Connect leaves the connection not connected.
#[track_caller]
fn check_matrix(rti: &TestRti, matrix: &[(Supplied, Option<ExceptionKind>)]) {
    for (supplied, expected) in matrix {
        for with_configuration in [false, true] {
            let conn = rti.open();
            let outcome = attempt(&conn, *supplied, with_configuration);
            assert_eq!(outcome.as_ref().err().map(|e| e.kind), *expected, "{supplied:?}: {outcome:?}");
            let probe = conn.call(proto::ListFederationExecutionsRequest {});
            if expected.is_none() {
                assert!(probe.is_ok(), "{supplied:?}: connected after Connect, {probe:?}");
                let _: proto::ReportFederationExecutions = conn.expect();
            } else {
                let kind = probe.err().map(|e| e.kind);
                assert_eq!(kind, Some(ExceptionKind::NotConnected), "{supplied:?}: not connected");
                conn.expect_no_callbacks();
            }
        }
    }
}

#[test]
fn authorization_disabled() {
    use ExceptionKind::{InvalidCredentials, Unauthorized};
    // 12.5: without authorization, a federate that supplies credentials is unauthorized; no credentials
    // and HLAnoCredentials are the same thing.
    check_matrix(
        &TestRti::new(),
        &[
            (Supplied::Nothing, None),
            (Supplied::ConfigurationOnly, None),
            (Supplied::NoCredentials, None),
            (Supplied::Password("secret"), Some(Unauthorized)),
            (Supplied::Password(""), Some(Unauthorized)),
            (Supplied::UnknownType, Some(Unauthorized)),
            (Supplied::MalformedPassword, Some(Unauthorized)),
            (Supplied::NoCredentialsWithData, Some(InvalidCredentials)),
            (Supplied::MissingField, Some(InvalidCredentials)),
        ],
    );
}

#[test]
fn authorization_enabled_with_the_predefined_authorizer() {
    use ExceptionKind::{InvalidCredentials, Unauthorized};
    check_matrix(
        &TestRti::with_password("secret"),
        &[
            (Supplied::Nothing, Some(Unauthorized)),
            (Supplied::ConfigurationOnly, Some(Unauthorized)),
            (Supplied::NoCredentials, Some(Unauthorized)),
            (Supplied::Password("secret"), None),
            (Supplied::Password("Secret"), Some(Unauthorized)),
            (Supplied::Password("secret1"), Some(Unauthorized)),
            (Supplied::Password(""), Some(Unauthorized)),
            (Supplied::UnknownType, Some(Unauthorized)),
            (Supplied::MalformedPassword, Some(InvalidCredentials)),
            (Supplied::NoCredentialsWithData, Some(InvalidCredentials)),
            (Supplied::MissingField, Some(InvalidCredentials)),
        ],
    );
}

#[test]
fn password_is_compared_as_text_in_any_script() {
    let rti = TestRti::with_password("pässwörd-密码-😀");
    rti.connect_with(password("pässwörd-密码-😀"));
    let conn = rti.open();
    let request =
        proto::ConnectWithCredentialsRequest { credentials: Some(password("passwörd-密码-😀")) };
    conn.expect_exception(request, ExceptionKind::Unauthorized);
}

#[test]
fn refused_connect_can_be_repeated_with_the_right_password() {
    let rti = TestRti::with_password("secret");
    let conn = rti.open();
    conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::Unauthorized);
    let wrong = proto::ConnectWithCredentialsRequest { credentials: Some(password("guess")) };
    let e = conn.expect_exception(wrong, ExceptionKind::Unauthorized);
    assert!(!e.message.contains("secret") && !e.message.contains("guess"), "passwords stay out of messages");
    conn.call_ok(proto::ConnectWithCredentialsRequest { credentials: Some(password("secret")) });
    // Connected now: the next attempt is refused for that reason, whatever the credentials.
    let again = proto::ConnectWithCredentialsRequest { credentials: Some(password("guess")) };
    conn.expect_exception(again, ExceptionKind::AlreadyConnected);
    // After Disconnect the credentials are forgotten and required again.
    conn.call_ok(proto::DisconnectRequest {});
    conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::Unauthorized);
}

#[test]
fn enabled_without_password_authorizes_nobody() {
    use ExceptionKind::Unauthorized;
    check_matrix(
        &TestRti::with_password(""),
        &[
            (Supplied::Nothing, Some(Unauthorized)),
            (Supplied::NoCredentials, Some(Unauthorized)),
            (Supplied::Password(""), Some(Unauthorized)),
            (Supplied::Password("secret"), Some(Unauthorized)),
        ],
    );
}

#[test]
fn unknown_authorization_service_fails_closed() {
    use ExceptionKind::RTIinternalError;
    let mut config = RtiConfig::with_password("secret");
    config.authorization.authorizer = "Kerberos".into();
    assert!(config.validate().is_err());
    let rti = TestRti::with_config(config);
    for supplied in
        [Supplied::Nothing, Supplied::NoCredentials, Supplied::Password("secret"), Supplied::UnknownType]
    {
        let conn = rti.open();
        let e = attempt(&conn, supplied, false).expect_err("nobody connects");
        assert_eq!(e.kind, RTIinternalError, "{supplied:?}");
        assert!(e.message.contains("Kerberos"), "{}", e.message);
        conn.expect_exception(proto::ListFederationExecutionsRequest {}, ExceptionKind::NotConnected);
    }
}

#[test]
fn disabled_authorization_ignores_the_other_settings() {
    let mut config = RtiConfig::with_password("secret");
    config.authorization.authorizer = "Kerberos".into();
    config.authorization.enabled = false;
    assert_eq!(config.validate(), Ok(()));
    let rti = TestRti::with_config(config);
    rti.connect();
    let conn = rti.open();
    let request = proto::ConnectWithCredentialsRequest { credentials: Some(password("secret")) };
    conn.expect_exception(request, ExceptionKind::Unauthorized);
}

/// Records the credentials the RTI passes to the authorization service and admits one type.
struct Recorder {
    seen: Arc<Mutex<Vec<(String, usize)>>>,
}

impl Authorizer for Recorder {
    fn name(&self) -> &str {
        "Recorder"
    }

    fn authorize_rti_operation(&self, credentials: &proto::Credentials) -> AuthorizationResult {
        self.seen.lock().unwrap().push((credentials.r#type.clone(), credentials.data.len()));
        match credentials.r#type.as_str() {
            "HLAnoCredentials" | "Badge" => AuthorizationResult::authorized(),
            "Expired" => AuthorizationResult::invalid_credentials("badge expired"),
            "Crash" => AuthorizationResult::error("backend unreachable"),
            _ => AuthorizationResult::unauthorized("unrecognized credentials type"),
        }
    }

    fn authorize_federation_operation(&self, _: &proto::Credentials, _: &str) -> AuthorizationResult {
        AuthorizationResult::authorized()
    }

    fn authorize_federate_operation(
        &self,
        _: &proto::Credentials,
        _: &str,
        _: Option<&str>,
        _: &str,
    ) -> AuthorizationResult {
        AuthorizationResult::authorized()
    }
}

/// Finds every credential malformed, even the predefined empty one.
struct Picky;

impl Authorizer for Picky {
    fn name(&self) -> &str {
        "Picky"
    }

    fn authorize_rti_operation(&self, _: &proto::Credentials) -> AuthorizationResult {
        AuthorizationResult::invalid_credentials("not to my taste")
    }

    fn authorize_federation_operation(&self, _: &proto::Credentials, _: &str) -> AuthorizationResult {
        AuthorizationResult::invalid_credentials("not to my taste")
    }

    fn authorize_federate_operation(
        &self,
        _: &proto::Credentials,
        _: &str,
        _: Option<&str>,
        _: &str,
    ) -> AuthorizationResult {
        AuthorizationResult::invalid_credentials("not to my taste")
    }
}

#[test]
fn alternatives_without_credentials_never_raise_invalid_credentials() {
    // Their exception list (4.2, API) has Unauthorized only.
    assert!(!meta::CONNECT_REQUEST.raises(ExceptionKind::InvalidCredentials));
    assert!(!meta::CONNECT_WITH_CONFIGURATION_REQUEST.raises(ExceptionKind::InvalidCredentials));
    let rti = TestRti::with_authorizer(Box::new(Picky));
    let conn = rti.open();
    let e = conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::Unauthorized);
    assert_eq!(e.message, "not to my taste");
    let request = proto::ConnectWithConfigurationRequest { rti_configuration: Some(Default::default()) };
    conn.expect_exception(request, ExceptionKind::Unauthorized);
    let request = proto::ConnectWithCredentialsRequest { credentials: Some(auth::no_credentials()) };
    conn.expect_exception(request, ExceptionKind::InvalidCredentials);
    let request = proto::ConnectWithConfigurationAndCredentialsRequest {
        rti_configuration: Some(Default::default()),
        credentials: Some(auth::no_credentials()),
    };
    conn.expect_exception(request, ExceptionKind::InvalidCredentials);
}

#[test]
fn custom_authorization_service_decides() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rti = TestRti::with_authorizer(Box::new(Recorder { seen: Arc::clone(&seen) }));

    // 12.5: Connect without credentials passes HLAnoCredentials with empty data to the authorizer.
    rti.connect();
    let conn = rti.open();
    let request = proto::ConnectWithConfigurationRequest { rti_configuration: Some(Default::default()) };
    conn.call_ok(request);
    rti.connect_with(auth::no_credentials());
    rti.connect_with(credentials("Badge", [1u8, 2, 3]));

    let connect = |type_name: &str| {
        let conn = rti.open();
        conn.call_err(proto::ConnectWithCredentialsRequest { credentials: Some(credentials(type_name, "x")) })
    };
    assert_eq!(connect("Expired").kind, ExceptionKind::InvalidCredentials);
    assert_eq!(connect("Expired").message, "badge expired");
    assert_eq!(connect("Other").kind, ExceptionKind::Unauthorized);
    let crash = connect("Crash");
    assert_eq!(crash.kind, ExceptionKind::RTIinternalError);
    assert!(crash.message.contains("backend unreachable"), "{}", crash.message);

    // A request without the mandatory credentials never reaches the authorization service.
    let before = seen.lock().unwrap().len();
    let conn = rti.open();
    conn.expect_exception(
        proto::ConnectWithCredentialsRequest { credentials: None },
        ExceptionKind::InvalidCredentials,
    );
    // Neither does a Connect on a connection that is already connected.
    let conn = rti.connect();
    conn.expect_exception(proto::ConnectRequest {}, ExceptionKind::AlreadyConnected);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), before + 1, "only the successful Connect asked");
    let none = ("HLAnoCredentials".to_owned(), 0);
    assert_eq!(seen[..4], [none.clone(), none.clone(), none, ("Badge".to_owned(), 3)]);
}
