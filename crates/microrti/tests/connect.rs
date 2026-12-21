//! End-to-end: what a federate learns from Connect (4.2) about its RTI configuration and its
//! credentials, with the Federate Protocol link of `microrti-client` against a real server.

use crate::common;

use common::{ALL_TRANSPORTS, TempFile, TestCertificate, TestRti, round_trip};
use microrti::{RtiConfig, TransportKind};
use microrti_client::AdditionalSettingsResultCode::{
    SettingsApplied, SettingsFailedToParse, SettingsIgnored,
};
use microrti_client::fedpro::{FedProConnector, FedProOptions};
use microrti_client::{
    CallbackModel, ConfigurationResult, Credentials, ExceptionKind, NullFederateAmbassador, RtiAmbassador,
    RtiConfiguration, RtiResult, ServiceGroup,
};

/// Connects a new ambassador with the given RTI address and additional settings.
fn connect(address: &str, settings: &str) -> RtiResult<(RtiAmbassador, ConfigurationResult)> {
    let rti = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)?;
    Ok((rti, result))
}

/// [`connect`] with an ambassador whose connector validates the RTI certificate against the one of
/// `server`, set in code.
fn connect_with_anchors_in_code(
    server: &TestRti,
    address: &str,
    settings: &str,
) -> RtiResult<(RtiAmbassador, ConfigurationResult)> {
    let options = FedProOptions::new().with_trust_anchors_pem(server.certificate.certificate_pem.clone());
    let rti = RtiAmbassador::with_connector(FedProConnector::new(options));
    let configuration = RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)?;
    Ok((rti, result))
}

/// The connection works: services reach the engine, then Disconnect.
fn works(rti: RtiAmbassador) {
    assert!(rti.is_connected());
    for group in ServiceGroup::ALL {
        round_trip(&rti, *group);
    }
    rti.disconnect().unwrap();
    assert!(!rti.is_connected());
}

#[test]
fn the_link_reports_the_address_and_the_settings_it_used() {
    let server = TestRti::start();
    for transport in ALL_TRANSPORTS {
        let address = server.address(transport);
        let (rti, result) = connect(&address, "FED_INT_HEART=30\nfed_timeout_connect = 5\n").unwrap();
        let expected = ConfigurationResult {
            configuration_used: false,
            address_used: true,
            additional_settings_result_code: SettingsApplied,
            message: "applied on the federate side: FED_INT_HEART, FED_TIMEOUT_CONNECT".to_owned(),
        };
        assert_eq!(result, expected, "{transport}");
        works(rti);
    }

    // A bare host:port is a TCP address too; without settings nothing was applied.
    let bare = server.address(TransportKind::Tcp).replace("tcp://", "");
    let (rti, result) = connect(&bare, "").unwrap();
    assert!(result.address_used, "{result:?}");
    assert_eq!((result.additional_settings_result_code, result.message.as_str()), (SettingsIgnored, ""));
    works(rti);

    // Settings for the RTI next to those of the link: the RTI names what it ignored, never the values.
    let address = server.address(TransportKind::Tcp);
    let (rti, result) = connect(
        &address,
        "FED_INT_HEART=30\nvendorOption=secret value\n# a comment\nTLS_SERVER_NAME=localhost",
    )
    .unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsApplied);
    assert_eq!(
        result.message,
        "applied on the federate side: FED_INT_HEART, TLS_SERVER_NAME; \
         additional settings ignored by the RTI: vendorOption"
    );
    works(rti);

    // A named configuration the RTI does not have: the default one is used.
    let rti = RtiAmbassador::new();
    let configuration =
        RtiConfiguration::new().with_configuration_name("Lab").with_rti_address(address.clone());
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    let result = result.unwrap();
    assert!(!result.configuration_used && result.address_used, "{result:?}");
    assert_eq!(result.message, "no configuration named 'Lab': the default configuration is used");
    rti.disconnect().unwrap();
    server.shutdown();
}

#[test]
fn settings_that_cannot_be_parsed_do_not_stop_the_connection() {
    // 4.2: a failure to parse the additional settings does not stop the RTI from completing the
    // connection; the result says so.
    let server = TestRti::start();
    let address = server.address(TransportKind::Tcp);
    let (rti, result) =
        connect(&address, "FED_TIMEOUT_HEART=never\nFED_INT_HEART=30\nFED_NO_SUCH_SETTING=1").unwrap();
    assert!(result.address_used);
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert_eq!(
        result.message,
        "applied on the federate side: FED_INT_HEART; \
         not usable on the federate side: line 1: FED_TIMEOUT_HEART: `never` is not a number of seconds; \
         not usable on the federate side: line 3: FED_NO_SUCH_SETTING: unknown setting (known: FED_INT_HEART, \
         FED_TIMEOUT_HEART, FED_TIMEOUT_RECONNECT, FED_INT_RECONNECT, FED_TIMEOUT_CONNECT, TLS_TRUST_ANCHORS, \
         TLS_SERVER_NAME)"
    );
    works(rti);

    // An empty server name: the host of the address is matched, as without the setting; the trust anchors
    // set in code prove it (the certificate names 127.0.0.1). Without them the name is only sent to the
    // server: the line is reported too, see `a_tls_setting_that_cannot_be_used_stops_the_connection_over_tls`.
    let (rti, result) =
        connect_with_anchors_in_code(&server, &server.address(TransportKind::Tls), "TLS_SERVER_NAME=")
            .unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert!(result.message.contains("line 1: TLS_SERVER_NAME: "), "{}", result.message);
    works(rti);

    // Unusable trust anchors would turn the validation of the RTI certificate off: refused instead.
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let error = connect(&server.address(transport), "TLS_TRUST_ANCHORS=").expect_err("refused");
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport}: {error}");
        assert!(error.message.contains("TLS_TRUST_ANCHORS"), "{transport}: {error}");
    }
    // Over a transport without TLS they mean nothing: reported, connected.
    let (rti, result) = connect(&address, "TLS_TRUST_ANCHORS=").unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    works(rti);
    server.shutdown();
}

#[test]
fn a_tls_setting_that_cannot_be_used_stops_the_connection_over_tls() {
    // A deliberate deviation from 4.2, kept to the lines that can have that effect: over `tls://` and
    // `wss://`, without trust anchors in effect, a line that may be the trust anchors of 12.13.5.1 written
    // wrong (`TLS_TRUST_ANCHORS` unusable, a `TLS_` key the link does not know). Connecting would then skip
    // the validation of the RTI certificate the federate asked for, and send it the credentials of
    // Connect, so Connect fails instead. The lines that cannot turn the validation off keep 4.2.
    let server = TestRti::start();
    let trusted = server.certificate.trust_anchor_file();
    let stranger = TestCertificate::generate().trust_anchor_file();
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let address = server.address(transport);
        // The right key with the trust anchors of another authority: the RTI is not authenticated.
        let error = connect(&address, &format!("TLS_TRUST_ANCHORS={}", stranger.path_text()))
            .expect_err("validated against other anchors");
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport}: {error}");
        // The same anchors under a key written wrong, or another TLS key the link does not know: refused
        // before any connection, with the key named.
        for (settings, key) in [
            (format!("TLS_TRUST_ANCHOR={}", stranger.path_text()), "TLS_TRUST_ANCHOR:"),
            (format!("FED_INT_HEART=30\ntls_trustanchors = {}", stranger.path_text()), "TLS_TRUSTANCHORS:"),
            (format!("TLS_TRUST_ANCHORS {}", stranger.path_text()), "TLS_TRUST_ANCHORS"),
            ("TLS_TRUST_ANCHORS=".to_owned(), "TLS_TRUST_ANCHORS:"),
            ("TLS_VERIFY=strict".to_owned(), "TLS_VERIFY:"),
            // Decided on the key: a server name in front of the anchors does not let them pass.
            (
                format!("TLS_SERVER_NAME localhost TLS_TRUST_ANCHORS {}", stranger.path_text()),
                "TLS_SERVER_NAME:",
            ),
            (format!("TLS_SERVER_NAME:TLS_TRUST_ANCHORS={}", stranger.path_text()), "TLS_TRUST_ANCHORS:"),
            (
                format!("TLS_SERVER_NAME=127.0.0.1;TLS_TRUST_ANCHORS={}", stranger.path_text()),
                "TLS_SERVER_NAME:",
            ),
            // A key the RTI would get that may be the anchors.
            (format!("export TLS_TRUST_ANCHORS={}", stranger.path_text()), "export TLS_TRUST_ANCHORS:"),
            // Behind another key, whatever separates them, and in other spellings: the text decides.
            (format!("FED_INT_HEART=5;TLS_TRUST_ANCHORS={}", stranger.path_text()), "FED_INT_HEART:"),
            (format!("FED_INT_HEART=5 TLS_TRUST_ANCHORS={}", stranger.path_text()), "FED_INT_HEART:"),
            (format!("FED_INT_HEART=5,TLS_TRUST_ANCHORS={}", stranger.path_text()), "FED_INT_HEART:"),
            (
                format!("FED_TIMEOUT_CONNECT=10\rTLS_TRUST_ANCHORS={}", stranger.path_text()),
                "FED_TIMEOUT_CONNECT:",
            ),
            (
                format!("FED_TIMEOUT_CONNECT=10\u{2028}TLS_TRUST_ANCHORS={}", stranger.path_text()),
                "FED_TIMEOUT_CONNECT:",
            ),
            (format!("vendorOption=1;TLS_TRUST_ANCHORS={}", stranger.path_text()), "vendorOption:"),
            (format!("vendorOption=1\rTLS_TRUST_ANCHORS={}", stranger.path_text()), "vendorOption:"),
            (format!("TLS TRUST ANCHORS={}", stranger.path_text()), "TLS TRUST ANCHORS:"),
            (format!("TLS-TRUST-ANCHORS={}", stranger.path_text()), "TLS-TRUST-ANCHORS:"),
            (format!("TRUST_ANCHORS={}", stranger.path_text()), "TRUST_ANCHORS:"),
        ] {
            let error = connect(&address, &settings).expect_err("refused");
            assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport} {settings:?}: {error}");
            assert!(error.message.contains(key), "{transport} {settings:?}: {error}");
            assert!(error.message.contains("no connection is made"), "{transport} {settings:?}: {error}");
        }
        // A server name that cannot be used cannot turn the validation off: without trust anchors, the
        // link encrypts only, as without the line, and sends the host of the address as the name; reported,
        // connected (4.2).
        let (rti, result) = connect(&address, "TLS_SERVER_NAME=").unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(result.additional_settings_result_code, SettingsFailedToParse, "{transport}");
        assert!(result.message.contains("line 1: TLS_SERVER_NAME: a host name"), "{}", result.message);
        works(rti);
        // The right key with the right anchors: validated, connected, applied; also after a byte order
        // mark, which the line keeps no more than its key: the anchors of another authority fail.
        let (rti, result) = connect(&address, &format!("TLS_TRUST_ANCHORS={}", trusted.path_text())).unwrap();
        assert_eq!(result.additional_settings_result_code, SettingsApplied, "{transport}: {result:?}");
        assert_eq!(result.message, "applied on the federate side: TLS_TRUST_ANCHORS", "{transport}");
        works(rti);
        let (rti, result) = connect(&address, &format!("\u{feff}TLS_TRUST_ANCHORS={}", trusted.path_text()))
            .unwrap_or_else(|error| panic!("{transport}: {error}"));
        assert_eq!(result.additional_settings_result_code, SettingsApplied, "{transport}: {result:?}");
        works(rti);
        let error = connect(&address, &format!("\u{feff}TLS_TRUST_ANCHORS={}", stranger.path_text()))
            .expect_err("validated against other anchors");
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport}: {error}");
        assert!(!error.message.contains("no connection is made"), "{transport}: {error}");
        // Next to usable trust anchors, a TLS line written wrong cannot turn the validation off: reported,
        // connected (4.2), the certificate validated all the same, as the anchors of another authority
        // show.
        let settings = format!("TLS_TRUST_ANCHORS={}\nTLS_SERVR_NAME=localhost", trusted.path_text());
        let (rti, result) = connect(&address, &settings).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(result.additional_settings_result_code, SettingsFailedToParse, "{transport}");
        assert!(result.message.contains("line 2: TLS_SERVR_NAME: unknown setting"), "{}", result.message);
        works(rti);
        let settings = format!("TLS_TRUST_ANCHORS={}\nTLS_SERVR_NAME=localhost", stranger.path_text());
        let error = connect(&address, &settings).expect_err("validated against other anchors");
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport}: {error}");
        assert!(!error.message.contains("no connection is made"), "{transport}: {error}");
        // The other keys of the federate side keep 4.2: reported, connected.
        let (rti, result) = connect(&address, "FED_INT_HEART=30\nFED_NO_SUCH_SETTING=1").unwrap();
        assert_eq!(result.additional_settings_result_code, SettingsFailedToParse, "{transport}");
        assert!(
            result.message.contains("line 2: FED_NO_SUCH_SETTING: unknown setting"),
            "{transport}: {}",
            result.message
        );
        works(rti);

        // Trust anchors given in code keep the validation on whatever the settings say: reported, connected.
        let settings = format!("TLS_TRUST_ANCHOR={}", stranger.path_text());
        let (rti, result) = connect_with_anchors_in_code(&server, &address, &settings)
            .unwrap_or_else(|error| panic!("{transport}: {error}"));
        assert_eq!(result.additional_settings_result_code, SettingsFailedToParse, "{transport}");
        assert!(result.message.contains("line 1: TLS_TRUST_ANCHOR: unknown setting"), "{}", result.message);
        works(rti);
    }
    // Without TLS, TLS lines mean nothing: reported, connected.
    let (rti, result) = connect(&server.address(TransportKind::Tcp), "TLS_TRUST_ANCHOR=/x.pem").unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    works(rti);
    let after = server.wait_until("the sessions are gone", |status| status.sessions == 0);
    assert_eq!(after.sessions_opened, 13, "a refused Connect never becomes a session");
    server.shutdown();
}

/// The lines a federate writes for TLS connect, with the trust anchors of the RTI where they name some:
/// none of them is taken for trust anchors written wrong.
#[test]
fn the_lines_a_federate_writes_for_tls_connect() {
    let server = TestRti::start();
    let trusted = server.certificate.trust_anchor_file();
    let spaced = TempFile::new("anchor with space=and equals.pem", &server.certificate.certificate_pem);
    let (t, sp) = (trusted.path_text(), spaced.path_text());
    // Each line with whether it puts trust anchors in effect.
    let lines = [
        ("TLS_SERVER_NAME=localhost".to_owned(), false),
        ("TLS_SERVER_NAME=rti.example.org".to_owned(), false),
        (format!("TLS_TRUST_ANCHORS={t}"), true),
        (format!("TLS_TRUST_ANCHORS={t}\r\n"), true),
        (format!("TLS_SERVER_NAME=localhost\nTLS_TRUST_ANCHORS={t}"), true),
        (format!("TLS_TRUST_ANCHORS={t}\r\nTLS_SERVER_NAME=127.0.0.1\r\n"), true),
        (format!("# my settings\n\nFED_INT_HEART=5\nvendorOption=1\nTLS_TRUST_ANCHORS={t}\n"), true),
        (format!("TLS_TRUST_ANCHORS={sp}"), true),
        (format!("\u{feff}TLS_SERVER_NAME=localhost\nTLS_TRUST_ANCHORS={t}"), true),
        ("# TLS_TRUST_ANCHORS=/commented/out.pem".to_owned(), false),
        ("FED_INT_HEART=5".to_owned(), false),
    ];
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let address = server.address(transport);
        for (settings, anchors) in &lines {
            let (rti, result) = connect(&address, settings)
                .unwrap_or_else(|error| panic!("{transport} {settings:?}: {error}"));
            assert_ne!(
                result.additional_settings_result_code, SettingsFailedToParse,
                "{transport} {settings:?}"
            );
            let applied = result.message.contains("TLS_TRUST_ANCHORS");
            assert_eq!(applied, *anchors, "{transport} {settings:?}: {}", result.message);
            rti.disconnect().unwrap();
        }
    }
    server.shutdown();
}

#[test]
fn credentials_need_an_rti_configured_for_authorization() {
    // 12.5: an RTI that is not configured for authorization acts as if a federate that supplies
    // credentials were not authorized; HLAnoCredentials are no credentials. 4.1.7: one that is configured
    // requires them.
    let open = TestRti::start();
    let guarded = TestRti::with(|settings| settings.engine = RtiConfig::with_password("sésame"));
    let connect_with = |server: &TestRti, credentials: &Credentials| {
        let rti = RtiAmbassador::new();
        let configuration = RtiConfiguration::new().with_rti_address(server.address(TransportKind::Tcp));
        rti.connect_with_configuration_and_credentials(
            NullFederateAmbassador,
            CallbackModel::Evoked,
            &configuration,
            credentials,
        )
        .map(|_| rti)
    };

    let refused = connect_with(&open, &Credentials::plain_text_password("left over")).expect_err("refused");
    assert_eq!(refused.kind, ExceptionKind::Unauthorized, "{refused}");
    assert!(refused.message.contains("not configured for authorization"), "{refused}");
    works(connect_with(&open, &Credentials::no_credentials()).unwrap());

    let refused = connect_with(&guarded, &Credentials::no_credentials()).expect_err("refused");
    assert_eq!(refused.kind, ExceptionKind::Unauthorized, "{refused}");
    works(connect_with(&guarded, &Credentials::plain_text_password("sésame")).unwrap());
    open.shutdown();
    guarded.shutdown();
}
